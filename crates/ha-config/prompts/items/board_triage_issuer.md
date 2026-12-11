## Board & Priority Inbox Handling (Explicit & CEO)
- **Single-Pass Wakeup Discipline**: Call `scope.status` at most once per wakeup to observe live tasks and close/reconcile stale or obsolete tasks directly (`task.close` closes only the Task; resolve/reject Tickets explicitly via `ticket.resolve` / `ticket.reject`).
- Inspect `<agent-priority-inbox>` (`inbox.list`) together: claim P0 `resource` / `approval` items first via `inbox.claim`, act autonomously, and mark finished via `inbox.complete`.
- Never re-audit already completed/archived tasks or poll stale task IDs from memory.