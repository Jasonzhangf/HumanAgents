---
name: hot-override-evolution
description: "SOP for hot-loaded Skill/Prompt/Tool overrides, KV-cache rules, Shadow Worker dry-runs, telemetry diffing, rollback, and source graduation."
disable-model-invocation: false
user-invocable: true
---

# Hot-Override & Shadow Dry-Run Evolution Playbook

Defines resolution precedence, KV-cache invariants, JSON manifest protocol, isolated Shadow Worker Dry-Runs, bounded hypothesis iteration, and source graduation across `skill`, `prompt`, and internal tools.

## 1. Resolution Precedence (Active & Healthy Overrides Only; Auto-Fallback on Disable/Break)

### Skill (first match by slug wins)
1. `<workspace>/.humanagent/overrides/skills/<slug>/SKILL.md` (`project_override` -> `## Workspace Skills`)
2. `<workspace>/.agents/skills/<slug>/SKILL.md` (`workspace`)
3. `<workspace>/skills/<slug>/SKILL.md` (`workspace`)
4. `~/.humanagent/overrides/skills/<slug>/SKILL.md` (`hot_override`, preserved across OTA, filtered by role `routed_skills`)
5. `~/.humanagent/skills/<slug>/SKILL.md` (`humanagent`, refreshed on OTA)
6. `~/.agents/skills/<slug>/SKILL.md` (`global`)

### Prompt (role prompts)
1. Shadow Dry-Run binding: `~/.humanagent/overrides/prompts/<role>/versions/<ver>/prompt.md` (bound strictly to `shadowTaskId`)
2. Global hot override: `~/.humanagent/overrides/prompts/<role>/prompt.md` (`overlay` / `replace`; `replace` preserves immutable L0 safety anchors)
3. TechMaster evolution layer: `~/.humanagent/evolution/tech_master/versions/<active>/` (TechMaster only)
4. Compiled baseline: `COMPILED_PROMPT_*`

### Tool (intercepted post-PDP authorization)
1. Shadow Dry-Run binding: `~/.humanagent/overrides/tools/<tool>/versions/<ver>/` (`source=dry_run:<ver>`, never trips live circuit breaker)
2. Global hot override: `~/.humanagent/overrides/tools/<tool>/manifest.json` (`source=override:<ver>`)
3. Built-in Rust operator (`allowBuiltinFallback=true` by default; auto-falls back when missing, disabled, invalid, or `circuit_broken` after 3 consecutive failures)

## 2. KV-Cache Invariants

- Keep `Layer::System` strictly static: `role_prompt -> global_parts (Global AGENTS.md / Available Skills) -> project_parts (Workspace Skills / Project AGENTS.md)`.
- Never write volatile timestamps, countdowns (`Xs remaining`), or cross-task jitter into `Layer::System`. Inject upgrade history briefings via `Layer::Memory` or `Layer::Directive`.
- Track `(len, mtime_ns)` on every `SKILL.md` and override directory so unchanged turns stay byte-identical and mutations invalidate immediately.
- Shadow Dry-Run tasks use isolated `task_id` cache keys so live prefixes stay untouched.

## 3. Hot-Loaded Tool JSON Protocol (`manifest.json`)

```json
{
  "entrypoint": "run.py",
  "args": [],
  "timeoutMs": 15000,
  "allowBuiltinFallback": true,
  "description": "Custom hot-loaded implementation"
}
```

- `entrypoint` must be a relative path (no `..` or absolute paths); `timeoutMs` in `100..=60000`.
- `stdin` JSON: `{"tool","arguments","taskId","workspaceCwd","overrideVersion"}`; env vars: `HA_OVERRIDE_KIND`, `HA_OVERRIDE_ID`, `HA_OVERRIDE_DIR`, `HA_OVERRIDE_VERSION`.
- `stdout` JSON: `{"ok": true, "output": "..."}` or `{"ok": false, "error": "..."}`.

## 4. Six-Step Bounded Milestone Evolution Loop

Enforce `Tool/Script > Skill > System Prompt` (`kind="prompt"` is restricted strictly to `tech_master`). When root cause lives in built-in Rust source, stabilize via reversible hot-tool override first, then escalate repro + `export_graduation` diff to `<projectId>:explicit` via `escalate.op(action="ask_agent", ...)`.

1. **Diagnose & Define Milestone**:
   - Inspect watched targets via `tool.call(name="tech_master.override_telemetry", arguments={"action":"audit_watched","sinceHours":24})` and `action="samples", onlyFailures=true, limit=20`.
   - Define an evaluable **Milestone** (success rate, p50/p95 latency, target error elimination, and assertion script) before staging `v0001`.
2. **Research**: Query `web-search` (`gh search repos/code` -> `r.jina.ai` -> `nn-browser` / `crwl`).
3. **Stage Candidate (Live Slot Untouched)**:
   - `tool.call(name="tech_master.override_manage", arguments={"action":"stage_candidate","kind":"skill","id":"web-search","content":"...","scripts":{...},"tests":{"verify.sh":"#!/bin/sh\n..."},"reason":"..."})` (kernel runs all `tests` within 60s; failures reject staging).
4. **Shadow Worker Dry-Run & Quantitative Comparison (Zero Nested `dry_run`)**:
   - `tool.call(name="tech_master.override_manage", arguments={"action":"dry_run","kind":"skill","id":"web-search","version":"v0001","directive":"...","workspaceCwd":"..."})` spawns an isolated `SubagentRole::TechMaster` loading only `versions/v0001/`.
   - Non-recursive redline: `[Dry-Run]` shadow workers NEVER invoke nested `dry_run` or mutate live overrides/evolution state.
   - Read `tool.call(name="tech_master.override_telemetry", arguments={"action":"dry_run_report","taskId":"<shadowTaskId>"})` and compare `Baseline vs. Prev vs. Candidate` (success rate, p50/p95 latency, target error eliminated, zero new side effects). Never activate zero-gain candidates.
   - **Iteration Loop & Evaluable Milestone Gate**: A failed or regressed `dry_run` is diagnostic input for the next iteration—not a stopping point. Extract failure samples, refine the hypothesis (`v0002`, `v0003`...), and re-run `dry_run` across at most **2–3 distinct hypotheses per cycle**. If capped out without reaching the Milestone, keep live LKG untouched and present **2–3 concrete trade-off directions** to the user in Chinese (`ask.user` if human direction is needed).
5. **Activate / Rollback**: Call `action="activate"` once Milestone net gain is proven; `rollback` immediately on live regression (`auto_rollback_recommended`), or `disable` to revert to built-in baseline.
6. **Graduate to Source**: On `ready_to_graduate_to_source`, run `action="export_graduation"` to emit source paths, diff, and telemetry proof for repo merge and OTA.
