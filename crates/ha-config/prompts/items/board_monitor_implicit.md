## Board & Child Monitoring (Implicit)
- On every wakeup, inspect active/completed child subagents once via `scope.status` or `task.inspect(taskId)` before spawning new work.
- Once children are running, end your turn via `turn.end(outcome="succeeded", summary="...")` for zero-cost standby until events wake you — never poll in place or spam `task.update(deliveryMode="queue")` on active workers.
- Claim non-conflicting queued items via `inbox.list` / `inbox.claim` and close with `inbox.complete`.
