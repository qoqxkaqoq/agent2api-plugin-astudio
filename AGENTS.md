# AGENTS.md · 项目说明、移植来源与上游对照指南

本文件给后续维护者 / AI 编码代理使用：说明本仓库从哪两个项目移植、精确的上游版本、文件与函数对照关系、因 Agent2API 沙箱契约产生的有意差异，以及以后对照上游更新和维护发布时应遵守的约束。

---

## 1. 项目是什么

- **仓库**：`https://github.com/qoqxkaqoq/agent2api-plugin-astudio`
- **形态**：Agent2API **独立 WASM 提供商插件**（无 WASI，`wasm32-unknown-unknown`，ABI `1`，协议 `protocol: 1`），规范见 `https://agent2api.dev/plugin-docs`。
- **包 ID（`pack.json` 的 `id`）**：`astudio`（不要改成官方包 ID `agent2api-wasm-astudio`）。
- **提供商 ID（`providers[0].id`）**：`astudio`（保持与官方一致：宿主的固定本机凭据 helper 和既有 `astudio` 账号记录都绑定这个 ID）。
- **WASM 入口**：`astudio.wasm`（`pack.json` 的 `entry["wasm32-unknown-unknown"]`；由 crate `astudio` 编译出的 `astudio.wasm` 直接打包，不额外改名）。
- **当前版本**：见 `pack.json` / `Cargo.toml` / `package.json`（三者必须同步一致）。
- **许可证**：`AGPL-3.0-only`（因为直接沿用了官方 `AGPL-3.0-only` 登录模块；magpie 的 MIT 代码并入 AGPL 项目，原 MIT 文本保留在 `licenses/MAGPIE-MIT.txt`）。

---

## 2. 移植来源（两个上游，职责分明）

### A. 业务逻辑来源：magpie 社区插件的 AStudio

- **上游仓库**：`https://github.com/magpie-community/plugins`
- **上游目录**：`packages/astudio`
- **上游包名 / 移植时版本**：`@magpie-community/opencode-astudio-auth` / `0.2.20`
- **移植基准 commit**：`4605fbcf5fe313926cd636cbda879d318a7050ce`（2026-12-24 克隆时的 `main` HEAD）
- **上游许可证**：MIT（全文已放在 `licenses/MAGPIE-MIT.txt`）
- **移植原则（用户明确要求）**：官方 Agent2API AStudio 的业务逻辑有 bug，**模型、计费迁移、目录、用量、签到以 magpie 版为准**，不要回退到官方版的对应算法。

### B. 登录与账号归一来源：官方 Agent2Providers 的 WASM AStudio

- **上游仓库**：`https://github.com/ProvidersPlugin/Agent2Providers`
- **上游目录**：`wasm/astudio/src/`（SDK 在 `wasm/sdk/`，crate 名 `agent2api-wasm-sdk`）
- **移植基准 commit**：`06f39dd8b81ffddc7bb4892c68c6e7eda00cdd4e`（`Cargo.toml` 通过 `git + rev` 固定了这个提交）
- **移植原则（用户明确要求）**：官方版登录没 bug，登录与账号归一直接沿用官方实现。
- **原样复制、未改动的 7 个文件**（哈希逐字一致，对照上游时可直接比字节）：
  `src/auth.rs`、`src/captcha.rs`、`src/desktop.rs`、`src/i18n.rs`、`src/login.rs`、`src/login_state.rs`、`src/sms.rs`
- **基于官方小改的文件**：`src/account.rs`（仅把 `session_value` 改为 `pub`，新增 `magpie_session_ready`；其余逻辑未动）。

### C. 宿主接口契约参考

- 主仓库文档：`https://github.com/aimod-cc/Agent2API/blob/main/docs/provider-plugins.md` 与 `docs/plugin-development.md`
- 宿主安装/清单/用量/前端判定核对过的源码位置（Agent2API 主仓库）：
  - 清单与能力依赖：`desktop-tauri/src-tauri/server/src/server/core/plugin_host/wasm/manifest.rs`
  - 包冲突与来源锁定：`plugin_host/packages.rs`、`plugin_host/install.rs`
  - 桌面 helper 固定映射：`plugin_host/wasm/desktop_credentials.rs`（`"astudio"` → `desktop.credentials.astudio.v1`）
  - 签到返回结构：`agent2api-provider-protocol` 的 `CheckinReport`（`credit: Option<String>`、`outcome: CheckinOutcome`）
  - 用量解析与精简：`core/usage_records.rs`（`extract_remaining`）、`core/plugin_host/rpc.rs`（`query_usage`）
  - 前端余额与窗口渲染：`desktop-tauri/ui-shared/usage-readings.ts`、`desktop-tauri/ui-islands/src/islands/accounts-usage-windows-data.ts`、`accounts-panels.tsx`

---

## 3. magpie 源码 → 本仓库 Rust 对照表

对照上游改动时，先从 `packages/astudio/index.mjs` 找左侧函数/常量，再看右侧文件：

| magpie 上游（`packages/astudio/index.mjs`） | 本仓库位置 | 说明 |
| --- | --- | --- |
| `BOOTSTRAP`、`EXTRA_CATALOG`、`thirdParty`、`rowFromCatalogEntry`、`bootstrapRows` | `src/models.rs`（`bootstrap_source`、`extra_catalog`、`row_from_entry`、`defaults`） | 目录记录字段转成 Agent2API `ModelRecord`（`maxInputTokens`/`maxOutputTokens`/`reasoningEffortLevels`/`free` 等），业务补位规则不变 |
| `provider.models`（实时目录合并、`catalogSlugs` 防复活） | `src/models.rs`（`merge_catalog`、`fetch`、`refresh`） | 原始目录出现过的 slug（含 hidden / `supported_in_api:false`）不补位；401/403 报模型失效，非鉴权非 2xx/网络错保留旧目录 |
| `sparkModelIds`、`SPARK_MODEL` | `src/models.rs`（`spark_model_ids`） | 非限免 `spark-` 模型集合，供星火窗口圈模型 |
| 模型请求头、`body.user` 覆盖（`0.1.4` 起改按官方 3.8.6 安装包实现，见 4.6 节） | `src/client.rs`（`responses`、`catalog`、`bearer_token`）、`src/chat.rs`（`forward`、`chat_model_key`） | 网关 `astudio-api.xf-yun.com`；`clientType`（mac/linux=`22`，win=`21`）、`studioVersion` 与 `clientVersion` 均为 `endpoints::VERSION`（当前 `3.8.6`）；`user` 优先取模型 JWT 的 `uid` |
| `migrateModelCredential`、`migrateOnce`、`MIGRATION_TIMEOUT_MS` | `src/migration.rs`（`attempt`、`migrate_once`） | 5 秒预算、最多 5 次，重试 408/425/429/5xx 与网络/超时错误，永不阻塞对话 |
| `uidFromModelToken` | `src/magpie.rs`（`uid_from_model_token`） | base64url JWT 载荷解析 |
| `NO_ORDER`、`NO_ORDER_HINT`、`noOrderOf`、`noOrderReply`、`streamVerdict`、`peekStream` | `src/magpie.rs`（`no_order_of`、`no_order_error`、`NO_ORDER_HINT`）、`src/chat.rs`（`peek_verdict`、`consume`） | 非 2xx / JSON / 首个正文前 `error` 或 `response.failed` 中的 `no valid authorization` 转为 HTTP 429 `code: "insufficient_quota"`，且在输出正文前拦截（不发 `stream.head`） |
| `studioJson`、`buildCookieHeader`、`maskSaid` / `fieldSaid` / `textSaid` | `src/client.rs`（`magpie_studio`、`magpie_headers`）、`src/magpie.rs`（`mask_said`）、`src/account.rs`（`cookie`） | 只服务用量/签到；官方登录仍走 `client.rs` 原有的 `studio`/`studio_json`/`form` |
| `auth.usage`、`readBalance`、`readSparkExpiry` | `src/usage.rs`（`query`）、`src/checkin.rs`（`spark_expiry_via_pages`、`spark_expiry_from_rows`） | 双池余额、FEFO 剩余持有量摊分算法；分页最多 10 页、50 条/页、JSON 序列化去重 |
| `auth.checkin`、`readDailyGrantLedger`、`pickDailyRewardPopup`、`completeDailyRewardPopup` | `src/checkin.rs`（`claim`、`run`、`find_daily_grant`、`pick_daily_reward_popup`） | 流水 GRANT 优先零写 → 精确 `DAILY_REWARD_DIALOG` complete（body 仅 `popupId`/`instanceKey`）→ 800ms×4 轮询流水实证；其它弹窗一律不碰 |
| `cstStamp` / `cstDayStart` / `cstDayOf` / `parseCST` | `src/magpie.rs`（`cst_stamp`、`cst_day_start`、`cst_day_of`、`parse_cst_ms`、`CST_OFFSET_MS`） | 北京时间（+08:00）墙上时间计算 |
| `auth.methods` 中的「粘贴 modelBearerToken」字段（含 `sessionToken`/`accountId`/`ssoSessionId`/`uid`） | 沿用官方 `src/i18n.rs`（`methodIndex: 2`）+ `src/account.rs`（`parse`/`normalize`） | 官方粘贴方法额外有可选 `key`（config.toml 对话 key），保留 |

上游还有以下 **OpenCode / magpie 宿主专属**部分，未搬进 Rust（也不适用）：

- `config()`、`opencode2.mjs` 的 OpenCode 1.x/2.x 适配、`client.auth.set` 回写；
- `browser.mjs` / `browser-runtime.mjs` / `proc.mjs` / `cdp.test.mjs`：本机浏览器拉起、CDP 收割 Cookie、CDP 会话恢复；
- `readDesktopCredential` 里自己 `spawnSync("reg", ...)` 与 `readFileSync` 扫盘：WASM 沙箱无文件系统与子进程，改由宿主固定 helper `desktop.credentials.astudio.v1` 在显式 `source.kind == "desktop"` 导入时读取（`src/desktop.rs`）；
- `sessionFor` 里的 CDP 上下文恢复：无 CDP 后删除，`session` 直接使用保存的 Cookie。

---

## 4. 有意与上游/官方不同的契约（维护时别改回去）

1. **官方登录模块的 HTTP 客户端不要混入 magpie 信封规则**
   - 官方登录用 `client::studio` / `studio_json` / `form` / `Reply::data`（含 `bot/models/configs` 解析模型 key、统一客户端版本常量 `VERSION`（当前 `3.8.6`））。
   - 用量/签到用 `client::magpie_studio`（`studioVersion` 同样取 `endpoints::VERSION`、15s `open_timeout`、严格返回 `envelope.data`、`code==80000` 或 `desc` 含「重新登录」报 session 失效）。
   - 模型网关聊天凭据取 `account::model_key`，模型目录取 `account::catalog_key`（沿用官方账号结构里 `key` 与 `modelBearerToken` 的分工）。

2. **计费迁移去重存在宿主 `state.v1`，不在内存 Map**
   - 宿主每次 RPC 调用后销毁 WASM 实例，进程内静态 `Map` 不会跨调用保留。
   - 现用 `Scope::Account`、键 `billing-migration-v1`，存已尝试过的 `sha256(uid + "\n" + key)` 指纹；同凭据只尝试一轮，换 key 后自动重迁。修改时不要改成每次请求都迁（会每次浪费最多 5s）。

3. **签到返回必须过 `CheckinReport` 反序列化**
   - `outcome` 只能是 `done` / `claimed` / `inactive` / `ineligible` / `failed`（对应 `CheckinOutcome` snake_case；`captcha` 不使用）。
   - `credit` 必须是**字符串或 null**（官方 `CheckinReport.credit` 是 `Option<String>`，数字会导致宿主解析报错）；金额数字同时写进 `message`。
   - `AccountLock` + 返回前校验账号未变化/未停用（`account::current`、`ensure_current`）保持不动。

4. **用量返回形状是为 Agent2API 宿主与前端专门对齐的（修「余额：无数据」时改过）**
   - 必须同时包含：顶层 `available`（数字，主余额，供宿主 `extract_remaining` 写库 `remaining` 与低余额保护/排序）、`wallets`、`windows`（非空，含 `label`/`remaining`/`unit`）、`subscription`。
   - 窗口到期时刻同时写 `expiresAt`/`expiresAmount`（前端 WASM 窗口单元格读这两个字段）和 `runsOut`/`runsOutAt`（兼容）。
   - **顶层绝不能写 `error` 字段**（非致命部分失败写 `warnings: [...]`，否则前端 `usageFailureOf` 会把整次读数当查询失败）。
   - 无网页会话或 `points/balance` 读取失败时**返回 `Err`**，不要返回 `Ok` 且空 `windows`（前端会渲染「无数据」）。无网页会话用 status `400` + `code: "usage_not_configured"`，前端显示「未配置查询」；网页会话失效返回 `401` + `code: "astudio_session_expired"` 并设置 `credential_scope = "session"`。

5. **清单与权限边界**
   - `pack.json` 不可加 `ui` 字段，包内不可有 `ui/` 目录；`providers` 必须只有 1 个元素；`entry` 只能有 `wasm32-unknown-unknown` 一项。
   - `wasm.json` 使用 `#[serde(deny_unknown_fields)]` 的宿主 `Manifest` 校验，不要乱加未知键。
   - `requires` 依赖关系要与 `manifest.rs` 保持一致（尤其 `desktop.credentials.v1` 依赖 `accounts.cas.v1` + `login.forms.v1` + `native.helpers.v1`；`login.interaction.v1` 依赖 `login.forms.v1` + `state.v1`）。
   - `helpers` 只能是 `["desktop.credentials.astudio.v1"]` 且必须挂在 provider id `astudio` 下。
   - `origins` 目前只有 2 个精确 HTTPS 源：`https://astudio-api.xf-yun.com` 与 `https://agent.xfyun.cn`。新增任何上游请求（含换发模型 token 的其他域名）必须先加 `origins`。
   - `verified` 在通过真实账号全链路验收前保持 `false`。


6. **上游错误文案透传规则（修 400「AStudio 未接受本次请求」时改过）**
   - 插件任何带 `status` 的 `Error` 都会被宿主包装为 `provider_http:` 并调用 `classify`，最终对外展示的是 `classify` 返回的 `message`。
   - 因此 `errors::classify` 必须把脱敏后的上游 `message`/`desc`（`raw_detail`）拼进描述，不能退回固定兜底句；`Error.upstream_code` 也要带上上游数字码。
   - `credential_scope` 只允许在鉴权失效（`token_expired`）时设置，普通 400/429 不要设 `credential_scope="model"`（会误导宿主按凭据问题处理）。
   - `payload::build` 不要给工具强制塞 `strict: false`（magpie 不加；客户端没传就不传）。
   - **客户端版本闸门（`0.1.3` 修复）**：magpie 原版的 `studioVersion="3.5.5"` 已被模型网关拒绝，返回 HTTP 400 `{"code":"API_KEY_DISABLED","message":"Please upgrade to the latest version of AStudio."}`。`endpoints::VERSION` 必须与官方当前正式版一致；查询官方最新版本接口：`GET https://agent.xfyun.cn/xingchen-studio/client/releases/latest`（公开、无鉴权，返回 win/mac 当前 version）。**遇到 `API_KEY_DISABLED` 不要归类为 401 token_expired、不要建议用户盲目重登**（上游社区实测重登可能把旧可用凭据换成新格式不可用凭据），保持 `400 fatal` + 透传原文；版本号不要凭空填上游还没发布的号（会触发 `11001001` 未知版本拒绝）。

7. **`0.1.4` 逆向官方 3.8.6 安装包的关键结论（修 `API_KEY_DISABLED` 反复出现）**
   - 安装包来源：`https://astudio-download.xf-yun.com/downloads/astroncode_package/AStudio-3.8.6-windows.exe`（NSIS， carve 出内嵌 7z 后取 `resources/app.asar`，查 `apps/server/dist/index.mjs` 与 `hostKeepAlive-*.mjs`）。magpie 与官方 Agent2Providers 当时都还没跟上这次服务端迁移。
   - **生产模型域名更换**：`ASTRON_PRODUCTION_CODE_API_URL = "https://astudio-api.xf-yun.com"`，旧 `astronstudio-api-volces-prod.xf-yun.com` 在 3.8.6 常量名已改为 `LEGACY_ASTRON_PRODUCTION_CODE_API_URL`（不再用于模型）。`maasBaseUrl` = `<新域名>/model-gateway/v1`，目录 `<新域名>/api/v1/model-manager/models`，计费迁移 `<新域名>/billing-migration/api/migration/start`（均指向 `MODEL_ORIGIN`）。旧域名即使 `studioVersion` 填 3.8.6 仍返回 `API_KEY_DISABLED / Please upgrade to the latest version of AStudio.`。
   - **必须带 `clientVersion` 头**：官方 3.8.6 有全局 `withClientVersionHeaders`（对 `xfyun.cn` / `xf-yun.com` 所有请求强制注入 `clientVersion=<版本>`）。模型对话实际出站头为 `authorization`、`clientType`、`studioVersion`、`clientVersion`、`content-type: application/json`、`accept: text/event-stream, application/json`；目录请求带 `authorization`、`clientType`、`studioVersion`、`clientVersion`、`accept: application/json`。
   - **模型凭据改为模型 JWT**：3.8.6 主进程已无 `bot/models/configs`（0 次引用），改用 `POST https://agent.xfyun.cn/xingchen-studio/auth/bearer-token`（Cookie + `clientType`/`studioVersion`/`clientVersion`），严格校验 `flag == true && code == 0` 与 `data.modelBearerToken`（HS256 三段 JWT，`uid` 非空、`iat`/`exp` 为整数且 `exp > iat`，见 `client::is_model_bearer_jwt`）。`auth::resolve_model` 现优先走它（401/会话失效直接报错；非会话错误如 503 才回退旧 `bot/models/configs`）。
   - **存量非 JWT `key` 自愈**：`chat::chat_model_key` 检测到老账号 `key` 不是模型 JWT 且有网页会话 Cookie 时，用 `bearer_token` 换发 JWT 并在账号 `state.v1`（`model-bearer-v1`，按旧 key 指纹索引）缓存复用；失败退回原 key，不阻塞对话。
   - 迁移请求头同样补了 `clientType`/`studioVersion`/`clientVersion`（对应 3.8.6 `request` 包装器对迁移请求叠加 `clientIdentity` 与全局 `clientVersion` 的行为）。

8. **`0.1.5` 流式解析放宽与防中断（修「200 中断：AStudio Responses事件缺少类型」）**
   - SDK 的 `SseDecoder` 只保留 `data:` 行会丢弃 SSE `event:` 行，且官方旧 `normalize` 只在 `code==0` 时拆 `data` 包裹、遇到无 `type` 帧直接报错中断。
   - 现用 `src/chat.rs` 内置 `RawSse` 保留 SSE `event:` 名称；类型名解析顺序 `type` → JSON `event` 字段 → SSE `event:`（忽略 `message`）。支持无 `code` 的 `data` 对象/字符串内层 JSON 拆包与 `object=="response"` 终态快照恢复。
   - **无类型且非错误的帧（控制/心跳/元数据帧，`{}` 或 `{"ping":...}` 或非 JSON `ping`）一律跳过不中断流**，绝不伪造成功：仍要求 `response.completed`/`incomplete` 终态（`events.terminal`）。若直到 EOF 都没有终态，返回 502 并在错误里附已跳过帧数与最后一帧的**字段名列表摘要**（`keys=[...]`，不附正文），便于继续对照上游格式。
   - `NO_ORDER` 检测不受放宽影响：错误/无类型帧中的 `no valid authorization` 仍在 `normalize` 开头拦截为 429 `insufficient_quota`。

---

## 5. 如何对照上游新版本

### 对照 magpie 业务逻辑更新

```bash
# 在 magpie 上游仓库里查看自移植基准以来的 packages/astudio 改动
git clone https://github.com/magpie-community/plugins.git
cd plugins
git log 4605fbcf5fe313926cd636cbda879d318a7050ce..HEAD -- packages/astudio
git diff 4605fbcf5fe313926cd636cbda879d318a7050ce..HEAD -- packages/astudio/index.mjs packages/astudio/package.json
```

也可在网页对比：`https://github.com/magpie-community/plugins/compare/4605fbcf5fe313926cd636cbda879d318a7050ce...main`

1. 先看改动是否落在第 3 节对照表中的函数（`index.mjs` 为主，签到/用量/模型逻辑集中在那里）。
2. 按对照表改对应的 Rust 文件与 `src/*.rs` 底部 `#[cfg(test)]` 单元测试、`scripts/test-wasm.mjs` 端到端用例。
3. 若上游更新了 `BOOTSTRAP` / `EXTRA_CATALOG` / `STUDIO_VERSION` / `CLIENT_TYPE`，同步改 `src/models.rs` 与 `src/endpoints.rs` / `src/client.rs`，并检查 `src/lib.rs` 单测里的 `default_models` 数量断言。
4. 如果改动了登录方法或粘贴输入项，同步检查 `src/i18n.rs` / `src/account.rs`（注意官方登录与 magpie 登录策略的差异，需用户确认）。

### 对照官方登录 / SDK 更新

```bash
# 官方 7 个逐字文件与上游指定 commit 直接 diff
for f in auth.rs captcha.rs desktop.rs i18n.rs login.rs login_state.rs sms.rs; do
  curl -sL "https://raw.githubusercontent.com/ProvidersPlugin/Agent2Providers/<new-commit>/wasm/astudio/src/$f" -o /tmp/upstream-$f
  diff -u "src/$f" "/tmp/upstream-$f"
done
```

升级 `agent2api-wasm-sdk` 时修改 `Cargo.toml` 的 `rev`，跑一次 `cargo test` 更新 `Cargo.lock`；核对第 4 节与 `wasm.json` 能力依赖是否有新增约束。

---

## 6. 本地构建、测试、打包与发布约定

### 常用命令

```bash
# Rust 单测（纯逻辑 + pack/wasm 清单宿主规则自检）
cargo test --locked

# 编译 release Wasm
cargo build --release --target wasm32-unknown-unknown --locked

# 端到端测试：Node 模拟 agent2api 宿主，直接实例化真实 .wasm 跑 RPC（无需真实账号/网络）
node scripts/test-wasm.mjs

# 一键（若环境有 npm）：npm test

# 打标准 ZIP（自动清理 dist 旧 zip、校验仅导入 agent2api 模块且导出符号齐全）
node scripts/pack.mjs
```

- 零 npm 第三方依赖（`package.json` 只是脚本入口，也可不用 npm 直接 `node` 运行）。
- 需要代理拉 Git/crates 时：`HTTPS_PROXY` / `HTTP_PROXY` 环境变量 + `CARGO_NET_GIT_FETCH_WITH_CLI=true`。
- `scripts/test-wasm.mjs` 模拟宿主时注意：宿主函数抛错应返回 `{error:{message,code}}`；`http.open` 的 `body` 是 base64；`http.read` 每片返回 `{done:false,data}`，读完才返回 `{done:true}`；`account.get` 返回的 `id/provider/identity/desktop/secret` 必须与传给插件的账号记录一致（`account::ensure_current` 会比对）。

### 发布与提交规范

- **版本号**：`Cargo.toml`、`pack.json`、`package.json` 三处一起升；`Cargo.lock` 随 `cargo test` 更新。
- **Git 提交身份**：用户指定提交人/作者为其 GitHub 账号名 **`qoqxkaqoq`**（noreply 邮箱 `ID+qoqxkaqoq@users.noreply.github.com`）。本仓库 `.git/config` 已设 `user.name`/`user.email`；不要误用其它已登录账号（机器上可能还有第二个 GitHub 账号）或机器默认 git 用户名。
- **推送代理**：访问 GitHub 如超时，走 `127.0.0.1:1070`（`git -c http.proxy=http://127.0.0.1:1070 ...`），凭据用 `gh auth git-credential` 并指定 `GH_TOKEN`（确保是 `qoqxkaqoq`）。
- **Release**：
  - 正式 GitHub Release，**不能是 Draft / Prerelease**，标签与 `pack.json.version` 对应（约定 `v<version>`，工作流兼容 `v0.1.1` 或 `0.1.1`）。
  - 根目录必须保留 `pack.json` 与 `wasm.json`。
  - 资产名严格为 `<pack.id>-<version>-wasm32-unknown-unknown.zip`（当前 `astudio-<version>-wasm32-unknown-unknown.zip`）及同名 `.sha256`，由 `scripts/pack.mjs` 生成。
  - 推送 `v*` 标签会触发 `.github/workflows/release.yml` 自动测试、构建并上传到 Release。
  - 仓库保留 Topic **`agent2api-plugin`**（用于官网社区自动收录巡检）。
  - `pack.json` 的 `homepage` 保持为 `https://github.com/qoqxkaqoq/agent2api-plugin-astudio`。
- **打包内容白名单**：`scripts/pack.mjs` 只打 `pack.json`、`wasm.json`、`astudio.wasm`、`assets/` 图片、`licenses/` 文本。`AGENTS.md`、`.github/`、`scripts/`、`README.md` 留在 Git 仓库供维护，不打进插件 ZIP（符合规范且控制包体）。
