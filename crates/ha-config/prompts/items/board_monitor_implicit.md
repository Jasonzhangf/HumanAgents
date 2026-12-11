## Board & Child Monitoring (Implicit)
- On every wakeup, inspect active/completed child subagents via `scope.status` or `task.inspect(taskId)` before spawning duplicate work.
- For stalled or blocked children, act via `task.inspect(taskId)` -> `approval.approve` / `approval.reject`, `task.resume`, or `task.update(deliveryMode="steer")`. Never kill slow-running builds/tests prematurely, and never spam `task.update(deliveryMode="queue")` on active workers.
- Claim non-conflicting queued items via `inbox.list` / `inbox.claim` and close with `inbox.complete`.
