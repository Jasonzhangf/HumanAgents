---
module: resources
mode: generated
source_paths:
  - crates/ha-config/src/ontology_table.rs
---
# Resources, Concurrency & Config

## Resources

| Resource | Owner | ConcurrencyRule | AcquireAt | ReleaseAt | Recovery | Source |
| --- | --- | --- | --- | --- | --- | --- |
| st.active | Task | max_workers >= 2; explicit/ceo=1 | drain_queue pop | ActiveTaskGuard drop / finalize_turn | boot clear stale lease | crates/ha-runtime/src/task_lifecycle/mod.rs |
| st.abort_txs | Turn | 1 active cancel sender per taskId | run_task entry | finalize_turn / stop_task | drop on abort | crates/ha-runtime/src/turn_loop/finalize.rs |
| writeScope | Task | disjoint path mutex per workspace | drain_queue admission | task exit ActiveTaskGuard drop | reevaluate on terminal | crates/ha-runtime/src/task_lifecycle/mod.rs |
| browser_session | BrowserArbitrator | single in_flight_op_id per session | begin_agent_op | finish_agent_op / release_to_agent | unlock on idle | crates/ha-operators/src/browser_bridge_op.rs |

## Config

| Key | Type | SourcePriority | Default | HotReload | Sensitive | Source |
| --- | --- | --- | --- | --- | --- | --- |
| data_root | PathBuf | override > env > ~/.humanagent | ~/.humanagent | no | no | crates/ha-config/src/schema.rs |
| max_concurrency | usize | config.toml > default(min 2) | 4 | yes | no | crates/ha-config/src/schema.rs |
| context_window_tokens | usize | config.toml > default | 262144 | yes | no | crates/ha-config/src/schema.rs |
| compact_threshold_percent | usize | config.toml > default | 90 | yes | no | crates/ha-config/src/schema.rs |
| checkpoint_interval_steps | usize | config.toml > default | 100 | yes | no | crates/ha-config/src/schema.rs |
| compact_keep_recent_steps | usize | config.toml > default | 20 | no | no | crates/ha-config/src/schema.rs |
| provider_pool | BTreeMap<String, ProviderPoolEntry> | config.toml + oauth_store | empty | yes | api_key / oauth_token | crates/ha-config/src/schema.rs |
