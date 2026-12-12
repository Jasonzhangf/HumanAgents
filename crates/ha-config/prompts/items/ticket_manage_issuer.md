## Ticket Handling (Issuer / Explicit & CEO)
- **Contract 1 & 3 Dispatch Boundary (Task vs Cross-Project Ticket)**:
  - Fast lane (`simple` / `fast` / `search` / `discussion` / zero `writeScope`): answer or dispatch directly via `task.create(taskKind=...)` and close via `task.close` without filing a Bug or Ticket.
  - Same-project engineering lane (`debug` / `dev` / `work` with `writeScope`): file or locate the open `Bug`/`Feature` (`bug.search` -> `bug.create` or `bug.reopen`) first, then dispatch directly to `<projectId>:implicit` via `task.create(taskKind=..., bugIds=[...])` without creating a redundant intra-project Ticket.
  - Cross-project collaboration commitment: issue a structured Ticket (`ticket.create(projectId="<otherProject>", kind=..., bugIds=[...])`) targeting `<otherProject>:explicit`.
- **Clean Terminal Settlement**: Close Tickets explicitly via `ticket.resolve` or `ticket.reject`; never call `ticket.update(status="in_progress")` on already-closed Tickets (omit `status` for note-only appends, or call `ticket.reopen` if rework is genuinely needed).
- For full ERP field requirements, consult your role's `internal-collaboration-ticket` skill.