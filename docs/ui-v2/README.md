# HumanAgent UI V2 架构与芯片化重构规范（`crates/ha-ui` · 纯 Rust WASM）

> **定案基线**：基于 `origin/main`（`c3c64944c`），对应全功能自包含交互与图标规范原型 [`docs/ui-v2/prototype.html`](./prototype.html)。
> **核心目标**：以 **`crates/ha-ui`（纯 Rust → WebAssembly + 原子 CSS + 内联矢量 SVG）** 整体替换现有 `docs/ui/` 下 **87 个手写 `.js` 文件（43,342 行 JS）** 与 335 KB 膨胀样式表；按照 **「先冻结共享基础算子 → 拼装共享小芯片 → 声明式组合成业务大芯片」** 的分层顺序逐芯片迁移并一次性物理删除旧 JS 层。

---

## 1. 视觉、配色语义与空间导航定案

### 1.1 颜色与状态语义（零蓝色 · 白灰主调 + 绿常红异）
1. **无彩主基调（95%+ 画面占比）**：
   - 画布底色：`#000000`（OLED 纯黑无界底，消除桌面浏览器分栏感与远程终端感）。
   - 平面层次：`#121212` / `#181818` / `#242424` 中性哑光灰分组圆角容器 + `rgba(255,255,255,0.08)` 极细分割线。
   - 文字与前景：`#FFFFFF` 纯白主文字/主线条、`#9E9E9E` 次级灰、`#666666` 辅助静默灰；激活胶囊采用 `#FFFFFF` 纯白底配 `#000000` 纯黑字。
2. **唯一双色状态微点（彻底移除蓝色点）**：
   - **绿色微点（`#22C55E`，`6px`）= 正常**：节点在线、健康执行中、探活通过、门禁绿灯、审计通过。
   - **红色微点（`#EF4444`，`6px`）= 异常 / 待拍板**：执行报错、越界写围栏拦截待批、P0/P1 严重缺陷、急停或网关离线。
   - **中性灰/纯白 = 常规静态**：普通功能入口、空闲成员、已归档记录不挂彩色点。

### 1.2 独立平面矢量图标系统（`ha_ui::icons` · 38 枚统一网格）
- 全量废除混杂的文本符号与第三方杂乱图标，统一采用 `20×20` 几何网格、`1.5px~1.65px` 纯白圆角前景 + `#242424/#8E8E8E` 平面灰层 + 右下角按需叠加 `r=2.05` 绿/红语义微点（完整矢量路径真源见 `prototype.html` 中 `HA_ICON_PATHS`）：
  1. **App 品牌主标与四角核心图标（6 枚）**：`app_mark`（深灰圆角方底座 + 纯白双立柱灰桥 `H-Node` + 绿/红核心点）、`ceo_home`、`space_menu`、`voice_wave`、`pulse_ckpt`、`bento_grid`。
  2. **Agent 工具调用小图标（10 枚，与 `crates/ha-config/src/tool_display_table.rs` 1:1 绑定）**：`tool_bash`（命令执行）、`tool_read`（文件读取）、`tool_edit`（代码消融 Diff）、`tool_search`（全局检索/AST）、`tool_browser`（`nn-browser` 视口采样）、`tool_media`（图像/相册流直出）、`tool_subagent`（派发 SubWorker）、`tool_audit`（独立 Auditor / `ReviewReceipt`）、`tool_memory`（记忆与存档）、`tool_guard`（权限围栏拦截 + 红点）。
  3. **项目空间 10 面板 & 全局 4 视图图标（12 枚）**：`p_board`、`p_graph`、`p_design`、`p_overview`、`p_bugs`、`p_tickets`、`p_members`、`p_patrol`、`p_browser`、`p_inbox`、`p_memory`、`p_stats`。
  4. **端侧连接、远端服务器与交付动作图标（10+ 枚）**：`net_tailscale`、`net_lan`、`net_relay`、`net_local`、`sys_account`、`sys_host`、`sys_provider`、`sys_qqbot`、`sys_gear`、`sys_ota`、`act_folder`、`act_pin`、`act_rerun`、`act_copy`、`act_share`、`deliv_md`。

### 1.3 四角入口、默认 CEO 主页与双层系统配置拓扑
1. **默认主页 = `CEO 全局总控会话 (global:ceo)`**：启动或点击底栏左键即回 CEO 主页。
2. **左上角（`=`）= 空间与跨机项目切换层**：顶部含账号连接入口与全局一键暂停/恢复；下方切换全局视图与置顶/跨机项目（切入项目即进入该项目交互 Agent 对话流）。
3. **右上角胶囊（`[ 波形 | • CEO | ⚙ ]`）**：
   - `波形`：语音直通当前会话；
   - `• CEO`：拉出全项目 Ticket 批量勾选审批收件箱 + 纵向三层 Checkpoint 回溯树（含废弃分支失败教训）；
   - `⚙`：**常驻一级全局系统配置入口**，严格拆为双层：
     - **第 1 层：`1. App 端 · 连接与账号`（客户端本地持久化）**：Tailscale 组网 IP / 局域网本地 IP / ZTerm 中继网关 / 本机回环一键切换与自定义地址探活、`Bearer Token` 与 401/403/重定向自检、ZTerm 统一登录账号及远端目标主机切换、App 版本更新检查。
     - **第 2 层：`2. 远端 · 服务器与 Provider`（所连远端 `humanagent-rs` 配置）**：Provider 池（Codex OAuth / AGY / Pi）与角色路由（`Auditor` 独立模型强隔离锁定 + `config.toml` 项目覆盖）、`0600` QQ Bot 网关、远端宿主机 TCC 与沙箱写围栏、低功耗模式与无暴力 OTA 热更新及 LKG 双备份原子回滚。
4. **下方多态抽屉（手机半屏/全屏阻尼抽屉 ↔ 桌面宽屏右侧同源停靠栏）**：承载项目内 `Board`、`Graph`、`Design`、`Overview`、`Bugs`、`Tickets`、`Members`、`Patrol`、`Browser`、`Inbox` 全部 10 个面板及全局 4 视图，上方对话不中断。

---

## 2. 三层芯片化消融架构：共享基础算子 → 共享小芯片 → 业务大芯片

现有 `docs/ui/` 之所以膨胀到 **87 个 JS 文件 / 43,342 行**，核心症结在于各视图与面板各自独立实现了 DOM 拼接、Fetch/401 容错、折叠与多选状态、弹窗开关、状态过滤和交付卡片渲染。UI V2 在 `crates/ha-ui` 中强制收敛为三层无旁路架构：

### 2.1 Tier 0 — 12 个共享基础算子（`crates/ha-ui/src/ops/`，先写完并冻结单测）

| 算子编号与模块 | 职责与统一收敛能力 | 直接消融替代的旧 JS 独立实现 |
| :--- | :--- | :--- |
| `O01 dom_signal_op` | 细粒度响应式信号 `Signal<T>` 与强类型真实 DOM/SVG 局部挂载算子（零虚拟 DOM Diff 开销，零整树 `innerHTML` 重刷闪烁） | `dom-events.js`, `render-guard.js`, 各 `views/*.js` 手写字符串模板 |
| `O02 icon_glyph_op` | 唯一 `ha_icon(IconId, px, DotSemantic)` 平面矢量合成算子，编译期校验 `IconId` 并直连 `ha_config::TOOL_DISPLAY_TABLE` | 散落在 30+ 文件中的内联 SVG/Unicode 符号与 `button-style.js` |
| `O03 http_op_client` | 强类型 `/api/op/<domain>` 与 `/api/query/*` 网关算子，直接复用 `ha_config::JsonOpArgs` 与 `HTTP_UI_OP_CONTRACT_TABLE`，内置 401/403/SSO 重定向统一拦截自愈 | `api/client.js` (841L), `operators/op-table.js` (1141L), `operators/remote-auth-guard.js` (248L) |
| `O04 sse_delta_sync_op` | 单连接 SSE 增量事件流解码与基于 `seq` 的幂等状态表归并算子（直接反序列化 `ha-types` 事件结构体） | `operators/runtime-sync.js` (1032L), `operators/runtime-sync-chips.js` (903L) |
| `O05 client_bridge_op` | 跨端宿主桥接算子（`PROTOCOL_V1`）：读取 `window.__HA_CLIENT_BOOTSTRAP__`，统一向 macOS/iOS (`webkit.messageHandlers`)、Android (`HumanAgentAndroid`)、鸿蒙 (`HumanAgentHarmony`) 发送强类型 `BridgeCommand` | `api/bridge.js` (237L), `clients/shared-bridge/bridge.js` |
| `O06 endpoint_keyring_op` | 端侧 `daemonBaseUrl` 归一化（裸 IP 自动补 `:10086`）、Tailscale/LAN/Relay/Local 并发延迟探活与 `Bearer Token` 本地存取算子 | `api/node-pool.js` (293L), 各端重复的 URL 归一化脚本 |
| `O07 fold_selection_op` | 通用折叠状态表 `FoldSet<Key>` + 批量多选算子 `BatchSelection<Id>`（支持全选、按优先级选前 N 项、按组勾选） | `operators/fold-state.js` 及审批收件箱、Bugs 账本、记忆审批、工具轨迹中 7 套独立勾选代码 |
| `O08 scroll_anchor_op` | 流式输出贴底跟随 + 用户上滚阅读自动悬停锁止与历史回跳锚点算子 | `operators/chat-scroll.js` (141L), `operators/scroll-preserve.js` (101L) |
| `O09 drawer_sheet_op` | 单一声明式抽屉/侧栏投影算子（窄屏驱动底部半高/全屏抽屉与手势阻尼，宽屏零分叉映射为左右固定停靠栏） | `panel-lifecycle.js`, `mobile-select-sheet.js` 及 7 个独立 `*-modal.js` / `*-drawer.js` |
| `O10 markdown_diff_op` | 纯 Rust 安全 Markdown AST 渲染、代码块复制、Unified Diff 行级增删对比与 `/api/query/fs/raw` 免路径媒体 URL 构造算子 | `checkpoint-view.js` 渲染半部、`changes-modal.js`、`deliverable-renderer.js` 底层解析 |
| `O11 task_fsm_gate_op` | 直接复用 `ha-types` 的 `TaskSnapshot` 与内核签发的 `EnabledOp` 派生可执行动作集合与绿/红状态语义，前端零私自状态判断 | `status-selector.js` (258L), `task-tree.js` (380L), `task-activity.js` (444L), `ui-state-dag.js` (300L) |
| `O12 typed_chip_pipe_op` | Rust 编译期强类型芯片组合器 `Chip<In, Out, Effect>` 与单一声明式路由表 `UI_V2_ROUTE_TABLE`，供 `chip-netlist` 静态提取电路图 | `typed-chip.js`, `dom-action-table.js`, `ui-effect-table.js`, `ui-route-table.js` (1494L) |

---

### 2.2 Tier 1 — 10 个共享小芯片（`crates/ha-ui/src/micro_chips/`，全部复用 Tier 0 算子）

1. **`MC01 StatusSemanticChip`**（`O01 + O02`）：统一输出 `6px` 绿常/红异状态微点与黑白灰计数胶囊（取代 `status-badge.js` 及全仓散落徽标）。
2. **`MC02 PlanarGroupListChip`**（`O01 + O02`）：Codex 风格无界圆角分组列表行与开关行，被左抽屉、双层设置、Members、节点监控、Patrol 全面共用。
3. **`MC03 PillTabStripChip`**（`O01`）：顶层双段切换器（如端侧/远端双层切换）与横向胶囊标签条（12 面板无刷新速切）。
4. **`MC04 BentoGridPickerChip`**（`O01 + O02 + O09`）：双列平面图标百宝箱卡片网格，被「CEO 全局面板」、「项目 10 面板抽屉」与「左下 `+` 多模态注入头」3 处共用。
5. **`MC05 ToolTraceFoldChip`**（`O02 + O07`）：对话内工具调用小图标聚合胶囊条 + 展开态工具明细行（被 Explicit 主会话、Implicit 只读会话、Task 详情 3 处共用）。
6. **`MC06 PresentDeliverableChip`**（`O05 + O10`）：1:1 对齐后端 `PRESENT_KIND_TABLE` 9 类结构化交付（相册双列画廊、页内展开 MD、HTML 沙箱与系统浏览器移交、Changes Diff 抽屉、无框细线表、深链接），一次性统一 `present-renderer.js` 与 `deliverable-renderer.js`。
7. **`MC07 TaskActionStripChip`**（`O03 + O11`）：输入 `TaskSnapshot`，自动按 `EnabledOp` 渲染「询问交互 / 指示处理 / 查看会话 / 拓扑图 / 停止 / 验收关闭」芯片条——**流内 Live 委派区、Board 五泳道卡片、Overview、Tickets 工单 4 处共用同一小芯片**（彻底消融 `task-card.js` 889L + `task-action-chips.js` 661L + `task-action-events.js` 1172L 的三处重复！）。
8. **`MC08 BatchTriageListChip`**（`O03 + O07`）：支持按组勾选、一键勾选前 N 项（如 P0→P3 Top-5 Bug）与单次批量提交的裁决列表小芯片——**CEO 审批收件箱、Bugs 账本、记忆中心 Reviewer 审批 3 处共用**！
9. **`MC09 ProviderModelPickerChip`**（`O03 + O02`）：两步式 `Provider -> Model` 选择器 + OAuth 订阅额度胶囊 + 项目 `config.toml` 独立覆盖开关 + `Auditor` 锁定指示——**左下 `+` 注入抽屉与远端服务器 Provider 设置 2 处共用**！
10. **`MC10 EndpointAccountChip`**（`O05 + O06`）：Tailscale / 局域网 IP / ZTerm 中继 / 本机切换、自定义 IP+Token 探活及 ZTerm 账号与目标主机切换——**App 端设置抽屉与冷启动离线连接向导 2 处共用**！

---

### 2.3 Tier 2 — 7 个业务大芯片（`crates/ha-ui/src/chips/`，由共享小芯片声明式拼装）

| 大芯片模块 | 组合使用的共享小芯片 (`MC*`) | 完整承接并淘汰的旧 `docs/ui/` 模块 |
| :--- | :--- | :--- |
| **`C1 AppShellChip`**（无界四角 + 同源宽屏停靠骨架） | `MC01`, `MC03`, ` O09`, `O12` | `app.js`, `index.html` 旧双排顶栏, `ui-route-table.js`, `shell-tool.js` |
| **`C2 SpaceIndexChip`**（左上 `=` 空间/跨机树/全局急停） | `MC01`, `MC02` | `sidebar-view.js`, `sidebar-events.js`, `workspace-modal.js`, `win-tree.js` |
| **`C3 BorderlessStreamChip`**（CEO 主页 + 项目交互流 + 隐式只读流） | `MC05`, `MC06`, `MC07`, `O08` | `session-view.js`, `message-list.js`, `session-stream-chips.js`, `live-delegated-feed.js`, `present-renderer.js`, `deliverable-renderer.js`, `changes-modal.js`, `task-result-expand-chips.js` |
| **`C4 ComposerInjectChip`**（左下 `+` / Slash / 排队合并 Steer / 上下文环 / 右下语音发送） | `MC02`, `MC04`, `MC09` | `composer-bar.js`, `composer-events.js`, `composer-submit-chips.js`, `composer-provider-picker.js` |
| **`C5 CeoPulseCkptChip`**（右上 CEO 脉冲 + 批量审批 + 三层存档树 + 分层上下文） | `MC01`, `MC02`, `MC08` | `ceo-floating-ball.js`, `ceo-fab-chips.js`, `approval-inbox.js`, `session-checkpoint-drawer.js`, `checkpoint-view.js`, `debug-pane.js` |
| **`C6 ProjectGlobalPanelsChip`**（下方百宝箱 + 项目 10 面板 + 全局 4 视图） | `MC01`~`MC04`, `MC06`~`MC08` | `project-overview.js`, `board-view.js`, `board-projection-chips.js`, `members-view.js`, `graph-view.js`, `design-view.js`, `graph-design-chips.js`, `inspector-panels.js`, `inspector-panel-chips.js`, `browser-view.js`, `memory-approvals.js`, `global-dashboard.js`, `stats-view.js`, `remote-monitor-view.js`, `task-history-view.js`, `audit-workbench.js` |
| **`C7 DualLayerSettingsChip`**（右上 `⚙`：`1. App 端连接与账号` + `2. 远端服务器与 Provider/OTA`） | `MC01`~`MC03`, `MC09`, `MC10` | `settings-modal.js`, `settings-events.js`, `cluster-tab.js`, `provider-tab.js`, `oauth-panel.js`, `pool-list.js`, `role-defaults.js`, `safety-tab.js`, `permissions-events.js`, `ota-updater.js`, `vault-modal.js`, `startup-gate-modal.js` |

---

## 3. Rust WASM 视觉还原机制与跨平台多端壳（macOS / iOS / Android / 鸿蒙）方案

### 3.1 为什么纯 Rust WASM 能 100% 还原当前视觉效果？
- **不走自绘 Canvas（非 egui/iced 自绘像素），走浏览器/WebView 原生 CSS + 内联矢量 SVG + GPU 合成层**：
  `crates/ha-ui` 编译为精简 `.wasm` 后，通过 `O01 dom_signal_op` 直接创建并细粒度更新原生 HTML5 DOM 与内联 `<svg>`，样式由同一份极简原子令牌表 `ui-v2.css`（`< 25 KB`）驱动。
- 因此：`#000000` 纯黑底、`backdrop-filter: blur(20px)` 毛玻璃胶囊、38 枚矢量清晰图标、手机端 `120Hz` 硬件加速抽屉阻尼动画、原生系统输入法（九宫格/语音输入）、长按文本选词复制与桌面宽屏 CSS Grid 停靠，**视觉效果与 [`prototype.html`](./prototype.html) 100% 像素级一致**，且彻底消除了整段 `innerHTML` 重刷导致的输入框丢焦点与滚动跳动。

### 3.2 四端原生壳（macOS Swift / iOS Swift / Android Kotlin / 鸿蒙 ArkTS）怎么接？
现有仓库 `clients/` 已经采用 **Thin WebView Host + `PROTOCOL_V1` JSON 桥接**（见 `clients/macos/*.swift`、`clients/android/*.kt`、`clients/harmony/*.ets`）：
- **所有现代端侧 WebView 均原生开启硬件加速 WebAssembly JIT**：
  - **macOS & iOS（Swift + `WKWebView`）**：共用同一套 `NativeBridge.swift`（约 120 行 Swift），iOS 仅需将 `NSWindow` 换为全屏无边 `UIViewController/WKWebView` 并注入安全区 `viewport-fit=cover`。
  - **Android（Kotlin + `android.webkit.WebView`）**：复用现有 `clients/android/` 的 `NativeBridge.kt`。
  - **鸿蒙 HarmonyOS NEXT（ArkTS + `ArkWeb`）**：复用现有 `clients/harmony/` 的 `EndpointPickerBridge`（`bridge.ts`）。
- **核心升级：离线引导包 + 远端同源（消除三端壳各自手写原生“配 IP 界面”）**：
  1. 编译产物 `dist/ui-v2/`（`index.html` + `ui-v2.css` + `ha_ui_bg.wasm` + 极薄 15 行 WASM 加载引导器）一方面直接内嵌进 `humanagent-rs` 单二进制提供 Web 服务；
  2. 另一方面在打包 iOS / Android / 鸿蒙 App 时，将该静态小包同步拷入各端本地 `assets/rawfile/Bundle` 作为离线首屏：当手机尚未配置或连不上远端守护进程时，本地直接秒开同一个 Rust WASM 的 **「`1. App 端 · 连接与账号`（Tailscale / 局域网 IP / Token）」** 抽屉完成配网探活，随后通过 `client_bridge_op` 通知原生壳持久化节点并直连远端。
  3. **结论**：Swift / Kotlin / ArkTS 壳**零业务 UI、零重复状态机**，每个平台的原生壳严格控制在 ~200 行以内，只负责系统通知、相册文件选择、外部系统浏览器跳转、全局悬浮窗与 App 安装包自更新 5 项 OS 原语。

---

## 4. 分波次实施路线（严格按「先算子 → 再小芯片 → 后大芯片 → 一次性删旧 JS」）

1. **Wave UI-1（基础算子底座）**：新建 `crates/ha-ui`，实现并单测冻结 Tier 0 全部 **12 个共享基础算子（`O01`~`O12`）** 与 **38 枚平面图标表（`ha_ui::icons`）**，挂载 `/ui-v2` 并行预览路由（不影响现有 `/`）。
2. **Wave UI-2（共享小芯片层）**：基于 Tier 0 算子拼装并验证 Tier 1 全部 **10 个共享小芯片（`MC01`~`MC10`）**，确保零组件绕过 `O03/O11` 私自写请求或状态分支。
3. **Wave UI-3（主画布与四角核心大芯片）**：落地 `C1 AppShellChip`、`C2 SpaceIndexChip`、`C3 BorderlessStreamChip`、`C4 ComposerInjectChip`、`C5 CeoPulseCkptChip`（打通 CEO 主页、左上切项目、流内工具小图标与 9 类富交付、批量审批与存档树）。
4. **Wave UI-4（项目 10 面板、双层系统配置与旧 JS 全量物理清退）**：落地 `C6 ProjectGlobalPanelsChip` 与 `C7 DualLayerSettingsChip`，将默认路由 `/` 切至 `crates/ha-ui` WASM 产物，同步四端离线首屏资源包，并**一次性物理删除 `docs/ui/` 下全部 87 个旧 `.js` 文件**。
