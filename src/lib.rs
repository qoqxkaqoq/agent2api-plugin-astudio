//! AStudio（科大讯飞 Astron Studio）Agent2API 独立 WASM 提供商。
//! - 登录与账号归一：沿用官方 `agent2api-wasm-astudio` 的密码+极验、短信、凭据粘贴/JSON、本机凭据导入；
//! - 业务逻辑：按 magpie-community `packages/astudio` 移植模型目录补位、Responses 请求头/uid、
//!   新计费迁移、NO_ORDER 配额错误识别、双积分池用量与按 GRANT 流水实证的每日签到。

mod account;
mod auth;
mod captcha;
mod chat;
mod checkin;
mod client;
mod desktop;
mod endpoints;
mod errors;
mod i18n;
mod login;
mod login_state;
mod magpie;
mod migration;
mod models;
mod payload;
mod sms;
mod usage;

use agent2api_wasm_sdk::{self as sdk, json, Error, Result, Value};
pub const PROVIDER_ID: &str = "astudio";
sdk::export_provider!(handle);

fn metadata() -> Value {
    use sdk::error_rules::{attach, class, rule};
    let meta = json!({
        "id": PROVIDER_ID,
        "label": "AStudio",
        "order": 32,
        "capabilities": {
            "chat": true, "stateful": true, "refresh": false, "model_refresh": true,
            "usage": true, "checkin": true, "claims": false, "web_login": true,
            "sse_model_rewrite": false, "refresh_uses_account": true, "supports_default_model": true,
            "anonymous_default_session": false, "env_credentials": false
        },
        "login_methods": [
            { "kind": "browser", "button": "账号密码登录" },
            { "kind": "sms", "hint": "手机号验证码登录" }
        ],
        "account_features": {
            "usage": true, "identifier": ["uid", "accountId"], "expiry": [], "long_lived": false
        },
        "refusal_finishes": ["content_filter", "safety"],
        "refusal_markers": [],
        "checkin": {
            "daily": true,
            "description": "每日登录积分：先读当日获得流水，已有 GRANT 零写判已发放；否则仅完成 DAILY_REWARD_DIALOG 弹窗并以流水实证",
            "modes": ["checkin"]
        },
        "default_models": models::defaults()
    });
    attach(
        meta,
        vec![
            class("quota", &[429], &["astudio_quota", "insufficient_quota"]),
            class(
                "auth",
                &[401],
                &[
                    "astudio_model_expired",
                    "astudio_session_expired",
                    "astudio_banned",
                    "80000",
                    "1002",
                    "1005",
                ],
            ),
            class("content", &[], &["astudio_content"]),
        ],
        vec![
            rule(
                "astudio_banned",
                "账号受限（403）",
                "账号被封禁时长期冷却该账号并切换其他可用账号。",
                "auth",
                &[403],
                "astudio_banned",
                "switch_account",
                "fixed",
                3600,
                true,
                86400,
                "account",
            ),
        ],
    )
}

fn handle(method: &str, params: Value) -> Result<Value> {
    match method {
        "init" => Ok(json!([metadata()])),
        "provider.info" => Ok(metadata()),
        "ping" => Ok(json!(true)),
        "admin.action" if params["action"] == "auth.methods" => Ok(i18n::methods(
            params["payload"]["locale"].as_str().unwrap_or("zh-CN"),
        )),
        "admin.action" if params["action"] == "login.sms.send" => sms::send(&params),
        "admin.action" if params["action"] == "login.sms.verify" => sms::verify(&params),
        "admin.action" if params["action"] == "quota.sources" => Ok(usage::sources(
            params["payload"].get("report").unwrap_or(&params["payload"]),
        )),
        "account.normalize" => account::normalize(&params),
        "account.view" => Ok(account::view(&params["secret"])),
        "account.identity" => Ok(json!(account::identity(&params["secret"]))),
        "token.ensure" => Ok(json!(account::model_key(&account::current()?["secret"])?)),
        "token.refresh" => Err(Error::http(
            400,
            "AStudio 模型凭据有效期长且无自动续期接口，请重新登录或导入",
        )
        .with_code("refresh_unsupported")),
        "token.expiring" => Ok(json!(false)),
        "login.start" => login::start(&params),
        "login.submit" => login::submit(&params),
        "login.poll" => login::poll(&params),
        "login.cancel" => login_state::cancel(),
        "models.list" => models::list(&params),
        "models.refresh" => models::refresh(&params),
        "usage.query" => usage::query(),
        "checkin.claim" => checkin::claim(),
        "conversation" => {
            chat::forward(&params)?;
            Ok(Value::Null)
        }
        "classify" => Ok(errors::classify(
            params["status"].as_u64().unwrap_or(502) as u16,
            &params["body"],
        )),
        "is_error_response" => Ok(json!(params["status"].as_u64().unwrap_or(502) >= 400)),
        "error.policy" => {
            let marker = params["body"]["code"]
                .as_str()
                .or_else(|| params["body"]["error"]["code"].as_str())
                .unwrap_or("");
            Ok(json!({ "stop": matches!(
                marker,
                "local_precondition" | "native_helper_unavailable" | "plugin_resource_limit" | "aborted" | "timeout"
            ) }))
        }
        "retry.decision" => Ok(json!({ "action": "default" })),
        "retry_advice" => Ok(Value::Null),
        "cooldown_models" => Ok(json!({ "models": [] })),
        "refusal_markers" => Ok(json!({ "finishes": ["content_filter"], "markers": [] })),
        "reasoning_patch" => Ok(payload::reasoning(&params)),
        "images.capabilities" => Ok(json!({ "generation": false, "editing": false })),
        _ => Err(Error::unsupported()),
    }
}

#[cfg(test)]
mod manifest_tests {
    use super::*;

    const HOST_CAPABILITIES: &[&str] = &[
        "http.v1", "http.timeout.v1", "websocket.v1", "accounts.cas.v1", "settings.v1", "sessions.v1",
        "clock.v1", "random.v1", "locks.v1", "catalog.v1", "chat.stream.v1", "login.forms.v1",
        "checkin.rolling.v1", "errors.v1", "accounts.identity.v1", "catalog.accounts.v1", "state.v1",
        "resources.v1", "images.v1", "tasks.v1", "login.interaction.v1", "login.callback.v1",
        "login.captcha.geetest.v1", "login.captcha.alicom4.v1", "native.helpers.v1", "settings.schema.v1",
        "login.sms.v1", "login.sms.alicom4.v1", "login.device.v1", "resources.fetch-public.v1",
        "protocol.convert.v1", "http.account-origin.v1", "runtime.platform.v1", "verification.account.v1",
        "verification.claim.v1", "runtime.architecture.v1", "runtime.client-fingerprint.v1",
        "request.context.v1", "login.managed.v1", "login.loopback.v1", "login.captcha.aliyun.v1",
        "resources.inbound-images.v1", "login.desktop.chatglm.v1", "http.catpaw-turn.v1",
        "claim.doubao-tasks.v1", "http.managed-task.v1", "http.codearts-session.v1", "login.codearts.v1",
        "desktop.credentials.v1", "http.doubao-turn.v1", "crypto.deepseek-pow.v1",
        "crypto.monkeycode-cap.v1", "desktop.launch.v1", "resources.cookie-file.v1",
        "credential.kiro-external-refresh.v1", "antigravity.acp.v1",
    ];

    #[test]
    fn pack_and_wasm_manifests_satisfy_host_rules() {
        let pack: Value = serde_json::from_str(include_str!("../pack.json")).unwrap();
        let wasm: Value = serde_json::from_str(include_str!("../wasm.json")).unwrap();
        assert_eq!(pack["protocol"], 1);
        assert_eq!(pack["id"], "astudio");
        assert_eq!(pack["providers"].as_array().unwrap().len(), 1);
        assert_eq!(pack["providers"][0]["id"], metadata()["id"]);
        assert_eq!(pack["entry"]["wasm32-unknown-unknown"], "astudio.wasm");
        assert!(pack.get("ui").is_none());
        assert_eq!(wasm["abi"], 1);
        assert_eq!(wasm["verified"], false);
        assert!(!wasm["origins"].as_array().unwrap().is_empty());
        for origin in wasm["origins"].as_array().unwrap() {
            let s = origin.as_str().unwrap();
            assert!(s.starts_with("https://"));
            assert!(!s[8..].contains('/') && !s.contains('*'));
        }

        let requires: Vec<&str> = wasm["requires"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        for capability in &requires {
            assert!(HOST_CAPABILITIES.contains(capability), "unknown capability {capability}");
        }
        let has = |name: &str| requires.contains(&name);
        let deps: &[(&str, &[&str])] = &[
            ("http.timeout.v1", &["http.v1"]),
            ("desktop.credentials.v1", &["accounts.cas.v1", "login.forms.v1", "native.helpers.v1"]),
            ("catalog.accounts.v1", &["catalog.v1", "accounts.cas.v1"]),
            ("accounts.identity.v1", &["accounts.cas.v1"]),
            ("login.interaction.v1", &["login.forms.v1", "state.v1"]),
            ("login.sms.v1", &["login.forms.v1", "http.v1"]),
            ("login.captcha.geetest.v1", &["login.interaction.v1"]),
            ("resources.inbound-images.v1", &["resources.v1", "chat.stream.v1"]),
        ];
        for (cap, need) in deps {
            if has(cap) {
                for dep in *need {
                    assert!(has(dep), "{cap} missing dependency {dep}");
                }
            }
        }
        // 固定桌面读取 helper 必须挂在本包 provider id=astudio 下。
        assert_eq!(wasm["helpers"], json!(["desktop.credentials.astudio.v1"]));
        assert!(requires.contains(&"native.helpers.v1"));
    }

    #[test]
    fn metadata_declares_expected_methods_and_flags() {
        let meta = metadata();
        assert_eq!(meta["capabilities"]["checkin"], true);
        assert_eq!(meta["capabilities"]["usage"], true);
        assert_eq!(meta["capabilities"]["refresh"], false);
        assert_eq!(meta["default_models"].as_array().unwrap().len(), 12);
        assert!(handle("ping", json!({})).unwrap() == json!(true));
    }
}
