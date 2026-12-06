---
name: web-search
description: >
  多引擎网络搜索与网页正文提取（整合 OpenMinis 意图路由链、本地 ego-browser 语义抽取、远端 VPS 自动路由与路由记忆）。
  当用户询问最新资讯、实时事实、官方文档、技术对比、开源项目调研、国外网站检索或要求“查一下 / 搜一下 / 找官网 / 读网页”时立即触发，不要仅靠模型记忆猜测。
---

# Web Search & Remote VPS Routing

HumanAgent 内置 `web.search` 与 `web.fetch` 工具，统一承载多引擎搜索、本地浏览器抽取、远端海外 VPS 自动路由和持久化路由记忆（`~/.humanagent/memory/search-routes.json`）。

## 1. 搜索意图与多引擎优先级链

调用 `web.search(query, intent?)` 时，工具按意图选择引擎链并在遇到验证码、异常流量、登录墙或空结果时自动降级：

- `deep`（深度调研 / 对比 / 趋势分析）：`Perplexity -> Metaso AI -> Bing -> Google -> Brave`
- `zh_deep`（中文搜索 / 中文总结 / 本地语境）：`Metaso AI -> Perplexity -> Baidu -> Bing -> Google`
- `web`（官网 / 文档 / 原始页面定位）：`Google -> Bing -> Brave -> DuckDuckGo`
- `privacy`（隐私优先）：`Brave -> DuckDuckGo -> Bing`
- `general`（通用默认）：`Perplexity -> Metaso AI -> Google -> Bing -> Brave`

## 2. 本地浏览器与远端海外 VPS 自动路由

- 本地优先使用已安装的 `ego-browser` 单脚本完成“导航 -> 等待结果 -> 语义正文抽取 -> 清理空间”。
- 当访问国外网站或搜索引擎在本地出现超时、连接重置、DNS 失败或地区封锁时，运行时自动查询在线 ZTerm 远端节点（优先选用已验证具备海外搜索能力的 VPS，如 `hk-vps`）并切换至远端执行。
- 每次成功访问都会自动更新持久化路由记忆 `~/.humanagent/memory/search-routes.json`：
  - 记录哪些网站/域名需要远端路由及首选 VPS；
  - 记录哪些远端 VPS 服务器已验证具备国外网站搜索能力与已验证域名集合；
  - 首次发现新的海外可用 VPS 或需远端路由网站时，同时写入 Layer 1 流记忆供后续任务复用。
- 下次访问已记录需远端路由的国外网站时，将直接优先走已验证的海外 VPS，跳过本地超时等待。

## 3. 网页正文提取（`web.fetch`）

读取已知 URL 正文时调用 `web.fetch(url, useBrowser?)`：
- 默认优先走无头轻量 Markdown 抽取（`defuddle.md` -> `r.jina.ai`），失败自动降级到本地 `ego-browser`，再遇网络/地区封锁自动切换远端海外 VPS。
- 对强动态渲染或需要复用本地登录态的站点，传 `useBrowser: true`。

## 4. 无依赖本地兜底与一键资源回收

- 即使目标机器未安装 `ego-browser`、未安装系统 Chrome 且无在线远端 VPS，内置零依赖本地兜底仍可自动降级为 `local_http_reader`（`defuddle.md` / `r.jina.ai`）-> `local_direct_http`（纯 Rust 原生 HTTP + HTML 正文提取），保障搜索与抓取可用。
- 所有本地浏览器执行均受并发上限（最多 3 路）、`try/finally` TaskSpace 回收、`kill_on_drop` 子进程终止与 RAII 临时目录删除保护。
- 一键回收入口：调用 `web.search({ cleanup: true })` 或 `POST /api/web/cleanup`，可一键清理全部残留 `ha-search-*` 空间与 `ha-headless-chrome-*` 临时目录。

## 5. 并发调研与路由巡检

- 多维度调研任务（如同时查官方文档、社区讨论和竞品对比），由隐式 Agent 并发扇出多个只读搜索子任务并行调用 `web.search` / `web.fetch` 后汇总，并保留原始来源链接。
- 如需查看当前已学习到的网站路由记忆和在线远端 VPS 节点，调用 `web.search({ inspectRoutes: true })`。
