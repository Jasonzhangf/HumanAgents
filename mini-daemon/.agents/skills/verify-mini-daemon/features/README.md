# Mini-Daemon Verification Map

Empirical verification map for `mini-daemon` Zero-Logic Kernel covering all 5 empirical dimensions, governance gates, and drop-in HTTP/SSE/CLI surfaces.

## Baseline preconditions

- Use `/Volumes/extension/tmp/humanagent/mini-daemon-verify-*` (never `/tmp` or `/private/tmp`) for temporary runtime and shadow data roots.
- Keep `--evidence-dir` (`.agents/skills/verify-mini-daemon/evidence/`) strictly outside `--run-dir` so proof artifacts survive cleanup.
- Never target a live `humanagent-rs` daemon or write into live `~/.humanagent`.
- Compile real workspace binaries (`humanagent-mini`, `mini-rollback`, `plugin-*`) and `plugins/wasm-chips/dist/*.wasm` artifacts prior to running; zero core mocks are permitted.

## Driving conventions

- Drive only real public HTTP/SSE routes, compiled CLI subcommands, filesystem overlay/WAL paths, and Sidecar JSON-RPC / WASM plugin control-plane endpoints.
- Stop only exact PIDs recorded in `<run-dir>/pids/*.pid` during cleanup.

## Proof and skip reporting

- Capture action, HTTP/CLI exit status, response body, disk WAL/pointer readback, and post-cleanup survival in `.agents/skills/verify-mini-daemon/evidence/manifest.json`.
- Any unexercised path must be reported explicitly as `verified-unreachable` rather than skipped silently.

## Feature entry contract

Each feature file uses an H1 title, one intro paragraph, and four H2 sections in order:

1. `Sub-features`
2. `How to get to it (user POV)`
3. `Driving it with verify-mini-daemon.sh`
4. `Gotchas`

## Features

- [Declarative zero-restart hot reload](./declarative-hot-reload.md) covers Dimension 1: in-flight Turn epoch pinning, fail-closed invalid DAG/policy rejection, valid v2 hot swap, WAL integrity, and declarative rollback.
- [Sidecar blue/green drain and SemVer gate](./sidecar-blue-green.md) covers Dimension 2: dual live Sidecars, slow RPC graceful drain across v1->v2 promotion, sibling zero-interruption, and incompatible `protocol_major` fail-closed rejection.
- [WASM dual-ABI hot swap and mini-rollback](./wasm-rollback.md) covers Dimension 3: `appsdk-chip-wasm/v1` and legacy `ha_alloc`/`ha_eval` execution, faulty v2 consecutive-fault automatic LKG rollback, and out-of-band `mini-rollback` CLI recovery.
- [Daemon health, modularity isolation, and SSE replay](./daemon-health.md) covers Dimension 4: minimal kernel boot with optional plugins disabled (`503 PLUGIN_UNAVAILABLE`), `/api/health`, `/api/liveness`, SSE `sinceSeq` replay + gap `resync`, task WAL persistence, and governance zero-error checks.
- [Crash recovery, shadow canary, UI swap, and LKG rollback](./crash-recovery-canary.md) covers Dimension 5: mid-flight `SIGKILL` recovery, lease epoch bump, poison-pill quarantine, unknown-field preservation, sanitized shadow `~/.humanagent` canary, `--ui-only` swap, and Commit-Confirmed LKG rollback.
- [Drop-in API/CLI surface and governance gates](./drop-in-api-cli-governance.md) covers Day-1 governance checks (`check-governance.sh`, `appsdk verify`, `table_tool.py`, `dagpipe`, `chip-netlist`, `nn-code`, `cargo test`) and HTTP/CLI drop-in parity.
- [Real ~/.humanagent read-only shadow compatibility](./shadow-real-compat.md) covers Dimension 6: sanitized real `~/.humanagent` `journal.jsonl`-only task folding, drop-in `/api/health`, `/api/state/snapshot` (`sinceVersion` short-circuit), `/api/system/ui-schema`, and live shadow `swarm-board` & `tickets.jsonl` with zero `501 DEFERRED_DOMAIN`.
- [Multi-turn streaming agent loop and 21 tool primitives](./multi-turn-streaming-tools.md) covers Dimension 7: live `plugin-http-llm` streaming SSE deltas, real `write_file`/`read_file`/`exec_command`/`turn.end` loop, `tool_call_id` WAL idempotency dedup, `ask.user` + `approval_inbox.resolve`, `swarm.spawn`, `steer`/`stop` checkpoint, and context-pressure compaction.
- [Unified scoped board, non-blocking ticket, auto-routing, and SSE byte-cap](./scoped-board-ticket-sse.md) covers Dimension 8: `project`/`global` scoped boards, mention/screenshot parsing, non-blocking ticket lifecycle with `@issuer` auto-return, `Lead -> Worker -> Verifier -> Lead` completion routing, and compact byte-capped SSE replay.
