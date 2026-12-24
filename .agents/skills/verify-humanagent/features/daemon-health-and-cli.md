# Daemon health and CLI

Daemon health and CLI lets operators and verification harnesses confirm server liveness, verify zero host cross-talk, register and query workspaces and project status from the terminal, and tear down isolated instances cleanly.

## Sub-features

- `health-and-isolation` returns HTTP `200` on `GET /api/health` (`ok: true`, `engine: "rust"`) and `GET /api/nodes` (`nodes.length == 1`, `isSelf: true`, zero host workspaces).
- `cli-workspace-projects-and-status` creates workspaces via `humanagent-rs workspace create --mkdir`, lists registered projects via `humanagent-rs projects --url <base_url> --json`, and queries project status via `humanagent-rs status --project global --url <base_url> --json`.
- `lifecycle-cleanup` terminates only the recorded PID in `server.pid`, removes `--run-dir`, and confirms `--evidence-dir` survives.

## How to get to it (user POV)

- Call `GET /api/health` and `GET /api/nodes` over HTTP.
- Run `humanagent-rs workspace create --cwd <path> --name <name> --mkdir --url <base_url> --json`, `humanagent-rs projects --url <base_url> --json`, and `humanagent-rs status --project global --url <base_url> --json`.
- Run `verify-humanagent.sh self-proof` for an automated `Launch -> Doctor -> Drive -> Cleanup` cycle; run `pnpm run verify:empirical` to add the V2 WebUI browser proof.

## Driving it with verify-humanagent.sh

Preconditions:

- `humanagent-rs` binary is built via `cargo build --bin humanagent-rs` (or passed via `--bin`).
- `/Volumes/extension/tmp/humanagent/` (or `$HA_TMP_ROOT`) is writable.

- **Launch and health gate.** Run `verify-humanagent.sh launch --run-dir <run_dir>`. Exit code is `0` and JSON output reports `ok: true`, `pid`, and loopback `baseUrl`.
- **Read-only doctor.** Run `verify-humanagent.sh doctor --run-dir <run_dir>`. Exit code is `0` and reports `engine: "rust"` and `globalProjectCount >= 1`.
- **CLI onboarding and query proof.** Run `verify-humanagent.sh drive --run-dir <run_dir> --evidence-dir <ev_dir>`. `health.json` and `nodes.json` return HTTP `200`, `cli_ws_create.json` registers `VerifyProj`, `cli_projects.exit` and `cli_status.exit` are `0`, and `cli_status.json` reports `ok: true` for `project.projectId == "global"`.
- **PID-only cleanup.** Run `verify-humanagent.sh cleanup --run-dir <run_dir> --evidence-dir <ev_dir>`. Exit code is `0`, `proofSurvived` is `true`, and `<run_dir>` is removed.

## Gotchas

- Never use `pkill` or `killall`; always terminate only the PID saved in `server.pid`.
- Never run `humanagent-rs daemon restart` against a live host daemon during verification.
- Capture real `$HOME` before overriding `HOME` in the isolated server environment so `APPSDK_SEALED_CHIPS_DIR` still resolves.
