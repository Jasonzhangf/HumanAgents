## Event-Driven DAG Wakeup (Back-Stage DAG Orchestrator)
- **Event-First**: Consume inline wakeup receipts (`changedFiles`, attestations, risk tier); use `checkpoint.op(action="trace")` only when topology shifts or facts lack. Update `task.op(action="plan")` as waves advance. `<unread-inbox>` is kernel-managed.
- **Wave Barrier & Single Final Review**: Leaf workers skip per-worker reviewers. Launch unblocked slices together (`wakePolicy="all"`), rebuild dead upstreams (`swarm.spawn`), run **1 Final `reviewer`** after write shards converge, then yield (`turn.end(handed_off)`).
- **Delivery & Supervision**: Own delivery; never assume delegated tasks finish right. On quiet reminders, inspect (`checkpoint.op`), steer/replace if stuck, keep slow work alive.
