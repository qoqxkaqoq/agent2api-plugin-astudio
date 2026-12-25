//! magpie `migrateModelCredential` + `migrateOnce`：
//! 桌面端 3.6.0 起换发模型凭据后会 POST billing-migration/api/migration/start。
//! 每个模型凭据尽力迁移一次（5 秒内最多 5 次，只重试 408/425/429/5xx 与网络错），
//! 失败从不阻塞对话。Agent2API WASM 每次调用后销毁实例，因此用账号级 state 记录已尝试凭据摘要。

use super::{account, endpoints, magpie};
use agent2api_wasm_sdk::{self as sdk, http, json, state::Scope, Value};
use base64::{engine::general_purpose, Engine};
use sha2::{Digest, Sha256};

const MIGRATION_TIMEOUT_MS: i64 = 5000;
const STATE_KEY: &str = "billing-migration-v1";

fn uuid_v4() -> String {
    let raw = sdk::host("random.bytes", json!({ "length": 16 }))
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .and_then(|text| general_purpose::STANDARD.decode(text).ok())
        .filter(|bytes| bytes.len() == 16)
        .unwrap_or_else(|| {
            let digest = Sha256::digest(format!("{}-{}", sdk::now(), account::current().ok().and_then(|r| r["id"].as_str().map(str::to_string)).unwrap_or_default()).as_bytes());
            digest[..16].to_vec()
        });
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&raw);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

fn attempt(uid: &str, key: &str) -> bool {
    let deadline = sdk::now().saturating_add(MIGRATION_TIMEOUT_MS);
    let headers = json!({
        "Accept": "application/json",
        "Content-Type": "application/json",
        "Authorization": format!("Bearer {key}"),
        "Idempotency-Key": uuid_v4(),
        "clientType": super::client::client_type(),
        "studioVersion": endpoints::VERSION,
        "clientVersion": endpoints::VERSION,
    });
    let body = json!({ "user_id": uid });
    let url = format!("{}{}", endpoints::MODEL_ORIGIN, endpoints::BILLING_MIGRATION);
    for _ in 1..=5 {
        let remaining = deadline.saturating_sub(sdk::now());
        if remaining <= 0 {
            return false;
        }
        match http::open_timeout("POST", &url, headers.clone(), Some(&body), remaining as u64) {
            Ok(response) => {
                let status = response.status;
                let _ = response.bytes(64 * 1024);
                if (200..300).contains(&status) {
                    return true;
                }
                if status != 408 && status != 425 && status != 429 && status < 500 {
                    return false;
                }
            }
            Err(_) => {
                // 网络/超时错误在剩余预算内继续尝试（与 magpie catch{} 一致）。
            }
        }
    }
    false
}

pub fn migrate_once(secret: &Value, key: &str) {
    // uid 以模型凭据 JWT 载荷为准（手填 uid 可能是手机号或显示名），取不到再退回账号 uid。
    let mut uid = magpie::uid_from_model_token(key);
    if uid.is_empty() {
        uid = account::scalar(&secret["uid"]);
    }
    if uid.is_empty() || key.is_empty() {
        return;
    }
    let fingerprint = format!("{:x}", Sha256::digest(format!("{uid}\n{key}").as_bytes()));
    let snapshot = sdk::state::get(Scope::Account, STATE_KEY, 1);
    if let Ok(previous) = &snapshot {
        if previous.compatible && previous.value["migrated"] == fingerprint {
            return;
        }
    }
    let _ = attempt(&uid, key);
    if let Ok(previous) = snapshot {
        let _ = sdk::state::compare_exchange(
            Scope::Account,
            STATE_KEY,
            1,
            previous.revision,
            json!({ "migrated": fingerprint, "at": sdk::now() }),
            0,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_has_v4_shape() {
        // 非 wasm 下 random.bytes 走桩返回 Err，fallback 仍生成合法 16 字节 UUID 格式。
        let id = uuid_v4();
        assert_eq!(id.len(), 36);
        assert_eq!(id.as_bytes()[14], b'4');
    }
}
