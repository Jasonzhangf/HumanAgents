---
module: relations
mode: generated
source_paths:
  - crates/ha-config/src/ontology_table.rs
---
# Global Object Relations

## Relations

| From | Relation | To | Cardinality | Direction | Cascade |
| --- | --- | --- | --- | --- | --- |
| Workspace | scopes | Bug | 0..* | downward | project_scoped_isolation |
| Workspace | scopes | Ticket | 0..* | downward | project_scoped_isolation |
| AutoDispatchState | throttles | Bug | 0..* | downward | persisted_cooldown_and_backpressure |
| Bug | dispatches | Ticket | 0..* | downward | block_close_while_active_ticket |
| Ticket | binds | Task | 0..* | downward | reconcile_on_task_terminal |
| Task | tracks | Bug | 0..* | downward | durable_task_created_bug_ids |
| Task | evidences | ReviewReceipt | 0..* | downward | immutable_standalone_md_review_receipt |
| Task | spawns | Task | 0..* | downward | parent_close_requires_no_live_children |
| Task | executes | Turn | 1..* | downward | finalize_turn_releases_active_lock |
| Task | requests | Approval | 0..1 | upward | approval_resolve_requeues_task |
| PendingTimer | wakes | Task | 0..1 | downward | fire_once_and_reopen_if_needed |
| WatchdogWokenState | dedupes | Task | 0..* | downward | suppress_duplicate_anomaly_wakeup |
| PauseAndGateState | gates | Task | 0..* | downward | freeze_queue_admission_while_paused |
| QueuedPrompt | flushes_to | Task | 0..1 | downward | drain_when_explicit_agent_idle |
| PatrolJob | produces | PatrolEvent | 0..* | downward | scheduled_probe_ingestion |
| PatrolEvent | enqueues | InboxItem | 0..* | downward | silence_window_and_diff_gate |
| InboxItem | wakes | Task | 0..1 | downward | claim_and_complete_with_task |
| DesignSession | produces | Bug | 0..* | downward | explicit_convert_to_bug_only |
| MemoryEntry | reconciles | Bug | 0..* | downward | human_adjudication_only |
| ClusterNodeState | routes | Ticket | 0..* | bidirectional | durable_outbox_cross_machine_relay |
