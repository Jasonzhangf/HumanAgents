---
module: events
mode: generated
source_paths:
  - crates/ha-config/src/ontology_table.rs
  - crates/ha-runtime/src/projection.rs
---
# Sync & Async Event Bus

## Events

| Event | Mode | Producer | Consumer | TargetOp | Coalesce | OnFailure | BumpsTasksVersion | Source |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| task.queued | async_queue | TaskLifecycle | DagScheduler | StartExecution | queue_dedup | keep_queued | yes | crates/ha-runtime/src/task_lifecycle/mod.rs |
| task.completed | sync | TurnLoop | DagScheduler | ReevaluateDeps | none | log_explicit | yes | crates/ha-runtime/src/task_lifecycle/mod.rs |
| ticket.watchdog_tick | timer | PatrolTimer | TicketHolderWatchdog | WakeHolder | cooldown_180s | report_to_ceo | no | crates/ha-runtime/src/patrol_timer_runtime/watchdog/anomaly_repair.rs |
| patrol.event_ingested | async_queue | PatrolPool | PatrolComparator | EnqueueInbox | fingerprint_diff | persist_pool | no | crates/ha-runtime/src/patrol_pool.rs |
| system.boot_recovery | boot | KernelRuntime | BootRecoveryPlanner | ResumeOrWake | once_per_boot | mark_stopped | no | crates/ha-runtime/src/lib.rs |
| task.created | sse | TaskLifecycle | WebUI | PatchTask | tasks_version | sse_reconnect | yes | crates/ha-runtime/src/task_lifecycle/create.rs |
| task.updated | sse | TaskLifecycle | WebUI | PatchTask | tasks_version | sse_reconnect | yes | crates/ha-runtime/src/task_lifecycle/transitions.rs |
| task.model_switched | sse | SwarmBoard | WebUI | PatchTask | tasks_version | sse_reconnect | yes | crates/ha-runtime/src/swarm_board.rs |
| swarm.board_message | sse | SwarmBoard | WebUI | RefreshSwarmBoard | seq | sse_reconnect | no | crates/ha-runtime/src/swarm_board.rs |
| task.started | sse | TurnLoop | WebUI | PatchTask | tasks_version | sse_reconnect | yes | crates/ha-runtime/src/turn_loop/mod.rs |
| task.resumed | sse | TaskLifecycle | WebUI | PatchTask | tasks_version | sse_reconnect | yes | crates/ha-runtime/src/task_lifecycle/transitions.rs |
| task.reopened | sse | TaskLifecycle | WebUI | PatchTask | tasks_version | sse_reconnect | yes | crates/ha-runtime/src/task_lifecycle/transitions.rs |
| task.stopped | sse | TaskLifecycle | WebUI | PatchTask | tasks_version | sse_reconnect | yes | crates/ha-runtime/src/task_lifecycle/transitions.rs |
| task.closed | sse | TaskArchive | WebUI | PatchTask | tasks_version | sse_reconnect | yes | crates/ha-runtime/src/task_archive.rs |
| task.retry | sse | TurnStream | WebUI | PatchTask | tasks_version | sse_reconnect | yes | crates/ha-runtime/src/turn_loop/stream/http_sse.rs |
| task.escalation | sse | Escalation | WebUI | PatchTask | tasks_version | sse_reconnect | yes | crates/ha-runtime/src/escalation/approval.rs |
| task.stalled | sse | StallWatchdog | WebUI | PatchTask | tasks_version | sse_reconnect | yes | crates/ha-runtime/src/patrol_timer_runtime/watchdog/stall_detect.rs |
| task.stall_self_wake | sse | StallWatchdog | WebUI | PatchTask | tasks_version | sse_reconnect | yes | crates/ha-runtime/src/patrol_timer_runtime/watchdog/stall_detect.rs |
| task.state_anomaly | sse | AnomalyRepair | WebUI | PatchTask | tasks_version | sse_reconnect | yes | crates/ha-runtime/src/lib.rs |
| task.child_abnormal | sse | AnomalyRepair | WebUI | PatchTask | tasks_version | sse_reconnect | yes | crates/ha-runtime/src/patrol_timer_runtime/watchdog/anomaly_repair.rs |
| task.review_wakeup | sse | AnomalyRepair | WebUI | PatchTask | tasks_version | sse_reconnect | yes | crates/ha-runtime/src/patrol_timer_runtime/watchdog/anomaly_repair.rs |
| approval.audit.started | sse | Escalation | WebUI | RefreshInbox | tasks_version | sse_reconnect | yes | crates/ha-runtime/src/escalation/mod.rs |
| approval.audit.completed | sse | Escalation | WebUI | RefreshInbox | tasks_version | sse_reconnect | yes | crates/ha-runtime/src/escalation/mod.rs |
| timer.fired | sse | PatrolTimer | WebUI | PatchTask | tasks_version | sse_reconnect | yes | crates/ha-runtime/src/patrol_timer_runtime/timers.rs |
| model.text | sse | TurnStream | WebUI | AppendDelta | none | drop_on_lag | no | crates/ha-runtime/src/agy_backend/mod.rs |
| tool.started | sse | TurnToolExec | WebUI | ShowToolActivity | none | drop_on_lag | no | crates/ha-runtime/src/agy_backend/mod.rs |
| tool.completed | sse | TurnToolExec | WebUI | FinishToolActivity | none | drop_on_lag | no | crates/ha-runtime/src/turn_loop/tool_exec.rs |
| dag.reevaluated | sse | ReviewGate | WebUI | RefreshDag | none | sse_reconnect | no | crates/ha-runtime/src/review_gate.rs |
| ticket.created | sse | TicketStore | WebUI | RefreshActiveModule | none | sse_reconnect | no | crates/ha-runtime/src/tickets.rs |
| ticket.updated | sse | TicketStore | WebUI | RefreshActiveModule | none | sse_reconnect | no | crates/ha-runtime/src/tickets.rs |
| bug.created | sse | BugStore | WebUI | RefreshBoard | none | sse_reconnect | no | crates/ha-runtime/src/bugs.rs |
| bug.updated | sse | BugStore | WebUI | RefreshBoard | none | sse_reconnect | no | crates/ha-runtime/src/bugs.rs |
| bug.reopened | sse | BugStore | WebUI | RefreshBoard | none | sse_reconnect | no | crates/ha-runtime/src/bugs.rs |
| design.updated | sse | DesignRoom | WebUI | RefreshDesign | none | sse_reconnect | no | crates/ha-runtime/src/design.rs |
| design.approved | sse | DesignRoom | WebUI | RefreshDesign | none | sse_reconnect | no | crates/ha-runtime/src/design.rs |
| inbox.updated | sse | AgentInbox | WebUI | RefreshInbox | none | sse_reconnect | no | crates/ha-runtime/src/inbox.rs |
| memory.reconcile.started | sse | MemoryReconciler | WebUI | RefreshMemory | none | sse_reconnect | no | crates/ha-runtime/src/memory/reconcile.rs |
| memory.reconcile.completed | sse | MemoryReconciler | WebUI | RefreshMemory | none | sse_reconnect | no | crates/ha-runtime/src/memory/reconcile.rs |
| memory.reconcile.resolved | sse | MemoryReconciler | WebUI | RefreshMemory | none | sse_reconnect | no | crates/ha-runtime/src/memory/reconcile.rs |
| chat.message | sse | ChatProjection | WebUI | AppendChat | seq | sse_reconnect | no | crates/ha-runtime/src/projection.rs |
| intake.updated | sse | IntakeRouter | WebUI | PatchTask | tasks_version | sse_reconnect | yes | crates/ha-runtime/src/intake.rs |
| chat.queue.updated | sse | WorkspaceSync | WebUI | RefreshChatQueue | none | sse_reconnect | no | crates/ha-runtime/src/workspace/sync.rs |
| comm.message | sse | WorkspaceSync | WebUI | AppendComm | none | sse_reconnect | no | crates/ha-runtime/src/workspace/sync.rs |
| workspace.updated | sse | WorkspaceSync | WebUI | RefreshWorkspaces | none | sse_reconnect | no | crates/ha-runtime/src/workspace/sync.rs |
| workspaces.updated | sse | WorkspaceSync | WebUI | RefreshWorkspaces | none | sse_reconnect | no | crates/ha-runtime/src/workspace/sync.rs |
| policy_table.updated | sse | PolicyGovernance | WebUI | RefreshActiveModule | none | sse_reconnect | no | crates/ha-runtime/src/lib.rs |
| policy_table.reset | sse | PolicyGovernance | WebUI | RefreshActiveModule | none | sse_reconnect | no | crates/ha-runtime/src/lib.rs |
| safety_guard.updated | sse | SafetyGuard | WebUI | RefreshSettings | none | sse_reconnect | no | crates/ha-runtime/src/lib.rs |
| settings.updated | sse | WorkspaceSync | WebUI | RefreshSettings | none | sse_reconnect | no | crates/ha-runtime/src/workspace/sync.rs |
| config.updated | sse | KernelRuntime | WebUI | RefreshSettings | none | sse_reconnect | no | crates/ha-runtime/src/lib.rs |
| patrol.jobs_updated | sse | PatrolJobs | WebUI | RefreshPatrol | none | sse_reconnect | no | crates/ha-runtime/src/patrol_jobs.rs |
| patrol.sources_updated | sse | PatrolPool | WebUI | RefreshPatrol | none | sse_reconnect | no | crates/ha-runtime/src/patrol_pool.rs |
| patrol.silence_updated | sse | PatrolPool | WebUI | RefreshPatrol | none | sse_reconnect | no | crates/ha-runtime/src/patrol_pool.rs |
| patrol.wakeup | sse | AnomalyRepair | WebUI | RefreshPatrol | none | sse_reconnect | no | crates/ha-runtime/src/patrol_timer_runtime/watchdog/anomaly_repair.rs |
| providers.updated | sse | ProviderRouter | WebUI | RefreshProviders | none | sse_reconnect | no | crates/ha-runtime/src/provider_router.rs |
| provider.health | sse | ProviderHealth | WebUI | RefreshProviders | none | sse_reconnect | no | crates/ha-runtime/src/provider_health.rs |
| provider.error_reported | sse | ClusterSync | WebUI | NotifyProviderError | none | sse_reconnect | no | crates/ha-runtime/src/cluster/sync.rs |
| cluster.updated | sse | ClusterSync | WebUI | RefreshCluster | none | sse_reconnect | no | crates/ha-runtime/src/cluster/sync.rs |
| qqbot.inbound | sse | QqbotBridge | WebUI | RefreshGateway | none | sse_reconnect | no | crates/ha-runtime/src/qqbot.rs |
| zterm.auth_changed | sse | ZtermBridge | WebUI | RefreshZterm | none | sse_reconnect | no | crates/ha-runtime/src/zterm_bridge.rs |
| vault.credential_required | sse | RemoteMgmt | WebUI | OpenVaultModal | device_key | sse_reconnect | no | crates/ha-runtime/src/dispatch/edge_tools.rs |
| system.power_mode | sse | SystemMetrics | WebUI | RefreshPowerMode | none | sse_reconnect | no | crates/ha-runtime/src/system_metrics.rs |
| runtime.pause_updated | sse | PauseControl | WebUI | RefreshPauseState | none | sse_reconnect | no | crates/ha-runtime/src/pause_control.rs |
| runtime.agent_stopped | sse | TaskLifecycle | WebUI | RefreshAgentState | none | sse_reconnect | no | crates/ha-runtime/src/task_lifecycle/transitions.rs |
| runtime.emergency_stop | sse | TaskLifecycle | WebUI | RefreshRuntime | none | sse_reconnect | no | crates/ha-runtime/src/task_lifecycle/transitions.rs |
| runtime.resumed_all | sse | TaskLifecycle | WebUI | RefreshRuntime | none | sse_reconnect | no | crates/ha-runtime/src/task_lifecycle/transitions.rs |
| runtime.startup_gate_updated | sse | KernelRuntime | WebUI | RefreshStartupGate | none | sse_reconnect | no | crates/ha-runtime/src/lib.rs |
| runtime.storage_heavy_logs_pruning | sse | TaskArchive | WebUI | NotifyStoragePrune | none | sse_reconnect | no | crates/ha-runtime/src/task_archive.rs |
| runtime.storage_backup_required | sse | TaskArchive | WebUI | NotifyStorageBackup | none | sse_reconnect | no | crates/ha-runtime/src/task_archive.rs |
| daemon.freeze_complete | sse | PauseControl | OtaUpgrader | ProceedRestart | once | timeout_abort | no | crates/ha-runtime/src/pause_control.rs |
| daemon.update_ready | sse | NodeProxy | WebUI | ShowUpdateBanner | version | sse_reconnect | no | crates/ha-server/src/node_proxy/sse_proxy.rs |
| daemon.restarting | sse | NodeProxy | WebUI | AwaitReconnect | once | sse_reconnect | no | crates/ha-server/src/node_proxy/sse_proxy.rs |
| daemon.lkg_promoted | sse | DaemonMain | WebUI | RefreshReleaseState | once | log_only | no | crates/ha-server/src/main.rs |
