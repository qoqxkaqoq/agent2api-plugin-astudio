//! 上游固定地址。登录沿用官方 WASM 登录常量；账号面签到/用量使用 magpie 的客户端标识与 studioJson 契约。

pub const MODEL_ORIGIN: &str = "https://astronstudio-api-volces-prod.xf-yun.com";
pub const RESPONSES: &str = "/model-gateway/v1/responses";
pub const MODELS: &str = "/api/v1/model-manager/models";
pub const BILLING_MIGRATION: &str = "/billing-migration/api/migration/start";
pub const STUDIO: &str = "https://agent.xfyun.cn/xingchen-studio/";
pub const VERSION: &str = "3.6.4";
pub const MAGPIE_STUDIO_VERSION: &str = "3.5.5";
pub const CAPTCHA: &str = "chat/gee-captcha";
pub const SEND_SMS: &str = "login/mobile/send-verify-code";
pub const LOGIN_SMS: &str = "login/phone-quick-login";
pub const LOGIN_PASSWORD: &str = "login/check-account";
pub const INIT_APP: &str = "tenant-app/v2/init-app";
pub const POPUPS_PENDING: &str = "client-popups/pending";
pub const POPUPS_COMPLETE: &str = "client-popups/complete";
pub const USER_INFO: &str = "userInfo";
pub const MODEL_CONFIGS: &str = "bot/models/configs";
pub const BALANCE: &str = "points/balance";
pub const MEMBERSHIP: &str = "membership/me";
pub const PLAN: &str = "membership/plan-config";
pub const POINTS_DETAILS: &str = "points/details";
pub const DESKTOP_HELPER: &str = "desktop.credentials.astudio.v1";
