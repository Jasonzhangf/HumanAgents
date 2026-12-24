# UI V2 WASM shell

The V2 WebUI is a single-page Rust/WASM shell served from `docs/ui/v2/` (`index.html`, `styles.css`, `ha_ui.wasm`, `ui-version.json`). The Rust daemon serves it at `/v2/` and redirects `/` to `/v2/`; the handwritten V1 JavaScript UI has been ablated.

## Sub-features

- `v2-shell-entry` serves `/v2/` and redirects `/` to `/v2/` without any V1 JavaScript bundle.
- `v2-wasm-assets` serves `ha_ui.wasm` (valid wasm binary), `styles.css`, and `ui-version.json` with a compatible API range.
- `v2-chat-conclusion-chrome` renders plain assistant progress replies as `article.is-plain-assistant` without conclusion banner/footer, and renders only `isTaskConclusion=true` chat records as `msg-task-conclusion` cards mapped by `taskOutcome` (`succeeded` / `failed` / `blocked` / `stopped`).
- `v2-hitl-approval-inline` surfaces a Waiting task's pending ask as an inline approval card (`article[data-inline-approval-task]`) in the chat stream; submitting a custom reply (`data-approval-custom-input` / `data-approval-custom-submit`) posts `op=approve` with the reply as `note` and resumes the same task.
- `v2-approvals-drawer` opens the approvals inbox drawer from the sidebar entry (`[data-open-drawer="approvals"]`) showing pending decisions, and closes it via the drawer's `close-overlays` button.
- `v2-sidebar-panels` navigates the sidebar panel entries (`data-goto-panel` history / memory / overview / stats / nodes / workspaces) and renders each panel inside `#ha-stream-scroll[data-center-stage-tab]`.
- `v2-workspace-manage` creates a workspace with name + working directory (`#input-ws-name`, `#input-ws-cwd`, `[data-ui-act="create-workspace"]`) and renames it (`#input-ws-update-name-<id>`, `[data-bop-form="workspace-update:<id>"]`).

## How to get to it (user POV)

- Open `http://127.0.0.1:<port>/` (or `/v2/`) in a browser after starting `humanagent-rs serve`.
- Submit a message from the composer (`#ha-composer-input`) and watch the chat timeline render from the WASM shell.
- Fetch `GET /v2/ha_ui.wasm` and `GET /v2/ui-version.json` directly over HTTP.

## Driving it with verify-humanagent.sh

Preconditions:

- Isolated server launched with `verify-humanagent.sh launch --run-dir <run_dir>` (UI root resolves to `<repo>/docs/ui`).
- `doctor --run-dir <run_dir>` exits `0`.

- **Drive HTTP projection proof.** `verify-humanagent.sh drive --run-dir <run_dir> --evidence-dir <ev_dir>` captures `ui_index.html`, `ui_ha_ui.wasm`, `ui_version.json` and the `/` → `/v2/` redirect code in `manifest.json` (`rootRedirectV2`, `v2IndexHttp`, `v2WasmMagic`, `v2UiVersion`, `sseProbe`).
- **Drive real browser proof.** Run `pnpm run e2e:ui:v2` (alias `pnpm run e2e:mia:rust`). It launches its own isolated server through `verify-humanagent.sh launch`, opens `/v2/` in Playwright Chromium, submits `#ha-composer-input`, waits for the fake-provider task to succeed, then verifies the succeeded conclusion card and a route-injected history containing a plain progress reply plus a `stopped` conclusion record. It then drives the HITL flow end-to-end (submit `[ask] 请向我确认输出格式` → task parks in `waiting` → inline approval card shows the question and `发送/批准放行/驳回` actions → custom reply `JSON 格式` posted from the card → same task `succeeded` with `审批通过后已完成任务：JSON 格式` and inbox drained; then a second `[ask]` rejected via the card's `驳回` button → task `failed`, failed conclusion card `审批被 human 明确拒绝` rendered, same task history holds `taskOutcome=failed`, inbox drained) and the workspace flow (create `verify-ws-*` with a real on-disk cwd via the Workspaces panel, then rename it and verify `/api/workspaces` + UI text). While waiting it also asserts the approvals drawer lists the pending ask and closes cleanly, and it finishes by navigating every sidebar panel (history/memory/overview/stats/nodes/workspaces), asserting the stage tab and expected panel content with zero page errors.
- **Verify bundle sync.** Run `pnpm run test:ui:design` (`tests/release/multi-client-wasm-sync.test.mjs`) to confirm `docs/ui/v2/ha_ui.wasm` matches the iOS `OfflineUI` copy and the WASM ABI dispatch path.

## Gotchas

- `pnpm run e2e:ui:v2` reports `VERIFY_UNREACHABLE: playwright module not found` when the global playwright package is absent; install it with `npm install -g playwright && playwright install chromium`.
- Plain progress messages must never show `任务结论` / `正式结案` chrome; only chat records with `isTaskConclusion: true` carry `taskOutcome`.
- After changing `crates/ha-ui`, rebuild and sync `docs/ui/v2/ha_ui.wasm` before verifying, or the browser proves the stale bundle instead of your change.
- Keep evidence directories (`--evidence-dir`) outside `--run-dir` so screenshots and `manifest.json` survive cleanup.