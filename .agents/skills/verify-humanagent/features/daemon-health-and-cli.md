# Daemon health and CLI

Daemon health and CLI lets operators and verification harnesses confirm server liveness, inspect node identity, query registered projects from the terminal, and tear down isolated instances cleanly.

## Sub-features

- `health-endpoint` returns HTTP `200` JSON with `ok`, `engine`, `nodeId`, and `role`.
- `cli-projects` lists registered workspaces in JSON format against an explicit `--url`.
- `lifecycle-cleanup` terminates only the recorded PID and deletes the disposable sandbox directory.

## How to get to it (user POV)

- Call `GET /api/health` over HTTP.
- Run `humanagent-rs projects --url <base_url> --json` or `humanagent-rs status --project global --url <base_url> --json`.
- Run `verify-humanagent.sh self-proof` for an automated Launch -> Doctor -> Drive -> Cleanup cycle; run `pnpm run verify:empirical` to add the V2 WebUI browser proof.

## Driving it with verify-humanagent.sh

Preconditions:

- `humanagent-rs` binary is built via `cargo build --bin humanagent-rs` (or passed via `--bin`).
- `/Volumes/extension/tmp/humanagent/` is writable.

- **Launch and health gate.** Run `verify-humanagent.sh launch --run-dir <run_dir>`. Exit code is `0` and JSON output reports `ok: true`, `pid`, and loopback `baseUrl`.
- **Read-only doctor.** Run `verify-humanagent.sh doctor --run-dir <run_dir>`. Exit code is `0` and reports `engine: "rust"` and `workspaceCount`.
- **CLI query and proof.** Run `verify-humanagent.sh drive --run-dir <run_dir> --evidence-dir <ev_dir>`. `health.json` returns HTTP `200`, `cli_projects.exit` and `cli_status.exit` are `0`, and `cli_status.json` reports `ok: true` for `project.projectId == "global"`.
- **PID-only cleanup.** Run `verify-humanagent.sh cleanup --run-dir <run_dir> --evidence-dir <ev_dir>`. Exit code is `0`, `proofSurvived` is `true`, and `<run_dir>` is removed.

## Gotchas

- Never use `pkill` or `killall`; always terminate only the PID saved in `server.pid`.
- Never run `humanagent-rs daemon restart` against a live host daemon during verification.
- Capture real `$HOME` before overriding `HOME` in the isolated server environment so `APPSDK_SEALED_CHIPS_DIR` still resolves.
