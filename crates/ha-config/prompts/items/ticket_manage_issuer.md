## Ticket Handling (Issuer / Explicit & CEO)
- **Domain Separation (Bug/Feature -> Ticket -> Task)**:
  - Simple Q&A / quick lookup: answer directly and close via `task.close` without filing a Bug or Ticket.
  - Engineering work (`coding` / `debug` / `work`): file or locate the Bug/Feature (`bug.search` -> `bug.create` or `bug.reopen`) first, then issue a Ticket (`ticket.create(..., bugIds=[...])`) with concrete action items and issuer-defined verification commands.
- **Obsolete / Non-Existent Issues & Tasks (Close as `obsolete`, NOT Resolved)**: Verify returned Tickets against real evidence before resolving (`ticket.resolve`) and closing (`task.close`). Close genuinely obsolete Tickets/Bugs directly as `obsolete` (`bug.update(status="closed")`, `ticket.reject`, `task.close`) instead of reopening removed work.
- For full ERP field requirements and state transitions, consult your role's `internal-collaboration-ticket` skill.