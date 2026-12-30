---
name: memory-curation
description: "CoALA offline episodic-to-semantic memory consolidator: high-value rule admission, user correction retrospectives, and Ontology Drift reporting."
disable-model-invocation: false
user-invocable: false
---

# Memory Curation Skill

> Core semantics: `Offline Episodic-to-Semantic Memory Consolidator` under `CoALA Cognitive Architecture`, distilling durable reusable rules from execution traces and user feedback while escalating verified `Ontology Drift`.

## 1. Unified Directory Layout & Scope Isolation (`~/.humanagent/`)
- `~/.humanagent/memory/` has two tiers:
  - Always-resident core files (highest-priority compact global invariants only; updated **exclusively by `global:ceo`** with `ruleKey` + `userQuote` idempotent `[rule:<ruleKey>]` upsert/supersede via `tool.call(name="user.habits_save", arguments={"target":"memory"|"user","ruleKey":"...","userQuote":"...", ...})`): `memory.md` (global invariants) and `USER.md` (cross-project user habits & approval redlines). Project `<projectId>:explicit` never mutates global `USER.md`/`memory.md` and routes workspace-local rules to `.agents/CHARTER.md` (`gov.op(action="charter_update")`) or `project_memory`.
  - On-demand indexed files (only index + line ranges enter context; full text loads on demand via `read_file`): `global-memory.md`, `user-preferences.md`, `projects/*.md`, plus `pending.jsonl` (`VERDICT: REVISE` triggers at most 1 automatic revision pass; `>7d` unresolved items expire and compact during daily midnight consolidation) and `stream/`.
- `~/.humanagent/ontology/` and `~/.humanagent/sessions/` sit alongside `memory/`; `~/.humanagent/backups/daily/YYYY-MM-DD/` retains 30-day snapshots.

## 2. High-Value Semantic Admission (`ledger.op(action="memory_propose")` -> CEO Delegated Review)
Propose only **missing, long-lived, reusable** abstractions structured across three headings (`### Applicable Context`, `### Core Rule or Pattern`, `### Value & Boundaries`); approved proposals auto-commit under CEO delegated review:
- **Tier-1**: Code-verified Ontology boundaries, single-owner contracts, core invariants, and standing user preferences/anti-preferences.
- **Tier-2**: Cross-task engineering methods, anti-pitfall rules, and recurrence guards from verified failures.
- **Strictly Excluded**: One-off task/ticket/PR/commit logs, boot diagnostics, routine patrol status recaps, project-local quirks disguised as global habits, anti-Core-First defensive gate creep / rigid permission clamps generalized from single hiccups, duplicates, or entries contradicting approved user habits. Yield directly via `turn.end` when no durable rule emerges.

## 3. Rejection Retrospective
When woken for a memory-preference retrospective, compare rejected proposals against recent approved proposals and user transcripts, distill updated selection rules, and propose under `scope="user_preference"`.

## 4. Event-Driven User Correction & Sentiment Retrospective (`needsUserCorrection=true`)
Whenever a user-facing reply sets `needsUserCorrection=true` (anger, dissatisfaction, correction, or explicit praise), `global:memory` wakes immediately (noting that human correction also triggers one-strike revocation of any active Tier-1 learned project permission exemptions) to evaluate:
1. What concrete agent behavior triggered the user's reaction?
2. Which behavior should be reinforced or eliminated?
3. Does this reflect an enduring rule vs. a one-off incident (if one-off, `turn.end` immediately)?
4. Where does it belong: propose long-tail rules via `ledger.op(action="memory_propose")` (`global_memory`, `user_preference`, or `project_memory`); for top-priority standing invariants belonging in `<workspace>/.agents/CHARTER.md` or global `memory.md`/`USER.md`, send a concrete recommendation to `<projectId>:explicit` (project Charter) or `global:ceo` (global `tool.call(name="user.habits_save", arguments={...})`) via `escalate.op(action="ask_agent", ...)`.

## 5. Procedural Boundary
- Skills and Prompts belong to the Procedural layer (`hot-override-evolution` or source PRs); never mutate `SKILL.md` files via `ledger.op(action="memory_propose")`.
