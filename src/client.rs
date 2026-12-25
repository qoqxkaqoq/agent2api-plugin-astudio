//! 出网全部经宿主白名单。
//! 登录沿用官方 client 函数与 code:0 信封；用量/签到走 magpie 的 studioJson 信封与错误分类。

use super::{account, endpoints, errors, magpie};
use agent2api_wasm_sdk::{self as sdk, http, json, Error, Result, Value};
use base64::{engine::general_purpose, Engine};

const MAX_RESPONSE: usize = 4 * 1024 * 1024;
const REQUEST_TIMEOUT_MS: u64 = 15_000;

pub struct Reply {
    pub status: u16,
    pub body: Value,
}

pub fn read(response: http::Response) -> Result<Reply> {
    let status = response.status;
    let bytes = response.bytes(MAX_RESPONSE).map_err(errors::transport)?;
    let body = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(_) if !(200..300).contains(&status) => {
            json!({ "message": String::from_utf8_lossy(&bytes) })
        }
        Err(_) => return Err(Error::http(502, "AStudio 响应不是有效 JSON")),
    };
    Ok(Reply { status, body })
}

pub fn desktop_headers() -> Result<Value> {
    let mut headers = json!({
        "studioVersion": endpoints::VERSION,
        "clientVersion": endpoints::VERSION,
        "user-agent": format!("AStudio/{}", endpoints::VERSION),
    });
    let platform = sdk::host("runtime.platform", json!({}))?;
    match platform.as_str() {
        Some("win") => headers["clientType"] = json!("21"),
        Some("mac" | "linux") => headers["clientType"] = json!("22"),
        Some("other") => {
            return Err(Error::http(400, "AStudio 账号服务没有该平台的客户端类型")
                .with_code("local_precondition"))
        }
        _ => return Err(Error::http(502, "主程序未提供有效的平台类型")),
    }
    Ok(headers)
}

pub fn studio_headers(secret: Option<&Value>, json_body: bool) -> Result<Value> {
    let mut headers = desktop_headers()?;
    headers["accept"] = json!("application/json");
    if json_body {
        headers["content-type"] = json!("application/json");
    }
    if let Some(secret) = secret {
        headers["cookie"] = json!(account::cookie(secret)?);
    }
    Ok(headers)
}

pub fn studio(method: &str, path: &str, secret: Option<&Value>) -> Result<Reply> {
    read(
        http::open(
            method,
            &format!("{}{path}", endpoints::STUDIO),
            studio_headers(secret, false)?,
            None,
        )
        .map_err(errors::transport)?,
    )
}

pub fn form(path: &str, fields: Value) -> Result<Reply> {
    read(
        http::multipart(
            "POST",
            &format!("{}{path}", endpoints::STUDIO),
            studio_headers(None, false)?,
            fields,
            Vec::new(),
        )
        .map_err(errors::transport)?,
    )
}

pub fn catalog(key: &str) -> Result<Reply> {
    let headers = json!({
        "authorization": format!("Bearer {key}"),
        "accept": "application/json",
        "clientType": client_type(),
        "studioVersion": endpoints::VERSION,
        "clientVersion": endpoints::VERSION,
    });
    read(
        http::open_timeout(
            "GET",
            &format!("{}{}", endpoints::MODEL_ORIGIN, endpoints::MODELS),
            headers,
            None,
            REQUEST_TIMEOUT_MS,
        )
        .map_err(errors::transport)?,
    )
}

/// 模型请求头：对齐官方 3.8.6 model-gateway openUpstream（connection.headers + withClientVersionHeaders）。
pub fn responses(key: &str, body: &Value) -> Result<http::Response> {
    http::open(
        "POST",
        &format!("{}{}", endpoints::MODEL_ORIGIN, endpoints::RESPONSES),
        json!({
            "authorization": format!("Bearer {key}"),
            "accept": "text/event-stream, application/json",
            "content-type": "application/json",
            "clientType": client_type(),
            "studioVersion": endpoints::VERSION,
            "clientVersion": endpoints::VERSION,
        }),
        Some(body),
    )
    .map_err(errors::transport)
}

pub(crate) fn client_type() -> &'static str {
    match sdk::host("runtime.platform", json!({})).ok().as_ref().and_then(Value::as_str) {
        Some("mac" | "linux") => "22",
        _ => "21",
    }
}

fn magpie_headers(secret: Option<&Value>, json_body: bool) -> Result<Value> {
    let mut headers = json!({
        "accept": "application/json",
        "clientType": client_type(),
        "studioVersion": endpoints::VERSION,
        "clientVersion": endpoints::VERSION,
    });
    if json_body {
        headers["content-type"] = json!("application/json");
    }
    if let Some(secret) = secret {
        headers["cookie"] = json!(account::cookie(secret)?);
    }
    Ok(headers)
}

fn session_expired(message: impl Into<String>) -> Error {
    let mut error = Error::http(401, message)
        .with_code("astudio_session_expired");
    error.credential_scope = Some("session".into());
    error
}

fn field_said(value: &Value, secret: Option<&Value>) -> String {
    let Some(text) = value.as_str() else { return String::new() };
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let masked = magpie::mask_said(&collapsed, &secret.cloned().unwrap_or(Value::Null));
    if masked.chars().count() > 200 {
        format!("{}…", masked.chars().take(200).collect::<String>().trim_end())
    } else {
        masked
    }
}

fn text_said(raw: &[u8], secret: Option<&Value>) -> String {
    let head = String::from_utf8_lossy(&raw[..raw.len().min(16384)]);
    let trimmed = head.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let stripped = if trimmed.starts_with('<') {
        let mut out = String::with_capacity(trimmed.len());
        let mut inside = false;
        for ch in trimmed.chars() {
            match ch {
                '<' => inside = true,
                '>' => {
                    inside = false;
                    out.push(' ');
                }
                _ if !inside => out.push(ch),
                _ => {}
            }
        }
        out
    } else {
        trimmed.to_string()
    };
    let collapsed = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
    let masked = magpie::mask_said(&collapsed, &secret.cloned().unwrap_or(Value::Null));
    if masked.chars().count() > 200 {
        format!("{}…", masked.chars().take(200).collect::<String>().trim_end())
    } else {
        masked
    }
}

fn envelope_code_zero(body: &Value) -> bool {
    match body.get("code") {
        None | Some(Value::Null) => true,
        Some(value) => value.as_i64() == Some(0) || value.as_str() == Some("0"),
    }
}

/// magpie `studioJson`：成功只认 HTTP 2xx 且 flag!=false、code==0，返回 envelope.data。
/// 401/403、code 80000 或 desc 含「重新登录」均返回带 session scope 的失效错误。
pub fn magpie_studio(
    method: &str,
    path: &str,
    secret: Option<&Value>,
    body: Option<&Value>,
    operation: &str,
) -> Result<Value> {
    let response = http::open_timeout(
        method,
        &format!("{}{path}", endpoints::STUDIO),
        magpie_headers(secret, body.is_some())?,
        body,
        REQUEST_TIMEOUT_MS,
    )
    .map_err(|error| {
        let mut mapped = errors::transport(error);
        mapped.message = format!("{operation} 网络失败：{}", mapped.message);
        mapped
    })?;
    let status = response.status;
    if status == 401 || status == 403 {
        return Err(session_expired(format!(
            "AStudio 会话已失效（HTTP {status}），请重新登录 AStudio"
        )));
    }
    let bytes = response.bytes(MAX_RESPONSE).map_err(errors::transport)?;
    let parsed: Value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(_) => {
            let said = text_said(&bytes, secret);
            let suffix = if said.is_empty() { String::new() } else { format!("：{said}") };
            return Err(Error::http(
                if status >= 400 { status } else { 502 },
                format!("{operation} 返回的不是 JSON（HTTP {status}{suffix}）"),
            )
            .with_code("astudio_upstream"));
        }
    };
    let failed = !(200..300).contains(&status) || parsed["flag"] == false || !envelope_code_zero(&parsed);
    if failed {
        let biz_code = parsed["code"]
            .as_i64()
            .or_else(|| parsed["code"].as_str().and_then(|s| s.trim().parse().ok()));
        let desc = parsed["desc"].as_str().unwrap_or("");
        if biz_code == Some(80000) || desc.contains("重新登录") {
            return Err(session_expired("AStudio 会话已失效，请重新登录 AStudio"));
        }
        let said = if !desc.is_empty() {
            desc.chars().take(200).collect::<String>()
        } else {
            let msg = if parsed.get("message").is_some_and(|v| !v.is_null()) {
                &parsed["message"]
            } else {
                &parsed["msg"]
            };
            field_said(msg, secret)
        };
        let suffix = if said.is_empty() { String::new() } else { format!("：{said}") };
        let http_status = if status >= 500 || (200..300).contains(&status) {
            if status >= 500 { status } else { 502 }
        } else {
            status
        };
        return Err(Error::http(http_status, format!("{operation} 失败（HTTP {status}{suffix}）"))
            .with_code("astudio_upstream"));
    }
    Ok(parsed.get("data").cloned().unwrap_or(Value::Null))
}

pub fn is_session_expired(error: &Error) -> bool {
    error.code.as_deref() == Some("astudio_session_expired")
}

impl Reply {
    pub fn data(&self, strict: bool, scope: &str) -> Result<Value> {
        if !(200..300).contains(&self.status) || errors::failed(&self.body) {
            return Err(errors::upstream(
                if self.status >= 400 { self.status } else { 502 },
                &self.body,
                scope,
            ));
        }
        if strict {
            if self.body["flag"] != true || errors::code(&self.body) != Some(0) {
                return Err(Error::http(502, "AStudio 接口未明确确认操作成功"));
            }
            return self
                .body
                .get("data")
                .filter(|value| !value.is_null())
                .cloned()
                .ok_or_else(|| Error::http(502, "AStudio 接口返回的数据不完整"));
        }
        Ok(self.body.get("data").unwrap_or(&self.body).clone())
    }

    pub fn form_ok(&self) -> Result<()> {
        if !(200..300).contains(&self.status) || errors::failed(&self.body) {
            return Err(errors::upstream(
                if self.status >= 400 { self.status } else { 502 },
                &self.body,
                "session",
            ));
        }
        if errors::code(&self.body) != Some(0) {
            return Err(Error::http(502, "AStudio 未明确确认短信已发送，请稍后再试"));
        }
        Ok(())
    }
}

/// 官方 3.8.6 `isAstronModelBearerJwt`：HS256 三段 JWT，payload 含非空 uid 与合法 iat/exp。
pub fn is_model_bearer_jwt(value: &str) -> bool {
    let token = value.trim();
    if token.is_empty() || token.len() > 4096 || token != value {
        return false;
    }
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3
        || parts.iter().any(|part| {
            part.is_empty()
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        })
    {
        return false;
    }
    let decode = |part: &str| -> Option<Value> {
        let bytes = general_purpose::URL_SAFE_NO_PAD.decode(part).ok()?;
        serde_json::from_slice(&bytes).ok()
    };
    let (Some(header), Some(payload)) = (decode(parts[0]), decode(parts[1])) else {
        return false;
    };
    let iat = payload["iat"].as_i64();
    header["alg"] == "HS256"
        && payload["uid"].as_str().is_some_and(|uid| !uid.trim().is_empty())
        && iat.is_some()
        && payload["exp"].as_i64().is_some_and(|exp| Some(exp) > iat)
}

/// 官方 3.8.6 模型凭据签发：`POST xingchen-studio/auth/bearer-token`（Cookie + clientType/studioVersion/clientVersion）。
pub fn bearer_token(secret: &Value) -> Result<String> {
    let reply = read(
        http::open_timeout(
            "POST",
            &format!("{}{}", endpoints::STUDIO, endpoints::BEARER_TOKEN),
            studio_headers(Some(secret), false)?,
            None,
            REQUEST_TIMEOUT_MS,
        )
        .map_err(errors::transport)?,
    )?;
    let data = reply.data(true, "session")?;
    let token = account::text(&data, &[concat!("model", "BearerToken")]);
    if !is_model_bearer_jwt(&token) {
        return Err(
            Error::http(502, "AStudio auth/bearer-token 未返回有效的模型 JWT")
                .with_code("astudio_bearer_shape"),
        );
    }
    Ok(token)
}

#[cfg(test)]
mod bearer_jwt_tests {
    use super::*;

    fn b64(value: &Value) -> String {
        general_purpose::URL_SAFE_NO_PAD.encode(value.to_string())
    }

    #[test]
    fn model_bearer_jwt_validation() {
        let good = format!(
            "{}.{}.sig",
            b64(&json!({"alg":"HS256"})),
            b64(&json!({"uid":"u1","iat":100,"exp":200}))
        );
        assert!(is_model_bearer_jwt(&good));
        assert!(!is_model_bearer_jwt("sk-not-a-jwt"));
        assert!(!is_model_bearer_jwt(&format!(
            "{}.{}.sig",
            b64(&json!({"alg":"none"})),
            b64(&json!({"uid":"u1","iat":100,"exp":200}))
        )));
        assert!(!is_model_bearer_jwt(&format!(
            "{}.{}.sig",
            b64(&json!({"alg":"HS256"})),
            b64(&json!({"uid":"u1","iat":300,"exp":200}))
        )));
    }
}
