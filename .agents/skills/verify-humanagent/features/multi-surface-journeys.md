# Multi-surface journeys

Multi-surface journeys verify that mutations initiated on one public surface (CLI, HTTP command gateway, OS process lifecycle, or V2 WASM WebUI) remain consistent when observed and continued from every other surface.

## Sub-features

- `cli-to-http-and-webui-workspace-journey` onboards a workspace through the `humanagent-rs workspace create` CLI, verifies immediate projection in `GET /api/workspaces` and `humanagent-rs projects --json`, and selects/navigates the project in V2 WASM WebUI.
- `http-hitl-across-crash-to-sse-and-journal` submits an `[ask]` task over HTTP, survives a hard `SIGKILL` daemon restart via WAL Boot Recovery, resolves approval via `/api/op/task/{id}`, replays updates via `GET /api/events?sinceSeq=`, and verifies the audit trail in `/api/tasks/{id}/journal`.
- `cli-compact-to-http-cold-readback` runs `humanagent-rs compact --days 0` from the CLI to pack closed task journals into `.pack.jsonl.idx` archives and reads them back transparently over HTTP `GET /api/tasks/{id}/journal`.

## How to get to it (user POV)

- Create workspaces or compact data from the terminal with `humanagent-rs`, interact with agents and resolve HITL approvals in the V2 WebUI (`/v2/`) or over HTTP, and inspect live updates via `/api/events`.
- Run `pnpm run verify:empirical` to execute both the cross-process CLI/HTTP/SSE `self-proof` and the Chromium V2 WASM journey back to back.

## Driving it with verify-humanagent.sh

Preconditions:

- `humanagent-rs` binary is built (`cargo build --bin humanagent-rs`).
- Isolated temp root `/Volumes/extension/tmp/humanagent/` (or `$HA_TMP_ROOT`) is writable.

- **Run CLI + HTTP + SSE + Crash + Compaction journey.** Run `verify-humanagent.sh self-proof --bin <path/to/humanagent-rs>` (or `pnpm run verify:self-proof`). Confirm `manifest.json` reports `"status": "verified"` for `multi-surface-journeys` and `proofSurvived: true`.
- **Run HTTP + V2 WASM Browser HITL journey.** Run `pnpm run e2e:ui:v2` to onboard a workspace, submit `[ask]` in the V2 WASM composer, approve inline in `#ha-inline-scene-approvals`, switch Project Center tabs, and confirm persisted HTTP `/api/tasks` state matches the browser DOM.

## Gotchas

- Never mix a shared host `~/.humanagent` directory into multi-surface tests; all CLI, HTTP, and browser surfaces in a journey must target the exact `--url` and `--data-root` of the isolated `verify-<run_id>` instance.
- Always capture `sse_probe.txt` sequence cursors after a daemon restart before asserting `sinceSeq` replay on the restarted process, as the in-memory SSE replay ring resets its epoch per daemon boot while WAL task journals persist across boots.
