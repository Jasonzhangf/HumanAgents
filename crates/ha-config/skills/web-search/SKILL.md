---
name: web-search
description: "Three-tier zero-cost web search and extraction pipeline (structured APIs, markdown fetch, local browser) with hot-override support."
disable-model-invocation: false
user-invocable: true
---

# Web Search（三层零成本检索与提取管线）

HumanAgent 不设单独的 `web.search` / `web.fetch` 工具壳。联网检索与网页提取在按需读取本文件后，通过 `exec_command` 按成本与稳定性从轻到重选择执行路径。

<!-- ha:local-browser-env:start -->
## Local Browser & Web Search Environment
- (Runtime probes local browser binaries on startup.)
<!-- ha:local-browser-env:end -->

## 1. 三层检索与提取优先级

| 层级 | 适用场景 | 首选入口（零 API Key 优先） |
|---|---|---|
| Tier 1：快速结构化检索 | 开源仓库、代码实现、Issue/PR、文档、最新方案 | `gh search repos/code/issues`、`gh api`；若配置了 `SEARXNG_URL` 可直查 `$SEARXNG_URL/search?format=json&q=...`；或免费 `monid` 后端 |
| Tier 2：快速 Markdown 提取 | 已知 URL（README、文档、RFC、博客、论文摘要） | `curl -fsSL --max-time 15 "https://r.jina.ai/<URL>"`；失败时用 `curl` + Python `html.parser`/readability 抽取正文 |
| Tier 3：JS 渲染 / 反爬 / 交互页面 | 搜索引擎结果页、SPA 动态站、登录态或验证码 | 按下方 `strategy` 调用 `nn-browser`（`iso-search`）→ `ego-browser` → 系统 Chrome → 可选本地 `crawl4ai` (`crwl`) → `remote.exec` 调度远端节点 |

## 2. Tier 1 & Tier 2 速查

```sh
# GitHub 仓库与代码检索（无需浏览器）
gh search repos "mcp searxng crawl4ai" --limit 10 --json fullName,description,stargazersCount,url
gh search code "parse_stun_xor_mapped_ipv4" --language rust --limit 10

# SearXNG（若本机或内网已部署）
test -n "${SEARXNG_URL:-}" && curl -fsSL --get "$SEARXNG_URL/search" --data-urlencode "q=$QUERY" --data-urlencode "format=json"

# 静态网页转干净 Markdown（Jina Reader）
curl -fsSL --max-time 15 "https://r.jina.ai/https://example.com/docs"
```

## 3. Tier 3：按 `strategy` 选择浏览器引擎

| 探测策略 (`strategy`) | 本机就绪组件 | 标准执行方式 |
|---|---|---|
| `nn_browser_over_ego` | `nn-browser` + `ego-browser` | 首选 `nn-browser` 配合隔离档案 `iso-search` 执行搜索与视口提取；如需登录/验证码可切 `ego-browser` 或 `browser.takeover` |
| `nn_browser_over_system_chrome` | `nn-browser` + 系统 Chrome | 优先走 `nn-browser`，必要时用系统 Chrome 无头模式 |
| `nn_browser_missing_backend` | 仅 `nn-browser` | 通过 `remote.exec` 调度有浏览器的远端节点 |
| `ego_browser_direct` | 仅 `ego-browser` | 通过 `exec_command` 跑 `ego-browser nodejs`（`createTaskSpace` -> `page.goto` -> `page.snapshot()` / `page.evaluate()` -> `task.finish({ keep: [] })`） |
| `system_chrome_or_bridge` | 仅系统 Chrome | 使用系统 Chrome 或 `browser.op` |
| `no_local_browser_fallback` | 无本机浏览器 | 优先通过 `remote.exec` 调远端有浏览器节点，或走 Tier 1/Tier 2 |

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
- 交互式网页测试、QA、dogfooding 与视觉走查优先使用 `ego-browser`（后台 TaskSpace 管理，专为 Agent 设计），尽量避免直接拉起独立 Chrome/Playwright 桌面窗口；完成时调用 `task.finish({ keep: [] })` 收口。
- 若本机已安装 `crwl`（Crawl4AI），可在动态文档站批量抽取 Markdown。

## 4. Android 端侧 WebView 搜索（PRoot / 独立模式）

在 Android 独立模式（无桌面 `ego-browser` / `nn-browser`）下，可通过内置多标签 WebView 引擎执行 JS 渲染检索与正文提取（优先调用 `android.browser_search` 工具，或在 shell 中使用 `ha-bridge`）：

```sh
# 关键词检索（支持 bing / duckduckgo / baidu / google）
ha-bridge POST /api/android/browser/search '{"query":"Rust async runtime","engine":"bing","maxResults":8}'

# 打开网页并提取可读正文 / 交互元素
ha-bridge POST /api/android/browser/op '{"action":"get_readable","url":"https://example.com"}'
ha-bridge POST /api/android/browser/op '{"action":"find_elements"}'
```

如需人工登录或处理验证码，请在客户端中打开内置浏览器完成操作后交回 Agent。

## 5. 热加载覆盖与轨迹自进化

- 本 Skill 默认纳入 `~/.humanagent/overrides/watched.json` 观测列表。
- 热加载覆盖路径：`~/.humanagent/overrides/skills/web-search/SKILL.md`（优先于 OTA 刷新的内置版 `~/.humanagent/skills/web-search/SKILL.md`；删除或 disable 后立即回退内置版）。
- TechMaster 可通过 `tech_master.override_telemetry(action="audit_watched", sinceHours=24)` 检查成功率与延迟，再通过 `tech_master.override_manage(action="stage_and_activate", kind="skill", id="web-search", ...)` 发布经测试验证的热版本，并在稳定优于内置基线后执行 `export_graduation` 合并回源码仓。
