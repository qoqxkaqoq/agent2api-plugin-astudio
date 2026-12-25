# AStudio · Agent2API 提供商插件

把 [magpie-community/plugins](https://github.com/magpie-community/plugins) 里的 **`packages/astudio`（科大讯飞 AStudio / Astron Studio）业务逻辑**移植为符合 [Agent2API 插件规范](https://agent2api.dev/plugin-docs) 的**独立 WASM 提供商插件**（无 WASI 沙箱，`wasm32-unknown-unknown`）。

实现边界按确认结论拆分：

- **登录与账号归一沿用官方 `agent2api-wasm-astudio`**（官方登录没有 bug）：账号密码 + 极验滑块、手机短信验证码登录、粘贴 `modelBearerToken`、导入凭据 JSON 文件、读取网关所在电脑上的 AStudio 桌面端登录态。登录状态机、CAS 防重放、极验校验与 `auth/bearer-token` / 凭据收尾均保持官方实现。
- **其余业务逻辑按 magpie 版移植**（不用官方版的签到/目录/请求处理逻辑）：
  - 模型目录：`BOOTSTRAP` + `EXTRA_CATALOG` 补位规则与 magpie 一致；
  - 模型请求：`clientType` / `studioVersion` 头、按 JWT 推导的 `user`、新计费迁移、流内「无有效订单」拒绝转 429 `insufficient_quota`；
  - 用量：通用积分与星火积分分池、按剩余持有量推算星火批次到期、限免星火模型不圈入星火余额池；
  - 每日签到：**以当日「每日登录赠送」GRANT 入账流水为唯一判据**，不用官方版的余额差判断，也不会宽匹配或误碰其它奖励弹窗。

---

## 1. 安装前必读（与官方插件的冲突关系）

- 本包 **包 ID 是 `astudio`**，**提供商 ID 是 `astudio`**（与官方相同）。
- 沿用提供商 ID `astudio` 的好处：
  1. 可以使用宿主为本家固定接入的本机桌面凭据 helper（`desktop.credentials.astudio.v1`）；
  2. 卸载官方插件后，本插件接管同一 `astudio` 提供商，已保存的 AStudio 账号凭据可继续沿用。
- Agent2API 宿主**不允许两个已安装且受支持的 WASM 包同时接管同一个提供商**。安装本包前请先：
  1. 在 Agent2API「插件」页**卸载官方 `agent2api-wasm-astudio` 插件**（仅停用不够，宿主仍会检测到包占用 `astudio`）；
  2. 进入「更多操作 → **从文件安装…**」，选择：
     `dist/astudio-0.1.3-wasm32-unknown-unknown.zip`
  3. 核对安装预览中的权限（联网域名、能力与 `desktop.credentials`）后确认安装。
- 想换回官方插件时，卸载本包并重新安装官方 `agent2api-wasm-astudio` 即可。
- `wasm.json` 中 `verified` 按规范保持 `false`（表示尚未在你的真实账号上做全链路验收）；本地导入包显示为未签名第三方包属于正常现象。

### 沙箱限制带来的登录方式差异（与 magpie 原版的差别）

Agent2API 的提供商插件运行在无 WASI 的 WASM 沙箱里，不能自行启动本机浏览器、不能连本机 CDP 调试端口，也不能直接任意读磁盘文件：

- magpie 的「自动弹专用浏览器收割 Cookie」和「外部 Chromium CDP 恢复会话」无法在 WASM 沙箱内原样实现；
- 对应替代能力已由**官方登录方式**覆盖：账号密码 + 极验、短信验证码、本机桌面登录态导入（宿主受控 helper）、粘贴 `modelBearerToken`（可同时填 `sessionToken` + `accountId` / `ssoSessionId` 以获得积分与签到能力）。

---

## 2. 业务逻辑对照

| 模块 | 本插件行为（来源） |
| --- | --- |
| 登录方法 | 官方 5 种入口：`methodIndex` 3 短信、1 密码+极验、2 粘贴凭据、4 凭据 JSON/文件、0 本机桌面导入（`src/login.rs`、`src/sms.rs`、`src/auth.rs` 等直接沿用官方实现） |
| 模型目录 | `GET /api/v1/model-manager/models`；过滤 `visibility == hidden` 与 `supported_in_api == false`；`EXTRA_CATALOG` 的 5 个补位模型（`xdeepseek-flash-in`、`zhipu/glm-5.4`、`zhipu/glm-5.3`、`zhipu/glm-5.3-flash`、`moonshot/kimi-k2.8-preview`）**只在原始目录完全没出现该 slug 时补位**（上游显式下架/禁用绝不复活）；401/403 报凭据失效，网络失败或 5xx 保留上一份成功目录（`src/models.rs`） |
| 请求头与参数 | 模型请求发往官方 3.8.6 新网关 `https://astudio-api.xf-yun.com`，带 `clientType`（mac/linux 为 `22`，win 为 `21`）、`studioVersion: "3.8.6"`、`clientVersion: "3.8.6"`，`Authorization: Bearer <模型 JWT>`（网页会话经 `POST auth/bearer-token` 签发，老 `api_key` 账号自动换发并缓存）；请求体 `user` 覆盖为模型 JWT 里的 `uid` / `user_id` / `sub`（取不到退回账号 uid）（`src/client.rs`、`src/chat.rs`） |
| 新计费迁移 | 每个模型凭据首次用于对话前调用 `POST …/billing-migration/api/migration/start`（Bearer + `Idempotency-Key` + `{"user_id": uid}`）；5 秒预算内最多 5 次，仅重试 408/425/429/5xx 与网络/超时错误；**迁移失败不阻塞对话**。因 WASM 每次调用后销毁实例，已尝试指纹记录在账号级宿主 `state.v1` 中，避免每次请求重复迁移（`src/migration.rs`） |
| NO_ORDER 错误 | 非 2xx 响应体或流开头首个正文前出现 `no valid authorization…` 时，映射为 HTTP `429`、`code: insufficient_quota` 并附 magpie 的中文排查提示（含「若限免 Spark-X2.6-Lite 也这样报，多半是凭据问题」提示）；在输出有效内容前拦截，因此宿主可返回真正的 HTTP 429 而不是半截流错误（`src/magpie.rs`、`src/chat.rs`） |
| 每日签到 | 严格按 magpie `auth.checkin`：①读北京时间当日 `points/details?direction=CREDIT`，找到 `direction=CREDIT` + `operation=GRANT` + `reason=每日登录赠送` 即返回 `done`（`credit` 字符串），**零写请求**；②没有入账才读 `client-popups/pending`，精确挑 `componentType === "DAILY_REWARD_DIALOG"`、`popupId` 为正整数、`instanceKey` 非空的条目，只对它发 `POST client-popups/complete`，body **只有 `popupId` 和 `instanceKey`**；③按 800ms 间隔最多再读 4 次流水，出现 GRANT 才报 `claimed`，否则如实报 `failed`（区分「弹窗仍在等待 / 弹窗已关闭」）；活动关闭 `inactive`、无会话 `ineligible`；附带星火积分 7 天内到期提醒（`src/checkin.rs`） |
| 用量 | 无 `accountId` 会话时只做目录连通性检查；有会话时分别读 `points/balance` 与 `membership/me`（单项非失效错误不塌方，会话失效立即透传给宿主标记重新登录）。星火积分到期从 60 天 CREDIT 流水分页去重取 `SPARK_POINTS` 批次，按「先到期先扣」把剩余余额摊回批次（每批不超面值），取最早到期且仍有余额的批次；星火窗口只关联非限免 `spark-` 模型；粘贴导入时手填 `uid` 优先作为显示名（`src/usage.rs`） |

---

## 3. 目录结构与权限声明

```text
astudio/
├─ Cargo.toml                 # 锁定 SDK git rev，crate = astudio
├─ Cargo.lock                 # 已提交，支持 --locked 可复现构建
├─ pack.json                  # 包清单（根目录，id=astudio，单提供商 astudio）
├─ wasm.json                  # 沙箱能力与 HTTPS origins 白名单
├─ assets/logo.png
├─ licenses/                  # AGPL-3.0 与 magpie MIT 许可文本（随包打入）
├─ scripts/
│  ├─ pack.mjs                # 构建 + WASI/导出符号自检 + 打标准 ZIP 与 .sha256
│  ├─ zip.mjs                 # 零依赖 ZIP 写入器（沿用官方）
│  └─ test-wasm.mjs           # Node 模拟 agent2api 宿主直接跑真实 Wasm 的端到端测试
└─ src/
   ├─ lib.rs                  # provider.info / init 与全部 RPC 方法分派
   ├─ account.rs / auth.rs / captcha.rs / desktop.rs / i18n.rs / login.rs / login_state.rs / sms.rs
   │                          # 官方登录与账号归一（原样沿用，仅 account.rs 增加会话辅助判断）
   ├─ magpie.rs               # 北京时间窗口、JWT uid、URL 编码、NO_ORDER 识别与文案脱敏
   ├─ client.rs               # 官方登录 HTTP 函数 + magpie studioJson 语义封装
   ├─ models.rs / chat.rs / checkin.rs / usage.rs / migration.rs / payload.rs / errors.rs
```

- **联网 `origins` 白名单（2 个精确 HTTPS 源）**：
  - `https://astudio-api.xf-yun.com`（官方 3.8.6 模型目录、Responses 对话、新计费迁移生产域名）
  - `https://agent.xfyun.cn`（登录、极验配置、积分/会员/弹窗/流水接口）
- **桌面凭据**：通过 `desktop.credentials.v1` + `native.helpers.v1` 调用固定 helper `desktop.credentials.astudio.v1`，宿主只返回受限字段投影（不整份回传本地文件），且仅在用户显式选择「导入本机登录态」时读取，日常请求不会暗读本机文件。

---

## 4. 构建与测试

环境要求：Rust 1.88+（含 `wasm32-unknown-unknown` target）与 Node.js 20+，零 npm 第三方依赖。

```bash
rustup target add wasm32-unknown-unknown

# 1. Rust 纯逻辑与清单规则单元测试
cargo test --locked

# 2. 编译 release Wasm
cargo build --release --target wasm32-unknown-unknown --locked

# 3. 真实 Wasm 二进制的模拟宿主端到端测试（11 个场景，含签到流水判定与 429 转换）
node scripts/test-wasm.mjs

# 一键执行以上全部
npm test

# 4. 打标准可安装包（产物在 dist/，自动校验导入模块仅来自 agent2api 且导出齐全）
node scripts/pack.mjs
```

如果构建时需要走代理拉取 Git 依赖（SDK 固定 `rev = 06f39dd8b81ffddc7bb4892c68c6e7eda00cdd4e`），可设置：

```bash
export HTTPS_PROXY=http://127.0.0.1:1070
export CARGO_NET_GIT_FETCH_WITH_CLI=true
```

## 5. 安装与在线分发

本仓库已按 Agent2API 第三方插件规范发布在 **https://github.com/qoqxkaqoq/agent2api-plugin-astudio**（仓库根目录含 `pack.json` 与 `wasm.json`，已添加 Topic `agent2api-plugin`）。

### 方式一：本地 ZIP 导入（最快）
在 Agent2API 中打开 **插件 → 更多操作 → 从文件安装…**，选择 Release 页面或本地构建的 `astudio-0.1.3-wasm32-unknown-unknown.zip`。注意先卸载官方 `agent2api-wasm-astudio`。

### 方式二：GitHub 仓库直装
在 Agent2API 的 **插件 → 更多操作 → 从 GitHub 仓库安装插件…** 中输入：

```text
qoqxkaqoq/agent2api-plugin-astudio
```

或直接粘贴仓库链接 `https://github.com/qoqxkaqoq/agent2api-plugin-astudio`。主程序会自动读取最新正式 Release 的 `*-wasm32-unknown-unknown.zip`，展示权限清单供确认后安装。

### 方式三：社区自动收录
仓库已满足 `#agent2api-plugin` 自动收录检查清单：公开未归档、Topic 含 `agent2api-plugin`、根目录清单齐全、正式 Release 资产名与包版本匹配。官网后台定时巡检后，会出现在客户端 **插件 → Agent2API 社区** 中（收录有巡检延迟）。

### 后续发新版
1. 同步递增 `Cargo.toml`、`pack.json` 与 `package.json` 的 `version`（保持一致），提交并推送 `main`。
2. 创建并推送标签，例如 `git tag v0.1.3 && git push origin v0.1.3`。
3. 仓库自带 `.github/workflows/release.yml` 会自动测试、校验标签与版本一致，并发布正式（非 Draft/Prerelease）Release，上传 `astudio-<version>-wasm32-unknown-unknown.zip` 及 `.sha256`。也可以本地运行 `node scripts/pack.mjs` 后用 `gh release create` 手动发布。

## 维护者文档

仓库根目录的 [AGENTS.md](./AGENTS.md) 记录了移植来源上游仓库与精确 commit、函数级对照表、沙箱契约差异和后续同步上游改动的步骤。

## 6. 许可与来源说明

- 登录、账号归一、协议转换和 SSE 处理框架基于官方 [Agent2Providers](https://github.com/ProvidersPlugin/Agent2Providers)（AGPL-3.0-only，提交 `06f39dd8b81ffddc7bb4892c68c6e7eda00cdd4e`）。
- 模型目录补位、请求头与 uid 规则、新计费迁移、NO_ORDER 错误分类、GRANT 流水签到与双积分池用量逻辑移植自 [magpie-community/plugins · packages/astudio](https://github.com/magpie-community/plugins/tree/main/packages/astudio)（MIT，见 `licenses/MAGPIE-MIT.txt`）。
- 本插件整体按 **AGPL-3.0-only** 发布（见 `LICENSE` / `licenses/AGPL-3.0.txt`）。
- 风险提示：非官方集成，协议与凭据来自桌面客户端行为，上游可能随时变更；请自行承担账号风控风险，仅用于个人正常账号，不用于批量或滥用场景。
