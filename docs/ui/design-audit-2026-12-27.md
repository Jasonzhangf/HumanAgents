# HumanAgent V2 UI 设计规范审计报告

- 审计日期：2026-12-27
- 规范来源：根目录 `DESIGN.md`（Google Labs DESIGN.md 格式）
- 审计基线：`origin/main` `34c227a52`
- 规范校验：`@google/design.md@0.5.0` lint → 0 errors / 0 warnings
- 运行态抽查：Playwright 1440×900（暗色 + 浅色）与 390×844 移动端；覆盖 Session 主界面、Board、Stats、Workspaces、Settings、Search 弹层、Composer Plus 弹层、Context 抽屉
- 源码抽查：`crates/ha-ui/tokens/ui-v2.styles.base.css`、`crates/ha-ui/src/chips/space_index_chip.rs`

## 结论

**主体界面已经基本符合 DESIGN.md 的纯平面、紧凑密度规范，但存在 2 个 P0 级违规和 4 个 P1 级系统性残留。**

- 主界面、Board、Stats、Workspaces、Settings、Context 在常规桌面/移动视口下：**0 个 box-shadow、0 个渐变背景、选中态全部为中性叠加色、390px 无横向溢出**。
- 问题主要集中在近期新增的 Plan 卡、Session 行紧凑化、Context 标签与少量高层级旧规则/图标尺寸上。

## 已验证通过项

| 检查项 | 规范要求 | 实测结果 |
| --- | --- | --- |
| 主界面/Board/Stats/Workspaces/Settings/Context 阴影 | 无投影、无发光 | 0 个可见元素命中 |
| 主界面/Board/Stats/Workspaces/Settings/Context 渐变 | 无渐变背景 | 0 个可见元素命中 |
| 浅色主题阴影/渐变 | 与深色同构、无立体装饰 | 0 个命中 |
| 选中态 | 中性底色、无非中性填充/彩色描边 | 0 个异常命中 |
| 侧栏项目行 | 36px 行高、13.5px/600 项目名、17px 图标 | 36px / 13.5px / 17px，符合 |
| Board 卡片 | 7px 圆角、中性底、无边框无阴影 | 7px / 4% text 底 / 无边框无阴影，符合 |
| Stats KPI 卡片 | 7px 圆角、中性底、无边框无阴影 | 7px / 4% text 底 / 无边框无阴影，符合 |
| Settings 行 | 行标题 14.5px、图标 19px、无外框 | 14.5px / 19px / 无边框，符合 |
| 阅读正文 / 消息 | 正文 15px、消息 14.5px | 15px / 14.5px，符合 |
| 移动端 390px | 无横向溢出 | `scrollWidth=390`, `innerWidth=390`，符合 |
| Composer | 无边框无阴影，发送按钮 30px | 符合 |

## 不合规项

### P0：Plan 卡重新引入立体与强调条风格

规范要求“纯平面、无 box-shadow、无左侧彩色/强调竖条、无彩色渐变”，但当前 `.v2-live-plan-card` 又使用：

- `border: 1.5px solid` + `border-left: 3.5px solid`（左侧粗强调条）
- `box-shadow: 2px 2px 0 ...`（硬边偏移投影）
- `.v2-live-plan-item.is-active` / `.is-fail` 使用 `box-shadow: inset 2.5px 0 0`（内嵌左侧强调条）
- Progress / Toggle / Kicker / Step status 使用 1px 边框 + 2px 圆角控件语言
- Plan Kicker `font-size: 10px`、Step status `font-size: 10.5px`（低于规范最小 11px）

证据：`crates/ha-ui/tokens/ui-v2.styles.base.css:257`、`:265`、`:269`、`:278`、`:281`、`:291`。

**建议**：Plan 卡改为与 Board 卡一致的纯平面卡：`background: text 4%`、无边框/无左边条/无阴影、圆角 7px；active/fail 用文字颜色 + 2–4% 语义色底表达，删除 inset 左条；字号提升到 ≥11px。

### P0：移动端底部抽屉圆角 20px，覆盖了规范的 14px

- 规范 Shapes 规定底部抽屉顶部圆角为 `{rounded.sheet}` = 14px。
- 运行时 390px 下 Context 抽屉实际计算样式 `border-radius: 20px`。
- 原因是 V3 Tier 块中的 `.ha-ui-v2-shell.v1-replica[data-shell-tier="compact"] .ha-adaptive-drawer.is-bottom-open`（特异性 0,5）设置了 `20px 20px 0 0`，高于 Global Flat 层的 `.ha-ui-v2-shell .ha-adaptive-drawer.is-bottom-open`（特异性 0,3）。

证据：`crates/ha-ui/tokens/ui-v2.styles.base.css:2441`、`:3409`。

**建议**：将 Tier 规则收口为 token 变量（如 `var(--ha-r-sheet)`）或提升 Global Flat 层选择器优先级，避免特指度战争；同时该 Tier 块中仍保留 `--ha-shadow-sheet` / `--ha-shadow-pop` 默认值，应统一清零。

### P1：Sidebar Session 标题被压到 12px，低于规范最小 13px

- 规范 Typography / Sidebar Session 行要求 Session 标题不小于 13px。
- PR #341 将 `.session-title` 从 13px 降到 `12px`，当前运行时实测 `font-size: 12px`。
- 同批新增的 `session-arch-tag` 为 10px、`session-restore-inline` 为 10.5px。

证据：`crates/ha-ui/tokens/ui-v2.styles.base.css:3865`、`:3890`、`:3894`。

**建议**：Session 标题恢复到 13px/550（选中 600），归档 Tag 与恢复按钮字号提升到 ≥11px。

### P1：小字号（≤10.5px）存量仍很多

- 源码中共有 **114 处** `font-size: 9px / 10px / 10.5px` 规则；其中 Global Flat 层内仍有 7 处。
- 当前常规页面已实际命中并渲染的：
  - `.composer-context-ring-num`：10px
  - `.ctx-life-badge`：10.5px（Context 抽屉中 24 个标签）
  - Context 分类前缀伪元素：10px
  - Plan Kicker：10px、Plan Step status：10.5px
  - Task role chip / child count：10.5px
  - Freshness caret：10px
- 其余大量规则位于旧侧栏/角色/审批/Provider 表格等低频视图，属于潜在违规，并非全部已视觉暴露。

证据：`crates/ha-ui/tokens/ui-v2.styles.base.css:3493`、`:3615`、`:3640`、`:3685`、`:3701`、`:3891`、`:3898`。

**建议**：把 10px 及以下作为 CSS 审计硬门禁；先修当前已命中的 7 处，再批量清理旧规则。`proj-new-session-btn` 的 `font-size: 0` 属于 `::after` 伪元素画 `+` 的实现，不算违规。

### P1：部分图标低于 14px 下限

- 规范要求主要列表图标 17–19px，行内辅助图标不低于 14px。
- 运行时实测：
  - CEO / 双入口 `proj-mini-add` 的 `+` 图标：13px、11px
  - TechMaster Session 图标 `.session-ic`：13px
- 来源是 Rust/WASM 直接 `render_icon_svg(..., 12/13/11, ...)`，不是 CSS。

证据：`crates/ha-ui/src/chips/space_index_chip.rs:533`、`:610`、`:707`。

**建议**：`proj-mini-add` 图标统一 ≥15px；Session 图标 ≥17px；如按钮尺寸受限，优先增大图标而不是缩小视觉重量。

### P1：焦点环仍在用 box-shadow

- 规范 Elevation & Depth 明文禁止 box-shadow（包括发光圈），但全局基础规则仍保留：
  - `input:focus, textarea:focus, select:focus, .mono-input:focus { box-shadow: 0 0 0 2px ... }`
  - `#ha-composer-input:focus { box-shadow: 0 0 0 3px ... }`
- 运行时 Search 弹层输入框聚焦命中 3px box-shadow 焦点环；移动端 Context Ring 控件也有 3px box-shadow 焦点环。

证据：`crates/ha-ui/tokens/ui-v2.styles.base.css:1180`、`:1187`。

**建议**：统一改为 `outline: 2px solid var(--focus); outline-offset: 1px/2px`，既满足无障碍又保持纯平面。

### P2：近期新增的“恢复”按钮引入绿色描边 + 绿色底色块

- `.search-hit-restore-btn` 与 `.session-restore-inline` 使用 `border: 1px solid success 42%` + `background: success 14%`。
- 这与当前“按钮/行操作以中性叠加色为主、语义色主要用于状态文字/点”的平面语言不一致；在搜索结果与侧栏中形成新的绿色描边视觉块。

证据：`crates/ha-ui/tokens/ui-v2.styles.base.css:3545`、`:3894`。

**建议**：改为无边框、透明底，默认使用 `text-muted` 或 `status-success` 文字，hover 使用 `text 6%` 中性底；若要保留语义色，仅保留文字颜色。

### P2：Global Flat 层外的旧规则存量大，存在级联回退风险

源码中 Global Flat 层之前仍有：

- 65 条非 none 的 `box-shadow` 声明
- 6 条渐变背景规则（其中 1 条是 `mask-image` 文本渐隐，可保留）
- 66 处 `border-left` / inset 左侧强调条模式
- V3 Tier 块中保留 `--ha-shadow-sheet`、`--ha-shadow-pop` 及 20px 抽屉圆角等硬编码值

常规页面当前已被 Global Flat 层压住，但只要后续新增组件或提高选择器优先级（如本轮 Session 行 / Plan 卡）就会重新露出来。建议后续按“删除旧规则、而非继续追加覆盖层”的方向做一次 base CSS 收口。

## 建议修复顺序

1. **P0**：Plan 卡平面化（去阴影/双边/左强调条/inset 条，抬字号）。
2. **P0**：移动端抽屉圆角与 Tier 阴影变量归零，清理高特异性冲突。
3. **P1**：Session 标题恢复 13px；清理 ≤10.5px 小字（先修可见的 7 处）；小图标提升到 ≥14/17px；焦点环改 outline。
4. **P2**：恢复按钮中性化；清理旧 CSS 中残留的阴影/渐变/强调条规则，并重新跑本审计。

## 修复闭环记录（2026-12-27）

分支 `feat/ui-design-fix-20261227` 已按上述审计结论完成运行时可见问题修复：

- **Plan 卡纯平面化**：去掉 1.5px/3.5px 边框、硬边投影与 active/fail 左侧 inset 强调条，统一为 7px 圆角 + text 4%/5% 中性或语义底；Kicker/Status/Step 字号抬升至 ≥11px，进度条与勾选图标改平面语言。
- **移动端抽屉与 Tier 阴影**：compact 底部抽屉改回 14px 顶部圆角，Tier 的 `--ha-shadow-sheet` / `--ha-shadow-pop` 归零；左右抽屉与 sheet 在 flat 层统一 `box-shadow:none`。
- **焦点可见性**：输入框、Composer、mono-input 与 `:focus-visible` 全部由 box-shadow 发光圈改为 `outline`；错误焦点环同样去阴影。
- **字号与图标**：Session 标题提升至 13px/550（选中 600），Session 副标题/恢复标签/可见小字统一 ≥11px；TechMaster Session 图标改 17px，CEO/双入口加号图标改 15px。
- **恢复按钮中性化**：搜索命中恢复按钮与 Session 内联恢复按钮去掉 success 描边与彩色底，hover 使用中性叠加底。

复验结果：`@google/design.md lint` 0 errors/0 warnings；`generate-ui-semantic-css.mjs --check` 通过；`test:ui:syntax`、`test:ui:behavior`、`cargo test -p ha-ui` 与 `tests/e2e/v2-ui-empirical.mjs` 通过；Playwright 运行态复扫桌面/移动主界面、Board、Stats、Workspaces、Settings、Search、Context 叠加层命中 0 box-shadow / 0 渐变；390px Context 底部抽屉实测 `border-radius: 14px`、`box-shadow: none`；Session 标题 13px、小图标最小尺寸 15px。

仍未在本轮处理的遗留项：Global Flat 层之前的旧 base CSS 中仍有历史阴影/渐变/左侧强调条规则（运行时已被 flat 层覆盖，但源码级清理需单独收口，避免大范围 CSS 改写风险）。
## 旧 base CSS 源码级清理闭环记录（2026-12-27）

分支 `feat/ui-legacy-css-cleanup-20261227` 在 PR #343 之后继续完成 Global Flat 层之前的历史规则收口：

- **阴影清零**：删除旧侧栏 v2–v6、弹层、抽屉、任务坞、Freshness 面板、请求帧、搜索弹窗、更新横幅等 57 条非 `none` 的 `box-shadow` 声明；`--ha-shadow-sheet` / `--ha-shadow-pop` 不再被任何选择器消费。
- **渐变清理**：6 条渐变的背景/选择框箭头全部移除（`composer-select` 改原生控件；OTA 重启条改纯色），仅保留 `.v2-task-ticker` 的文本渐隐 `mask-image`。
- **强调条与旧侧栏装饰中性化**：移除任务结论/错误提示/消息的左侧语义条，旧侧栏 V2–V5 的项目选中描边、彩色 inset 左侧条、角色色树分支、彩色 Type Badge 与角色按钮底/边框统一换成中性文字叠加底或 1px `--edge` 结构线；`border-left` 声明由 69 降为 56，剩余均为 1px 中性树状缩进/抽屉/引用分隔或状态树导引。
- **结构收敛**：移动抽屉与底部 sheet 统一 14px 圆角，scope menu / popover / 搜索弹窗改中性边框平面容器，去掉内嵌 3px 阴影与外圈 1px 阴影。

复验结果：`generate-ui-semantic-css.mjs --check` 通过；`@google/design.md lint` 0 errors/0 warnings；`test:ui:syntax`、`test:ui:behavior`、`cargo test -p ha-ui` 与 `tests/e2e/v2-ui-empirical.mjs` 通过；清理前后 10 张页面截图逐像素比对，除 Board/Stats 实时数据变化外其余 8 张 diff=0；Playwright 运行态复扫全页面 0 box-shadow / 0 背景渐变 / 0 选中态彩色问题；`box-shadow` 非 none 声明 57 → 0，渐变行 6 → 1（仅文本渐隐 mask）。
