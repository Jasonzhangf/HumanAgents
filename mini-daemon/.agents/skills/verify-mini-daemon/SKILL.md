---
name: verify-mini-daemon
description: "Empirical black-box verification skill for mini-daemon Zero-Logic Kernel (HTTP/SSE, CLI, WAL, Sidecar, WASM, mini-rollback): isolated Launch, Doctor, 5-dimension Drive, surviving Evidence, and zero-leak Cleanup."
disable-model-invocation: true
user-invocable: true
---

# Verify Mini-Daemon

Empirical black-box verification harness for `mini-daemon` (`humanagent-mini`, `mini-rollback`, Sidecar `plugin-*` binaries, and zero-import `wasm32` chips) driven strictly through isolated public HTTP/SSE, CLI, filesystem WAL, and JSON-RPC interfaces.

## Launch

Build workspace binaries once (`cargo build --workspace`) or point `--target-dir` at `/Volumes/Intel/cargo-target/debug`. Each verification dimension launches `humanagent-mini serve` against a fresh isolated data root under `/Volumes/extension/tmp/humanagent/mini-daemon-verify-<ts>-<pid>/` with `--port 0` (ephemeral loopback port discovered via `<data-root>/daemon.addr`) and records the exact server PID in `<run-dir>/pids/*.pid`.

Never bind to the live `humanagent-rs` daemon port, never write to `~/.humanagent`, and never use `/tmp` or `/private/tmp`.

## Doctor

Before driving any dimension, `scripts/verify-mini-daemon.sh` verifies:

1. Required compiled binaries (`humanagent-mini`, `mini-rollback`, `plugin-http-llm`, `plugin-patrol`) and zero-import `.wasm` artifacts (`wasm_chip_v1.wasm`, `wasm_chip_v2_faulty.wasm`, `wasm_chip_legacy.wasm`) exist.
2. Recorded server PID is alive (`kill -0 <pid>`).
3. `GET /api/health` returns HTTP `200` with `"ok": true` and `"kernel": "mini-daemon"`, and `GET /api/liveness` returns HTTP `200` with `"alive": true`.

## Drive

Run the complete governance + 5-dimension black-box suite from the `mini-daemon` workspace root:

```bash
bash .agents/skills/verify-mini-daemon/scripts/verify-mini-daemon.sh --mode all
```

Targeted single-dimension runs are supported via `--mode gov|dim1|dim2|dim3|dim4|dim5|dim6|dim7|dim8`:

- `dim1`: Declarative zero-restart hot reload, in-flight Turn epoch pinning, fail-closed invalid DAG/policy rejection, WAL integrity, and declarative rollback (`features/declarative-hot-reload.md`).
- `dim2`: Multi-Sidecar blue/green drain (`plugin-http-llm` v1->v2 while `plugin-patrol` stays live uninterrupted) + incompatible SemVer `protocol_major` fail-closed rejection (`features/sidecar-blue-green.md`).
- `dim3`: Dual WASM ABI (`appsdk-chip-wasm/v1` + legacy `ha_alloc`/`ha_eval`), faulty v2 consecutive-fault automatic LKG rollback via `mini-rollback`, and out-of-band `mini-rollback force module:<id>|kernel` CLI verification (`features/wasm-rollback.md`).
- `dim4`: Minimal modularity plug/unplug isolation (`--provider-mode fake`, disabled plugins returning `503 PLUGIN_UNAVAILABLE`, SSE `sinceSeq` replay + `resync` gap, WAL persistence) + governance gate suite (`features/daemon-health.md`).
- `dim5`: Mid-flight `SIGKILL` crash recovery, lease epoch bump, poison-pill quarantine, forward-schema unknown-field preservation, sanitized shadow `~/.humanagent` canary, CLI parity, `--ui-only` live UI swap, and Commit-Confirmed / 1-click LKG rollback (`features/crash-recovery-canary.md`).
- `dim6`: Read-only sanitized shadow compatibility with real `~/.humanagent` (`journal.jsonl`-only task folding without `snapshot.json`, `/api/health`, `/api/state/snapshot` `sinceVersion` unchanged, `/api/system/ui-schema`, real shadow `swarm-board` & `tickets.jsonl`, zero `501 DEFERRED_DOMAIN`) (`features/shadow-real-compat.md`).
- `dim7`: Real multi-turn streaming loop against `plugin-http-llm` (`reasoning.delta`/`assistant.delta`/`tool.started`/`tool.completed` SSE, `write_file`/`read_file`/`exec_command`/`turn.end`, `tool_call_id` WAL dedup, `ask.user` + `approval_inbox.resolve`, `swarm.spawn`, `steer`/`stop` checkpoint, and context-pressure compaction) (`features/multi-turn-streaming-tools.md`).
- `dim8`: Unified scoped board (`project`/`global`), mention & screenshot parsing, non-blocking ticket lifecycle with `@issuer` auto-return, `Lead -> Worker -> Verifier -> Lead` completion auto-routing, and compact byte-capped SSE replay (`features/scoped-board-ticket-sse.md`).

## Evidence

- Persistent evidence directory (strictly outside `--run-dir`, survives cleanup):
  `.agents/skills/verify-mini-daemon/evidence/`
- Saved artifacts include:
  - `manifest.json`: overall pass/fail matrix, binary paths, timestamps, cleanup leak check (`0` leaked PIDs, `0` leftover temp dirs).
  - `governance.json` & `governance.log`: full `scripts/check-governance.sh` + `cargo test` receipts.
  - `dim1_declarative_hot_reload.json`, `dim2_sidecar_blue_green.json`, `dim3_wasm_rollback.json`, `dim4_modularity_sse.json`, `dim5_crash_canary.json`, `dim6_real_shadow_compat.json`, `dim7_multiturn_tools.json`, `dim8_board_ticket_sse.json`, `parity_diff.json`: exact HTTP status codes, JSON responses, CLI outputs, machine-counted parity diffs, and disk WAL/pointer readbacks.
- Every dimension captures action + HTTP/CLI status + persisted disk side-effect readback.

## Cleanup

An `EXIT` trap inside `scripts/verify-mini-daemon.sh` unconditionally stops ONLY the exact PIDs recorded under `<run-dir>/pids/*.pid` (sending `SIGTERM`, waiting up to 3s, then `SIGKILL` only on stubborn recorded PIDs — never `pkill`/`killall`), removes `<run-dir>` under `/Volumes/extension/tmp/humanagent/`, and asserts:

1. Zero recorded PIDs remain alive.
2. `<run-dir>` no longer exists.
3. `.agents/skills/verify-mini-daemon/evidence/manifest.json` and all dimension JSON receipts still exist on disk.

## Helpers

- [scripts/verify-mini-daemon.sh](./scripts/verify-mini-daemon.sh) (`chmod 0755`): self-contained `Launch -> Doctor -> Drive -> Evidence -> Cleanup` black-box verification runner.
  - Usage: `bash .agents/skills/verify-mini-daemon/scripts/verify-mini-daemon.sh [--mode all|gov|dim1|dim2|dim3|dim4|dim5|dim6|dim7|dim8] [--evidence-dir <DIR>] [--target-dir <DIR>]`
