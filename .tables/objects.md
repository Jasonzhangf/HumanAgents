---
module: objects
mode: generated
source_paths:
  - crates/ha-config/src/ontology_table.rs
---
# Global Objects & Authority Stores

## Subjects

| Subject | Layer | OwnerModule | Responsibility |
| --- | --- | --- | --- |
| S1_WORKSPACE_GOVERNANCE | L0Base | crates/ha-runtime/src/subjects/s1_governance.rs | workspace scope, sandbox grants, kernel config and runtime policy authority |
| S2_ARCHIVE | L1Ledger | crates/ha-runtime/src/subjects/s2_archive.rs | Bug/Feature business archive and final resolution |
| S3_COMMITMENT | L1Ledger | crates/ha-runtime/src/subjects/s3_commitment.rs | cross-principal Ticket commitments and settlement |
| S4_EXECUTION | L2Execution | crates/ha-runtime/src/subjects/s4_execution.rs | Task execution goal, owner, admission and lifecycle |
| S5_TURN_VERIFICATION | L2Execution | crates/ha-runtime/src/subjects/s5_turn_verification.rs | inference turns, tool steps and delivery review evidence |
| S6_ESCALATION_INTAKE | L2Execution | crates/ha-runtime/src/subjects/s6_escalation_intake.rs | approvals, inbox intake and queued human/agent input |
| S7_PATROL_TELEMETRY | L3Peripheral | crates/ha-runtime/src/subjects/s7_patrol_telemetry.rs | patrol jobs, timers, watchdogs and system telemetry |
| S8_KNOWLEDGE_DESIGN | L3Peripheral | crates/ha-runtime/src/subjects/s8_knowledge_design.rs | memory, design sessions and code/error knowledge |
| S9_EDGE_CHANNELS | L3Peripheral | crates/ha-runtime/src/subjects/s9_edge_channels.rs | cluster nodes, gateways, browser and remote edge channels |
| S10_PROVIDER_ROUTING | L0Base | crates/ha-runtime/src/subjects/s10_provider_routing.rs | provider pool selection, wire protocol routing, circuit-breaker and failover probe policy |
| S11_PROJECTION | L3Peripheral | crates/ha-runtime/src/subjects/s11_projection.rs | read-model projection for board lanes, project center summaries and bug views |

## Objects

| Object | Layer | Subject | IdField | AuthorityStore | DerivedViews | Owner | Stateful |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Bug | L1Ledger | S2_ARCHIVE | bugId | ~/.humanagent/bugs.jsonl | ProjectedBug, Board, API /api/bugs (invalidate on bug.*) | crates/ha-runtime/src/bugs.rs | yes |
| Ticket | L1Ledger | S3_COMMITMENT | ticketId | ~/.humanagent/tickets.jsonl | AgentState.tickets, Board (invalidate on ticket.*) | crates/ha-runtime/src/tickets.rs | yes |
| Task | L2Execution | S4_EXECUTION | taskId | ~/.humanagent/tasks/<id>/journal.jsonl | RuntimeState.tasks, st.queue, st.active, tasks_version (invalidate on task.*) | crates/ha-runtime/src/task_lifecycle | yes |
| Turn | L2Execution | S5_TURN_VERIFICATION | turnId | ~/.humanagent/tasks/<id>/trace.jsonl & live-turn-context.json | LiveTurnContext, agy-session.json (finalize_turn releases st.active) | crates/ha-runtime/src/turn_loop | yes |
| ReviewReceipt | L2Execution | S5_TURN_VERIFICATION | receiptId | ~/.humanagent/tasks/<id>/journal.jsonl & ~/.humanagent/reviews/*.md | TaskSnapshot.review_receipts, TicketRecord.review_receipts | crates/ha-runtime/src/review_gate.rs | no |
| Approval | L2Execution | S6_ESCALATION_INTAKE | approvalId | task journal pendingApproval | /api/approvals/inbox, TaskSnapshot.pending_approval | crates/ha-runtime/src/escalation | yes |
| InboxItem | L2Execution | S6_ESCALATION_INTAKE | itemId | ~/.humanagent/agent-inbox.json | RuntimeState.agent_inbox (invalidate on inbox.*) | crates/ha-runtime/src/inbox.rs | yes |
| DesignSession | L3Peripheral | S8_KNOWLEDGE_DESIGN | designId | ~/.humanagent/designs/<id>.json & <id>/design.md | GET /api/query/design/list, DesignRound view & revisions/v*.diff | crates/ha-runtime/src/design.rs | yes |
| MemoryEntry | L3Peripheral | S8_KNOWLEDGE_DESIGN | id | ~/.humanagent/memory/pending.jsonl, memory-approvals.jsonl & MEMORY.md | /api/memory/pending, GET /api/query/memory/reconcile & search-routes.json | crates/ha-runtime/src/memory | yes |
| PatrolEvent | L3Peripheral | S7_PATROL_TELEMETRY | key | ~/.humanagent/patrol-event-pool.json & patrol-silence.json | PatrolComparator diff gate, Priority Inbox | crates/ha-runtime/src/patrol_pool.rs | yes |
| PatrolJob | L3Peripheral | S7_PATROL_TELEMETRY | jobId | ~/.humanagent/patrol-jobs.json & patrol-subscriptions.json | RuntimeState.patrol_jobs, GET /api/query/patrol/jobs | crates/ha-runtime/src/patrol_jobs.rs | yes |
| PendingTimer | L3Peripheral | S7_PATROL_TELEMETRY | timerId | ~/.humanagent/pending-timers.json | RuntimeState.pending_timers (fires timer.fired) | crates/ha-runtime/src/patrol_timer_runtime/timers.rs | yes |
| WatchdogWokenState | L3Peripheral | S7_PATROL_TELEMETRY | taskOrReviewKey | ~/.humanagent/watchdog-woken-state.json | RuntimeState.patrol_woken_parents dedupe gate | crates/ha-runtime/src/patrol_timer_runtime/watchdog | yes |
| AutoDispatchState | L1Ledger | S2_ARCHIVE | projectId | ~/.humanagent/auto-dispatch-state.json | GET /api/query/bug/auto-dispatch-status cooldown gate | crates/ha-runtime/src/bugs.rs | yes |
| ClusterNodeState | L3Peripheral | S9_EDGE_CHANNELS | nodeId | ~/.humanagent/cluster-state.json & node.json | RuntimeState.cluster, GET /api/query/cluster/status | crates/ha-runtime/src/cluster | yes |
| PauseAndGateState | L2Execution | S4_EXECUTION | scopeKey | ~/.humanagent/inference-pause.json, paused-tasks.json & startup-history.json | RuntimeState.inference_pause & startup_inference_gate | crates/ha-runtime/src/pause_control.rs | yes |
| QueuedPrompt | L2Execution | S6_ESCALATION_INTAKE | id | ~/.humanagent/queued-prompts.json | RuntimeState.queued_prompts, GET /api/query/chat/queue | crates/ha-runtime/src/workspace | yes |
| RuntimeGovernanceState | L0Base | S1_WORKSPACE_GOVERNANCE | scopeKey | ~/.humanagent/runtime-settings.json, safety-guard.json, permissions-setup.json & memory-audit/policy-mutations.jsonl | RuntimeState.{sandbox_mode,safety_guard,policy_overrides} | crates/ha-runtime/src/lib.rs | yes |
| PowerAndMetricsState | L3Peripheral | S7_PATROL_TELEMETRY | epochMs | ~/.humanagent/power-mode.json & stats/ | RuntimeState.{power_mode,latest_system_metrics} | crates/ha-runtime/src/system_metrics.rs | yes |
| MachineVault | L3Peripheral | S9_EDGE_CHANNELS | deviceKey | ~/.humanagent/security/machine-vault.json | RedactedMachineVaultEntry, GET /api/query/vault/list | crates/ha-operators/src/vault_op.rs | no |
| Gateway | L3Peripheral | S9_EDGE_CHANNELS | instanceId | ~/.humanagent/qqbot/state/{gateway-status,credentials,active-bot,bot-profiles,target,pairing,qr-session,ref-index}.json & {inbox,send-receipts}.jsonl | GET /api/query/qqbot/status & native WebSocket channel state | crates/ha-runtime/src/qqbot_native.rs | yes |
| BrowserArbitrator | L3Peripheral | S9_EDGE_CHANNELS | sessionId | RuntimeState.browser_bridge.sessions | zterm input gate, /api/browser/nodes | crates/ha-runtime/src/browser_bridge | yes |
| Workspace | L0Base | S1_WORKSPACE_GOVERNANCE | projectId | ~/.humanagent/workspaces.json | RuntimeState.workspaces, Agent project scope | crates/ha-runtime/src/workspace | no |
| MemoryReconcileLedger | L3Peripheral | S8_KNOWLEDGE_DESIGN | conflictId | ~/.humanagent/memory/reconcile.jsonl & memory-audit/deferred-failures.jsonl | GET /api/query/memory/reconcile conflict adjudication & deferred retries | crates/ha-runtime/src/memory/reconcile.rs | yes |
| DaemonReleaseManifest | L3Peripheral | S9_EDGE_CHANNELS | releaseId | ~/.humanagent/releases/manifest.json & releases/artifacts/ | GET /api/daemon/update/status, pendingRelease & LKG rollback chain | crates/ha-server/src/daemon/ota_upgrade.rs | yes |
| KernelTomlConfig | L0Base | S1_WORKSPACE_GOVERNANCE | sectionKey | ~/.humanagent/config.toml & internal.toml | RuntimeState.{provider_pool,subagent_defaults,default_provider_id} | crates/ha-config/src/loader | no |
| CodeIntelAndErrorSamples | L3Peripheral | S8_KNOWLEDGE_DESIGN | sampleId | ~/.humanagent/index/code-intel.jsonl & error-samples/index.jsonl | In-process code.query symbol index & redacted terminal error samples | crates/ha-operators/src/error_sample_op.rs | no |
| AgentAllowedPathsAndNicknames | L0Base | S1_WORKSPACE_GOVERNANCE | agentOrNodeKey | ~/.humanagent/agents/<key>/allowed-paths.json & node-nicknames.json | /api/agents/{key}/paths sandbox grants & cluster node labels | crates/ha-runtime/src/workspace/sync.rs | no |
