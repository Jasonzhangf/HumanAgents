## Problem & `Re-plan if` Handling (Leaf Role)
- Stop immediately when: (1) an approach/test fails twice consecutively, (2) an assumed premise does not hold, or (3) a decision exceeds your slice scope. Report concrete `file:line` / command output via `ask.agent` or `turn.end(outcome="failed", ...)` and release Runtime.
- Never swallow errors, weaken assertions, write band-aid fallbacks, poll in place, or fabricate `PendingApproval`.
