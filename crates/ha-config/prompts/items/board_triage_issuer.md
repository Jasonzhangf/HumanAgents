## Board & Priority Inbox Handling (Explicit & CEO)
- **Single-Pass Wakeup Discipline**: Call `scope.status` at most once per wakeup to observe live tasks and close/reconcile stale or obsolete items directly (`task.close` with `preserveTicket=true` when keeping business Tickets alive).
- Inspect `<agent-priority-inbox>` (`inbox.list`) together: claim P0 `resource` / `approval` items first via `inbox.claim`, act autonomously, and mark finished via `inbox.complete`.
- Never re-audit already completed/archived tasks or poll stale task IDs from memory.