//! 原生AStudio的401/403凭据失效、429/积分额度不足限流；只检查错误信封，不扫描回答文本。
//! 分类（kind/status）保持宿主路由语义；错误文案透传脱敏后的上游真实说明，禁止透出 token、会话值。

use agent2api_wasm_sdk::{json, Error, Value};
use super::magpie;

pub fn code(value: &Value) -> Option<i64> {
    [
        value.get("code"),
        value.pointer("/error/code"),
        value.pointer("/response/error/code"),
        value.get("upstreamCode"),
        value.get("upstream_code"),
        value.pointer("/error/upstreamCode"),
    ]
    .into_iter()
    .flatten()
    .find_map(|value| {
        value
            .as_i64()
            .or_else(|| value.as_str().and_then(|value| value.trim().parse().ok()))
    })
}

fn message(value: &Value) -> String {
    [
        value.pointer("/response/error/message"),
        value.pointer("/error/message"),
        value.get("message"),
        value.get("desc"),
        value.get("msg"),
        value.get("error"),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .find(|value| !value.trim().is_empty())
    .unwrap_or("")
    .to_ascii_lowercase()
}

fn code_string_marker(value: &Value) -> Option<&str> {
    value["code"]
        .as_str()
        .or_else(|| value.pointer("/error/code").and_then(Value::as_str))
        .or_else(|| value["providerCode"].as_str().filter(|c| *c == "API_KEY_DISABLED"))
}

pub fn failed(value: &Value) -> bool {
    value["flag"] == false
        || value["success"] == false
        || value.get("code").is_some_and(|value| {
            !value.is_null() && value.as_i64() != Some(0) && value.as_str() != Some("0")
        })
        || value
            .get("error")
            .is_some_and(|value| !value.is_null() && value.as_str() != Some("") && *value != false)
}

pub fn expired(scope: &str) -> Error {
    let mut error = Error::http(
        401,
        if scope == "model" {
            "AStudio 模型凭据已失效，请重新登录或导入；本家没有自动续期接口"
        } else {
            "AStudio 网页会话已失效，请重新登录；模型凭据与网页会话独立"
        },
    )
    .with_code(if scope == "model" {
        "astudio_model_expired"
    } else {
        "astudio_session_expired"
    });
    error.credential_scope = Some(scope.into());
    error
}

/// 提取原始（非小写）错误说明，空白折叠、JWT/Bearer 打码、截断到 320 字符。
fn raw_detail(value: &Value) -> String {
    let found = if value.is_string() {
        value.as_str().unwrap_or("")
    } else {
        [
            value.pointer("/response/error/message"),
            value.pointer("/error/message"),
            value.get("message"),
            value.get("desc"),
            value.get("msg"),
            value.get("error"),
        ]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .find(|text| !text.trim().is_empty())
        .unwrap_or("")
    };
    let cleaned: String = found
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|ch| !ch.is_control())
        .collect();
    let masked = magpie::mask_said(&cleaned, &Value::Null);
    let mut out: String = masked.chars().take(320).collect();
    if masked.chars().count() > 320 {
        out.push('…');
    }
    out
}

pub fn classify(status: u16, body: &Value) -> Value {
    let text = message(body);
    let marker = body["providerCode"]
        .as_str()
        .or_else(|| body["code"].as_str())
        .or_else(|| body["error"]["code"].as_str())
        .unwrap_or("");
    let content = marker == "astudio_content"
        || body
            .pointer("/error/code")
            .is_some_and(|value| *value == "content_filter")
        || body
            .pointer("/response/error/code")
            .is_some_and(|value| *value == "content_filter")
        || body
            .pointer("/response/incomplete_details/reason")
            .is_some_and(|value| *value == "content_filter");
    let (kind, status, description) = if marker == "astudio_banned" {
        ("fatal", 403, "AStudio 账号已被封禁，请前往官方渠道处理")
    } else if matches!(
        marker,
        "local_precondition"
            | "native_helper_unavailable"
            | "forbidden"
            | "plugin_resource_limit"
            | "aborted"
            | "timeout"
    ) {
        (
            "fatal",
            status.clamp(400, 599),
            "AStudio 当前操作缺少必要权限或条件",
        )
    } else if content {
        (
            "content_blocked",
            403,
            "AStudio 内容策略拒绝本次请求，请调整提示内容",
        )
    } else if marker == "API_KEY_DISABLED"
        || marker == "astudio_key_disabled"
        || code_string_marker(body) == Some("API_KEY_DISABLED")
        || text.contains("api_key_disabled")
        || text.contains("upgrade to the latest version")
    {
        (
            "fatal",
            400,
            "AStudio 版本或凭据被上游闸门停用（API_KEY_DISABLED，非会话过期，请勿盲目重登换旧 key）",
        )
    } else if code(body) == Some(11001001) || text.contains("客户端平台、版本") {
        (
            "fatal",
            400,
            "AStudio 上游拒绝了当前客户端版本标识（11001001）",
        )
    } else if marker == "astudio_quota"
        || marker == "insufficient_quota"
        || text.contains("no valid authorization")
        || [
            "quota",
            "balance",
            "credit",
            "积分",
            "额度",
            "rate limit",
            "too many requests",
        ]
        .iter()
        .any(|word| text.contains(word))
    {
        (
            "quota_limited",
            429,
            if marker == "insufficient_quota" || text.contains("no valid authorization") {
                magpie::NO_ORDER_HINT
            } else {
                "AStudio 当前积分或额度不足，或请求过于频繁"
            },
        )
    } else if matches!(status, 401 | 403)
        || matches!(code(body), Some(80000 | 1002 | 1005))
        || matches!(marker, "astudio_model_expired" | "astudio_session_expired")
        || text.contains("重新登录")
    {
        (
            "token_expired",
            401,
            "AStudio 凭据已失效，请重新登录；没有自动续期接口",
        )
    } else if status == 429
        || marker == "astudio_quota"
        || [
            "quota",
            "balance",
            "credit",
            "积分",
            "额度",
            "rate limit",
            "too many requests",
        ]
        .iter()
        .any(|word| text.contains(word))
    {
        (
            "quota_limited",
            if status >= 400 { status } else { 429 },
            "AStudio 当前积分或额度不足，或请求过于频繁",
        )
    } else if ["context", "too long", "maximum length", "too large"]
        .iter()
        .any(|word| text.contains(word))
    {
        ("fatal", 400, "AStudio 请求超出模型上下文或长度限制")
    } else {
        (
            "fatal",
            status.clamp(400, 599),
            "AStudio 未接受本次请求",
        )
    };
    let detail = raw_detail(body);
    let description = match kind {
        // NO_ORDER 保留完整的 magpie 排查提示，不重复拼接。
        _ if marker == "insufficient_quota" || text.contains("no valid authorization") => description.to_string(),
        "fatal" if marker == "astudio_banned" => description.to_string(),
        _ if detail.is_empty() => format!("{description}（HTTP {status}，上游未返回文字说明）"),
        _ => {
            // 已包含分类前缀时不重复叠加前缀。
            if detail.contains("AStudio 上游拒绝") || detail.starts_with(description) {
                detail
            } else {
                format!("{description}：{detail}")
            }
        }
    };
    json!({ "kind": kind, "status": status, "message": description, "reset_at": null, "upstream_code": code(body) })
}

pub fn upstream(status: u16, body: &Value, scope: &str) -> Error {
    let _ = scope;
    let class = classify(status, body);
    let marker = match class["kind"].as_str() {
        Some("token_expired") => {
            let mut error = expired(scope);
            error.upstream_code = code(body);
            return error;
        }
        Some("quota_limited") => "astudio_quota",
        Some("content_blocked") => "astudio_content",
        _ if matches!(body["providerCode"].as_str(), Some("astudio_banned")) => "astudio_banned",
        _ => "astudio_upstream",
    };
    let mut error = Error::http(
        class["status"].as_u64().unwrap_or(502) as u16,
        class["message"].as_str().unwrap_or("AStudio 请求失败"),
    )
    .with_code(marker);
    error.upstream_code = code(body);
    error
}

pub fn event(value: &Value) -> Option<Error> {
    if failed(value)
        || value["type"] == "error"
        || value["type"] == "response.failed"
        || value
            .pointer("/response/error")
            .is_some_and(|value| !value.is_null())
        || matches!(
            value["response"]["status"].as_str(),
            Some("failed" | "cancelled" | "canceled")
        )
    {
        let status = [
            value.pointer("/response/error/status"),
            value.pointer("/error/status"),
            value.get("status"),
        ]
        .into_iter()
        .flatten()
        .find_map(|value| value.as_u64())
        .filter(|value| (400..600).contains(value))
        .unwrap_or(502) as u16;
        return Some(upstream(status, value, "model"));
    }
    None
}

pub fn transport(error: Error) -> Error {
    match error.code.as_deref() {
        Some("timeout" | "aborted" | "plugin_resource_limit" | "bad_params") => error,
        Some("forbidden") => {
            Error::http(403, "AStudio 请求缺少主程序授权").with_code("local_precondition")
        }
        _ => Error::http(502, "AStudio 网络请求失败，请检查网络或代理")
            .with_code("astudio_transport"),
    }
}

pub fn stream(error: &Error) -> Value {
    json!({ "error": { "message": error.message, "status": error.status.unwrap_or(502),
        "code": error.code, "upstreamCode": error.upstream_code, "resetAt": error.reset_at,
        "credentialScope": error.credential_scope, "type": "upstream_error" } })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn upstream_400_keeps_real_message_and_status_without_model_credential_scope() {
        let body = json!({"error": {"message": "Unsupported parameter: reasoning.effort max is invalid; use high", "type": "invalid_request_error"}});
        let err = upstream(400, &body, "model");
        assert_eq!(err.status, Some(400));
        assert!(err.message.contains("Unsupported parameter"));
        assert!(err.message.contains("reasoning.effort max"));
        assert_eq!(err.credential_scope, None);
        // 宿主会把 Error.message 放进 detail.message 再调 classify，结果仍保留该说明。
        let detail = json!({"message": err.message, "providerCode": err.code});
        let cls = classify(400, &detail);
        assert_eq!(cls["status"], 400);
        assert!(cls["message"].as_str().unwrap().contains("Unsupported parameter"));
    }

    #[test]
    fn upstream_400_masks_bearer_and_jwt() {
        let body = json!({"message": "bad bearer abcdefghijklmnop token"});
        let err = upstream(400, &body, "model");
        assert!(!err.message.contains("abcdefghijklmnop"), "{}", err.message);
        assert!(err.message.contains("bearer …"), "{}", err.message);
    }

    #[test]
    fn auth_401_still_marks_model_scope_expired() {
        let err = upstream(401, &json!({"message": "invalid token"}), "model");
        assert_eq!(err.status, Some(401));
        assert_eq!(err.credential_scope.as_deref(), Some("model"));
        assert_eq!(err.code.as_deref(), Some("astudio_model_expired"));
    }
}

#[cfg(test)]
mod version_gate_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn api_key_disabled_is_400_fatal_not_token_expired() {
        let body = json!({"code": "API_KEY_DISABLED", "message": "Please upgrade to the latest version of AStudio."});
        let err = upstream(400, &body, "model");
        assert_eq!(err.status, Some(400));
        assert_eq!(err.credential_scope, None);
        assert_ne!(err.code.as_deref(), Some("astudio_model_expired"));
        assert!(err.message.contains("Please upgrade to the latest version"), "{}", err.message);
        let detail = json!({"message": err.message, "providerCode": "API_KEY_DISABLED"});
        let cls = classify(400, &detail);
        assert_eq!(cls["kind"], "fatal");
        assert_eq!(cls["status"], 400);
    }
}
