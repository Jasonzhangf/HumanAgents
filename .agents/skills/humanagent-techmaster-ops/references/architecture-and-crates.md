# Architecture & Single-Owner Crate Map

This reference documents HumanAgent's workspace layout, `Single-Owner` crate boundaries, runtime persistence root, lock hierarchy, dual-interactive self-source topology, and Cordis-inspired plugin composition model.

## 1. Single-Owner Crate Map

Every responsibility has one authoritative owner crate. Do not duplicate state machines, policy tables, or ledgers outside the owning crate.

| Crate / Path | Single-Owner Responsibility | Key Modules / Files |
| --- | --- | --- |
| `crates/ha-types` | Domain ontology, identity contracts, lifecycle enums, `BedrockTunables`, `BedrockHealthSnapshot`, pre-encoded SSE frames, zero-branch `circuit_ops` | `bedrock_tunables.rs`, `circuit_ops.rs` |
| `crates/ha-compile-gate` | Compile-time architectural fitness-function scanning primitives shared by `build.rs` gates | Shared AST/token gate checks |
| `crates/ha-config` | Config parsing, `PROMPT_ROLE_COMPOSITION_TABLE`, `OPERATION_CONTRACT_TABLE`, `ROUTE_PERMISSION_TABLE`, `Invalid Action Masking`, built-in skills | `op_contract_table.rs`, `route_permission_table.rs`, `prompt_table.rs`, `skills.rs`, `prompts/items/` |
| `crates/ha-store` | `Append-Only WAL` (`JsonlStore`), COW `Arc<TaskSnapshot>` folding, checkpoints, monthly `.pack.jsonl` + `.idx` cold archive packs, state tables | `lib.rs`, `journal.rs`, `snapshot.rs`, `checkpoint.rs`, `archive_pack.rs`, `state_table.rs`, `document.rs` |
| `crates/ha-operators` | Zero-I/O pure operators (`Functional Core`): `code_intel/`, protocol codecs, `bedrock_tunables_op.rs`, `fsm/*`, `subjects/*` `#[compile_chips(typed)]` pure circuits (no in-process `wasmtime`) | `bedrock_tunables_op.rs`, `fsm/cordis_fiber_fsm_op.rs`, `fsm/plugin_lifecycle_fsm_op.rs`, `fsm/upgrade_inbox_fsm_op.rs`, `subjects/s5_turn_context_plan/` |
| `crates/ha-runtime` | Stateful PEP runtime: 7 bounded-context locks, `Run-to-Yield` turn loop, `boot_recovery`, `compactor`, `pause_control`, `bugs.rs`/`tickets.rs` ledgers, `upgrade_inbox.rs`, `plugin_host/` | `turn_loop/`, `task_lifecycle/`, `plugin_host/{mod,registry,rehearsal,cordis,sidecar,wasm_sandbox}.rs`, `dispatch/plugin_rsi.rs`, `upgrade_inbox.rs` |
| `crates/ha-plugins` | Out-of-kernel channels, `ExecutionBackend` implementations, and extracted peripheral plugins | `qqbot.rs`, `pi_backend/`, `agy_backend/`, `hot_override.rs`, `patrol_jobs.rs`, `sidecar_server.rs` |
| `crates/ha-cua` | Native desktop perception and Computer Use Agent executor (co-signed macOS TCC boundary) | CUA binary & bridge |
| `crates/ha-server` | HTTP/SSE entry (`humanagent-rs`), bounded `SseReplayRing`, declarative `query_table.rs` & `resource_op.rs`, daemon lifecycle, node proxy | `routes/{query_table,resource_op,tasks,system,ui}.rs`, `daemon/`, `guardian/`, `node_proxy/`, `cli_client.rs` |
| `crates/ha-ui` | Web/WASM read-only CQRS presentation layer (zero inference logic) | `chips/{space_index_chip,dual_layer_settings_chip}.rs`, `live_sync/{actions,bootstrap,generic_ops,hydrate_extras}.rs` |
| `docs/ui/`, `clients/` | Compiled `docs/ui/v2/ha_ui.wasm`, manifest, and iOS/Android/Harmony shells | `docs/ui/v2/`, `clients/ios/Sources/HumanAgentIOSApp/Resources/OfflineUI` |
| `config/`, `scripts/` | Tier 1 slow-evolution bedrock manifest and deterministic build/gate/OTA scripts | `config/slow-evolution-bedrock.json`, `scripts/{stage-ota-release.sh,slow-evolution-gate.mjs,quality-gates.mjs,sync-client-wasm-ui.mjs,install-macos-signed.sh}` |

## 2. Runtime Data Root (`~/.humanagent`) & Persistence Invariants

`~/.humanagent` is the sole runtime data root. Never persist sessions, journals, checkpoints, memory, or locks inside the Git repository.

| Path under `~/.humanagent` | Purpose | Authority |
| --- | --- | --- |
| `runtime-settings.json` | `selfSourceRepoPath`, `BedrockTunables`, `rsiAutoEvolveEnabled`, runtime settings | Hot-reloadable config |
| `tasks/<taskId>/journal.jsonl` | `Append-Only WAL` for every task event | Single authoritative write model |
| `tasks/<taskId>/trace.jsonl` | Detailed turn & tool execution trace | Diagnostic projection |
| `tasks/<taskId>/live-turn-context.json` | Cached live context for KV-cache prefix pinning | Rebuildable view |
| `bugs.jsonl` / `tickets.jsonl` | Defect ledger (`bugs.rs`, G4-guarded) and cross-project SLA tickets (`tickets.rs`) | Sole kernel ledger owners |
| `upgrade_inbox.json` | Human-gated upgrade requests (`pendingApproval -> approved -> inProgress -> rehearsalPassed -> completed` / `rejected`) | `crates/ha-runtime/src/upgrade_inbox.rs` |
| `plugins/state.json` | Active/LKG plugin pointers, lifecycle states, and retention metadata | Atomic write-rename |
| `plugins/<id>/versions/<ver>/` | Immutable staged/active/LKG plugin bundle directories (`N=3` retention) | Refuse overwrite |
| `releases/pending/` | Staged Drain OTA candidate binary + UI assets waiting for user-triggered drain | `stage-ota-release.sh` |
| `releases/bedrock/` | Sealed Tier 1 Bedrock binary (`humanagent-rs`, mode `0555`) + `bedrock.json` | `--seal-bedrock` |
| `overrides/` & `evolution/tech_master/` | Layer 2/3 hot overrides (`skill`/`prompt`/`tool`) and TechMaster evolution history | Never overwritten by OTA |
| `reviews/*.md` | Standalone Reviewer reports linked by `ReviewReceipt` | Read-only audit trail |

## 3. Bounded Context Lock Hierarchy (L1 -> L7)

`KernelRuntime` splits locks across 7 bounded contexts. Always acquire locks strictly in ascending order to prevent deadlocks:

`L1 config -> L2 workspaces -> L3 scheduler -> L4 mailbox -> L5 exec_pool -> L6 provider -> L7 patrol`

## 4. Exclusive Dual-Interactive Self-Source Topology

- `runtime-settings.json` stores `selfSourceRepoPath: Option<String>` (editable only via `human_ui_only` op `runtime.set_self_source_repo`).
- At most one non-global project whose canonical `cwd` matches `selfSourceRepoPath` gets `isSelfSource: true`.
- Only that project mounts two top-level interactive sidebar agents:
  - `<self_project>:explicit` — regular feature/dev conversation.
  - `<self_project>:tech_master` (`TechMaster · 升级官`) — exclusive upgrade officer.
- All other projects and `global` strip standalone `tech_master` via `AgentSeedScope::SelfSourceProject`.
- `PDP/PEP Separation`: `plugin.stage`, `plugin.rehearse`, `plugin.promote`, and `plugin.rollback` allow only `R::TECH_MASTER` in `op_contract_table.rs`, AND `ensure_self_source_tech_master` in `crates/ha-runtime/src/dispatch/plugin_rsi.rs` additionally enforces `caller_agent_key == self_source_tech_master_agent_key()` and rejects subagents with `UPGRADE_AUTHORITY_DENIED`.
- Read-only `plugin.inspect` permits `R::TECH_MASTER` and `R::CEO`. `upgrade.request` permits `R::ALL` (intake-only). `upgrade.inbox_list` and `upgrade.triage` require exclusive self-source `TechMaster`.

## 5. Native Cordis Composition Layer & 8 Hot-Swappable Plugin Planes

HumanAgent implements a native Rust Cordis-inspired composition model (`crates/ha-operators/src/fsm/cordis_fiber_fsm_op.rs` + `crates/ha-runtime/src/plugin_host/cordis.rs`) rather than depending on pre-1.0 external `cordis-rs` or ABI-fragile `dylib` loading:

- `CordisScope`: `Global`, `Rehearsal { plugin_id, version }`, `Canary { project_id }`.
- `CordisFiber` FSM states: `Pending -> Loading -> Active -> Draining -> Unloading -> Disposed` (plus `Failed` recovery).
- Reactive Service DI (`provides` / `injects` + `contract_version`):
  - Same `contract_version` -> `ShadowDrainInPlace` (Blue/Green drain: old fiber finishes in-flight turns while new fiber serves new turns).
  - Changed `contract_version` with dependents -> `CascadeSuspendDependents` (dependents return to `Pending` and remount after provider reaches `Active`).
- LIFO `Effect` stack: routes, tool slots, timers, sockets, and sidecar handles unwind in strict reverse registration order during unload/rollback.

The 8 plugin planes mounted on `PluginHost` / `CordisBus` (see `docs/architecture/modular-plugin-self-upgrade-adr.md` §5 for phased migration status):

1. Web/WASM UI (`--ui-only`)
2. Execution Backends (`agy`, `pi`, HTTP LLM providers)
3. Edge Gateways (`qqbot`, future channels)
4. Tools & MCP Bridges
5. `WasmOperator` Sandbox (`wasmi`)
6. Declarative Skills & Prompts
7. Patrol / Scheduled Jobs
8. Desktop CUA (`ha-plugin-cua`, Developer ID co-signed)

## 6. Further Reading

- `docs/architecture/modular-plugin-self-upgrade-adr.md` (14 `/grill-me` decisions + §8 Three-Tier Evolution Boundary)
- `docs/architecture/terminology-and-prompt-architecture.md` (controlled vocabulary & prompt SSOT)
