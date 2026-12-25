//! AStudio Responses SSE 转发：协议转换用宿主 Converter，前置判据与请求头按 magpie 逻辑。
//! - 每个模型凭据首次使用前尽力做新计费迁移（5s 预算，失败不挡请求）；
//! - 请求带 clientType / studioVersion 头，body.user 覆盖为凭据 uid；
//! - 流开头「no valid authorization…」拒绝转成 429 insufficient_quota（与桌面端一致）；
//! - 未输出有效内容前缓冲 SSE，避免 response.created 空帧提前发响应头。

use super::{account, client, errors, magpie, migration, payload};
use agent2api_wasm_sdk::{
    self as sdk, http, json, protocol::Converter, sse::SseDecoder, Error, Result, Value,
};
use agent2api_wasm_sdk::state::Scope;
use sha2::{Digest, Sha256};
use std::collections::HashSet;

#[derive(Default)]
struct Output {
    decoder: SseDecoder,
    pending: Vec<u8>,
    started: bool,
    finished: bool,
    done: bool,
}

impl Output {
    fn emit(&mut self, bytes: &[u8], useful: bool) -> Result<()> {
        if self.started {
            return sdk::stream_bytes(bytes);
        }
        if self.pending.len().saturating_add(bytes.len()) > 1024 * 1024 {
            return Err(Error::http(502, "AStudio 连续返回空事件，没有有效回答"));
        }
        self.pending.extend_from_slice(bytes);
        if useful {
            sdk::stream_head(200)?;
            self.started = true;
            sdk::stream_bytes(&self.pending)?;
            self.pending.clear();
        }
        Ok(())
    }

    fn push(&mut self, bytes: &[u8]) -> Result<()> {
        for data in self.decoder.push(bytes)? {
            if self.done {
                continue;
            }
            if data.trim() == "[DONE]" {
                if !self.finished {
                    return Err(Error::http(502, "AStudio 转换流缺少有效结束原因"));
                }
                self.emit(b"data: [DONE]\n\n", true)?;
                self.done = true;
                continue;
            }
            let value: Value = serde_json::from_str(&data)
                .map_err(|_| Error::http(502, "AStudio 协议转换返回了无效事件"))?;
            if let Some(error) = errors::event(&value) {
                return Err(error);
            }
            let choices = value["choices"]
                .as_array()
                .ok_or_else(|| Error::http(502, "AStudio 转换事件缺少choices"))?;
            let mut useful = false;
            for choice in choices {
                let delta = &choice["delta"];
                useful |= ["content", "reasoning_content", "reasoning"]
                    .iter()
                    .any(|key| delta[*key].as_str().is_some_and(|text| !text.is_empty()))
                    || delta["tool_calls"]
                        .as_array()
                        .is_some_and(|items| !items.is_empty())
                    || delta["_wb_encrypted_content"]
                        .as_str()
                        .is_some_and(|value| !value.is_empty());
                if let Some(reason) = choice["finish_reason"]
                    .as_str()
                    .filter(|reason| !reason.is_empty())
                {
                    if matches!(reason, "content_filter" | "safety") {
                        return Err(errors::upstream(
                            403,
                            &json!({ "providerCode": "astudio_content" }),
                            "model",
                        ));
                    }
                    self.finished = true;
                    useful = true;
                }
            }
            self.emit(format!("data: {value}\n\n").as_bytes(), useful)?;
        }
        Ok(())
    }
}

struct Events {
    text: HashSet<String>,
    terminal: bool,
    skipped: usize,
    last_skipped: String,
}

impl Events {
    fn new() -> Self {
        Self {
            text: HashSet::new(),
            terminal: false,
            skipped: 0,
            last_skipped: String::new(),
        }
    }

    fn slots(event: &Value) -> Vec<String> {
        let content = event["content_index"].as_u64().unwrap_or(0);
        let mut slots = Vec::new();
        if let Some(index) = event["output_index"].as_u64() {
            slots.push(format!("output:{index}:{content}"));
        }
        if let Some(id) = event["item_id"].as_str().filter(|value| !value.is_empty()) {
            slots.push(format!("item:{id}:{content}"));
        }
        if slots.is_empty() {
            slots.push(format!("anonymous:{content}"));
        }
        slots
    }

    fn normalize(&mut self, mut event: Value, sse_event: &str) -> Result<Option<Value>> {
        if let Some(error) = errors::event(&event) {
            return Err(error);
        }
        if let Some(found) = magpie::no_order_of(&event) {
            return Err(magpie::no_order_error(&found));
        }
        // 上游可能把 Responses 事件包在 data 字段里（不保证 code==0），或无外层 type 时给内层对象。
        if event.get("type").is_none() {
            let inner = if event["data"].is_object() {
                Some(event["data"].clone())
            } else if let Some(text) = event["data"].as_str() {
                serde_json::from_str::<Value>(text).ok().filter(|v| v.is_object())
            } else {
                None
            };
            if let Some(inner) = inner {
                if inner.get("type").is_some() || inner.get("event").is_some() || inner.get("response").is_some() {
                    event = inner;
                    if let Some(error) = errors::event(&event) {
                        return Err(error);
                    }
                }
            }
        }
        let mut kind = resolve_event_kind(&event, sse_event);
        if kind.is_empty() {
            // 无 type 但本身是 response 终态快照的兼容恢复；其余非类型控制/心跳帧跳过，不中断已建立的流。
            if event["object"].as_str() == Some("response")
                && matches!(event["status"].as_str(), Some("completed" | "incomplete"))
            {
                let status = event["status"].as_str().unwrap_or("completed").to_string();
                event = json!({ "type": format!("response.{status}"), "response": event });
                kind = format!("response.{status}");
            } else {
                self.skipped += 1;
                self.last_skipped = frame_summary(&event);
                return Ok(None);
            }
        }
        kind = match kind.as_str() {
            "response.text.delta" => "response.output_text.delta".into(),
            "response.text.done" => "response.output_text.done".into(),
            "response.reasoning.delta" => "response.reasoning_text.delta".into(),
            "response.done" => "response.completed".into(),
            _ => kind,
        };
        if kind == "response.completed" && event["response"]["status"] == "incomplete" {
            kind = "response.incomplete".into();
        }
        if kind == "response.incomplete" {
            let reason = event
                .pointer("/response/incomplete_details/reason")
                .or_else(|| event.pointer("/incomplete_details/reason"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if reason == "content_filter" {
                return Err(errors::upstream(
                    403,
                    &json!({ "providerCode": "astudio_content" }),
                    "model",
                ));
            }
            if reason.is_empty() || reason != "max_output_tokens" {
                return Err(Error::http(502, "AStudio 未完成回答，截断原因未能确认"));
            }
        }
        if matches!(kind.as_str(), "response.completed" | "response.incomplete") {
            if event.get("response").is_some_and(|value| !value.is_object()) {
                return Err(Error::http(502, "AStudio Responses结束事件载荷无效"));
            }
            if event["response"].get("status").is_some_and(|value| {
                value
                    .as_str()
                    .is_none_or(|status| !matches!(status, "completed" | "incomplete"))
            }) {
                return Err(Error::http(502, "AStudio 结束事件未确认回答完成或截断"));
            }
            self.terminal = true;
        }
        let slots = Self::slots(&event);
        if matches!(kind.as_str(), "response.output_text.delta" | "response.output_text.done") {
            if kind.ends_with(".delta") {
                if event["delta"].as_str().is_some_and(|text| !text.is_empty()) {
                    self.text.extend(slots);
                }
            } else {
                if slots.iter().any(|slot| self.text.contains(slot)) {
                    return Ok(None);
                }
                let text = event["text"].as_str().unwrap_or("");
                if text.is_empty() {
                    return Ok(None);
                }
                event["delta"] = json!(text);
                kind = "response.output_text.delta".into();
                self.text.extend(slots);
            }
        }
        if self.text.len() > 4096 {
            return Err(Error::http(502, "AStudio 回答片段数量超过限制"));
        }
        event["type"] = json!(kind);
        Ok(Some(event))
    }
}

fn resolve_event_kind(event: &Value, sse_event: &str) -> String {
    for candidate in [
        event["type"].as_str(),
        event["event"].as_str(),
        Some(sse_event),
    ]
    .into_iter()
    .flatten()
    {
        let value = candidate.trim();
        if !value.is_empty() && value != "message" {
            return value.to_string();
        }
    }
    String::new()
}

/// 脱敏且截断的非识别帧字段名摘要（流异常结束时附在错误里帮助定位上游格式，不含正文）。
fn frame_summary(event: &Value) -> String {
    let mut keys: Vec<&str> = event
        .as_object()
        .map(|obj| obj.keys().map(String::as_str).collect())
        .unwrap_or_default();
    keys.sort_unstable();
    keys.truncate(12);
    magpie::mask_said(&format!("keys=[{}]", keys.join(",")), &Value::Null)
        .chars()
        .take(200)
        .collect()
}

/// 保留 SSE `event:` 名称的轻量解析器（SDK SseDecoder 只保留 data，会丢掉上游放在 event 行的类型）。
#[derive(Default)]
struct RawSse {
    line: Vec<u8>,
    event: String,
    data: Vec<u8>,
    skip_lf: bool,
}

impl RawSse {
    fn push(&mut self, bytes: &[u8]) -> Result<Vec<(String, String)>> {
        let mut out = Vec::new();
        for byte in bytes {
            if self.skip_lf {
                self.skip_lf = false;
                if *byte == b'\n' {
                    continue;
                }
            }
            if matches!(*byte, b'\r' | b'\n') {
                self.line(&mut out)?;
                self.skip_lf = *byte == b'\r';
            } else {
                if self.line.len() + self.data.len() >= 1024 * 1024 {
                    return Err(Error::http(502, "上游单个流式事件超过 1 MiB"));
                }
                self.line.push(*byte);
            }
        }
        Ok(out)
    }

    fn flush_pending(&mut self, out: &mut Vec<(String, String)>) -> Result<()> {
        if self.data.is_empty() {
            self.event.clear();
            return Ok(());
        }
        while self.data.last() == Some(&b'\n') {
            self.data.pop();
        }
        let data = String::from_utf8(std::mem::take(&mut self.data))
            .map_err(|_| Error::http(502, "上游流式事件不是有效 UTF-8"))?;
        let event_name = std::mem::take(&mut self.event);
        if !data.trim().is_empty() {
            out.push((event_name, data));
        }
        Ok(())
    }

    fn line(&mut self, out: &mut Vec<(String, String)>) -> Result<()> {
        if self.line.is_empty() {
            self.flush_pending(out)?;
        } else if let Some(value) = self.line.strip_prefix(b"data:") {
            let value = value.strip_prefix(b" ").unwrap_or(value);
            if !self.data.is_empty() {
                self.data.push(b'\n');
            }
            self.data.extend_from_slice(value);
        } else if let Some(value) = self.line.strip_prefix(b"event:") {
            let value = value.strip_prefix(b" ").unwrap_or(value);
            self.event = String::from_utf8_lossy(value).trim().to_string();
        }
        self.line.clear();
        Ok(())
    }
}

/// 与 magpie `streamVerdict` 相同的前置窥视规则：跳过 created/in_progress，
/// 在首个其它事件或 error / response.failed 上给出判定。
pub fn peek_verdict(event: &Value) -> Option<Option<magpie::NoOrder>> {
    let kind = event["type"].as_str().or_else(|| event["event"].as_str()).unwrap_or("");
    if matches!(kind, "response.created" | "response.in_progress") {
        return None;
    }
    if matches!(kind, "error" | "response.failed") {
        return Some(magpie::no_order_of(event));
    }
    Some(None)
}

fn consume(
    mut response: http::Response,
    model: &str,
    output: &mut Output,
    record: &Value,
) -> Result<()> {
    let content_type = response.headers["content-type"]
        .as_str()
        .unwrap_or("")
        .to_ascii_lowercase();
    if content_type.contains("application/json") {
        let reply = client::read(response)?;
        if let Some(found) = magpie::no_order_of(&reply.body) {
            return Err(magpie::no_order_error(&found));
        }
        if let Some(found) = magpie::no_order_of(&reply.body["data"]) {
            return Err(magpie::no_order_error(&found));
        }
        if let Some(error) = errors::event(&reply.body) {
            return Err(error);
        }
        if let Some(error) = errors::event(&reply.body["data"]) {
            return Err(error);
        }
        return Err(Error::http(502, "AStudio 返回了JSON而不是请求的Responses流"));
    }
    if content_type.contains("text/html") {
        return Err(Error::http(502, "AStudio 返回了网页而不是模型回答"));
    }
    let mut raw_sse = RawSse::default();
    let mut events = Events::new();
    let mut converter = Converter::new("responses", model)?;
    let mut peek_open = true;
    let mut peek_buffer = Vec::new();
    let mut eof = false;
    while !eof {
        let bytes = match response.read().map_err(errors::transport)? {
            Some(bytes) => bytes,
            None => {
                eof = true;
                b"\n\n".to_vec()
            }
        };
        if !output.started {
            account::ensure_current(record)?;
        }
        for (sse_event, data) in raw_sse.push(&bytes)? {
            let trimmed = data.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed == "[DONE]" {
                return Err(Error::http(502, "AStudio 在完整Responses结束事件前返回DONE"));
            }
            let mut event: Value = match serde_json::from_str(trimmed) {
                Ok(value) => value,
                Err(_) => {
                    let lower = trimmed.to_ascii_lowercase();
                    if matches!(lower.as_str(), "ping" | "pong" | "keepalive" | "heartbeat") {
                        continue;
                    }
                    return Err(Error::http(502, "AStudio 流式事件不是有效JSON"));
                }
            };
            // 若类型名在 SSE event 行或 JSON event 字段里，补进 type 供 peek 与 converter 使用。
            if event.get("type").is_none() {
                let resolved = resolve_event_kind(&event, &sse_event);
                if !resolved.is_empty() && event.is_object() {
                    event["type"] = json!(resolved);
                }
            }
            if peek_open {
                peek_buffer.extend_from_slice(format!("{data}\n\n").as_bytes());
            }
            if peek_open {
                match peek_verdict(&event) {
                    None => {}
                    Some(verdict) => {
                        peek_open = false;
                        peek_buffer.clear();
                        if let Some(found) = verdict {
                            return Err(magpie::no_order_error(&found));
                        }
                    }
                }
                if peek_open && peek_buffer.len() > 64 * 1024 {
                    peek_open = false;
                    peek_buffer.clear();
                }
            }
            if let Some(event) = events.normalize(event, &sse_event)? {
                output.push(&converter.push(format!("data: {event}\n\n").as_bytes())?)?;
            }
            if events.terminal {
                output.push(&converter.finish()?)?;
                return if output.done {
                    Ok(())
                } else {
                    Err(Error::http(502, "AStudio 转换流未完整结束"))
                };
            }
        }
    }
    let mut message = "AStudio 流在完整Responses结束事件前中断".to_string();
    if events.skipped > 0 {
        message.push_str(&format!(
            "（已跳过 {} 个无类型事件，最后一帧 {}）",
            events.skipped, events.last_skipped
        ));
    }
    Err(Error::http(502, message))
}

const LEGACY_KEY_CACHE: &str = "model-bearer-v1";

/// 新模型网关使用 `auth/bearer-token` 签发的模型 JWT；老账号若仍存 `bot/models/configs` 的非 JWT api_key，
/// 有网页会话时用会话换发 JWT 并缓存到账号 state.v1（避免每次对话都多一次往返），换发失败再退回原 key。
fn chat_model_key(secret: &Value) -> Result<String> {
    let key = super::account::model_key(secret)?;
    if client::is_model_bearer_jwt(&key) {
        return Ok(key);
    }
    if account::cookie(secret).map(|c| !c.is_empty()).unwrap_or(false) {
        let fingerprint = format!("{:x}", Sha256::digest(key.as_bytes()));
        if let Ok(snap) = sdk::state::get(Scope::Account, LEGACY_KEY_CACHE, 1) {
            if snap.compatible
                && snap.value["for"] == fingerprint
                && snap.value["token"].as_str().is_some_and(client::is_model_bearer_jwt)
            {
                return Ok(snap.value["token"].as_str().unwrap_or(&key).to_string());
            }
        }
        if let Ok(jwt) = client::bearer_token(secret) {
            if let Ok(snap) = sdk::state::get(Scope::Account, LEGACY_KEY_CACHE, 1) {
                let _ = sdk::state::compare_exchange(
                    Scope::Account,
                    LEGACY_KEY_CACHE,
                    1,
                    snap.revision,
                    json!({ "for": fingerprint, "token": jwt }),
                    0,
                );
            }
            return Ok(jwt);
        }
    }
    Ok(key)
}

pub fn forward(params: &Value) -> Result<()> {
    let record = account::current()?;
    let secret = &record["secret"];
    let model = payload::model(params)?;
    let mut body = payload::build(&params["body"], &model)?;
    let key = chat_model_key(secret)?;
    let jwt_uid = magpie::uid_from_model_token(&key);
    let uid = if jwt_uid.is_empty() {
        account::scalar(&secret["uid"])
    } else {
        jwt_uid
    };
    if !uid.is_empty() {
        body["user"] = json!(uid);
    }
    account::ensure_current(&record)?;
    migration::migrate_once(secret, &key);
    account::ensure_current(&record)?;
    let response = client::responses(&key, &body)?;
    if !(200..300).contains(&response.status) {
        let reply = client::read(response)?;
        if let Some(found) = magpie::no_order_of(&reply.body)
            .or_else(|| magpie::no_order_of(&reply.body["data"]))
        {
            return Err(magpie::no_order_error(&found));
        }
        return Err(errors::upstream(reply.status, &reply.body, "model"));
    }
    let mut output = Output::default();
    match consume(response, &model, &mut output, &record) {
        Ok(()) => Ok(()),
        Err(error) if output.started => {
            sdk::stream_event(&errors::stream(&error))?;
            Err(error)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peek_skips_created_then_decides() {
        assert!(peek_verdict(&json!({"type":"response.created"})).is_none());
        assert!(peek_verdict(&json!({"type":"response.in_progress"})).is_none());
        let verdict = peek_verdict(&json!({
            "type":"response.failed",
            "response":{"error":{"message":"no valid authorization: the account lacks an active order","code":"quota"}}
        }))
        .flatten();
        assert!(verdict.is_some());
        let pass = peek_verdict(&json!({"type":"response.output_text.delta","delta":"hello"})).unwrap();
        assert!(pass.is_none());
    }

    #[test]
    fn raw_sse_keeps_event_name_and_skips_comments() {
        let mut sse = RawSse::default();
        let frames = sse
            .push(b": keepalive\r\nevent: response.output_text.delta\ndata: {\"delta\":\"hi\"}\r\n\r\n")
            .unwrap();
        assert_eq!(
            frames,
            vec![("response.output_text.delta".to_string(), "{\"delta\":\"hi\"}".to_string())]
        );
    }

    #[test]
    fn normalize_tolerates_untyped_control_frames_and_uses_event_alias() {
        let mut events = Events::new();
        assert!(events.normalize(json!({}), "").unwrap().is_none());
        assert!(events.normalize(json!({"ping": 1}), "message").unwrap().is_none());
        let ev = events
            .normalize(json!({"delta": "hi"}), "response.output_text.delta")
            .unwrap()
            .unwrap();
        assert_eq!(ev["type"], "response.output_text.delta");
        let wrapped = events
            .normalize(json!({"data": {"type": "response.output_text.delta", "delta": "x", "item_id": "i1"}}), "")
            .unwrap()
            .unwrap();
        assert_eq!(wrapped["delta"], "x");
    }
}
