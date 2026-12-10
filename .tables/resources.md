---
module: resources
mode: manual
updated_at: 2026-12-10T15:00:02Z
verified_commit: 0690a4cd0
source_paths:
  - crates/ha-runtime/src/task_lifecycle/mod.rs
  - crates/ha-runtime/src/turn_loop/stream/http_sse.rs
  - crates/ha-runtime/src/turn_loop/finalize.rs
  - crates/ha-config/src/schema.rs
---
# Resources, Concurrency & Config

## Resources

| Resource | Owner | ConcurrencyRule | AcquireAt | ReleaseAt | Recovery | Source |
| --- | --- | --- | --- | --- | --- | --- |
| st.active | Task | max_workers >= 2; explicit/ceo=1 | drain_queue pop | ActiveTaskGuard drop / finalize_turn | boot clear stale lease | crates/ha-runtime/src/task_lifecycle/mod.rs:248 |
| st.abort_txs | Turn | 1 active cancel sender per taskId | run_task entry | finalize_turn / stop_task | drop on abort | crates/ha-runtime/src/turn_loop/finalize.rs:1 |
| writeScope | Task | disjoint path mutex per workspace | drain_queue admission | task exit ActiveTaskGuard drop | reevaluate on terminal | crates/ha-runtime/src/task_lifecycle/mod.rs:195 |
| browser_session | BrowserArbitrator | single in_flight_op_id per session | begin_agent_op | finish_agent_op / release_to_agent | unlock on idle | crates/ha-operators/src/browser_bridge_op.rs:332 |

## Config

| Key | Type | SourcePriority | Default | HotReload | Sensitive | Source |
| --- | --- | --- | --- | --- | --- | --- |
| data_root | PathBuf | override > env > ~/.humanagent | ~/.humanagent | no | no | crates/ha-config/src/schema.rs:1 |
| max_concurrency | usize | config.toml > default(min 2) | 4 | yes | no | crates/ha-config/src/schema.rs:1 |
| provider_pool | Vec<ProviderEntry> | config.toml + rcc_readonly | empty | yes | api_key | crates/ha-config/src/schema.rs:1 |