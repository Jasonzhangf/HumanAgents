---
module: events
mode: manual
updated_at: 2026-12-10T15:08:18Z
verified_commit: 0a0a46797
source_paths:
  - crates/ha-runtime/src/task_lifecycle/
  - crates/ha-runtime/src/patrol_timer_runtime/
  - crates/ha-runtime/src/patrol_pool.rs
---
# Sync & Async Event Bus

## Events

| Event | Mode | Producer | Consumer | TargetOp | Coalesce | OnFailure | Source |
| --- | --- | --- | --- | --- | --- | --- | --- |
| task.queued | async_queue | TaskLifecycle | DagScheduler | StartExecution | queue_dedup | keep_queued | crates/ha-runtime/src/task_lifecycle/mod.rs:95 |
| task.completed | sync | TurnLoop | DagScheduler | ReevaluateDeps | none | log_explicit | crates/ha-runtime/src/task_lifecycle/mod.rs:300 |
| task.updated | sse | TaskLifecycle | WebUI | RefreshProjection | tasks_version | sse_reconnect | crates/ha-runtime/src/task_archive.rs:58 |
| ticket.watchdog_tick | timer | PatrolTimer | TicketHolderWatchdog | WakeHolder | cooldown_180s | report_to_ceo | crates/ha-runtime/src/patrol_timer_runtime/watchdog/anomaly_repair.rs:1 |
| patrol.event_ingested | async_queue | PatrolPool | PatrolComparator | EnqueueInbox | fingerprint_diff | persist_pool | crates/ha-runtime/src/patrol_pool.rs:197 |
| system.boot_recovery | boot | KernelRuntime | BootRecoveryPlanner | ResumeOrWake | once_per_boot | mark_stopped | crates/ha-runtime/src/lib.rs:647 |