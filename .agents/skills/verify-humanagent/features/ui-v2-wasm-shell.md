# UI V2 WASM shell

The V2 WebUI is a single-page Rust/WASM shell served from `docs/ui/v2/` (`index.html`, `styles.css`, `ha_ui.wasm`, `ui-version.json`). The Rust daemon serves it at `/v2/` and redirects `/` to `/v2/`; the handwritten V1 JavaScript UI has been permanently ablated.

## Sub-features

- `v2-shell-and-wasm-assets` redirects `/` to `/v2/` and serves `index.html`, `styles.css`, `ha_ui.wasm` (`\0asm` binary), and `ui-version.json` (`2.x`).
- `v2-inline-hitl-and-navigation` renders `#ha-inline-scene-approvals` (`article[data-inline-approval-task]`) and `#ha-active-drawer` (`[data-open-drawer="approvals"]`), supports inline custom reply approval and `[data-task-act="reject"]` rejection, creates/renames workspaces, and navigates all 6 sidebar panels (`history`, `memory`, `overview`, `stats`, `nodes`, `workspaces`).
- `v2-rich-markdown-and-conclusion-chrome` renders GFM tables (`table.hairline-table`), monochrome Mermaid SVGs (`svg.ha-mermaid-svg`), document chips (`button.doc-path-chip`), plain progress replies (`article.is-plain-assistant`), and outcome-stamped task conclusions (`msg-task-conclusion`) with zero blue tokens and zero horizontal overflow across desktop (`1440x900`) and mobile (`390x844`) viewports.
- `v2-sidebar-role-taxonomy-and-header-state` resolves sidebar role labels and taxonomy CSS classes strictly from `AGENT_ROLE_DISPLAY_TABLE` (`交互` / `后台编排` / `Worker`, `role-kind-*`), resolves project/role header badges and quiet idle suppression strictly from `SPACE_PROJECT_HEADER_STATE_TABLE` / `SPACE_ROLE_HEADER_STATE_TABLE`, and enforces `[G2]` in `crates/ha-ui/build.rs`.
- `v2-transient-retry-error-live-stream` drives transient retry step lifecycles strictly from `LIVE_JOURNAL_TRANSIENT_STEP_TABLE` and `TASK_STATUS_TRANSIENT_ERROR_ELIGIBLE_TABLE`, renders active retry errors transiently in red via `LIVE_STREAM_HEAD_VISUAL_TABLE`, clears them immediately on subsequent healthy events or non-retrying statuses, and enforces `[G3]` in `crates/ha-ui/build.rs`.
- `v2-codex-hollow-icons-and-text-reduction` (`BUG-proj-787818a8-0161`) replaces all 61 icons in `crates/ha-ui/src/icons.rs` with Codex-style plump hollow `24x24` rounded `currentColor` vector SVGs (optical stroke `2.0` at `<=18px`, `1.9` at `>18px`, semantic green/red dots), maps each Swarm role in `AGENT_ROLE_DISPLAY_TABLE` to a distinct role icon, converts topbar chrome/theme/settings/pause/add-workspace/menu actions to compact icon buttons with tooltips & `aria-label`, collapses `.tool-tab-label` to pure icons on narrow screens (`<=960px`), and verifies Dark/Light/Mobile rendering via `verify:empirical` (`e2e:ui:v2`, `ui_codex_icons_whitebox`, `v2-codex-icons-blackbox.test.mjs`).
- `v2-sidebar-new-workspace-entry` (`BUG-proj-787818a8-0181`, `BUG-proj-787818a8-0182`) restores a visible `+ New Workspace` button (`.sb-new-ws-btn`, `data-goto-panel="workspaces"`, `data-icon="act_plus"`) in the Sessions-first `.ha-sessions-sidebar` header, replaces the redundant existing-workspace CRUD list in `render_workspaces_panel` with an interactive directory picker powered by `GET /api/query/fs/dirs?path=...` (quick roots, clickable breadcrumbs, `↑ 上一级`, live filter, scrollable folder list, one-click `+ 添加`, `已添加` tag for registered directories, and pre-filled cwd jump/custom-name footer), exits `ImplicitReadonlyDrill` and closes mobile left-sidebar overlays in `UiV2Action::OpenPanel`, and is covered by `ui_new_workspace_entry_whitebox`, `ui_workspace_dir_picker_whitebox`, `v2-new-workspace-entry-blackbox.test.mjs`, and `v2-workspace-dir-picker-blackbox.test.mjs`.

## How to get to it (user POV)

- Open `http://127.0.0.1:<port>/` (redirects to `/v2/`) in a browser after starting `humanagent-rs serve`.
- Submit normal or `[ask]` prompts from `#ha-composer-input`, resolve inline HITL decision cards in `#ha-inline-scene-approvals` or the Approvals Inbox drawer, create/rename workspaces, and switch center-stage panels.

## Driving it with verify-humanagent.sh

Preconditions:

- Isolated server launched via `verify-humanagent.sh launch --run-dir <run_dir>` with `--ui-root <repo>/docs/ui`.
- Global `playwright` with Chromium is installed for browser E2E (`pnpm run e2e:ui:v2`).

- **Drive HTTP bundle proof.** `verify-humanagent.sh drive` captures `/` -> `/v2/` redirect metadata, `ui_index.html`, `ui_ha_ui.wasm` (`\0asm` magic + byte count), and `ui_version.json`.
- **Drive real Chromium WASM proof.** Run `pnpm run e2e:ui:v2`. It launches an isolated daemon via `verify-humanagent.sh launch`, mounts `/v2/ha_ui.wasm` in Chromium, verifies composer submit + conclusion chrome, drives HITL `[ask]` waiting + approvals drawer + custom reply + reject flows, creates/renames a workspace, visits all 6 sidebar panels, and verifies GFM table + monochrome Mermaid SVG + doc chip + zero horizontal overflow across `1440x900` and `390x844`.
- **Verify shipped WASM C-ABI & multi-client sync.** Run `pnpm run test:ui:behavior` and `pnpm run test:ui:design`.

## Gotchas

- `pnpm run e2e:ui:v2` reports `VERIFY_UNREACHABLE: playwright module not found` if Playwright is missing; install with `npm install -g playwright && playwright install chromium`.
- Plain assistant progress replies must never render `任务结论` / `正式结案` chrome; internal non-human escalations (`requiresHuman: false`) must render calm `内部请示中` status rather than red human alerts.
- After modifying `crates/ha-ui`, rebuild and sync `docs/ui/v2/ha_ui.wasm` (and client offline bundles) before running `e2e:ui:v2` and `test:ui:behavior`.
