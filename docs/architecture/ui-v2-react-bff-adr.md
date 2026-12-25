# ADR: HumanAgent UI V2 转向 React 19 + Rust BFF 架构与分阶段迁移路线图

- 状态：Accepted（设计共识已锁定，尚未进入代码实施）
- 决策日期：2026-12-24
- 适用范围：共享 Web UI、Rust BFF/CQRS 契约边界、5 端原生薄壳、双层质量门禁、`crates/ha-ui` 退役清单与绞杀者迁移路线图
- 非目标：不改动任何现有原生薄壳的系统能力边界；不引入新的多端 UI 渲染引擎（Flutter / React Native / Tauri）

---

## 1. 决策摘要（Q1–Q8 最终共识）

| 决策节点 | 最终结论 | 关键约束 / 修正项 |
| --- | --- | --- |
| Q1 平台矩阵与原生职责 | 固化：保持 5 端全覆盖（Web + macOS + iOS + Android + 鸿蒙），原生薄壳仅承载系统级能力 | 悬浮球、菜单栏、通知、OTA、本地 daemon 启停、系统分享留在原生层；主体 UI 100% 共享一套 Web 前端 |
| Q2 + Q4 后端 BFF / CQRS 强收口 + `ts-rs` | 固化：Rust + AppSDK 专注后端内核与权威投影，通过 `ts-rs` 导出强类型 ViewModel | 补齐 `crates/ha-ui/build.rs` G2/G3 门禁的替代测试（BFF ViewModel 快照测试 + 前端静态 lint 门禁） |
| Q3 前端技术栈 | 固化：React 19 + TypeScript（strict）+ Vite + Tailwind CSS + Radix/shadcn + Zustand + `@tanstack/react-virtual` | 选型理由如实锚定“生态成熟度与视觉打磨/AI 迭代效率”，而非运行时 DOM 上限；绑定强制流式性能契约 |
| Q5 薄壳与产物分发 | 固化：保留现有 4 个薄原生壳与 Protocol V1 桥接；构建产物随仓提交以保障无 Node 可编译 Rust/Xcode | 补生成物一致性 gate；iOS `file://` 离线回落采用 `vite-plugin-singlefile` 独立单文件构建 |
| Q6 双层质量门禁 | 修正后固化：后端严守 AppSDK + `ha-compile-gate` + `ts-rs` diff gate；前端启用 `tsc` + Biome + 分层体积预算 + 单一传输层约束 | 放弃单一 200KB 预算，改为首屏关键路径 `<= 150 KB gzip`、重型能力懒加载、总包上限 `<= 450 KB gzip` |
| Q7 视觉与交互范围 | 固化：沿用现有 V2 信息架构、三主场景与暗亮双主题语义，适度增强微动效、代码高亮/Diff 与移动端手势抽屉 | 必须完成 `ui-semantic-table.json` 到 CSS Variables / Tailwind `@theme` 的 1:1 映射与计算样式 parity 断言 |
| Q8 绞杀者迁移与切流 | 修正后固化：稳定路径保留 `/v2/` 不改名，`/v3/` 仅作开发预览；按行为契约重写 E2E 并双栈双跑；保留 1 个稳定版本回滚窗口后再删 `crates/ha-ui` | 旧测试按“保留 / 重写 / 退役”三分；`crates/ha-ui` 删除绑定完整 10 项退役清单 |

---

## 2. 已核验现状基线与病因修正

### 2.1 代码与产物体量基线

- `crates/ha-ui`：Workspace 独立成员，零反向 Cargo crate 依赖。`crates/ha-ui/src/` 共 46 个 `.rs` 文件、30,790 行（另有 `build.rs` 175 行、`tests/` 8 个文件 1,803 行、`tokens/ui-v2.styles.base.css` 1,808 行）：
  - `store.rs`：3,842 行
  - `live_sync/`：8 个文件、7,392 行
  - `chips/`：8 个文件、9,411 行
  - `micro_chips/`：14 个文件、4,097 行
  - `ops/`：12 个文件、4,320 行（含 `markdown_diff_op.rs` 1,596 行、`task_fsm_gate_op.rs` 983 行）
- `docs/ui/v2/` 现有构建产物：
  - `ha_ui.wasm`：1,591,701 B（约 1.59 MB）
  - `index.html`：2,633 行 / 112,710 B（含手写内联 JS 运行时、滚动锚点、SSE 与 DOM patch 调度）
  - `styles.css`：1,835 行 / 196,681 B
- `clients/` 现有薄壳体量：
  - `clients/macos/`：342 行 Swift
  - `clients/ios/`：334 行 Swift + 重复随仓提交的 `Resources/OfflineUI/` 副本
  - `clients/android/`：1,959 行 Kotlin（含悬浮球、通知与 OTA 更新）
  - `clients/harmony/`：1,380 行 ArkTS（含 `entry/src/main/ets/` 下悬浮球与系统分享）
  - `clients/shared-bridge/bridge.js`：237 行 JS（Protocol V1 桥接契约）
- `ts-rs` 现状：全仓零使用，属于全新引入依赖。
- 耦合基线：`crates/ha-config/src/chip_registry.rs` 存在 22 条指向 `ha-ui` 的 L0/L1/L2 注册行。

### 2.2 病因表述修正（避免错误归因）

现有 1.59 MB 产物体积和交互卡顿，根因不是 WebAssembly 机制本身，而是：

1. 在 Rust 内手工拼接 HTML 字符串，再经手写 JSON C-ABI 传给 2,633 行内联 JS 做大块 `innerHTML` 替换与手动滚动锚点补丁。
2. 在前端侧重复维护了约 1.2 万行的状态同步、客户端 Store、策略规则表与自定义 Markdown/Diff 渲染逻辑。

如果在 TypeScript 中继续做整块 `innerHTML` 替换，运行时依然会同样卡顿。切换到 React 19 + Vite 后，性能收益来自组件级增量更新、虚拟列表、rAF/SSE 批处理与按需懒加载，而不是“换语言自动变快一个量级”。

---

## 3. 目标系统架构

### 3.1 五端薄壳与 Protocol V1 桥接契约（Q1 + Q5）

- 保持 Web、`clients/macos`、`clients/ios`、`clients/android`、`clients/harmony` 五端薄壳矩阵不变，零原生 UI 重写。
- 原生壳唯一职责：悬浮球、菜单栏、原生通知、应用内 OTA、本地 `humanagent-rs` daemon 启停、系统分享入站与离线首屏回落。
- 保留 `clients/shared-bridge/bridge.js` 与 `clients/shared-bridge/contract-vectors.v1.json` 作为 Protocol V1 契约真源，在前端收口为强类型模块 `web/src/bridge/protocol-v1.ts`。
- 补充桥接契约一致性校验：macOS（`ContractVectorTests.swift`）、iOS（`IOSContractVectorTests.swift`）与 Android（`ContractVectorTest.kt`）已存在契约向量测试；TS 与 HarmonyOS 侧的契约向量测试为 Phase 0 新增。CI 校验 `contract-vectors.v1.json` 在上述全部端通过同一组输入输出向量，覆盖 `notify`、`switchEndpoint`、`openEndpointPicker`、`openExternal`、`restartLocalDaemon` 等全部命令面。

### 3.2 真 Rust BFF / CQRS 唯一 PDP 与 `ts-rs` 契约（Q2 + Q4）

- 架构原则：前端零业务规则，所有业务态裁决统一留在 Rust 后端（`ha-types` / `ha-server`），前端仅维护本地瞬时交互态（草稿、抽屉开关、滚动位置、选中项、主题/Debug 开关）。
- 需从 `crates/ha-ui` 收口回后端的策略表与投影逻辑：
  - `task_fsm_gate_op.rs` 中的状态与重试可见性规则
  - `SPACE_PROJECT_HEADER_STATE_TABLE`、`SPACE_ROLE_HEADER_STATE_TABLE`
  - `LIVE_JOURNAL_TRANSIENT_STEP_TABLE`
  - `V2_PROVIDER_EFFECTIVE_*_TABLE`（有效路由、Effort、Fallback）
  - `COMPACT_CARD_*_TABLE` 与 `AGENT_ROLE_DISPLAY_TABLE` 投影输出
  - 各场景可用动作掩码（Action Availability Mask），前端仅按后端返回渲染按钮与禁用态
- `ts-rs` 引入与防漂移机制：
  - 在 `Cargo.toml` / `crates/ha-types/Cargo.toml` 中按固定版本引入 `ts-rs`（如 `ts-rs = "10"`，置于可选 feature `ts-export` 或测试目标下，避免污染生产构建）。
  - 导出目录设为只读生成物：`web/src/contract/generated/`（禁止手工编辑）。
  - CI 防漂移门禁：`cargo test -p ha-types --features ts-export export_bindings && git diff --exit-code web/src/contract/generated/`。
- SSE 增量契约：
  - 将 `sinceSeq` 追平与 `Gap -> resync` 增量事件信封纳入 `ts-rs` 导出的强类型契约。
  - 前端传输层（`web/src/transport/`）仅负责连接管理、断线重连与收到 `Gap` 后触发快照重拉，禁止在前端做业务状态对账或启发式补偿。
- `crates/ha-ui/build.rs` G2 / G3 门禁的机器化替代：
  1. 后端层：在 `ha-types` / `ha-server` 增加 BFF ViewModel 快照测试与 `appsdk_table_engine` 投影契约测试，锁死角色分类、头部状态与瞬态重试步骤语义。
  2. 前端层：在 `scripts/quality-gates.mjs` / Biome 规则中增加静态检查，禁止 `web/src/transport/` 之外出现裸 `fetch` / `EventSource`，并禁止在 `web/src/` 中出现手写 role-kind、header 状态文本覆盖或 retry step 分支判断。

### 3.3 前端技术栈、如实选型理由与强制流式性能契约（Q3）

- 源码目录：`web/`。
- 技术栈：React 19 + TypeScript（strict）+ Vite + Tailwind CSS + Radix/shadcn 无障碍原语 + Zustand + `@tanstack/react-virtual`。
- 选型理由（诚实表述）：选择 React 19 不是因为它的运行时 DOM 性能上限最高（若纯比微基准与原生细粒度信号上限，SolidJS + Kobalte/Ark UI 更优），而是因为在同时追求美观度、动效细节、移动端手势抽屉、代码高亮/Diff 组件生态与人工/AI 协作打磨效率时，React + Radix/shadcn 的综合ROI 最高。
- 强制流式性能契约（React 19 维持 60–120fps 的硬前提，缺一不可）：
  1. BFF 侧 SSE 合并窗口：服务端按 30–50ms 窗口合并增量 token delta 后下发。
  2. 客户端 `requestAnimationFrame`（rAF）批处理：收到 SSE 块后入队，按帧批量提交 Zustand 更新，禁止每个 raw token 触发一次 React render。
  3. 消息级 `React.memo` 与窄 selector：已收敛历史消息不因尾部流式更新触发重渲染。
  4. 增量/块级 Markdown 解析：仅重新解析当前变更的末尾块，禁止每 token 全量重解析整条消息或整条会话。
  5. 虚拟列表与绘制隔离：使用 `@tanstack/react-virtual` 虚拟化消息流并配合 CSS `content-visibility: auto`。
- 分层产物体积预算（替代不现实的单一 200KB 限制）：
  - 首屏关键路径（入口 HTML + 核心 JS + 基础 CSS）：`<= 150 KB gzip`。
  - 重型特性（代码语法高亮、Diff 视图、双层设置面板、媒体灯箱）：经动态 `import()` 懒加载为独立异步 chunk。
  - 全部 chunk 汇总上限：`<= 450 KB gzip`。
  - 备选方案记录：若前端语法高亮语言包持续逼近预算上限，可将 Markdown/代码高亮渲染留在 Rust BFF（复用现有 `markdown_diff_op` 语义），但必须同时定义严格 CSP、HTML 清洗策略与信任边界（不得将未经清洗的模型输出直接注入 DOM）。

### 3.4 iOS 离线回落（高风险缓解）与产物一致性门禁（Q5）

- 已核验风险：`clients/ios/Sources/HumanAgentIOSApp/IOSWebShellViewController.swift` 第 58–63、110–112 行在未配对或远端不可达时调用 `webView.loadFileURL(offlineIndex, allowingReadAccessTo: offlineIndex.deletingLastPathComponent())`。在 `file://`（`origin = null`）下，Vite 默认产出的 ESM `<script type="module">` 与相对路径 `fetch` 会被 WKWebView CORS 拦截导致白屏。
- 双产物构建策略：
  1. 在线服务端包（`docs/ui/v2/`）：标准 Vite code-split ESM 产物 + `ui-version.json` + `<meta name="ha-ui-build-id">`。Vite `index.html` 模板必须保留 `<meta name="ha-ui-build-id" content="__HA_UI_BUILD_ID__" />` 占位符（或由 `sync-client-ui.mjs` 统一注入），并生成 16 位小写十六进制 `buildId`（匹配 `^[0-9a-f]{16}$`），确保 `--write-manifest` 与 E2E 校验通过。
  2. iOS 离线配对包（`clients/ios/Sources/HumanAgentIOSApp/Resources/OfflineUI/index.html` + `ui-version.json`）：专用 `vite-plugin-singlefile` 自包含单文件构建（内联脚本与 CSS、零外链请求、零运行时 `fetch` 本地文件），保证在不修改 iOS Swift 壳的前提下正常离线启动。若未来需要把完整应用（含多路由/懒加载 chunk）离线化，再评估升级为 `WKURLSchemeHandler`。
- `ui-version.json` 版本字段目标值（切流时）：
  - `uiVersion`：`"2.1.0-react"`
  - `apiVersion`：`"1.1.0"`
  - `compatibleApiRange`：`">=1.0.0 <2.0.0"`（与 `BACKEND_COMPATIBLE_UI_API_RANGE` 保持一致，确保 OTA 校验通过）
- 阶段硬验收：将“iOS 无网冷启动进入配对首屏且无控制台错误”列为独立验收项。
- 生成物一致性门禁：
  - `web/pnpm-lock.yaml` 必须随仓提交。
  - CI 执行 `pnpm --dir web install --frozen-lockfile && pnpm --dir web build && node scripts/sync-client-ui.mjs --write-manifest && git diff --exit-code docs/ui/v2 clients/ios/Sources/HumanAgentIOSApp/Resources/OfflineUI`。
  - 显式验证 `cargo build --release --bin humanagent-rs` 在无 Node/pnpm 环境下依然可直接通过。

### 3.5 主题 Token 1:1 映射与视觉 Parity（Q7）

- 以 `crates/ha-ui/tokens/ui-semantic-table.json` 为唯一语义真源（16 个 `roleTokens`、6 个 `codeSyntaxTokens`、14 个 `stateColors`，暗亮双套色板，含 `dark.bg = #0d0f11` 即 `rgb(13, 15, 17)`）。
- 迁移时将该 JSON 上移为共享设计源（如 `web/tokens/ui-semantic-table.json`），通过构建脚本生成 CSS Variables，并映射入 Tailwind `@theme`，禁止凭经验手抄色值。
- 保留计算样式 parity 断言（例如暗色背景必须精确等于 `rgb(13, 15, 17)`、`data-theme` 切换生效、禁用蓝系硬编码色值校验）。

---

## 4. 现有测试套件三分分类（Q8 验收口径）

`tests/e2e/v2-ui-empirical.mjs`（643 行）及 `tests/ui/` 下 11 个测试文件深度绑定旧 WASM 与手写 DOM/CSS，不能原封不动作为新架构切流条件。统一拆分为三类：

| 分类 | 范围 | 处置方式 |
| --- | --- | --- |
| 保留（与实现无关） | `tests/ui/client-bootstrap-contract.test.mjs`、`tests/ui/harmony-client-contract.mjs`；`tests/e2e/v2-ui-empirical.mjs` 中隔离 daemon 启动、零宿主工作区泄漏、`/` 重定向 `/v2/`、`ui-version.json` 的 `no-store`/semver/16 位 `buildId`、零 `pageerror` | 保持原样并持续作为切流与日常门禁 |
| 重写（行为契约 + 双栈双跑） | 从 `tests/e2e/v2-ui-empirical.mjs` 提取行为清单（暗亮主题切换与 `rgb(13, 15, 17)`、流式跟随与滚动锁定、内联审批、侧栏层级与角色分类、tab 切换、debug 开关、离线配对、抽屉交互、禁用蓝系色值）；`tests/ui/v2-ui-refresh-contract.test.mjs`、`tests/ui/v2-sidebar-hierarchy-blackbox.test.mjs`、`tests/release/multi-client-wasm-sync.test.mjs` | 使用语义化 `role` / `aria-label` / `data-testid` 重写 Playwright 行为套件，迁移期同时跑旧 `/v2/` 与新 `/v3/` |
| 退役（WASM C-ABI 专属） | `tests/ui/v2-codex-icons-blackbox.test.mjs`、`tests/ui/v2-live-connection-state-blackbox.test.mjs`、`tests/ui/v2-live-stream-turn-blackbox.test.mjs`、`tests/ui/v2-session-dock-composer.test.mjs`、`tests/ui/v2-sidebar-role-taxonomy-blackbox.test.mjs`、`tests/ui/v2-transient-retry-error-blackbox.test.mjs`、`tests/ui/v2-wasm-behavior-blackbox.test.mjs`，以及 `v2-ui-empirical.mjs` 中 `\0asm` 魔数与 `>= 50KB` 断言 | 随 `crates/ha-ui` 退役一并删除，由后端 BFF ViewModel 测试 + 新 Playwright 行为套件完全替代 |

切流硬条件：新行为契约套件全量通过（含 iOS 离线冷启动与双栈 parity），且旧套件中“保留”类别全部通过。

---

## 5. `crates/ha-ui` 完整退役清单（逐文件耦合与替代校验）

删除 `crates/ha-ui` 前，必须逐项完成以下 10 处解耦并验证替代门禁生效：

| # | 文件 / 位置 | 当前耦合 | 替代方案与验收校验 |
| --- | --- | --- | --- |
| 1 | `Cargo.toml` | workspace member 包含 `crates/ha-ui` | 移除成员；验证 `cargo check --workspace` 与 `cargo build --release --bin humanagent-rs` 通过 |
| 2 | `crates/ha-config/src/chip_registry.rs` | 22 条 `owner: crates/ha-ui/...` 的 L0/L1/L2 注册行 | 删除对应 22 条记录；通过 `tests/release/chip-netlist-strict.test.mjs` 与 `appsdk verify .` |
| 3 | `crates/ha-runtime/tests/compile_gate_contract.rs`（第 20、97–98 行） | 通过 `#[path = "../../ha-ui/build.rs"]` 直接编译 `ha-ui/build.rs` 做契约测试 | 移除对 `ha-ui/build.rs` 的引用，改为校验 BFF 投影契约与前端静态门禁 |
| 4 | `crates/ha-ui/build.rs`（G2/G3 门禁） | 编译期禁止手写 role-kind、header 状态覆写与 retry 策略 | 由后端 BFF ViewModel 快照/表测试 + 前端 Biome/quality-gates 静态检查补位 |
| 5 | `crates/ha-server/src/routes/ui.rs::verify_ui_bundle`（第 93 行） | 硬编码校验 `v2/ha_ui.wasm` 存在（`ui-version.json` 已有扁平 `bundleAssets` 字段，键为 `index.html / styles.css / ha_ui.wasm` + `bytes`） | 改为按现有 `bundleAssets` 字段扩展支持嵌套相对路径（如 `assets/index-<hash>.js`）并逐项校验完整性；继续保留 `uiVersion`、`apiVersion`、`compatibleApiRange`、`buildId` 与 `<meta name="ha-ui-build-id">` 双向兼容校验（`verify_ui_bundle` 仅覆盖 `v2/`） |
| 6 | `crates/ha-server/src/daemon/ota_upgrade.rs`（第 627 行） | 硬编码校验 `v2/ha_ui.wasm` 文件大小 | 改为按 `bundleAssets` 清单逐文件校验存在性与体积下限（仅覆盖 `v2/`，不包含 `/v3/`） |
| 7 | `crates/ha-server/src/node_proxy/http_proxy.rs`（第 522–537 行） | 硬编码同步 `["index.html", "styles.css", "ha_ui.wasm"]` | 改为先读取远端 `ui-version.json` 的 `bundleAssets` 列表再按清单写盘同步；必须对远端键名做严格路径校验（仅允许规范相对路径，拒绝 `..` 越界段与绝对路径）以防目录穿越 |
| 8 | `crates/ha-server/src/lib.rs`（第 1503–1531 行） | OTA 单测硬断言 `v2/ha_ui.wasm >= 50_000` | 更新单测为清单驱动校验 + `ha-ui-build-id` meta 校验 |
| 9 | `scripts/sync-client-wasm-ui.mjs` 与 `tests/release/multi-client-wasm-sync.test.mjs` | `CORE_ASSETS` 含 wasm 且硬禁 `docs/ui/v2` 出现 `.js/.mjs` | 重构为 `sync-client-ui.mjs`：按清单同步在线 Vite 包与 iOS singlefile 离线包，执行分层 gzip 预算与构建哈希校验 |
| 10 | `AGENTS.md`、`clients/README.md`、`package.json`、`.agents/skills/verify-humanagent/` | 描述与脚本以 `ha-ui` WASM 为前提 | 同步更新架构说明、验收命令与双层门禁入口 |

---

## 6. 分阶段迁移路线图（稳定 `/v2/` URL + `/v3/` 预览 + 单版本回滚窗口）

URL 决策：不更换对外稳定路径，继续保留 `/v2/`（代表产品代际 V2，而非实现语言），通过 `ui-version.json` 的 `buildId` 与 `uiVersion` 区分 WASM 实现与 React 实现，避免四端原生壳改 URL 和重新提审。`/v3/` 仅用于迁移期间的开发预览与双栈对比，且 `/v3/` 不进入 OTA UI bundle 与 `verify_ui_bundle` 校验范围。

### Phase 0：契约与治理底座

- 引入 `ts-rs`（独立 feature `ts-export`），建立只读 `web/src/contract/generated/` 与 CI diff 校验。
- 将 `verify_ui_bundle`、`ota_upgrade.rs`、`http_proxy.rs`、`sync-client-ui` 升级为基于既有 `bundleAssets` 字段的嵌套相对路径校验（支持 `assets/index-<hash>.js` 等），且同时兼容旧 WASM 包与新 Vite 包（保持 `uiVersion / apiVersion / compatibleApiRange / buildId` 契约不变）。
- 在 `http_proxy.rs` 依据远端 `bundleAssets` 写盘前加入严格路径校验（仅允许相对路径，拒绝 `..` 与绝对路径）。
- 新增 TS 与 HarmonyOS 侧的 Protocol V1 `contract-vectors.v1.json` 契约向量测试（macOS / iOS / Android 已有测试保持绿灯）。
- 退出标准：旧 `/v2/` 行为零变化；manifest 双格式校验与路径穿越拒绝单测全绿；`ts-rs` 空导出漂移门禁与五端契约向量测试就绪。

### Phase 1：后端 BFF ViewModel 收口与 G2/G3 替代测试

- 将状态表、角色/头部状态投影、Provider 有效路由表、瞬态重试步骤规则与动作掩码收口至 `ha-types` / `ha-server`。
- 提供结构化 BFF ViewModel 查询端点与带 `sinceSeq / Gap -> resync` 的强类型 SSE 信封，服务端启用 30–50ms delta 合并窗口。
- 编写后端 ViewModel 快照测试与 `appsdk_table_engine` 投影契约测试，正式替代 G2/G3 对前端的约束责任。
- 退出标准：所有 UI 渲染所需裁决字段均可从 BFF 响应直取，无需前端推导；`web/src/contract/generated/` 与后端结构一致。

### Phase 2：`web/` 脚手架、Token Parity、iOS 单文件离线包与行为测试

- 初始化 `web/`（React 19 + TS strict + Vite + Tailwind CSS + Radix/shadcn + Zustand + `@tanstack/react-virtual` + Biome），提交 `web/pnpm-lock.yaml`，并在 `index.html` 模板中保留 `<meta name="ha-ui-build-id" content="__HA_UI_BUILD_ID__" />` 占位符。
- 建立 `ui-semantic-table.json` -> CSS Variables -> Tailwind `@theme` 自动映射。
- 为 `crates/ha-server/src/routes/ui.rs:365`（`serve_ui_fallback`）补齐 `v3/` -> `v3/index.html` 映射（当前仅映射 `v2/`，`v3/` 会 404）；该映射仅在 dev 开关或非 release 构建生效，且 `/v3/` 不进入 OTA UI bundle。
- 配置双构建输出：在线 code-split 包挂载 `/v3/` 预览路由；iOS 离线单文件包（`vite-plugin-singlefile`）产出至临时或目标 `OfflineUI`。
- 落地第 4 节“重写”类别的 Playwright 行为契约套件，并在旧 `/v2/` 上先行跑通作为基线。
- 退出标准：`/v3/` 骨架渲染通过分层体积预算与 `tsc` + Biome 检查；暗亮主题计算样式 parity 断言通过；行为套件在旧 `/v2/` 基线全绿。

### Phase 3：按场景在 `/v3/` 逐项对齐

- 3a：CEO 总控 / 项目显式会话主对话流 + 侧栏空间索引 + rAF 批处理 / 消息级 memo / 增量 Markdown / 虚拟列表。
- 3b：隐式只读下钻、任务详情、内联审批卡片、代码块高亮与 Diff 查看器（动态 `import()` 懒加载）。
- 3c：项目/全局面板、双层设置、Provider 与 MCP 选择器。
- 3d：离线节点配对首屏、iOS `file://` 无网冷启动验证、Android/鸿蒙悬浮球唤起与入站分享联调。
- 退出标准：3a–3d 在 `/v3/` 全部通过行为契约套件、分层体积预算（首屏 `<= 150 KB gzip` / 总包 `<= 450 KB gzip`）与 iOS 无网冷启动实测。

### Phase 4：稳定 `/v2/` 切流与单版本回滚窗口

- 保持 URL `/v2/` 不变，将 `docs/ui/v2/` 与 `clients/ios/Sources/HumanAgentIOSApp/Resources/OfflineUI/` 切换为新 Vite 构建产物，同步更新 `ui-version.json`（目标值：`uiVersion: "2.1.0-react"`、`apiVersion: "1.1.0"`、`compatibleApiRange: ">=1.0.0 <2.0.0"`，以及 16 位小写十六进制 `buildId`）。
- 保留 `crates/ha-ui` 源码与旧构建能力至少 1 个稳定 OTA 发布周期。回滚操作定义为：直接恢复上一 `buildId` 的已提交产物或切回上一 OTA 回滚包，无需重新构建。
- 退出标准：新行为套件全量通过；“保留”类别旧测试全量通过；生成物一致性 gate 绿灯；Web、macOS、iOS、Android、鸿蒙真机完成一轮 OTA 与核心路径验收且无回滚需求。

### Phase 5：`crates/ha-ui` 彻底退役

- 按第 5 节 10 项退役清单逐项清理并删除 `crates/ha-ui`。
- 移除 `/v3/` 预览路由与旧 WASM 兼容分支。
- 删除第 4 节中 7 个退役 WASM 测试文件。
- 退出标准：`cargo build --release --bin humanagent-rs` 在无 Node 环境独立编译通过；全量 CI、双层门禁与 `appsdk verify .` 全绿；`AGENTS.md` 与 Skill 文档同步更新完毕。

## 8. 实施修订（2026-12-24）：新旧共存与动态切换

经用户确认，将原 Phase 1–4 的切流方式调整为「新旧双版本共存 + 用户验收后再退役旧版」，其余决策不变：

- **双版本同时服务**：只要 `docs/ui/v3/index.html` 存在，release 构建的守护进程也同时提供 `/v2/`（旧 WASM）与 `/v3/`（React）两套界面，共用同一 daemon 与同一套 API/数据；不再把 `/v3/` 限制在 debug 构建。OTA UI bundle 与 `verify_ui_bundle` 仍只打包/校验 `v2/`（`docs/ui/v3` 不进 OTA）。
- **动态切换 API**：新增 `GET/PUT /api/ui/mode`（`{"mode":"legacy"|"next"}`），返回 `{ok, mode, active, available:{legacy,next}}`；选择持久化到 `<data_root>/ui-mode.json`（tmp+rename 原子写）。非法 mode 返回 400；`mode=next` 但未安装 `/v3/` 返回 400。`/` 按所选 mode 302 跳转到 `/v3/` 或 `/v2/`，所选 bundle 缺失时自动回退到另一个已安装 bundle。路由权限在 `route_permission_table` 中登记为 `allow`（`http_client/http_gateway`）。
- **旧版切换入口**：当 `/v3/` 可用时，服务端对 `/v2/index.html` 响应注入右下角悬浮按钮「切换到新版 UI」（`<script id="ha-ui-variant-switcher-script">` 创建 `<button id="ha-ui-variant-switcher">`，幂等注入，`no-store`；仅对 `Accept` 含 `text/html` 的浏览器导航注入，OTA UI bundle 同步等非 HTML 客户端拿到与 `ui-version.json` 字节一致的原始资源），点击后 `PUT /api/ui/mode {mode:"next"}` 并跳转 `/v3/`；`/v3/` 页面不注入。新版在设置页提供「切回旧版 UI（/v2/）」与新旧状态卡。
- **React 新版范围（预览）**：`web/`（Vite + React 19 + TypeScript + Tailwind v4 + zustand）构建到 `docs/ui/v3/`，`web/scripts/gen-tokens.mjs` 从 `crates/ha-ui/tokens/ui-semantic-table.json` 生成 `tokens.generated.css` 保证语义 token 1:1 一致；`web/scripts/build.mjs` 生成 16 位 hex `buildId`、替换 `index.html` 的 `__HA_UI_BUILD_ID__` 并写 `ui-version.json`（`uiVersion: 2.1.0-react`、`apiVersion: 1.1.0`、`compatibleApiRange: >=1.0.0 <2.0.0`、`variant: next`、`bundleAssets`）。首屏产物 JS 111.2 KB gzip + CSS 7.4 KB gzip ≈ 118.6 KB gzip，满足 ≤150 KB 预算。已覆盖：Agent 会话流（SSE 实时 + 任务结论卡片 + live 轨迹）、消息发送、任务板与泳道筛选、任务详情抽屉、审批中心（批准/拒绝）、设置（版本切换/主题/守护进程信息）；其余高级模块仍在旧版 UI 操作。
- **验证**：`cargo test -p ha-server --lib` 相关 14 项通过（含 `ui_mode_switch_coexists_between_legacy_v2_and_react_v3` 全链路 router 往返）；新增 Playwright E2E `tests/e2e/v3-ui-coexist-switch.mjs` 7 项断言（`/`→`/v2/` 注入按钮 → 点击切 `/v3/` → 发消息得结论 → 任务板/审批/设置渲染 → 主题切换 → 设置页切回 `/v2/` → 非法 mode 400）。
- **后续退役（待用户验收后）**：确认新版无问题后，按第 5 节清单删除 `crates/ha-ui`、`docs/ui/v2`、`/v2/` 兼容分支及注入逻辑，`/` 固定跳转 `/v3/`，并移除 `/api/ui/mode` 切换 API（保留固定版本 manifest）。
