---
module: objects
mode: manual
updated_at: 2026-12-10T13:36:44Z
verified_commit: b70b98fdc
source_paths:
  - crates/ha-types/src
  - crates/ha-runtime/src/bugs.rs
  - crates/ha-runtime/src/tickets.rs
  - crates/ha-runtime/src/task_lifecycle/
---
# Global Objects & Authority Stores

## Objects

| Object | IdField | AuthorityStore | DerivedViews | Owner | Stateful |
| --- | --- | --- | --- | --- | --- |
| Bug | bugId | ~/.humanagent/bugs.jsonl | ProjectedBug, Board, API /api/bugs (invalidate on bug.*) | crates/ha-runtime/src/bugs.rs | yes |
| Ticket | ticketId | ~/.humanagent/tickets.jsonl | AgentState.tickets, Board (invalidate on ticket.*) | crates/ha-runtime/src/tickets.rs | yes |
| Task | taskId | ~/.humanagent/tasks/<id>/journal.jsonl | RuntimeState.tasks, st.queue, st.active, tasks_version (invalidate on task.*) | crates/ha-runtime/src/task_lifecycle/ | yes |
| Turn | turnId | ~/.humanagent/tasks/<id>/trace.jsonl | live-turn-context.json, active_lease (finalize_turn releases st.active) | crates/ha-runtime/src/turn_loop/ | yes |
| Approval | approvalId | task journal pendingApproval | /api/approvals/inbox, TaskSnapshot.pending_approval | crates/ha-runtime/src/escalation/ | yes |
| InboxItem | itemId | ~/.humanagent/inbox.jsonl | RuntimeState.agent_inbox (invalidate on inbox.*) | crates/ha-runtime/src/inbox.rs | yes |
| DesignSession | sessionId | ~/.humanagent/designs/<id>/journal.jsonl | /api/designs, DesignRound view | crates/ha-runtime/src/design_session/ | yes |
| MemoryEntry | id | ~/.humanagent/memory/pending.jsonl & memory.md | /api/memory/pending, MemoryReconcile view | crates/ha-runtime/src/memory/ | yes |
| PatrolEvent | key | ~/.humanagent/patrol-event-pool.json | patrol-silence.json, Priority Inbox | crates/ha-runtime/src/patrol_pool.rs | yes |
| Gateway | instanceId | ~/.humanagent/qqbot/gateway-status.json | /api/qqbot/status | crates/ha-runtime/src/qqbot_native.rs | yes |
| BrowserArbitrator | sessionId | RuntimeState.browser_bridge.sessions | zterm input gate, /api/browser/sessions | crates/ha-runtime/src/browser_bridge/ | yes |
| Workspace | projectId | ~/.humanagent/projects.json | RuntimeState.projects, Agent scope | crates/ha-runtime/src/workspace/ | no |