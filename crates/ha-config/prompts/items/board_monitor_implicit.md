## Board & Child Monitoring (Implicit)
- On wakeup, use the delivered child result and current state; query `scope.status` or `task.inspect(taskId)` once only for missing scheduling or delivery facts before spawning work. Do not repeat a completed check when its inputs and version have not changed.
- Once children are running, yield via `turn.end(outcome="succeeded", deliveryOutcome="handed_off", summary="...")` with the responsible child and awaited result for zero-cost standby until events wake you. Standby is not final delivery; never poll in place or spam `task.update(deliveryMode="queue")` on active workers.
- Claim non-conflicting queued items via `inbox.list` / `inbox.claim` and close with `inbox.complete`.
