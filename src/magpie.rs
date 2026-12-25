//! 从 magpie `packages/astudio/index.mjs` 逐语义移植的纯函数工具。
//! 时间窗口统一按北京时间（+08:00）墙上时间计算，避免宿主时区导致签到误判。

use agent2api_wasm_sdk::{Error, Value};
use base64::{engine::general_purpose, Engine};
use chrono::{FixedOffset, NaiveDate, NaiveDateTime, TimeZone};

pub const CST_OFFSET_MS: i64 = 8 * 3600 * 1000;
pub const DAY_MS: i64 = 86_400_000;

pub const NO_ORDER_HINT: &str =
    "AStudio：这个账号没有该模型的有效订单或额度（桌面端同样报「当前模型配额已用尽，请切换其他模型继续使用」），可在 AStudio 积分页查看订单与积分。如果限免的 Spark-X2.6-Lite 也这样报，多半是这份凭据的问题：用「读取 AStudio 桌面端登录态」重新添加这个账号";

pub fn cst_day_start(ms: i64) -> i64 {
    (ms + CST_OFFSET_MS).div_euclid(DAY_MS) * DAY_MS - CST_OFFSET_MS
}

pub fn cst_day_of(ms: i64) -> i64 {
    (ms + CST_OFFSET_MS).div_euclid(DAY_MS)
}

/// 北京时间 `YYYY-MM-DD HH:mm:ss`（与网页端 points/details 参数一致）。
pub fn cst_stamp(ms: i64) -> String {
    let secs = (ms + CST_OFFSET_MS).div_euclid(1000);
    chrono::DateTime::from_timestamp(secs, 0)
        .map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_default()
}

/// 与 JavaScript `encodeURIComponent` 相同的保留字符集。
pub fn url_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        let ok = byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')');
        if ok {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub fn fmt_points(value: f64) -> String {
    if value.fract().abs() < 0.005 {
        format!("{}", value.round() as i64)
    } else {
        format!("{value:.2}")
    }
}

/// modelBearerToken 是签名 JWT，uid / user_id / sub 取载荷中的账号 uid。
pub fn uid_from_model_token(key: &str) -> String {
    let Some(part) = key.split('.').nth(1) else {
        return String::new();
    };
    let bytes = general_purpose::URL_SAFE_NO_PAD
        .decode(part)
        .or_else(|_| general_purpose::URL_SAFE.decode(part));
    let Ok(bytes) = bytes else { return String::new() };
    let Ok(claims) = serde_json::from_slice::<Value>(&bytes) else {
        return String::new();
    };
    for field in ["uid", "user_id", "sub"] {
        let value = &claims[field];
        let text = value
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| value.as_i64().map(|n| n.to_string()))
            .or_else(|| value.as_u64().map(|n| n.to_string()));
        if let Some(text) = text {
            return text;
        }
    }
    String::new()
}

pub fn parse_cst_ms(input: &str) -> Option<i64> {
    let text = input.trim();
    if text.is_empty() || text.len() > 80 || text.chars().any(char::is_control) {
        return None;
    }
    let tail = &text[text.len().min(10)..];
    let has_zone = text.ends_with('Z')
        || text.ends_with('z')
        || tail.contains('+')
        || tail.contains('-');
    if has_zone {
        let normalized = if text.len() > 10 && text.as_bytes().get(10) == Some(&b' ') {
            format!("{}T{}", &text[..10], &text[11..])
        } else {
            text.to_string()
        };
        if let Ok(date) = chrono::DateTime::parse_from_rfc3339(&normalized) {
            return Some(date.timestamp_millis());
        }
    }
    let zone = FixedOffset::east_opt(8 * 3600)?;
    for format in ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S%.f"] {
        if let Ok(date) = NaiveDateTime::parse_from_str(text, format) {
            return zone.from_local_datetime(&date).single().map(|d| d.timestamp_millis());
        }
    }
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()?
        .and_hms_opt(0, 0, 0)
        .and_then(|date| zone.from_local_datetime(&date).single())
        .map(|d| d.timestamp_millis())
}

pub fn timestamp_ms(value: &Value) -> Option<i64> {
    if let Some(number) = value.as_f64().filter(|n| n.is_finite() && *n > 0.0) {
        let millis = if number < 100_000_000_000.0 { number * 1000.0 } else { number };
        return (millis < i64::MAX as f64).then(|| millis as i64);
    }
    parse_cst_ms(value.as_str()?)
}

fn contains_no_order(text: &str) -> bool {
    text.to_lowercase().contains("no valid authorization")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoOrder {
    pub message: String,
    pub code: String,
}

/// 与 magpie `noOrderOf` 一致：兼容 `{error: "..."}`、`{error:{message,code}}`、
/// `{response:{error:{...}}}` 与顶层 `{message,code}`。
pub fn no_order_of(value: &Value) -> Option<NoOrder> {
    if !value.is_object() {
        return None;
    }
    let object;
    if value["error"].is_string() {
        object = serde_json::json!({ "message": value["error"] });
    } else if value["error"].is_object() {
        object = value["error"].clone();
    } else if value["response"]["error"].is_object() {
        object = value["response"]["error"].clone();
    } else {
        object = value.clone();
    }
    let message = object["message"].as_str().unwrap_or("").to_string();
    let code = object["code"]
        .as_str()
        .map(str::to_string)
        .or_else(|| object["code"].as_i64().map(|n| n.to_string()))
        .or_else(|| object["code"].as_u64().map(|n| n.to_string()))
        .unwrap_or_default();
    if contains_no_order(&message) || contains_no_order(&code) {
        Some(NoOrder {
            message: if message.is_empty() { code.clone() } else { message },
            code,
        })
    } else {
        None
    }
}

pub fn no_order_error(found: &NoOrder) -> Error {
    let said = found.message.trim();
    let message = if said.is_empty() {
        NO_ORDER_HINT.to_string()
    } else {
        format!("{said} — {NO_ORDER_HINT}")
    };
    let mut error = Error::http(429, message).with_code("insufficient_quota");
    error.upstream_code = found.code.trim().parse::<i64>().ok();
    error
}

/// 对应 magpie `maskSaid`：会话值、JWT、Bearer 凭据一律打码，不外泄到错误文案。
pub fn mask_said(said: &str, secret: &Value) -> String {
    let mut out = said.to_string();
    let session = &secret["session"];
    for value in [
        session["token"].as_str(),
        secret["token"].as_str(),
        session["ssoSessionId"].as_str(),
        secret["ssoSessionId"].as_str(),
        session["accountId"].as_str(),
        secret["accountId"].as_str(),
    ]
    .into_iter()
    .flatten()
    {
        let value = value.trim();
        if value.len() >= 8 {
            out = out.replace(value, "…");
        }
    }
    // JWT：eyJ 开头并含两个 '.' 的连续片段。
    let mut masked = String::with_capacity(out.len());
    let mut rest = out.as_str();
    while let Some(pos) = rest.find("eyJ") {
        masked.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        let end = tail
            .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.'))
            .unwrap_or(tail.len());
        let candidate = &tail[..end];
        if candidate.matches('.').count() >= 2 {
            masked.push('…');
        } else {
            masked.push_str(candidate);
        }
        rest = &tail[end..];
    }
    masked.push_str(rest);
    let out = masked;
    // 大小写不敏感替换 "bearer <token>" 的 token 部分。
    let mut result = String::with_capacity(out.len());
    let mut lower_cursor = out.to_lowercase();
    let mut offset = 0usize;
    while let Some(found) = lower_cursor[offset..].find("bearer ") {
        let start = offset + found + 7;
        let raw_start = start;
        let raw_end = out[raw_start..]
            .find(|ch: char| ch.is_whitespace() || matches!(ch, '"' | '\'' | ',' | ';'))
            .map(|len| raw_start + len)
            .unwrap_or(out.len());
        result.push_str(&out[offset..raw_start]);
        if raw_end > raw_start {
            result.push('…');
        }
        offset = raw_end;
        lower_cursor = out.to_lowercase();
    }
    result.push_str(&out[offset..]);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn beijing_day_window_ignores_utc_day() {
        // 2026-12-24 16:30:00 UTC = 北京时间 2026-12-25 00:30:00。
        let utc_ms = chrono::DateTime::parse_from_rfc3339("2026-12-24T16:30:00Z")
            .unwrap()
            .timestamp_millis();
        assert_eq!(cst_stamp(cst_day_start(utc_ms)), "2026-12-25 00:00:00");
        assert_eq!(cst_stamp(utc_ms), "2026-12-25 00:30:00");
        assert_eq!(cst_day_of(utc_ms), cst_day_of(cst_day_start(utc_ms)));
        assert_ne!(cst_day_of(utc_ms - 31 * 60_000), cst_day_of(utc_ms));
    }

    #[test]
    fn url_encoding_matches_encode_uri_component() {
        assert_eq!(url_encode("2026-12-25 00:00:00"), "2026-12-25%2000%3A00%3A00");
        assert_eq!(url_encode("a/b+c"), "a%2Fb%2Bc");
    }

    #[test]
    fn jwt_uid_prefers_claims() {
        let payload = general_purpose::URL_SAFE_NO_PAD.encode(json!({"uid": "u-123"}).to_string());
        assert_eq!(uid_from_model_token(&format!("h.{payload}.s")), "u-123");
        let payload2 = general_purpose::URL_SAFE_NO_PAD.encode(json!({"sub": 998}).to_string());
        assert_eq!(uid_from_model_token(&format!("h.{payload2}.s")), "998");
        assert_eq!(uid_from_model_token("not-a-jwt"), "");
    }

    #[test]
    fn no_order_variants_detected() {
        for value in [
            json!({"type":"response.failed","response":{"error":{"message":"no valid authorization: lacks an active order","code":"quota"}}}),
            json!({"error":"no valid authorization"}),
            json!({"type":"error","code":"NO VALID AUTHORIZATION","message":"x"}),
        ] {
            assert!(no_order_of(&value).is_some(), "{value}");
        }
        assert!(no_order_of(&json!({"type":"response.output_text.delta","delta":"hi"})).is_none());
    }

    #[test]
    fn mask_hides_session_and_jwt() {
        let web_val = "zzqmvk123456";
        let secret = json!({"session":{"token": web_val, "ssoSessionId":"sso-value-999", "accountId":"12345"}});
        let masked = mask_said("bad zzqmvk123456 sso-value-999 bearer abc.def.ghi", &secret);
        assert!(!masked.contains("zzqmvk123456"));
        assert!(!masked.contains("sso-value-999"));
        assert!(!masked.contains("abc.def.ghi"));
        assert!(masked.contains("bearer …"));
    }
}
