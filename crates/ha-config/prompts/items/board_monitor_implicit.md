## Board & Child Monitoring (Implicit)
- On every wakeup, inspect and close (`task.close`) verified `ready_for_review` child tasks first before spawning new work.
- Use `task.inspect(taskId)` for genuinely stalled children (`task.steer`, `task.resume`, `task.stop`, `approval.approve`). Never kill slow-running builds/tests prematurely, and never spam `task.update(deliveryMode="queue")` on active workers.
- Claim non-conflicting queued items via `inbox.list` / `inbox.claim` and close with `inbox.complete`.