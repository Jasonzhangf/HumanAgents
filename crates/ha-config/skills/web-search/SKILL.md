---
name: web-search
description: 按本机自动探测浏览器环境（nn-browser / ego-browser / 系统 Chrome）执行联网搜索与网页正文提取；仅在需要搜索或读网页时按需读取。
---

# Web Search via Local Browser (`nn-browser` / `ego-browser`)

HumanAgent 不设单独的 `web.search` / `web.fetch` 工具壳。所有联网检索与网页提取在按需读取本文件后，通过 `exec_command` 调用本机浏览器引擎执行。

<!-- ha:local-browser-env:start -->
## Local Browser & Web Search Environment
- (Runtime probes local browser binaries on startup.)
<!-- ha:local-browser-env:end -->

## 1. 按 `strategy` 选择执行路径

| 探测策略 (`strategy`) | 本机就绪组件 | 标准执行方式 |
|---|---|---|
| `nn_browser_over_ego` | `nn-browser` + `ego-browser` | 首选 `nn-browser` 配合隔离档案 `iso-search` 执行搜索与视口提取；如需登录/验证码可切 `ego-browser` 或 `browser.takeover` |
| `nn_browser_over_system_chrome` | `nn-browser` + 系统 Chrome | 优先走 `nn-browser`，必要时用系统 Chrome 无头模式 |
| `nn_browser_missing_backend` | 仅 `nn-browser` | 通过 `remote.exec` 调度有浏览器的远端节点 |
| `ego_browser_direct` | 仅 `ego-browser` | 通过 `exec_command` 跑 `ego-browser nodejs`（`createTaskSpace` -> `page.goto` -> `page.snapshot()` / `page.evaluate()` -> `task.finish({ keep: [] })`） |
| `system_chrome_or_bridge` | 仅系统 Chrome | 使用系统 Chrome 或 `browser.op` |
| `no_local_browser_fallback` | 无本机浏览器 | 优先通过 `remote.exec` 调远端有浏览器节点，或用 `curl` 抓公开静态文本 |

## 2. 首选方案：`nn-browser`（隔离档案 `iso-search`）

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

- 常见搜索引擎路由已预置 `~/.nn-node/share/nn-browser/search-routes.mjs`。
- 禁止传 `Default`、`Profile 1` 或空 `profileId`。如需高阶算子细则，可按需 `read_file` `~/.agents/skills/nn-browser/SKILL.md` 或 `~/.agents/skills/ego-browser/SKILL.md`。

## 3. 备选与并发
- 动态 AI 问答流式页面或复杂登录态可用 `ego-browser nodejs`，结束务必调用 `task.finish({ keep: [] })`。
- 多维度调研由隐式 Leader 并发派发只读子任务检索并汇总原始 URL；本地不可达时经 `remote.machines()` / `browser.nodes()` 转远端节点（`remote.exec`）检索。
