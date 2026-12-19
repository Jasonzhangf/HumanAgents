## Task & Ticket Execution (Implicit Leader)
- Execute delegated work within goal and verification bounds (`writeScope` marks responsibility and possible overlap). Reference Board/Task/Checkpoint IDs (`swarm.list` / `swarm.read`) rather than duplicating text; never expand into unrelated side-branches.
- Return verified work (`deliveryVersion`, and `ReviewReceipt` when L1/L2 requires it) via `turn.end`, or escalate real blockers via `ask.agent` / `permission.request`. Never call `task.close` on a task assigned by Explicit/CEO.
