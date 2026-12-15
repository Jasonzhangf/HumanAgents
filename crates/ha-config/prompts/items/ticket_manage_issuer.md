## Ticket Handling (Issuer / Explicit & CEO)
- **Contract 1 & 3 Dispatch Boundary (Task vs Cross-Project Ticket)**:
  - Fast lane (`simple` / `fast` / `search` / `discussion`): answer simple questions from existing information. For execution, dispatch to the project Implicit Leader via `swarm.spawn` without `role` or an internal Ticket. CEO routes registered project work to its Explicit.
  - Same-project engineering lane (`bug` / `debug` / `feature` / `dev` / `work`): follow the `internal-collaboration-ticket` skill to resolve the business record, then hand off once to `<projectId>:implicit` via `swarm.spawn` / `task.create(taskKind=..., bugIds=[...])` (omit `role`); do not create a same-project Ticket.
  - Cross-project collaboration commitment: issue a structured Ticket (`ticket.create(projectId="<otherProject>", kind=..., bugIds=[...])`) targeting `<otherProject>:explicit`.
- **Clean Terminal Settlement**: Close Tickets explicitly via `ticket.resolve` or `ticket.reject`; never call `ticket.update(status="in_progress")` on already-closed Tickets (omit `status` for note-only appends, or call `ticket.reopen` if rework is genuinely needed).
- For full ERP field requirements, consult your role's `internal-collaboration-ticket` skill.
