//! 用量逻辑按 magpie `auth.usage`（通用/星火分池、到期剩余量、限免圈模型），
//! 外层 JSON 形状严格对齐 Agent2API 宿主 `extract_remaining` 与前端 `accounts-panels` / `usageWindows`：
//! - 同时提供顶层 `available` / `wallets` 与非空 `windows[]`，主余额数字与分池明细都能被识别；
//! - 窗口同时写 `expiresAt`/`expiresAmount`（前端 WASM 窗口单元格读取）与 `runsOut`/`runsOutAt`（兼容字段）；
//! - 非致命的部分读取失败写入 `warnings[]`，绝不写顶层 `error`（顶层 error 会被前端当成整次查询失败）；
//! - 无网页会话或 `points/balance` 读取失败时返回明确 `Err`（带状态码/原因），不再返回空 `windows` 让界面显示「无数据」。

use super::{account, checkin, client, endpoints, magpie, models};
use agent2api_wasm_sdk::{json, Error, Result, Value};

pub fn sources(report: &Value) -> Value {
    let mut sources = Vec::new();
    for window in report["windows"].as_array().into_iter().flatten() {
        let Some(remaining) =
            account::number(&window["remaining"]).or_else(|| account::number(&window["balance"]))
        else {
            continue;
        };
        let id = match window["name"].as_str() {
            Some("通用积分") => "points",
            Some("星火积分") => "spark",
            _ => continue,
        };
        sources.push(json!({
            "id": id, "provider": crate::PROVIDER_ID, "label": window["name"],
            "remaining": remaining, "total": null, "used": null, "unit": "积分", "unlimited": false
        }));
    }
    json!(sources)
}

fn finish(mut report: Value) -> Value {
    report["quotaSources"] = sources(&report);
    report
}

fn read_balance(secret: &Value) -> Result<Value> {
    client::magpie_studio("GET", endpoints::BALANCE, Some(secret), None, "积分余额")
}

fn upstream_failure(prefix: &str, error: Error) -> Error {
    let status = error.status.filter(|s| *s >= 400).unwrap_or(502);
    Error::http(status, format!("{prefix}{}", error.message))
        .with_code(error.code.unwrap_or_else(|| "astudio_upstream".into()))
}

pub fn query() -> Result<Value> {
    let record = account::current()?;
    let secret = &record["secret"];
    let has_web = account::has_session(secret)
        && account::cookie(secret).map(|cookie| !cookie.is_empty()).unwrap_or(false);

    if !has_web {
        // 先确认模型凭据本身是否已失效；失效按模型凭据错误上报，否则明确提示缺网页会话。
        if let Err(error) = models::fetch(&account::catalog_key(secret)?) {
            if error.code.as_deref() == Some("astudio_model_expired") {
                return Err(error);
            }
        }
        return Err(Error::http(
            400,
            "该账号只有模型凭据、没有网页会话 Cookie，无法查询积分余额。请用「账号密码登录」「手机短信登录」或「导入本机登录态」重新添加，或在粘贴凭据时同时填写 sessionToken 与 accountId（或有效 ssoSessionId）。",
        )
        .with_code("usage_not_configured"));
    }

    let balance_result = read_balance(secret);
    let membership_result = client::magpie_studio("GET", endpoints::MEMBERSHIP, Some(secret), None, "会员信息");

    for result in [&balance_result, &membership_result] {
        if let Err(error) = result {
            if client::is_session_expired(error) {
                return Err(Error::http(401, error.message.clone()).with_code("astudio_session_expired"));
            }
        }
    }

    let balance = match balance_result {
        Ok(data) => data,
        Err(error) => return Err(upstream_failure("AStudio 积分余额读取失败：", error)),
    };

    let mut warnings: Vec<String> = Vec::new();
    let membership = match membership_result {
        Ok(data) => Some(data),
        Err(error) => {
            warnings.push(error.message);
            None
        }
    };
    account::ensure_current(&record)?;

    let points = account::number(&balance["totalBalance"]).filter(|n| *n >= 0.0);
    let spark = account::number(&balance["sparkTotalBalance"]).filter(|n| *n >= 0.0);
    if points.is_none() && spark.is_none() {
        let mut summary = balance.to_string();
        if summary.len() > 200 {
            summary = summary.chars().take(200).collect();
        }
        return Err(Error::http(
            502,
            format!("AStudio 积分余额响应缺少有效的 totalBalance / sparkTotalBalance 字段：{summary}"),
        )
        .with_code("astudio_balance_shape"));
    }

    let mut windows = Vec::new();
    let mut wallets = Vec::new();

    if let Some(value) = points {
        let mut window = json!({
            "key": "general-points",
            "name": "通用积分",
            "label": "通用积分",
            "balance": value,
            "remaining": value,
            "unit": "积分",
            "aside": false
        });
        if let Some(activity) = account::number(&balance["activityBalance"]).filter(|n| *n > 0.0) {
            if let Some(at) = magpie::timestamp_ms(&balance["activityNextExpireTime"]) {
                window["runsOut"] = json!(activity);
                window["runsOutAt"] = json!(at);
                window["expiresAmount"] = json!(activity);
                window["expiresAt"] = json!(at);
            }
        }
        windows.push(window);
        wallets.push(json!({
            "type": "general_points", "displayName": "通用积分", "balance": value, "unit": "积分"
        }));
    }

    if let Some(value) = spark {
        let spark_expiry = checkin::spark_expiry_via_pages(secret, Some(value));
        let spark_models = models::spark_model_ids();
        let mut window = json!({
            "key": "spark-points",
            "name": "星火积分",
            "label": "星火积分",
            "balance": value,
            "remaining": value,
            "unit": "积分"
        });
        if spark_models.is_empty() {
            window["aside"] = json!(true);
        } else {
            window["aside"] = json!(false);
            window["models"] = json!(spark_models);
        }
        if let Some((ms, held)) = spark_expiry {
            if value > 0.0 {
                window["runsOut"] = json!(held);
                window["runsOutAt"] = json!(ms);
                window["expiresAmount"] = json!(held);
                window["expiresAt"] = json!(ms);
            }
        }
        windows.push(window);
        wallets.push(json!({
            "type": "spark_points", "displayName": "星火积分", "balance": value, "unit": "积分"
        }));
    }

    let primary = points.or(spark).unwrap_or(0.0);
    let plan = membership
        .as_ref()
        .map(|m| account::text(m, &["planName"]))
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "AStudio".into());
    let until = membership.as_ref().and_then(|m| magpie::timestamp_ms(&m["endTime"]));

    let shown = if secret["source"] == "paste" {
        account::text(secret, &["uid"])
    } else {
        String::new()
    };
    let display_user = if !shown.is_empty() {
        shown
    } else {
        membership
            .as_ref()
            .map(|m| account::scalar(&m["uid"]))
            .unwrap_or_default()
    };

    let available_view = match (points, spark) {
        (Some(p), Some(s)) => format!("通用 {} 积分 · 星火 {} 积分", magpie::fmt_points(p), magpie::fmt_points(s)),
        _ => format!("可用 {} 积分", magpie::fmt_points(primary)),
    };

    let mut subscription = json!({ "planName": account::safe_text(&plan, 128) });
    if let Some(at) = until {
        subscription["expireAt"] = json!(at);
    }

    let mut report = json!({
        "provider": crate::PROVIDER_ID,
        "unit": "积分",
        "available": primary,
        "availableView": available_view,
        "plan": account::safe_text(&plan, 128),
        "wallets": wallets,
        "windows": windows,
        "subscription": subscription
    });
    if !display_user.is_empty() {
        report["user"] = json!(account::safe_text(&display_user, 256));
    }
    if let Some(at) = until {
        report["until"] = json!(at);
    }
    if !warnings.is_empty() {
        report["warnings"] = json!(warnings);
    }
    Ok(finish(report))
}
