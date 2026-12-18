---
name: web-search
description: >
  基于本机自动探测浏览器环境（`nn-browser` + `ego-browser` / 系统 Chrome）的网页搜索与正文提取指南。
  当用户询问最新资讯、实时事实、官方文档、技术对比、开源项目调研、国外网站检索或要求“查一下 / 搜一下 / 找官网 / 读网页”时立即触发，不要仅靠模型记忆猜测。
---

# Web Search via Local Browser (`nn-browser` / `ego-browser`)

HumanAgent 不再维护内置 `web.search` / `web.fetch` 工具壳。联网搜索与网页正文提取统一由 Agent 读取系统上下文注入的 `## Local Browser & Web Search Environment` 探测结果后，通过 `exec_command` 调用本机浏览器引擎执行。

## 1. 先读本机探测结果，禁止盲猜环境

启动后先看系统提示词里的 `## Local Browser & Web Search Environment`，按探测出的真实路径与 `strategy` 选择执行入口：

| 探测策略 (`strategy`) | 本机已就绪组件 | 标准执行方式 |
|---|---|---|
| `nn_browser_over_ego` | `nn-browser` + `ego-browser` | 首选 `nn-browser` 配合本机 `ego-browser` 隔离档案（默认别名 `iso-search`）执行搜索与批量视口提取；遇登录/验证码交互可改用 `ego-browser` 或交接用户 |
| `nn_browser_over_system_chrome` | `nn-browser` + 系统 Chrome/Chromium | 优先走 `nn-browser`，必要时使用系统 Chrome 无头模式 |
| `nn_browser_missing_backend` | 仅 `nn-browser` | 若本机无法拉起浏览器，通过 `remote.exec` 路由至有浏览器的远端节点 |
| `ego_browser_direct` | 仅 `ego-browser` | 直接按 `ego-browser` Skill 通过 `exec_command` 运行 `ego-browser nodejs`（`createTaskSpace` -> `page.goto` -> `page.snapshot()` / `page.evaluate()` -> `task.finish({ keep: [] })`） |
| `system_chrome_or_bridge` | 仅系统 Chrome/Chromium | 使用系统 Chrome 或 `browser.op` 执行页面检索 |
| `no_local_browser_fallback` | 无本机浏览器 | 优先通过 `remote.exec` 调度具备浏览器的远端节点，或用 `curl` 获取公开静态文本 |

## 2. 首选方案：`nn-browser`（隔离档案 `iso-search`）

先按 `nn-browser` / `nn-page-search` Skill 构造目标 JSON。执行前确保 `PATH` 包含 `~/.local/bin:/opt/homebrew/bin` 并显式绑定隔离档案环境：

```sh
(
  set -eu
  umask 077
  export PATH="$HOME/.local/bin:/opt/homebrew/bin:$PATH"
  export NN_BROWSER_BACKEND=ego-browser NN_BROWSER_EGO_PROFILES='{"iso-search":"nn-browser"}'
  cli="$HOME/.local/bin/nn-browser"
  "$cli" doctor --profile-id iso-search
  out="/Volumes/extension/tmp/humanagent/nn-search-$$"
  mkdir -p "$out"
  "$cli" run --db-path "$out/session.db" --goal "$GOAL_JSON"
)
```

- 常见搜索引擎路由与筛选锚点已在 `~/.nn-node/share/nn-browser/search-routes.mjs` 预置（Google、Bing、Baidu、DuckDuckGo、GitHub、Wikipedia 等）。
- 禁止传入 `Default`、`Profile 1` 或空 `profileId`（将被拒绝）；仅在明确授权的只读媒体抓取时按 `nn-browser` Skill 规范切换档案。

## 3. 备选方案：直接使用 `ego-browser`

当本机仅检测到 `ego-browser`，或需要执行动态 AI 问答页（等待流式输出稳定后提取）与复杂登录态操作时，按 `ego-browser` Skill 通过 `exec_command` 调用 `ego-browser nodejs`：

- 一个目标对应一个 `TaskSpace`（`createTaskSpace("...")` -> `task.page("p1")` -> `page.goto(...)` -> 等待目标元素稳定后 `page.snapshot()` / `page.evaluate(...)`）。
- 搜索或提取结束后，务必调用 `task.finish({ keep: [] })` 关闭空间，不得残留空窗口或孤儿页签。

## 4. 并发调研与远端节点

- 多维度调研任务由隐式 Agent 并发派发多个只读子任务分别执行浏览器检索后汇总，并保留原始来源 URL。
- 遇到本地地区封锁或本机无浏览器时，先调用 `remote.machines()` / `browser.nodes()` 查看具备浏览器能力的在线远端节点（如 `hk-vps`、`coder2`），再经 `remote.exec` 远端检索。
