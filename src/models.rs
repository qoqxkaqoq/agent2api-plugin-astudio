//! 模型目录按 magpie `provider.models` 移植：
//! - 实时拉取 model-manager/models，过滤 hidden / supported_in_api=false；
//! - 原始目录里出现过（哪怕被过滤）的 slug 不再用 EXTRA_CATALOG 复活；
//! - 401/403 与目录格式异常向上报错，网络失败或非鉴权非 2xx 保留上一份成功目录。

use super::{account, client};
use agent2api_wasm_sdk::{
    self as sdk, json,
    state::{Scope, Snapshot},
    Error, Result, Value,
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashSet};

const TTL: i64 = 600_000;
const KEY: &str = "catalog-credential";

fn third_party(slug: &str, display_name: &str) -> Value {
    json!({
        "slug": slug,
        "display_name": display_name,
        "context_window": 1_048_576,
        "max_output_tokens": 100_000,
        "input_modalities": ["text"],
        "supported_in_api": true,
        "visibility": "list",
        "supported_reasoning_levels": [
            { "effort": "none", "description": "关闭思考" },
            { "effort": "high", "description": "高强度思考" },
            { "effort": "max", "description": "最大强度思考" }
        ]
    })
}

pub fn extra_catalog() -> Vec<Value> {
    vec![
        third_party("xdeepseek-flash-in", "DeepSeek-V4.1-Flash"),
        third_party("zhipu/glm-5.4", "GLM-5.4"),
        third_party("zhipu/glm-5.3", "GLM-5.3"),
        third_party("zhipu/glm-5.3-flash", "GLM-5.3-Flash"),
        third_party("moonshot/kimi-k2.8-preview", "Kimi-K2.8-Preview"),
    ]
}

fn bootstrap_source() -> Vec<(&'static str, &'static str, i64, i64, bool)> {
    vec![
        ("astronclaw-auto", "Auto", 262_144, 32_768, false),
        ("spark-x2.6", "Spark-X2.6", 262_144, 32_768, false),
        ("spark-x2.6-4b", "Spark-X2.6-Lite", 1_048_576, 110_000, true),
        ("spark-x2.5", "Spark-X2.5", 262_144, 32_768, false),
        ("xopglm52", "GLM-5.2", 1_048_576, 32_768, false),
        ("xopdeepseekv4pro0813", "DeepSeek-V4-Pro", 1_048_576, 32_768, false),
        ("xopdsv4flash0731in", "DeepSeek-V4-Flash", 1_048_576, 32_768, false),
        ("xdeepseek-flash-in", "DeepSeek-V4.1-Flash", 1_048_576, 100_000, false),
        ("zhipu/glm-5.4", "GLM-5.4", 1_048_576, 100_000, false),
        ("zhipu/glm-5.3", "GLM-5.3", 1_048_576, 100_000, false),
        ("zhipu/glm-5.3-flash", "GLM-5.3-Flash", 1_048_576, 100_000, false),
        ("moonshot/kimi-k2.8-preview", "Kimi-K2.8-Preview", 1_048_576, 100_000, false),
    ]
}

fn row_from_entry(m: &Value) -> Value {
    let id = m["slug"].as_str().unwrap_or("").trim();
    let display = account::text(m, &["display_name"]);
    let name = if display.is_empty() { id } else { &display };
    let context = m["context_window"].as_i64().filter(|value| *value > 0);
    let output = m["max_output_tokens"]
        .as_i64()
        .filter(|value| *value > 0)
        .unwrap_or(32_768);
    let levels: Vec<Value> = m["supported_reasoning_levels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|level| level["effort"].as_str())
        .filter(|effort| !effort.is_empty())
        .map(|effort| json!(effort))
        .collect();
    let reasoning = levels.iter().any(|level| *level != "none");
    let image = m["input_modalities"]
        .as_array()
        .is_some_and(|items| items.iter().any(|item| *item == "image"));
    let mut model = json!({
        "id": id,
        "name": name,
        "maxOutputTokens": output,
        "supportsToolCall": true,
        "kind": "chat",
        "supportsReasoning": reasoning,
        "supportsImages": image,
        "isDefault": id == "astronclaw-auto"
    });
    if let Some(context) = context {
        model["maxInputTokens"] = json!(context);
    }
    if !levels.is_empty() {
        model["reasoningEffortLevels"] = json!(levels);
    }
    if m.pointer("/badge/text/en").is_some_and(|value| *value == "Free") {
        model["free"] = json!(true);
    }
    model
}

pub fn defaults() -> Vec<Value> {
    bootstrap_source()
        .into_iter()
        .map(|(id, name, context, output, free)| {
            let mut model = json!({
                "id": id,
                "name": name,
                "maxInputTokens": context,
                "maxOutputTokens": output,
                "supportsToolCall": true,
                "supportsReasoning": true,
                "supportsImages": false,
                "isDefault": id == "astronclaw-auto",
                "kind": "chat"
            });
            if free {
                model["free"] = json!(true);
            }
            model
        })
        .collect()
}

fn fallback() -> Value {
    json!({ "models": defaults(), "meta": { "remote": false, "refreshed_at": 0 } })
}

pub fn cached() -> Result<Value> {
    let list = sdk::catalog::cached()?;
    Ok(if list["models"].is_array() && list["meta"].is_object() {
        list
    } else {
        fallback()
    })
}

pub fn list(params: &Value) -> Result<Value> {
    if params["account"].as_str().unwrap_or("").is_empty() {
        return Ok(fallback());
    }
    cached()
}

/// magpie 模型行（rowFromCatalogEntry）适配宿主 ModelRecord 字段后的核心目录合并。
pub fn merge_catalog(list_rows: &Value) -> Result<Vec<Value>> {
    let rows = list_rows.as_array().filter(|rows| rows.len() <= 4096).ok_or_else(|| {
        Error::http(502, "AStudio 模型目录格式异常").with_code("catalog_invalid")
    })?;
    for row in rows {
        if !row["slug"].as_str().is_some_and(|slug| !slug.is_empty()) {
            return Err(Error::http(502, "AStudio 模型目录格式异常").with_code("catalog_invalid"));
        }
    }
    // 原始出现过的全部 slug（包含 hidden / supported_in_api=false），下架或禁用绝不补位复活。
    let catalog_slugs: HashSet<&str> = rows.iter().filter_map(|row| row["slug"].as_str()).collect();
    let mut seen = HashSet::new();
    let mut models = Vec::new();
    for row in rows {
        if row["visibility"] == "hidden" || row["supported_in_api"] == false {
            continue;
        }
        let slug = row["slug"].as_str().unwrap_or("");
        if !seen.insert(slug.to_string()) {
            continue;
        }
        models.push(row_from_entry(row));
    }
    if models.is_empty() {
        return Err(Error::http(502, "AStudio 模型目录为空").with_code("catalog_invalid"));
    }
    for extra in extra_catalog() {
        let slug = extra["slug"].as_str().unwrap_or("");
        if !catalog_slugs.contains(slug) && seen.insert(slug.to_string()) {
            models.push(row_from_entry(&extra));
        }
    }
    if serde_json::to_vec(&models)
        .map_err(|_| Error::http(502, "AStudio 目录无法序列化"))?
        .len()
        > 240 * 1024
    {
        return Err(Error::http(502, "AStudio 模型目录超过受控缓存大小").with_code("catalog_invalid"));
    }
    Ok(models)
}

fn model_rejected(status: u16) -> Error {
    let mut error = Error::http(
        401,
        format!("AStudio 拒绝了这份凭据（HTTP {status}），请重新登录"),
    )
    .with_code("astudio_model_expired");
    error.credential_scope = Some("model".into());
    error
}

pub fn fetch(key: &str) -> Result<Vec<Value>> {
    let reply = client::catalog(key)?;
    if reply.status == 401 || reply.status == 403 {
        return Err(model_rejected(reply.status));
    }
    if !(200..300).contains(&reply.status) {
        return Err(Error::http(reply.status, format!("AStudio 模型目录返回 HTTP {}", reply.status))
            .with_code("catalog_http"));
    }
    let data = reply.body.pointer("/data/models").cloned().unwrap_or(Value::Null);
    merge_catalog(&data)
}

fn outcome(mut value: Value, refreshed: bool, message: Option<String>) -> Value {
    value["refreshed"] = json!(refreshed);
    value["count"] = json!(value["models"].as_array().map(Vec::len).unwrap_or(0));
    if let Some(message) = message {
        value["message"] = json!(message);
    }
    value
}

fn state() -> Result<Snapshot> {
    let state = sdk::state::get(Scope::Account, KEY, 1)?;
    if !state.compatible {
        return Err(Error::http(409, "AStudio 目录状态版本不兼容"));
    }
    Ok(state)
}

pub fn refresh(params: &Value) -> Result<Value> {
    let record = account::current()?;
    let previous = cached()?;
    let key = account::catalog_key(&record["secret"])?;
    let fingerprint = format!("{:x}", Sha256::digest(key.as_bytes()));
    let state = state()?;
    let now = sdk::now();
    let at = previous["meta"]["refreshed_at"].as_i64().unwrap_or(0);
    if params["force"] != true
        && previous["meta"]["remote"] == true
        && (0..TTL).contains(&now.saturating_sub(at))
        && state.value["fingerprint"] == fingerprint
        && state.value["at"].as_i64() == Some(at)
    {
        return Ok(outcome(previous, false, None));
    }
    let models = match fetch(&key) {
        Ok(models) => models,
        Err(error) => {
            let code = error.code.as_deref().unwrap_or("");
            if code == "astudio_model_expired" || code == "catalog_invalid" {
                return Err(error);
            }
            // magpie：网络失败或非 401/403 非 2xx 保留原列表。
            return Ok(outcome(previous, false, Some(error.message)));
        }
    };
    account::ensure_current(&record)?;
    if !sdk::state::compare_exchange(
        Scope::Account,
        KEY,
        1,
        state.revision,
        json!({ "fingerprint": fingerprint, "at": now }),
        0,
    )? {
        return Err(Error::http(409, "AStudio 目录已被另一轮刷新，请重试"));
    }
    Ok(json!({
        "refreshed": true,
        "count": models.len(),
        "models": models,
        "meta": { "remote": true, "refreshed_at": now }
    }))
}

/// magpie `sparkModelIds`：星火积分只圈非限免的 spark- 模型，限免模型不被星火余额用光挡住。
pub fn spark_model_ids() -> Vec<String> {
    let mut ids = BTreeSet::new();
    let mut listed = HashSet::new();
    if let Ok(current) = cached() {
        for row in current["models"].as_array().into_iter().flatten() {
            if let Some(id) = row["id"].as_str().filter(|id| id.to_lowercase().starts_with("spark-")) {
                listed.insert(id.to_string());
                if row["free"] != true {
                    ids.insert(id.to_string());
                }
            }
        }
    }
    for (id, _, _, _, free) in bootstrap_source() {
        if !free && id.to_lowercase().starts_with("spark-") && !listed.contains(id) {
            ids.insert(id.to_string());
        }
    }
    ids.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_rows() -> Vec<Value> {
        vec![
            json!({"slug":"astronclaw-auto","display_name":"Auto","context_window":262144,"max_output_tokens":32768}),
            json!({"slug":"hidden-model","display_name":"Hidden","visibility":"hidden"}),
            json!({"slug":"zhipu/glm-5.4","display_name":"GLM-5.4","supported_in_api":false}),
        ]
    }

    #[test]
    fn extras_added_only_when_absent_from_raw_catalog() {
        let merged = merge_catalog(&Value::from(sample_rows())).unwrap();
        let ids: Vec<&str> = merged.iter().filter_map(|m| m["id"].as_str()).collect();
        assert!(ids.contains(&"astronclaw-auto"));
        assert!(!ids.contains(&"hidden-model"));
        // 原始目录出现过 zhipu/glm-5.4（虽然 supported_in_api=false），不得补位复活。
        assert!(!ids.contains(&"zhipu/glm-5.4"));
        assert!(ids.contains(&"xdeepseek-flash-in"));
        assert!(ids.contains(&"moonshot/kimi-k2.8-preview"));
        assert!(ids.contains(&"zhipu/glm-5.3"));
    }

    #[test]
    fn rejects_invalid_or_empty_catalog() {
        assert!(merge_catalog(&json!([])).is_err());
        assert!(merge_catalog(&json!([{"slug":"x","visibility":"hidden"}])).is_err());
        assert!(merge_catalog(&json!([{"display_name":"missing slug"}])).is_err());
    }

    #[test]
    fn row_projects_reasoning_levels_and_free_badge() {
        let row = row_from_entry(&json!({
            "slug":"spark-x2.6-4b", "display_name":"Spark-X2.6-Lite",
            "context_window":1048576, "max_output_tokens":110000,
            "input_modalities":["text","image"],
            "badge":{"text":{"en":"Free"}},
            "supported_reasoning_levels":[{"effort":"none"},{"effort":"high"},{"effort":"max"}]
        }));
        assert_eq!(row["free"], true);
        assert_eq!(row["supportsImages"], true);
        assert_eq!(row["reasoningEffortLevels"], json!(["none","high","max"]));
    }
}
