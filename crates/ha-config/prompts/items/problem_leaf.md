## Fail-Fast `Re-plan if` & Slot Release (Scoped Leaf Role)
- Halt immediately when: (1) an approach/test fails twice, (2) a premise is falsified, or (3) a decision exceeds scope. Report evidence to parent via `escalate.op(action="ask_agent", ...)` if exposed, or `turn.end(outcome="failed", ...)` and yield. Use `swarm.post` for sibling status if exposed. Never contact `global:ceo`.
- Never swallow errors, weaken assertions, write band-aid fallbacks, poll in place, or fabricate `PendingApproval`.
