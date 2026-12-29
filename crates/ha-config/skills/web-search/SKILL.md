---
name: web-search
description: "Three-tier zero-cost web search and extraction pipeline (structured APIs, markdown fetch, local browser) with hot-override support."
disable-model-invocation: false
user-invocable: true
---

# Web Search (Three-Tier Zero-Cost Search & Extraction Pipeline)

HumanAgent intentionally omits dedicated `web.search` / `web.fetch` tool schemas. After loading this skill on demand, execute web search and extraction via `exec.op(action="run", command=...)` from lightest to heaviest tier.

<!-- ha:local-browser-env:start -->
## Local Browser & Web Search Environment
- (Runtime probes local browser binaries on startup.)
<!-- ha:local-browser-env:end -->

## 1. Three-Tier Priority Pipeline

| Tier | Best For | Primary Entry (Zero API Key First) |
|---|---|---|
| Tier 1: Fast Structured Search | OSS repos, code implementations, Issues/PRs, docs | `gh search repos/code/issues`, `gh api`; `$SEARXNG_URL/search?format=json&q=...` if configured; or `monid` |
| Tier 2: Fast Markdown Fetch | Known URLs (READMEs, docs, RFCs, blogs, papers) | `curl -fsSL --max-time 15 "https://r.jina.ai/<URL>"`; fallback to `curl` + Python `html.parser`/readability |
| Tier 3: JS-Rendered / Anti-Bot / Interactive | SERPs, dynamic SPAs, login/CAPTCHA flows | Follow probed `strategy`: `nn-browser` (`iso-search`) -> `ego-browser` -> system Chrome -> local `crawl4ai` (`crwl`) -> `exec.op(action="remote_run", ...)` |

## 2. Tier 1 & Tier 2 Quick Commands

```sh
gh search repos "mcp searxng crawl4ai" --limit 10 --json fullName,description,stargazersCount,url
gh search code "parse_stun_xor_mapped_ipv4" --language rust --limit 10
test -n "${SEARXNG_URL:-}" && curl -fsSL --get "$SEARXNG_URL/search" --data-urlencode "q=$QUERY" --data-urlencode "format=json"
curl -fsSL --max-time 15 "https://r.jina.ai/https://example.com/docs"
```

## 3. Tier 3: Browser Engine Selection by `strategy`

| Probed `strategy` | Local Binaries Ready | Standard Execution |
|---|---|---|
| `nn_browser_over_ego` | `nn-browser` + `ego-browser` | Run `nn-browser` with isolated profile `iso-search`; switch to `ego-browser` only for human login/CAPTCHA takeover |
| `nn_browser_over_system_chrome` | `nn-browser` + system Chrome | Prefer `nn-browser`, fallback to headless system Chrome |
| `nn_browser_missing_backend` | `nn-browser` only | Dispatch to a browser-equipped peer via `exec.op(action="remote_run", ...)` |
| `ego_browser_direct` | `ego-browser` only | Run `ego-browser nodejs` (`createTaskSpace` -> `page.goto` -> `page.snapshot()` -> `task.finish({ keep: [] })`) |
| `system_chrome_or_bridge` | system Chrome only | Headless Chrome or `ego-browser` |
| `no_local_browser_fallback` | none | Dispatch via `exec.op(action="remote_run", ...)` or stay on Tier 1/Tier 2 |

```sh
(
  set -eu
  umask 077
  export PATH="$HOME/.local/bin:/opt/homebrew/bin:$PATH"
  export NN_BROWSER_BACKEND=ego-browser NN_BROWSER_EGO_PROFILES='{"iso-search":"nn-browser"}'
  cli="$HOME/.local/bin/nn-browser"
  "$cli" doctor --profile-id iso-search
  "$cli" run --goal "$GOAL_JSON"
)
```

- Default state DB: `~/.nn-node/nn_browser_state.sqlite3`; preset routes: `~/.nn-node/share/nn-browser/search-routes.mjs`. Never pass `Default`, `Profile 1`, or empty `profileId` (read `~/.agents/skills/nn-browser/SKILL.md` or `ego-browser/SKILL.md` on demand). Always close `ego-browser` TaskSpaces via `task.finish({ keep: [] })`.

## 4. Android On-Device WebView Search (PRoot / Standalone Mode)

On Android standalone mode, call `tool.call(name="android.browser_search", arguments={"query":"...","engine":"bing","maxResults":8})` or use `ha-bridge`:

```sh
ha-bridge POST /api/android/browser/search '{"query":"Rust async runtime","engine":"bing","maxResults":8}'
ha-bridge POST /api/android/browser/op '{"action":"get_readable","url":"https://example.com"}'
ha-bridge POST /api/android/browser/op '{"action":"find_elements"}'
```

## 5. Hot-Override & Self-Evolution

- Watched by default in `~/.humanagent/overrides/watched.json`; hot overrides at `~/.humanagent/overrides/skills/web-search/SKILL.md` supersede `~/.humanagent/skills/web-search/SKILL.md` and revert cleanly on disable/delete.
- TechMaster audits latency/success via `tool.call(name="tech_master.override_telemetry", arguments={"action":"audit_watched","sinceHours":24})` and stages tested upgrades via `tool.call(name="tech_master.override_manage", arguments={"action":"stage_and_activate","kind":"skill","id":"web-search", ...})`.
