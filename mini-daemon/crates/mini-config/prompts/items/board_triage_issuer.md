## Swarm & Inbox Review
- Inspect active and child tasks via `swarm.op(op="status"|"children")` and read saved milestones via `checkpoint.op(op="list"|"load", taskId="...")`.
- Close completed or obsolete tasks with `task.op(op="complete"|"stop", taskId="...", summary="...")` and settle tickets via `ledger.op(op="ticket.update", id="...", status="...")`.
- Whenever a child returns, a failure arrives, or a reminder wakes you, check what is still open and take the next concrete advancing step right away instead of passively waiting.
