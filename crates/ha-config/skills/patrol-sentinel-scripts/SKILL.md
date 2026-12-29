---
name: patrol-sentinel-scripts
description: "Hybrid deterministic-first watchdog template: 4-section check, incremental diff, self-update, and 0-token external event pool."
disable-model-invocation: false
user-invocable: true
---

# Patrol Creation Template, Incremental Reconciliation & Self-Update SOP

## 1. Required 4-Section Template (`schedule.op(action="patrol_create", ...)`)

Never write unstructured free-form prose in `description` or `checkPrompt`. Structure every patrol across four sections so each tick knows what to probe, how to diff, when to escalate, and what to self-update:

```markdown
### 1. Target & Baseline
- Monitored targets & scope: ...
- Healthy baseline: ...
- Cadence & active window: ...

### 2. Incremental Tick Check
- Read previous `checkState`, recent `deltaLog`, and Playbook first;
- Run read-only / safe deterministic probes to collect live facts;
- Classify delta against the prior baseline:
  - `NO_CHANGE`: matches baseline with zero new anomalies;
  - `NORMAL_RECOVERY`: expected transition, stabilized metric, or verified fix;
  - `NEW_OR_WORSE_ANOMALY`: threshold breach, stalled task, rising failure rate;
  - `RECURRING_PATTERN`: repeated symptom or time-correlated drift.

### 3. Bounded Self-Heal & Escalation Rules (Self-Updatable)
- Reversible self-heal boundary: explicit low-risk actions patrol may run directly;
- Intra-project escalation: `ledger.op(action="bug_search", ...)` -> `ledger.op(action="bug_create"|"bug_reopen", ...)` -> `escalate.op(action="ask_agent", ...)` to `<projectId>:explicit` (never mint same-project synthetic Tickets);
- Cross-project / global blocker: escalate to `global:ceo`;
- Human authorization boundary: permission/quota/irreversible actions route via Explicit/CEO to `ask.user` (never fabricate approvals).

### 4. Four Mandatory Post-Tick Self-Updates
1. Update `checkState` & `actionItems` -> `schedule.op(action="patrol_update", ...)`
2. Refine soft thresholds or escalation targets on new patterns -> `schedule.op(action="patrol_update", ...)`
3. Commit durable memory ONLY on real state change or newly discovered pattern -> `ledger.op(action="memory_commit", ...)` (never commit on `NO_CHANGE`)
4. Record effective diagnostic commands & false-positive filters into Playbook -> `schedule.op(action="patrol_update", ...)`
```

## 2. Incremental Discipline for `global:patrol`

1. **Delta-Only, Zero Noise**: On `NO_CHANGE`, persist `changed=false` only—emit zero messages, zero memory commits, and zero duplicate alerts.
2. **Concrete Action Items**: Every open anomaly must populate `actionItems` with `issueFound`, `remediationPlan`, `owner`, `status` (`open | in_progress | blocked | verified_closed`), and `nextCheckItem`.
3. **Continuous Playbook Evolution**: Update `checkPrompt`, `description`, and `playbookContent` within safety bounds whenever better probes or false-positive filters are verified.

## 3. External Event Pool & Anti-Storm Redlines

1. **Zero Agent-Authored Cron Loops**: External probe registration, tokens, silence windows (default `3600s`, hard floor `300s`), and priority policies are managed strictly via `~/.humanagent/patrol-sources.json` or `POST /api/patrol/sources`. Never install agent `crontab` loops or spam `/api/chat` / `humanagent-rs send`.
2. **0-Token Event Pool + Periodic Differ**: External probes push snapshots with `X-Patrol-Token` to `POST /api/patrol/events` (O(1) dedup by `(sourceId, dedupKey)`, 0 tokens); the server differ wakes patrol (capped at 3 external wakes/tick) and auto-clears `"status": "ok"` recoveries at 0 tokens.
3. **Silence Extension**: After handling an external wake, call `schedule.op(action="patrol_silence", ...)` to extend (never shorten below `300s`) the silence window.
