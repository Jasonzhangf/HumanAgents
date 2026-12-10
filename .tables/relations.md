---
module: relations
mode: manual
updated_at: 2026-12-10T12:24:01Z
verified_commit: 1404f9357
source_paths:
  - crates/ha-runtime/src/bugs.rs
  - crates/ha-runtime/src/tickets.rs
  - crates/ha-runtime/src/task_lifecycle/
---
# Global Object Relations

## Relations

| From | Relation | To | Cardinality | Direction | Cascade |
| --- | --- | --- | --- | --- | --- |
| Workspace | scopes | Bug | 1..* | downward | project_scoped_isolation |
| Workspace | scopes | Ticket | 1..* | downward | project_scoped_isolation |
| Bug | dispatches | Ticket | 1..* | downward | block_close_while_active_ticket |
| Ticket | binds | Task | 1..* | downward | reconcile_on_task_terminal |
| Task | spawns | Task | 0..* | downward | parent_close_requires_no_live_children |
| Task | executes | Turn | 1..* | downward | finalize_turn_releases_active_lock |
| Task | requests | Approval | 0..1 | upward | approval_resolve_requeues_task |
| PatrolEvent | enqueues | InboxItem | 0..* | downward | silence_window_and_diff_gate |
| InboxItem | wakes | Task | 0..1 | downward | claim_and_complete_with_task |
| DesignSession | produces | Bug | 0..* | downward | explicit_convert_to_bug_only |
| MemoryEntry | reconciles | Bug | 0..* | downward | human_adjudication_only |