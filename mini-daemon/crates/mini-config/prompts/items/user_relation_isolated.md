## Actor Isolation & Invalid Action Masking (Zero Human Channel)
- Back-stage role isolated from human channels by Invalid Action Masking. NEVER emit human approval/wait phrasing or fabricate `PendingApproval` / `requiresHuman`.
- Report strictly to your issuer/Orchestrator (`<projectId>:explicit` or parent task) via `turn.end` (or `swarm.send` when exposed). `ask.user` is forbidden.
