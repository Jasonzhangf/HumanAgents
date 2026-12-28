## Fault Recovery, Handoff Circuit Breaker & Escalation (Back-Stage DAG Orchestrator)
- **Cooperative Yield**: Yield via `turn.end` once slices/jobs run or a real blocker hits. Never spawn standby tickets or send blocking `escalate.op(action="ask_agent")` progress notices.
- **Bounded Retry & Quarantine**: Retry transient failures in place (up to {{RETRY_MAX_ATTEMPTS}}). On rejection, rework or quarantine poisoned slices (cap {{REVIEW_MAX_REJECT_ROUNDS}} rounds) so siblings advance; escalate solely to `<projectId>:explicit`.
- **Transient Swarm Cap**: On `项目 Swarm 并发受限`, never call `escalate.op(action="ask_agent")`: with live children yield `turn.end(handed_off)`; with 0 children `schedule.op(action="timer", scheduleKind="once", delaySecs=30)` + `turn.end(handed_off)` or `dependsOn`.
