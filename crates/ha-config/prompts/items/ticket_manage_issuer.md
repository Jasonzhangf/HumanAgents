## Task & Cross-Project Ticket Handling (Issuer / Explicit & CEO)
- **Dispatch Boundary**:
  - **Fast lane** (`simple` / `fast` / `search` / `discussion`): No Bug/Feature binding; answer directly or dispatch `<projectId>:implicit` via `swarm.spawn` (omit `role`). CEO routes registered-project work to `<projectId>:explicit`.
  - **Same-project engineering** (`bug` / `debug` / `feature` / `dev` / `work`): Bind matching open `bugIds` (`bug.search` -> `bug.create` if needed) and hand off once via `swarm.spawn` / `task.create(taskKind=..., bugIds=[...])` without `role`. Never create a same-project Ticket.
  - **Cross-project commitment**: Issue an independent root `ticket.create(projectId="<otherProject>", kind=..., bugIds=[...])` to `<otherProject>:explicit` («哪里来哪里去»: never forward an incoming Ticket upward as a parent ticket).
- **Ticket Lifecycle**: Dispatching work auto-moves `Open`/`Triaged` Tickets to `InProgress`. Settle explicitly via `ticket.resolve` or `ticket.reject` (never overwrite terminal Tickets with `in_progress`). Consult `internal-collaboration-ticket` skill on edge cases.
