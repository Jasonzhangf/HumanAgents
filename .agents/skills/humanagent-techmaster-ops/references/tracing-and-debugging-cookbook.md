# End-to-End Tracing & Debugging Cookbook

Start from the concrete failing entry point, collect observed evidence (`file:line`, WAL event, HTTP response, command exit code), and trace to the first deviation before proposing any edit.

## 1. Static Code Navigation (`nn code` / In-Agent `code.*`)

Prefer AST-indexed semantic queries over blind text grep:

- Inside HumanAgent agents: `code.search`, `code.symbols`, `code.calls`, `code.value_flow`, `code.query`.
- From shell (`nn` CLI; never pass `--db-path` in routine calls so samples record under `~/.nn-node/`):
  ```sh
  nn code symbols '{"query":"clamp_bedrock_tunables","includeBody":true}'
  nn code calls '{"symbol":"ensure_self_source_tech_master","compact":true}'
  nn code value-flow '{"symbol":"BedrockTunables"}'
  nn code search '{"query":"UPGRADE_AUTHORITY_DENIED"}'
  ```
- Fall back to `rg` / `read_file` only for multiline regexes, unsupported languages, Git diffs/history, or tool gaps.

## 2. Task, Turn & WAL Forensics

Every task's ground truth lives in `~/.humanagent/tasks/<taskId>/`:

- `journal.jsonl` — authoritative `Append-Only WAL` (status transitions, `owner_epoch`, tool calls, `ReviewReceipt`, `goal_patches`, quarantine events).
- `trace.jsonl` — step-by-step LLM request/response timing, token usage, cache hit/miss, and error payloads.
- `live-turn-context.json` — current cached live turn context.
- In-agent tools: `checkpoint.read(compact=true)`, `checkpoint.tree`, `checkpoint.search`.
- HTTP read queries:
  - `GET /api/query/task/detail?taskId=<id>&detailId=<optional>`
  - `GET /api/query/task/archived?q=<query>&agentKey=<key>`
  - `GET /api/query/checkpoint/search?agentKey=<key>&q=<query>`

## 3. Control-Plane, Bedrock & Plugin Probes

All read queries route through `GET /api/query/{resource}/{view}` (`crates/ha-server/src/routes/query_table.rs`):

| Domain | HTTP Probe | In-Agent Tool |
| --- | --- | --- |
| Passive Bedrock health | `GET /api/query/bedrock/health` | — |
| Live `BedrockTunables` | `GET /api/query/runtime/bedrock_tunables` | — |
| Startup gate / pause | `GET /api/query/runtime/startup_gate` | — |
| Dynamic plugins & state | `GET /api/query/plugin/list` | `plugin.inspect` |
| Cordis fiber dependency graph | `GET /api/query/plugin/cordis_graph` | `plugin.inspect` |
| Rehearsal receipts | `GET /api/query/plugin/rehearsal_receipts?pluginId=<id>&limit=20` | `plugin.inspect` |
| Upgrade approval inbox | `GET /api/query/upgrade/inbox_list?status=pendingApproval&limit=50` | `upgrade.inbox_list` |
| Hot-override status & telemetry | `GET /api/query/hot_override/status` / `telemetry?kind=...&onlyFailures=true` | `tech_master.override_telemetry` |
| TechMaster evolution history | `GET /api/query/tech_master_evolution/status` / `history?limit=20` | `tech_master.evolution_inspect` |
| Pending OTA & snapshots | `GET /api/query/daemon/releases` / `snapshots` | — |
| Daemon macOS permissions | `GET /api/query/daemon/permissions` | — |

## 4. Governance & Architecture Diagnostics

```sh
# Full schematic netlist & zero-branch audit
chip-netlist build --root . --strict | python3 -c "import sys,json; print(json.dumps(json.load(sys.stdin)['summary'], indent=2))"
chip-netlist table --root .

# Table-driven PDP audit & standard check
python3 ~/.agents/skills/table-driven-architecture/scripts/table_tool.py check-standard --root . --strict
python3 ~/.agents/skills/table-driven-architecture/scripts/table_tool.py audit --root . --live --check-code --strict

# Repo gates
node scripts/quality-gates.mjs
node scripts/slow-evolution-gate.mjs --base origin/main
bash .agents/skills/verify-humanagent/scripts/verify-humanagent.sh self-proof --bin "$CARGO_TARGET_DIR/debug/humanagent-rs"
```

## 5. Symptom-to-First-Deviation Triage Table

| Symptom | First Probe | Likely Root Cause / Fix Path |
| --- | --- | --- |
| `UPGRADE_AUTHORITY_DENIED` on `plugin.*` or `upgrade.triage` | Check `selfSourceRepoPath` in `runtime-settings.json` and caller `agentKey` | Caller is not `<self_project>:tech_master` or is a subagent; update binding via `runtime.set_self_source_repo` or route via `upgrade.request` |
| `HANDWRITTEN_BRANCH_IN_CHIP` in `chip-netlist --strict` | Read exact `file:line` in `zero_branch_errors` | Non-test `if`/`match` in a `// @chip:circuit-pure` file; refactor with `ha_types::circuit_ops` / `pipeline_runtime::operators::mux` / static lookup table |
| `slow-evolution-gate.mjs` exits `1` | Inspect listed touched files vs `config/slow-evolution-bedrock.json` | Tier 1 Bedrock file edited without `BUG-...` in commit msg (or `BEDROCK_DEFECT_APPROVED=1`); consider `BedrockTunables` first |
| KV-cache prefix hit rate drops | `GET /api/query/bedrock/health` + inspect `live-turn-context.json` & `trace.jsonl` | Volatile data leaked into `Layer::System` prefix (BP1–BP4), or `SKILL.md` / `promptSectionOverrides` churn |
| Turn stalled or empty response loops | `tasks/<id>/trace.jsonl` + `journal.jsonl` | Check `turnLoop.maxEmptyResponseRetries`, `maxTransientRetries`, `transientRetriesBeforeFailover`, provider quota (`GET /api/query/provider/quota`) |
| Task quarantined on boot | `GET /api/query/bedrock/health` (`bootRecoveryQuarantineCount`) + `journal.jsonl` | `boot_recovery` `Poison Pill Quarantine` triggered by `poisonPillCrashThreshold`/`poisonPillRetryThreshold`; inspect crash cause before resuming |
| WASM UI stale or HTTP 404 on `/api/query/*` | `docs/ui/v2/ha_ui.wasm` mtime + `tests/release/multi-client-wasm-sync.test.mjs` | Rebuild `ha-ui` WASM, run `sync-client-wasm-ui.mjs`, and verify slash routes (`/api/query/{resource}/{view}`, not dot-form) |
| Pending OTA banner not showing | `GET /api/query/daemon/releases` + `~/.humanagent/releases/pending/` | Run `scripts/stage-ota-release.sh [--seal-bedrock]` and verify `pendingUpdateReady: true` |
| Plugin promoted then reverted to LKG | `GET /api/query/plugin/cordis_graph` + `plugin.inspect` | Observation window hit `observingFailureThreshold` or `contract_version` changed (`CascadeSuspendDependents`); check sidecar stderr & `RehearsalReceipt` |
