//! 上游固定地址。客户端版本号对齐官方 `/xingchen-studio/client/releases/latest` 当前正式版；
//! 过旧的 studioVersion（如 3.5.5）会被模型网关以 API_KEY_DISABLED 拒绝。

// 官方 3.8.6 生产模型网关为 astudio-api.xf-yun.com（旧 astronstudio-api-volces-prod 域名已标为 LEGACY 并触发 API_KEY_DISABLED）。
pub const MODEL_ORIGIN: &str = "https://astudio-api.xf-yun.com";
pub const RESPONSES: &str = "/model-gateway/v1/responses";
pub const MODELS: &str = "/api/v1/model-manager/models";
pub const BILLING_MIGRATION: &str = "/billing-migration/api/migration/start";
pub const STUDIO: &str = "https://agent.xfyun.cn/xingchen-studio/";
pub const VERSION: &str = "3.8.6";
pub const CAPTCHA: &str = "chat/gee-captcha";
pub const SEND_SMS: &str = "login/mobile/send-verify-code";
pub const LOGIN_SMS: &str = "login/phone-quick-login";
pub const LOGIN_PASSWORD: &str = "login/check-account";
pub const INIT_APP: &str = "tenant-app/v2/init-app";
pub const POPUPS_PENDING: &str = "client-popups/pending";
pub const POPUPS_COMPLETE: &str = "client-popups/complete";
pub const USER_INFO: &str = "userInfo";
pub const MODEL_CONFIGS: &str = "bot/models/configs";
pub const BEARER_TOKEN: &str = "auth/bearer-token";
pub const BALANCE: &str = "points/balance";
pub const MEMBERSHIP: &str = "membership/me";
pub const PLAN: &str = "membership/plan-config";
pub const POINTS_DETAILS: &str = "points/details";
pub const DESKTOP_HELPER: &str = "desktop.credentials.astudio.v1";
