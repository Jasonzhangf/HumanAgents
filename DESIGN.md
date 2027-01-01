---
version: alpha
name: HumanAgent V2 UI
description: Dense, flat, neutral-first design system for the HumanAgent V2 Web/WASM UI.
colors:
  primary: "#eceef0"
  on-primary: "#0d0f11"
  background: "#0d0f11"
  surface: "#14171a"
  surface-raised: "#1b1f24"
  outline: "#252a30"
  outline-strong: "#3b434c"
  text: "#eceef0"
  text-muted: "#9aa1aa"
  selection: "#25282b"
  selected-strong: "#2c3034"
  accent: "#7fa8cc"
  focus: "#9ec0df"
  success: "#63c79b"
  warning: "#e0b35e"
  danger: "#ee8178"
  info: "#86b8dc"
  waiting: "#c0a2e6"
  neutral: "#858d96"
typography:
  page-title:
    fontFamily: "-apple-system, BlinkMacSystemFont, SF Pro Text, PingFang SC, Segoe UI, sans-serif"
    fontSize: 20px
    fontWeight: "680"
    lineHeight: 1.25
  section-title:
    fontFamily: "-apple-system, BlinkMacSystemFont, SF Pro Text, PingFang SC, Segoe UI, sans-serif"
    fontSize: 15px
    fontWeight: "650"
    lineHeight: 1.3
  row-title:
    fontFamily: "-apple-system, BlinkMacSystemFont, SF Pro Text, PingFang SC, Segoe UI, sans-serif"
    fontSize: 13.5px
    fontWeight: "600"
    lineHeight: 1.3
  row-meta:
    fontFamily: "-apple-system, BlinkMacSystemFont, SF Pro Text, PingFang SC, Segoe UI, sans-serif"
    fontSize: 11.5px
    fontWeight: "500"
    lineHeight: 1.35
  body-reading:
    fontFamily: "-apple-system, BlinkMacSystemFont, SF Pro Text, PingFang SC, Segoe UI, sans-serif"
    fontSize: 15px
    fontWeight: "400"
    lineHeight: 1.56
  body-message:
    fontFamily: "-apple-system, BlinkMacSystemFont, SF Pro Text, PingFang SC, Segoe UI, sans-serif"
    fontSize: 14.5px
    fontWeight: "400"
    lineHeight: 1.5
  micro:
    fontFamily: "-apple-system, BlinkMacSystemFont, SF Pro Text, PingFang SC, Segoe UI, sans-serif"
    fontSize: 11px
    fontWeight: "500"
    lineHeight: 1.3
  mono:
    fontFamily: "SF Mono, ui-monospace, Menlo, Consolas, monospace"
    fontSize: 12.5px
    fontWeight: "400"
    lineHeight: 1.45
rounded:
  sm: 6px
  md: 7px
  lg: 8px
  xl: 10px
  sheet: 14px
  pill: 999px
spacing:
  xxs: 2px
  xs: 4px
  sm: 6px
  md: 8px
  lg: 12px
  xl: 16px
components:
  button-primary:
    backgroundColor: "{colors.primary}"
    textColor: "{colors.on-primary}"
    typography: "{typography.row-title}"
    rounded: "{rounded.sm}"
    padding: 6px 10px
    height: 30px
  selected-row:
    backgroundColor: "{colors.selection}"
    textColor: "{colors.text}"
    typography: "{typography.row-title}"
    rounded: "{rounded.sm}"
    padding: 5px 8px
  selected-row-strong:
    backgroundColor: "{colors.selected-strong}"
    textColor: "{colors.text}"
    rounded: "{rounded.sm}"
  muted-meta:
    backgroundColor: "{colors.background}"
    textColor: "{colors.text-muted}"
    typography: "{typography.row-meta}"
  input-active:
    backgroundColor: "{colors.outline-strong}"
    textColor: "{colors.text}"
    rounded: "{rounded.sm}"
  flat-card:
    backgroundColor: "{colors.surface-raised}"
    textColor: "{colors.text}"
    typography: "{typography.body-message}"
    rounded: "{rounded.md}"
    padding: 8px 10px
  flat-card-raised-text:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.text}"
    typography: "{typography.row-title}"
    rounded: "{rounded.md}"
  search-input:
    backgroundColor: "{colors.surface-raised}"
    textColor: "{colors.text}"
    typography: "{typography.body-reading}"
    rounded: "{rounded.sm}"
    padding: 6px 10px
    height: 34px
  status-success:
    backgroundColor: "{colors.success}"
    textColor: "{colors.on-primary}"
    typography: "{typography.micro}"
    rounded: "{rounded.sm}"
    padding: 2px 6px
  status-warning:
    backgroundColor: "{colors.warning}"
    textColor: "{colors.on-primary}"
    typography: "{typography.micro}"
    rounded: "{rounded.sm}"
    padding: 2px 6px
  status-danger:
    backgroundColor: "{colors.danger}"
    textColor: "{colors.on-primary}"
    typography: "{typography.micro}"
    rounded: "{rounded.sm}"
    padding: 2px 6px
  status-info:
    backgroundColor: "{colors.info}"
    textColor: "{colors.on-primary}"
    typography: "{typography.micro}"
    rounded: "{rounded.sm}"
    padding: 2px 6px
  status-waiting:
    backgroundColor: "{colors.waiting}"
    textColor: "{colors.on-primary}"
    typography: "{typography.micro}"
    rounded: "{rounded.sm}"
    padding: 2px 6px
  status-neutral:
    backgroundColor: "{colors.neutral}"
    textColor: "{colors.on-primary}"
    typography: "{typography.micro}"
    rounded: "{rounded.sm}"
    padding: 2px 6px
  focus-ring:
    backgroundColor: "{colors.focus}"
    textColor: "{colors.on-primary}"
    rounded: "{rounded.sm}"
  accent-link:
    backgroundColor: "{colors.background}"
    textColor: "{colors.accent}"
    typography: "{typography.row-title}"
---

## Overview

HumanAgent V2 是一个**高信息密度的专业工作台**：像经过排版训练的开发工具界面，而不是营销官网或消费级社交产品。使用者是长时间盯着 Session、任务树、Context 抽屉和终端输出的工程师；界面应当安静、克制、信息优先，让文字、状态和操作本身成为视觉主体。

核心气质：**纯平面、中性色优先、紧凑但不拥挤、字体和图标饱满**。任何装饰只要不帮助理解层级或状态，就不应该存在。默认深色主题，同时保持浅色主题同构。

- 视觉参考：一份排版严谨的技术文档 / 专业 IDE 面板，而不是卡片式 SaaS 仪表盘。
- 目标体验：打开后立刻看到有效内容；控件之间的间距刚好构成分组，而不是大块留白。
- 禁止把“现代、简洁、高级”当作设计理由；每个决定都必须能落到具体规则。

## Colors

颜色只有一个目标：**建立中性层级，并把彩色留给真正的状态和焦点**。

- **Background / Surface / Surface-raised** `{colors.background}` `{colors.surface}` `{colors.surface-raised}`：页面底色、面板、卡片与输入框只用这三层中性底色区分，不靠渐变或阴影。
- **Text / Text-muted** `{colors.text}` `{colors.text-muted}`：正文和主要标签使用 `text`；元信息、计数、弱提示使用 `text-muted`。不要用低对比度灰色承载关键信息。
- **Selection** `{colors.selection}` `{colors.selected-strong}`：选中、激活、悬停一律使用中性叠加色（深色主题下相当于在底色上叠加 7–10% 的 `text`）。禁止用 accent 彩色填充整行、禁止左侧彩色竖条、禁止发光边框。
- **Accent / Focus** `{colors.accent}` `{colors.focus}`：只用于焦点环、链接强调、可交互提示等必要位置，不用于大面积选中背景。
- **Status colors** `{colors.success}` `{colors.warning}` `{colors.danger}` `{colors.info}` `{colors.waiting}` `{colors.neutral}`：只表达状态语义，不做装饰性色块；同一状态在侧栏、Badge、Toast、图表和标题中保持一致映射。

浅色主题使用同一语义角色，具体值由运行期 token 真源维护：

- background `#f5f5f2`，surface `#ffffff`，surface-raised `#ffffff`，edge `#e2e2dc`，edge-strong `#c8c8c0`
- text `#1a1c1e`，text-muted `#656b72`，accent `#3f6f95`，focus `#3f6f95`
- 选中态是 `text` 叠加 7–10% 后的中性灰，不使用蓝色底。

## Typography

字体栈：`-apple-system, BlinkMacSystemFont, "SF Pro Text", "PingFang SC", "Segoe UI", sans-serif`；代码与数字等宽：`"SF Mono", ui-monospace, Menlo, Consolas, monospace`。

字号必须让用户在常见屏幕上**不用凑近就能读**，同时保持紧凑：

- 页面标题 `{typography.page-title}`（20px / 680）；区域标题 `{typography.section-title}`（15px / 650）。
- 列表主标签、项目名、设置行标题、卡片标题 `{typography.row-title}`（13.5px / 600）；Sidebar Session 标题同样不得小于 13px。
- 元信息、计数、辅助说明 `{typography.row-meta}`（11.5px / 500）；**任何功能性可见文字不得小于 11px**，不保留 10px / 10.5px 的文字。
- 阅读正文 `{typography.body-reading}`（15px / 1.56）；消息正文 `{typography.body-message}`（14.5px / 1.5）。
- 代码、时间戳、路径等使用 `{typography.mono}`（12.5px）；行内 code 不小于 12px。
- 字重只用 400 / 500 / 600 / 650–680 四个层级；避免同时出现大量不同的半粗字重。
- 中英文混排不得压缩到难以辨认；标题允许 `letter-spacing: -0.01em`，正文不使用负字距。

图标应当**视觉饱满并与文字基线协调**：

- 主导航/列表图标 17–19px（项目文件夹、设置行、搜索、新建按钮与文字比例接近 1:1）。
- 常规工具图标 16–17px；行内辅助图标不小于 14px。
- 图标颜色默认跟随文字层级；hover/active 时提升到 `text`，不使用彩色图标填充。
- 触控目标与图标分离：移动端可点击区域至少 32px，图标本身不缩小。

## Layout

采用 4px 基础间距刻度 `{spacing.xxs}` `{spacing.xs}` `{spacing.sm}` `{spacing.md}` `{spacing.lg}` `{spacing.xl}`。

- 左栏宽度：桌面 260px，三栏模式 264px；主内容阅读/输入列：foldable 800px、desktop 860px、wide 900px；上下文抽屉 416px；右侧浮层抽屉最大 440px。
- 侧栏项目行高度 36px，项目列表纵向间距 2px；Sidebar Session 行使用 5px 8px 内边距，行间 1–2px，不允许通过大面积空白拉开层级。
- 主内容区：顶部栏 44px；流式画布左右 14px、上下 4/14px；消息块之间 7–10px；composer 左右 14px、上下 6/8px。
- Board 列间距 8px、卡片间距 5px；用量统计 KPI 卡片间距 6px；Settings 抽屉内容左右 12px、分区间距 9px。
- 页面外边距和卡片内边距以 2/4/6/8/10/12px 为主，不使用 24px 以上的无意义留白（除非是独立空状态或页面级居中）。
- 所有布局必须支持 390px 移动视口且不产生横向滚动；移动端侧栏使用抽屉展示，触控控件高度不小于 32px。
- 信息块靠近其解释对象；如果某个元素需要用户滚动或寻找才知道属于哪里，则布局失败。

## Elevation & Depth

**本设计系统是纯平面系统：默认没有立体感。**

- 禁止 box-shadow（包括卡片阴影、按钮阴影、悬浮抬升、内阴影、发光圈）；禁止 drop-shadow 与文字阴影。
- 禁止任何装饰性渐变背景（linear-gradient / radial-gradient / conic-gradient），包括卡片标题区和选中态。
- 禁止依赖模糊、玻璃拟态、半透明叠层制造层级；层级只允许由以下方式建立：
  1. 中性底色分层（`background` < `surface` < `surface-raised`）；
  2. 1px `outline` 分隔线，且仅用于区域边界或列表行分隔；
  3. 间距变化。
- Modal / popover / drawer 同样不使用投影：通过 1px 边框、背景遮罩和层级堆叠与底层区分；底部抽屉只保留顶部圆角。
- Hover 不使用上浮、放大、亮度滤镜（filter: brightness）或彩色描边；仅允许中性底色叠加（text 4–10%）和文字颜色变化。
- 选中态不允许出现左侧彩色强调条、外发光、彩色渐变底或彩色描边。

## Shapes

- 圆角刻度 `{rounded.sm}`（6px）用于按钮、输入框、列表行、tab；`{rounded.md}`（7px）用于小卡片、Board 卡、统计卡；`{rounded.lg}`（8px）用于弹出菜单；`{rounded.xl}`（10px）用于 Modal、确认卡、搜索框容器；`{rounded.sheet}`（14px）仅用于底部抽屉顶部圆角；胶囊使用 `{rounded.pill}`。
- 同一视图中不要混用 12px 以上的大圆角卡片和 4px 以下的尖角控件；需要紧凑密度时统一选择 6/7px。
- 进度条、分隔条使用小圆角（2–4px）或直角；树状缩进线使用 1px 实线。
- 输入框和按钮使用底色区分，不叠加粗边框或双边框。

## Motion & Micro-interaction

- 交互反馈 120–180ms，缓动 `cubic-bezier(0.2, 0, 0, 1)` 或 `ease-out`；不做弹跳、回弹、过冲、长时间循环动画。
- hover/focus 状态必须即时可感知：底色或文字颜色变化即可，禁止依赖位移和放大。
- 展开/收起优先使用布局切换或短过渡，不使用 spring 弹跳；列表虚拟滚动和流式输出期间避免触发全页重排。
- Swipe 操作（如侧栏 Session 左右滑出操作）位移使用短过渡，手势拖动期间实时跟手；危险操作颜色只在滑出后的操作区出现。
- 遵循 `prefers-reduced-motion: reduce`，关闭非必要过渡动画。

## Voice & Content Strategy

- 界面语言以中文为主，术语保留用户已熟悉的英文（Session、Board、Worker、Context、Token 等），不强行翻译。
- 标题和操作使用短动词短语，例如“新建会话”“筛选会话…”“归档”“删除”；禁止使用内部机械 ID、调试路径或未解释的缩写作为主界面标题。
- 状态文案直接表达真实状态：`running` 不能显示成模糊的“处理中”；失败必须说明失败而不是只变红。
- 数量、时间和上下文预算使用紧凑格式（如 `1.2k`、`3m`、`72%`），但必须保留单位或可辨认语义。
- 空状态要说明为什么为空以及下一步可以做什么，不用插画和大面积装饰替代信息。

## Components

- **Sidebar 项目行**：36px 行高、4px 横向 gap、17px 文件夹图标和 caret、13.5px/600 项目名；无边框、无分隔线、无彩色底；hover 使用 text 7%，选中使用 text 9%；桌面端项目操作菜单 hover/focus 才出现，触屏端保持 32px 可点击区域；`+` 新建会话按钮为 24px 方形中性图标按钮。
- **Sidebar Session 行**：5px 8px 内边距、6px 圆角；标题至少 13px（选中加粗），副标题/元信息 11.5px，时间 11px；未读点为 7px 蓝色状态点，不使用发光；归档/恢复操作保持平面中性或语义色，不使用阴影。
- **Session 主阅读列**：用户消息气泡使用 text 7% 中性底、无边框无阴影，正文 14.5px；助手内容直接排在背景上，无卡片外框；任务结论/Plan 卡使用平面底色与 1px 分隔，不使用渐变、彩色左边条或投影。
- **Board**：列头只有 1px 底部分隔线；卡片使用 text 4% 中性底、7px 圆角、8px 9px 内边距；hover 仅提升到底色 7%；标题 13.5px，描述 12px，角色/状态 11.5px。
- **用量统计（Stats）**：KPI 卡与趋势卡使用 text 4% 中性底、7px 圆角，无边框无阴影；筛选 pill 激活使用 text 10% 中性底；表格使用紧凑 5px 9px 单元格内边距。
- **工作区目录选择器**：目录列表无外框，行间 1px 分隔；目录名 14.5px、18px 图标；输入框使用 text 4% 中性底、34px 高，无描边无 shadow；主操作按钮使用 `primary` 反色。
- **Settings / 节点抽屉**：列表无外框、行间分隔线；图标容器 28px、图标 19px；行标题 14.5px/600，副标题 12.5px；返回按钮使用 text 6% 中性底、30px 高。
- **Context 抽屉**：预算卡和概览卡使用 text 4% 中性底、7px 圆角；树节点使用 1px 分隔行而不是卡片边框；预算条 4px 高、直角或 0–2px 小圆角；标签文字不得小于 11px。
- **搜索与弹层**：搜索输入行 15px 字体、18px 图标、底部 1px 分隔；过滤 chip 无边框，激活态 text 9%；结果行 7px 8px 内边距、标题 13.5px、snippet 12.5px；弹层统一 `outline` 边框 + `surface` 底色，无阴影。
- **Composer**：主体使用 text 6% 中性底、无边框无 shadow；工具栏按钮 28–30px，图标 17px；发送按钮 30px 圆形，使用 `primary` 反色；文本输入区 15px 字体，至少 34px 高。
- **Plan / 实时步骤卡**：沿用文字层级和中性叠加色，不使用大圆角边框、渐变进度条或投影；状态只通过语义色文字/小点表达。
- **状态点与 Badge**：圆点 6–8px，无阴影无动画光晕；Badge 使用语义色文字或中性底色，不使用厚边框；所有徽标文字不小于 11px。

## Do's and Don'ts

- **Do** 用中性底色和间距建立层级；用文字/图标本身的大小和字重建立主次。
- **Do** 让每个列表行、卡片和弹层贴近其相邻内容，避免无意义的大块上下留白。
- **Do** 将主要标签保持在 13.5px 左右、正文 14.5–15px，辅助文字不低于 11px；图标 17–19px。
- **Do** 统一使用 6/7/8/10px 小圆角与 4px 间距体系。
- **Do** 用语义色表达状态，且同一状态全界面保持一致。
- **Do** 保持浅色/深色主题相同的结构、间距和信息层级。
- **Do** 严格区分正常状态（默认）与 Debug 状态（顶栏 `#btn-debug-toggle` 一键切换，规则单一真源 `UI_PRESENTATION_MODE_POLICY_TABLE`）：
  - 正常状态默认以 3 级轻量进度卡展示活体进度（第 0 层：呼吸点 + 一句话进度 + `运行 XmYs · Zs 前更新` 活体计时 + 折叠 Plan + 停止；超静默阈值或断连切琥珀色卡顿提示；第 1 层展开工具执行缩写；第 2 层展开单条工具详情）；后台子任务折叠为单行计数条；历史消息保留人机正文、交付物与内部转发消息（`来自 xxx`），隐藏 `tool_traces` 折叠条并把任务结论横幅收为单行轻量状态标签；Board 默认展示清爽「进度列表」，DAG 放在二级子 Tab「DAG 编排图」；空间菜单只留日常核心（Session/Board/审批/Workers/统计/搜索）。
  - Debug 状态展开 `ha-debug-strip`、空间菜单「调试与运维」分区（任务轨迹、四层上下文、手机执行、更多面板）、实时遥测与 Thinking 思考流、树形连接铬、历史 `tool_traces`、完整任务结论横幅、Board 成员遥测与单卡「拓扑 ›」。
  - 输入框（Composer）在两种模式下保持现状一致，且全站仅保留输入框一处「交互 Agent / 技术大师」切换（移除 Session 顶部标签栏中的重复开关）。
- **Don't** 使用渐变、阴影、发光、玻璃拟态、立体卡片或有纵深感的高光。
- **Don't** 使用 accent 彩色填充选中行、彩色左边条、彩色描边卡片或彩色背景按钮。
- **Don't** 把字体缩小到 10–11px 去硬塞内容；宁可精简文案或换行，也不要牺牲可读性。
- **Don't** 在侧栏项目之间、卡片内部或表单控件周围留下大片空白来“显高级”。
- **Don't** 对卡片/按钮使用 scale、translateY 或 brightness 滤镜作为 hover。
- **Don't** 在主要内容上使用超过两层的中性底色叠加，也不要在无边框控件上再套一层边框。
- **Don't** 把设计 token 复制成另一份不可执行的真源；运行期颜色/主题由 `crates/ha-ui/tokens/ui-semantic-table.json` 生成，视觉决策以本文档为准。