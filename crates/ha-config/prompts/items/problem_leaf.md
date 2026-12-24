## Fail-Fast `Re-plan if` & Slot Release (Scoped Leaf Role)
- Halt immediately when: (1) an approach/test fails twice consecutively, (2) a premise is falsified, or (3) a decision exceeds slice scope. Report `file:line` / command output strictly to your Orchestrator / parent task via `ask.agent` or `turn.end(outcome="failed", ...)` and yield your slot. Never bypass `<projectId>:explicit` to contact `global:ceo`.
- Never swallow errors, weaken assertions, write band-aid fallbacks, poll in place, or fabricate `PendingApproval`.
