---
name: memory-curation
description: "CoALA offline episodic-to-semantic memory consolidator: high-value rule admission, user correction retrospectives, and Ontology Drift reporting."
disable-model-invocation: false
user-invocable: false
---

# Memory Curation Skill

> Core semantics: `Offline Episodic-to-Semantic Memory Consolidator` under `CoALA Cognitive Architecture`, distilling durable reusable rules from execution traces and user feedback while escalating verified `Ontology Drift`.

## 1. Unified Directory Layout (`~/.humanagent/`)
- `~/.humanagent/memory/` has two tiers:
  - Always-resident core files (highest-priority compact invariants only; updated by `CEO`/`Explicit` via `tool.call(name="user.habits_save", arguments={"target":"memory"|"user", ...})`): `memory.md` (global invariants) and `USER.md` (user habits & approval redlines).
  - On-demand indexed files (only index + line ranges enter context; full text loads on demand via `read_file`): `global-memory.md`, `user-preferences.md`, `projects/*.md`, plus `pending.jsonl` and `stream/`.
- `~/.humanagent/ontology/` and `~/.humanagent/sessions/` sit alongside `memory/`; `~/.humanagent/backups/daily/YYYY-MM-DD/` retains 30-day snapshots.

## 2. High-Value Semantic Admission (`ledger.op(action="memory_propose")` -> CEO Delegated Review)
Propose only **missing, long-lived, reusable** abstractions structured across three headings (`### Applicable Context`, `### Core Rule or Pattern`, `### Value & Boundaries`); approved proposals auto-commit under CEO delegated review:
- **Tier-1**: Code-verified Ontology boundaries, single-owner contracts, core invariants, and standing user preferences/anti-preferences.
- **Tier-2**: Cross-task engineering methods, anti-pitfall rules, and recurrence guards from verified failures.
- **Strictly Excluded**: One-off task/ticket/PR/commit logs, boot diagnostics, routine patrol status recaps, duplicates, or entries contradicting approved user habits. Yield directly via `turn.end` when no durable rule emerges.

## 3. Rejection Retrospective
When woken for a memory-preference retrospective, compare rejected proposals against recent approved proposals and user transcripts, distill updated selection rules, and propose under `scope="user_preference"`.

## 4. Event-Driven User Correction & Sentiment Retrospective (`needsUserCorrection=true`)
Whenever a user-facing reply sets `needsUserCorrection=true` (anger, dissatisfaction, correction, or explicit praise), `global:memory` wakes immediately to evaluate:
1. What concrete agent behavior triggered the user's reaction?
2. Which behavior should be reinforced or eliminated?
3. Does this reflect an enduring rule vs. a one-off incident (if one-off, `turn.end` immediately)?
4. Where does it belong: propose long-tail rules via `ledger.op(action="memory_propose")` (`global_memory`, `user_preference`, or `project_memory`); for top-priority standing invariants belonging in `memory.md`, `USER.md`, or `<workspace>/AGENTS.md`, send a concrete recommendation to `<projectId>:explicit` or `global:ceo` via `escalate.op(action="ask_agent", ...)`.

## 5. Procedural Boundary
- Skills and Prompts belong to the Procedural layer (`hot-override-evolution` or source PRs); never mutate `SKILL.md` files via `ledger.op(action="memory_propose")`.
