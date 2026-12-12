---
module: objects
mode: generated
source_paths:
  - crates/ha-config/src/ontology_table.rs
---
# Global Objects & Authority Stores

## Objects

| Object | IdField | AuthorityStore | DerivedViews | Owner | Stateful |
| --- | --- | --- | --- | --- | --- |
| Bug | bugId | ~/.humanagent/bugs.jsonl | ProjectedBug, Board, API /api/bugs (invalidate on bug.*) | crates/ha-runtime/src/bugs.rs | yes |
| Ticket | ticketId | ~/.humanagent/tickets.jsonl | AgentState.tickets, Board (invalidate on ticket.*) | crates/ha-runtime/src/tickets.rs | yes |
| Task | taskId | ~/.humanagent/tasks/<id>/journal.jsonl | RuntimeState.tasks, st.queue, st.active, tasks_version (invalidate on task.*) | crates/ha-runtime/src/task_lifecycle | yes |
| Turn | turnId | ~/.humanagent/tasks/<id>/trace.jsonl & live-turn-context.json | LiveTurnContext, agy-session.json, active_lease (finalize_turn releases st.active) | crates/ha-runtime/src/turn_loop | yes |
| ReviewReceipt | receiptId | ~/.humanagent/tasks/<id>/journal.jsonl & ~/.humanagent/reviews/*.md | TaskSnapshot.review_receipts, TicketRecord.review_receipts | crates/ha-runtime/src/review_gate.rs | no |
| Approval | approvalId | task journal pendingApproval | /api/approvals/inbox, TaskSnapshot.pending_approval | crates/ha-runtime/src/escalation | yes |
| InboxItem | itemId | ~/.humanagent/agent-inbox.json | RuntimeState.agent_inbox (invalidate on inbox.*) | crates/ha-runtime/src/inbox.rs | yes |
| DesignSession | designId | ~/.humanagent/designs/<id>.json & <id>/design.md | GET /api/query/design/list, DesignRound view & revisions/v*.diff | crates/ha-runtime/src/design.rs | yes |
| MemoryEntry | id | ~/.humanagent/memory/pending.jsonl, memory-approvals.jsonl & MEMORY.md | /api/memory/pending, GET /api/query/memory/reconcile & search-routes.json | crates/ha-runtime/src/memory | yes |
| PatrolEvent | key | ~/.humanagent/patrol-event-pool.json & patrol-silence.json | PatrolComparator diff gate, Priority Inbox | crates/ha-runtime/src/patrol_pool.rs | yes |
| PatrolJob | jobId | ~/.humanagent/patrol-jobs.json & patrol-subscriptions.json | RuntimeState.patrol_jobs, GET /api/query/patrol/jobs | crates/ha-runtime/src/patrol_jobs.rs | yes |
| PendingTimer | timerId | ~/.humanagent/pending-timers.json | RuntimeState.pending_timers (fires timer.fired) | crates/ha-runtime/src/patrol_timer_runtime/timers.rs | yes |
| WatchdogWokenState | taskOrReviewKey | ~/.humanagent/watchdog-woken-state.json | RuntimeState.patrol_woken_parents dedupe gate | crates/ha-runtime/src/patrol_timer_runtime/watchdog | yes |
| AutoDispatchState | projectId | ~/.humanagent/auto-dispatch-state.json | GET /api/query/bug/auto-dispatch-status cooldown gate | crates/ha-runtime/src/bugs.rs | yes |
| ClusterNodeState | nodeId | ~/.humanagent/cluster-state.json & node.json | RuntimeState.cluster, GET /api/query/cluster/status | crates/ha-runtime/src/cluster | yes |
| PauseAndGateState | scopeKey | ~/.humanagent/inference-pause.json, paused-tasks.json & startup-history.json | RuntimeState.inference_pause & startup_inference_gate | crates/ha-runtime/src/pause_control.rs | yes |
| QueuedPrompt | id | ~/.humanagent/queued-prompts.json | RuntimeState.queued_prompts, GET /api/query/chat/queue | crates/ha-runtime/src/workspace | yes |
| RuntimeGovernanceState | scopeKey | ~/.humanagent/runtime-settings.json, safety-guard.json, permissions-setup.json & memory-audit/policy-mutations.jsonl | RuntimeState.{sandbox_mode,safety_guard,policy_overrides} | crates/ha-runtime/src/lib.rs | yes |
| PowerAndMetricsState | epochMs | ~/.humanagent/power-mode.json & stats/ | RuntimeState.{power_mode,latest_system_metrics} | crates/ha-runtime/src/system_metrics.rs | yes |
| MachineVault | deviceKey | ~/.humanagent/security/machine-vault.json | RedactedMachineVaultEntry, GET /api/query/vault/list | crates/ha-operators/src/vault_op.rs | no |
| Gateway | instanceId | ~/.humanagent/qqbot/state/{gateway-status,credentials,active-bot,bot-profiles,target,pairing,qr-session,ref-index}.json & {inbox,send-receipts}.jsonl | GET /api/query/qqbot/status & native WebSocket channel state | crates/ha-runtime/src/qqbot_native.rs | yes |
| BrowserArbitrator | sessionId | RuntimeState.browser_bridge.sessions | zterm input gate, /api/browser/nodes | crates/ha-runtime/src/browser_bridge | yes |
| Workspace | projectId | ~/.humanagent/workspaces.json | RuntimeState.workspaces, Agent project scope | crates/ha-runtime/src/workspace | no |
| MemoryReconcileLedger | conflictId | ~/.humanagent/memory/reconcile.jsonl & memory-audit/deferred-failures.jsonl | GET /api/query/memory/reconcile conflict adjudication & deferred retries | crates/ha-runtime/src/memory/reconcile.rs | yes |
| DaemonReleaseManifest | releaseId | ~/.humanagent/releases/manifest.json & releases/artifacts/ | GET /api/daemon/update/status, pendingRelease & LKG rollback chain | crates/ha-server/src/daemon/ota_upgrade.rs | yes |
| KernelTomlConfig | sectionKey | ~/.humanagent/config.toml & internal.toml | RuntimeState.{provider_pool,subagent_defaults,default_provider_id} | crates/ha-config/src/loader | no |
| CodeIntelAndErrorSamples | sampleId | ~/.humanagent/index/code-intel.jsonl & error-samples/index.jsonl | In-process code.query symbol index & redacted terminal error samples | crates/ha-operators/src/error_sample_op.rs | no |
| AgentAllowedPathsAndNicknames | agentOrNodeKey | ~/.humanagent/agents/<key>/allowed-paths.json & node-nicknames.json | /api/agents/{key}/paths sandbox grants & cluster node labels | crates/ha-runtime/src/workspace/sync.rs | no |
