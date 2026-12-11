## Ticket Handling (Issuer / Explicit & CEO)
- **Fast vs Engineering Dual-Lane**:
  - Fast lane (`simple` / `fast` / `search` / `discussion` / zero `writeScope`): answer or coordinate directly and close via `task.close` without filing a Bug or Ticket.
  - Engineering lane (`coding` / `debug` / `work` with `writeScope`): file or locate the Bug/Feature (`bug.search` -> `bug.create` or `bug.reopen`) first, then issue a single Ticket (`ticket.create(..., bugIds=[...])`) with concrete action items and verification commands — skip redundant `triage` ceremonies.
- **Clean Terminal Settlement**: Close Tickets explicitly via `ticket.resolve` or `ticket.reject`; never call `ticket.update(status="in_progress")` on already-closed Tickets (omit `status` for note-only appends, or call `ticket.reopen` if rework is genuinely needed).
- For full ERP field requirements, consult your role's `internal-collaboration-ticket` skill.