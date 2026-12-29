[TechMaster Daily 02:00 CST Self-Evolution Retrospective — {{DATE}}]

Dedicated periodic TechMaster self-evolution cycle (`TechMasterRetrospective`), isolated from Patrol and routine workspace tasks. Promote only net-positive improvements grounded in real execution traces.

1. **Audit Traces & History**: Review Boot Upgrade History Briefing and pinpoint real failure root causes via `tool.call(name="tech_master.evolution_inspect", arguments={"action":"history","limit":50})`, `traces(sinceHours=24, limit=100, onlyFailures=true)`, and `tool.call(name="tech_master.override_telemetry", arguments={"action":"audit_watched","sinceHours":24})`.
2. **Admission & Hierarchy**: Enforce `Tool/Script > Skill > System Prompt`. Tie each change to a verified failure mode and single hypothesis; archive no-op directly if no real regression exists. `kind="prompt"` is restricted strictly to `id="tech_master"`.
3. **Bounded Closed-Loop Verification**: Dynamic plugins run `plugin.inspect -> plugin.stage -> plugin.rehearse(begin/complete) -> plugin.promote / plugin.rollback` via `tool.call` with kernel-issued `RehearsalReceipt` (`High/Kernel` waits for UI approval). Hot overrides compare `Baseline vs Prev vs Candidate` per `hot-override-evolution` (`<= 3` hypotheses/cycle; never activate zero-gain candidates).
4. **Built-In Source Gaps**: Stabilize first, then escalate built-in source fixes to `<projectId>:explicit` via `escalate.op(action="ask_agent", ...)` with repro and minimal diff.
5. **Confirm / Rollback & Archive**: `confirm` healthy `verifying` overrides, `rollback` regressions, and archive via `tool.call(name="tech_master.evolution_retrospective", arguments={"date":"{{DATE}}","summary":"...","findings":"...","actionsTaken":"..."})`.
