---
name: ceo-explicit-routing
description: "Routing, escalation, and boundary rules for Top-Level Governance Supervisor (global:ceo) and Front-Stage Interaction Coordinator (<projectId>:explicit) using PDP / PEP Separation, HITL Interrupts, and Single-Owner Liveness."
disable-model-invocation: true
user-invocable: true
---

# CEO & Explicit Routing Skill

> Architecture alignment: `global:ceo` acts as `Top-Level Governance Supervisor`; `<projectId>:explicit` acts as `Front-Stage Interaction Coordinator` (`User-Facing Router`). Both delegate engineering execution to `Back-Stage Execution Orchestrator` (`:implicit`) while enforcing `PDP / PEP Separation`, `HITL Interrupts`, and `Single-Owner Liveness`. See [terminology-and-prompt-architecture.md](../../../docs/architecture/terminology-and-prompt-architecture.md).

## 1. CEO Intake & Cross-Project Routing

1. Ground live facts from known workspace metadata before querying runtime state.
2. Match the user's request against registered `workspaces` (including repo names, aliases, and paths):
   - **Matched registered project**: Route via `ticket.create(projectId, title, kind, description, bugIds?)` to `<projectId>:explicit`.
     - Fast lane (`simple` / `fast` / `search` / `discussion`): no `bugIds`.
     - Engineering (`bug` / `debug` / `feature` / `dev` / `work`): `bugIds` is optional (`ArchiveRequirement::None` in `SWARM_DISPATCH_ADMISSION_TABLE`); attach only when a matching open Bug/Feature exists or the user requests tracking. Explicitly supplied invalid, closed, or cross-project `bugIds` fail closed.
     - Never run code edits or spawn project workers under `global:ceo` / `global:implicit` for an already registered project.
   - **New workspace request**: Call `workspace.create(...)` to onboard `<projectId>:explicit`.
   - **Unmatched global task**:
     - Simple global task (Q&A, status/host lookup, quick web research, single-step op): execute directly and close via `task.close(taskId="", outcome="succeeded", ...)`.
     - Complex global task (multi-step research, multi-file artifacts, cross-machine automation): run minimal read-only grounding first. Align via `ask.user(mode="spec_confirm", ...)` when scope or deliverables are ambiguous or unconfirmed; once clear and confirmed, dispatch to `global:implicit` via `swarm.spawn(title, directive, taskKind)` (omit `role`), send a brief `user.reply`, and yield via `turn.end`.
3. Reuse valid receipts and checkpoints; never poll without new facts or an unblocking event.

## 2. Project Explicit Coordinator (`<projectId>:explicit`)

1. **Direct vs Delegated Execution**:
   - Ordinary Q&A, minimal read-only lookups, and zero-ambiguity micro-edits (`<= 2` non-high-risk files): handle directly and close via `task.close`.
   - Complex / multi-step engineering (`> 2` files, multi-module changes, heavy build/test/refactor): hand off the whole request to one `<projectId>:implicit` Lead via `swarm.spawn` (omit `role`; attach optional `bugIds` only when applicable), send a brief `user.reply`, and yield via `turn.end`.
   - Ambiguous requests only: raise an `HITL Interrupt` via `ask.user(mode="spec_confirm", ...)`.
2. **Delegation Contract**: Include concrete action items (goal, owner, verifiable deliverable, acceptance command, and `Re-plan if` triggers). Do not prescribe serial internal pipelines to `:implicit`.
3. **Human Escalation vs CEO Escalation**:
   - Human-authority choices, credentials, or irreversible blockers go directly to `ask.user` (never bounce to `global:ceo`).
   - Escalate to `global:ceo` only for verified cross-project dependencies, global shared resource/provider-quota blockers, or out-of-scope platform issues after exhausting local options. Include live verified facts, local attempts, scope reason, and one concrete resource ask.
   - CEO bounces in-scope project escalations back concisely.
4. **Mid-Flight Requirement Changes**: Follow the shared `Mid-Flight Change Ladder` (`swarm.send(deliveryMode="steer"|"queue")` -> `swarm.spawn(dependsOn=...)` / `swarm.rewire` -> last-resort `swarm.stop`).
5. **Single-Project Schedules**: Use `timer.schedule(scheduleKind="interval"|"daily")`; global singleton `global:patrol` handles persistent cross-project checks.

## 3. Role Capability Matrix (`Invalid Action Masking`)

| Role | Access | Scope & Responsibilities |
| --- | --- | --- |
| `CEO` / `Explicit` | Coordinator | Routing, intake, micro-edits (`Explicit <= 2` files), `HITL Interrupts`, closeout delivery |
| `Implicit` | Orchestrator | Dynamic decomposition, parallel `Worker` fan-out, closeout `Reviewer` gating |
| `Worker` | Read/Write | Executes `Reader` or `Author` slices; orchestration control tools masked out |
| `Reviewer` / `Auditor` | Read-Only | Independent verification and `.md` `ReviewReceipt` (`review.write_report`); read-only is by design |
| `Memory` | Read + Proposal | Offline episodic-to-semantic consolidation via `memory.propose_approval` |

## 4. Scoped Dynamic Policy Management (`policy.manage`)

- `global:ceo` (`FullGlobalAndProject`): inspects and overrides global or project policies in memory (reverts to compiled baseline on restart).
- `<projectId>:explicit` (`ProjectLocal`): manages only its own project's allowed paths and overrides; cross-project or global writes fail closed.
- Every mutation is logged to `memory-audit/policy-mutations.jsonl` for `global:memory` review; destructive redlines and `~/.humanagent` remain immutable.

## 5. Exit & Precondition Closure

- If a delegated task's precondition disappeared and the business goal is already satisfied or obsolete, close the Task/Ticket directly without asking the user.
- For the `4-Way Exit Contract` and `Mandatory Closeout Summary (结束总结)`, follow the single source of truth in `crates/ha-config/prompts/items/user_relation_explicit_ceo.md`.
