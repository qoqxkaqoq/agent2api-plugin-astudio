//! 每日登录签到（严格按 magpie `auth.checkin` 移植，修正官方版“余额差/宽匹配弹窗”问题）：
//! 1. 先读当日「获得明细」points/details?direction=CREDIT：已有 GRANT + 每日登录赠送 → 直接 done，零写请求；
//! 2. 未发放才读 pending，只挑 componentType === "DAILY_REWARD_DIALOG"、popupId 正整数、instanceKey 非空的那一条，
//!    发送 POST client-popups/complete（body 只有 popupId 与 instanceKey）；其它弹窗一律不碰；
//! 3. 以当日 GRANT 流水认定：800ms 间隔最多再读 4 次，出现 → claimed；未出现如实 failed，绝不拿余额差或弹窗文案冒充到账。

use super::{account, client, endpoints, magpie};
use agent2api_wasm_sdk::{self as sdk, json, AccountLock, Result, Value};
use std::collections::HashSet;

const LEDGER_POLL_MS: u64 = 800;
const LEDGER_POLLS: usize = 4;
const SPARK_LOOKBACK_DAYS: i64 = 60;

fn report(outcome: &str, credit: Option<String>, message: impl Into<String>) -> Value {
    json!({
        "outcome": outcome,
        "credit": credit,
        "streak": null,
        "message": message.into()
    })
}

pub fn find_daily_grant(data: &Value) -> Option<Value> {
    data["items"]
        .as_array()?
        .iter()
        .find(|item| {
            item["direction"] == "CREDIT"
                && item["operation"] == "GRANT"
                && item["reason"] == "每日登录赠送"
        })
        .cloned()
}

#[derive(Debug, Clone, PartialEq)]
pub struct DailyPopup {
    pub popup_id: Value,
    pub instance_key: String,
}

pub fn pick_daily_reward_popup(popups: &Value) -> Option<DailyPopup> {
    for item in popups.as_array()? {
        let id = item["popupId"]
            .as_u64()
            .filter(|id| *id > 0 && *id <= 9_007_199_254_740_991);
        let instance = item["instanceKey"].as_str().map(str::trim).unwrap_or("");
        if item["componentType"] == "DAILY_REWARD_DIALOG" && id.is_some() && !instance.is_empty() {
            return Some(DailyPopup {
                popup_id: item["popupId"].clone(),
                instance_key: item["instanceKey"].as_str().unwrap_or("").to_string(),
            });
        }
    }
    None
}

fn read_daily_grant_ledger(secret: &Value) -> Result<Option<Value>> {
    let now = sdk::now();
    let start = magpie::url_encode(&magpie::cst_stamp(magpie::cst_day_start(now)));
    let end = magpie::url_encode(&magpie::cst_stamp(now));
    let path = format!(
        "{}?pageNum=1&pageSize=50&direction=CREDIT&startTime={start}&endTime={end}",
        endpoints::POINTS_DETAILS
    );
    let data = client::magpie_studio("GET", &path, Some(secret), None, "获得明细")?;
    Ok(find_daily_grant(&data))
}

fn read_popups(secret: &Value) -> Result<Value> {
    client::magpie_studio("GET", endpoints::POPUPS_PENDING, Some(secret), None, "每日奖励弹窗")
}

/// 纯算法：余额按“先到期先扣”摊回未过期批次（每批最多摊面值，且留在后到期批次），
/// 再取最早到期且仍有余额的批次（合并同一时刻多笔）。与 magpie `readSparkExpiry` 一致。
pub fn spark_expiry_from_rows(rows: &[Value], balance: Option<f64>, now_ms: i64) -> Option<(i64, f64)> {
    let mut grants = Vec::new();
    for item in rows {
        if item["assetCode"] != "SPARK_POINTS" {
            continue;
        }
        let Some(amount) = account::number(&item["amount"]).filter(|value| *value > 0.0) else {
            continue;
        };
        let exp_ms = item["expireTime"]
            .as_str()
            .and_then(magpie::parse_cst_ms)
            .or_else(|| magpie::timestamp_ms(&item["expireTime"]))
            .filter(|ms| *ms > now_ms);
        if let Some(exp_ms) = exp_ms {
            grants.push((exp_ms, amount));
        }
    }
    if grants.is_empty() {
        return None;
    }
    let mut left = balance.filter(|value| value.is_finite() && *value > 0.0)?;
    // 后到期先摊：先到期先被消耗，剩余余额落在后到期批次里。
    grants.sort_by(|a, b| b.0.cmp(&a.0));
    let mut held = Vec::with_capacity(grants.len());
    for (exp_ms, pts) in grants {
        let h = pts.min(left);
        left -= h;
        held.push((exp_ms, h));
    }
    let mut soonest_ms = 0i64;
    let mut expiring = 0.0f64;
    for (exp_ms, h) in held {
        if h <= 0.0 {
            continue;
        }
        if soonest_ms == 0 || exp_ms < soonest_ms {
            soonest_ms = exp_ms;
            expiring = h;
        } else if exp_ms == soonest_ms {
            expiring += h;
        }
    }
    if soonest_ms == 0 { None } else { Some((soonest_ms, expiring)) }
}

pub fn spark_expiry_via_pages(secret: &Value, balance: Option<f64>) -> Option<(i64, f64)> {
    let now = sdk::now();
    if now <= 0 {
        return None;
    }
    let start = magpie::url_encode(&magpie::cst_stamp(now - SPARK_LOOKBACK_DAYS * 86_400_000));
    let end = magpie::url_encode(&magpie::cst_stamp(now));
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for page in 1..=10 {
        let path = format!(
            "{}?pageNum={page}&pageSize=50&direction=CREDIT&startTime={start}&endTime={end}",
            endpoints::POINTS_DETAILS
        );
        let data = client::magpie_studio("GET", &path, Some(secret), None, "获得明细").ok()?;
        let batch: &[Value] = data["items"].as_array().map(Vec::as_slice).unwrap_or(&[]);
        for item in batch {
            let key = serde_json::to_string(item).unwrap_or_default();
            if seen.insert(key) {
                rows.push(item.clone());
            }
        }
        if batch.len() < 50 {
            break;
        }
    }
    spark_expiry_from_rows(&rows, balance, now)
}

fn expiry_note(secret: &Value) -> String {
    let total = client::magpie_studio("GET", endpoints::BALANCE, Some(secret), None, "积分余额")
        .ok()
        .and_then(|data| account::number(&data["sparkTotalBalance"]));
    let Some((ms, held)) = spark_expiry_via_pages(secret, total) else {
        return String::new();
    };
    let days_left = magpie::cst_day_of(ms) - magpie::cst_day_of(sdk::now());
    if days_left > 7 {
        return String::new();
    }
    let when = if days_left <= 0 {
        "今天".to_string()
    } else {
        format!(" {days_left} 天内")
    };
    format!("；注意 {} 星火积分{when}到期", magpie::fmt_points(held))
}

fn grant_message(grant: &Value, via: &str, secret: &Value) -> Value {
    let raw = account::number(&grant["amount"]).unwrap_or(0.0);
    let credit = if raw.is_finite() && raw > 0.0 { raw } else { 0.0 };
    let credit_text = if credit > 0.0 {
        magpie::fmt_points(credit)
    } else {
        "?".to_string()
    };
    report(
        if via == "已发放" { "done" } else { "claimed" },
        if credit > 0.0 { Some(credit_text.clone()) } else { None },
        format!("每日登录积分 +{credit_text}（{via}，流水实证）{}", expiry_note(secret)),
    )
}

fn read_grant_guarded(secret: &Value) -> Result<Option<Value>> {
    read_daily_grant_ledger(secret)
}

fn run() -> Result<Value> {
    let _lock = AccountLock::acquire()?;
    let record = account::current()?;
    let secret = &record["secret"];
    if !account::magpie_session_ready(secret) {
        return Ok(report(
            "ineligible",
            None,
            "该账号只有模型凭据（无网页会话），无法执行每日登录签到",
        ));
    }

    let config = match client::magpie_studio("GET", endpoints::PLAN, Some(secret), None, "签到配置") {
        Ok(value) => value,
        Err(error) if client::is_session_expired(&error) => return Err(error),
        Err(error) => return Ok(report("failed", None, error.message)),
    };
    if config["dailyLoginEnabled"] == false {
        return Ok(report("inactive", None, "当前没有每日登录积分活动"));
    }

    // 1) 流水优先：已有当日 GRANT 则零写，直接判已发放。
    let first = match read_grant_guarded(secret) {
        Ok(grant) => grant,
        Err(error) if client::is_session_expired(&error) => return Err(error),
        Err(error) => return Ok(report("failed", None, error.message)),
    };
    if let Some(grant) = first {
        return Ok(grant_message(&grant, "已发放", secret));
    }

    // 2) 只 complete 精确匹配的 DAILY_REWARD_DIALOG。
    let popups = match read_popups(secret) {
        Ok(value) => value,
        Err(error) if client::is_session_expired(&error) => return Err(error),
        Err(error) => return Ok(report("failed", None, error.message)),
    };
    let Some(daily) = pick_daily_reward_popup(&popups) else {
        return Ok(report("inactive", None, "当日没有待领取的每日登录积分"));
    };
    let body = json!({ "popupId": daily.popup_id, "instanceKey": daily.instance_key });
    if let Err(error) = client::magpie_studio(
        "POST",
        endpoints::POPUPS_COMPLETE,
        Some(secret),
        Some(&body),
        "每日奖励领取",
    ) {
        if client::is_session_expired(&error) {
            return Err(error);
        }
        return Ok(report("failed", None, format!("每日登录积分领取失败：{}", error.message)));
    }

    // 3) 按状态轮询流水（先读一次，随后最多 4 次 800ms 间隔），出现即收工。
    let mut after = read_grant_guarded(secret);
    for _ in 0..LEDGER_POLLS {
        if after.as_ref().map_or(false, Option::is_some) || after.is_err() {
            break;
        }
        sdk::sleep(LEDGER_POLL_MS)?;
        after = read_grant_guarded(secret);
    }
    let after = match after {
        Ok(value) => value,
        Err(error) if client::is_session_expired(&error) => return Err(error),
        Err(error) => {
            return Ok(report(
                "failed",
                None,
                format!("已提交领取，但当日获得流水读取失败：{}", error.message),
            ))
        }
    };
    if let Some(grant) = after {
        return Ok(grant_message(&grant, "本次领取", secret));
    }

    let still_pending = match read_popups(secret) {
        Ok(value) => pick_daily_reward_popup(&value).is_some(),
        Err(error) if client::is_session_expired(&error) => return Err(error),
        Err(_) => false,
    };
    Ok(report(
        "failed",
        None,
        format!(
            "已提交领取，{}，但当日获得流水未出现",
            if still_pending { "每日奖励弹窗仍在等待" } else { "弹窗已关闭" }
        ),
    ))
}

pub fn claim() -> Result<Value> {
    match run() {
        Ok(report) => Ok(report),
        Err(error)
            if client::is_session_expired(&error)
                || error.code.as_deref() == Some("astudio_model_expired") =>
        {
            Err(error)
        }
        Err(error) => Ok(report("failed", None, error.message)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn grant_requires_exact_reason_and_direction() {
        let data = json!({ "items": [
            {"direction":"CREDIT","operation":"GRANT","reason":"下载奖励","amount":500},
            {"direction":"CREDIT","operation":"GRANT","reason":"每日登录赠送","amount":100}
        ]});
        let grant = find_daily_grant(&data).unwrap();
        assert_eq!(grant["amount"], 100);
    }

    #[test]
    fn popup_picker_rejects_non_daily_and_bad_shapes() {
        let list = json!([
            {"componentType":"POPUP_DAILY_REWARD","popupId":1,"instanceKey":"a"},
            {"componentType":"DAILY_REWARD_DIALOG","popupId":"12","instanceKey":"a"},
            {"componentType":"DAILY_REWARD_DIALOG","popupId":0,"instanceKey":"a"},
            {"componentType":"DAILY_REWARD_DIALOG","popupId":12,"instanceKey":"  "},
            {"componentType":"DAILY_REWARD_DIALOG","popupId":12,"instanceKey":"inst-ok","popupCode":"OTHER"}
        ]);
        let picked = pick_daily_reward_popup(&list).unwrap();
        assert_eq!(picked.popup_id, json!(12));
        assert_eq!(picked.instance_key, "inst-ok");
        assert!(pick_daily_reward_popup(&json!({"popups":[]})).is_none());
    }

    #[test]
    fn spark_expiry_ignores_spent_batches_and_uses_remaining_balance() {
        let now = 1_800_000_000_000i64;
        let day = 86_400_000i64;
        let zone = chrono::FixedOffset::east_opt(8 * 3600).unwrap();
        let soon_ts = now + 5 * day;
        let late_ts = now + 80 * day;
        let soon = chrono::DateTime::from_timestamp_millis(soon_ts)
            .unwrap()
            .with_timezone(&zone)
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let late = chrono::DateTime::from_timestamp_millis(late_ts)
            .unwrap()
            .with_timezone(&zone)
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let rows = vec![
            json!({"assetCode":"SPARK_POINTS","amount":300,"expireTime":soon}),
            json!({"assetCode":"SPARK_POINTS","amount":200,"expireTime":late}),
            json!({"assetCode":"OTHER","amount":999,"expireTime":soon}),
        ];
        // 余额 250：后到期批次(80d, 面值200)摊满 200，先到期的 50 留在 5d 批次 -> 最早非空到期为 5d 的 50。
        let (exp_ms, expiring) = spark_expiry_from_rows(&rows, Some(250.0), now).unwrap();
        assert_eq!(exp_ms, soon_ts);
        assert_eq!(expiring, 50.0);
        // 余额 200：只够摊满 80d 批次，5d 批次已花光被跳过 -> 报 80d 到期的 200。
        let (exp_ms2, expiring2) = spark_expiry_from_rows(&rows, Some(200.0), now).unwrap();
        assert_eq!(exp_ms2, late_ts);
        assert_eq!(expiring2, 200.0);
    }
}
