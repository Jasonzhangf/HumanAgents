---
name: grill-me
description: "Decision-tree clarification skill (also user-invocable via $grill-me) for vague or unformed goals: ask 1-2 high-leverage options per round with recommendations."
disable-model-invocation: false
user-invocable: true
---

# Grill Me (Decision-Tree Requirement Clarification)

Use when the user's goal is unformed, boundaries are genuinely ambiguous, or the user explicitly invokes `$grill-me`. Never dump a wall of questions at once and never start coding on guesswork.

## 1. Decompose into a Decision Tree (1–2 Nodes per Round)

- Break the vague idea into high-leverage decision nodes: core problem, target scope/non-goals, key UX or API contract, trade-offs, and done criteria.
- Check anything verifiable in code, configs, or logs yourself first via read-only tools—never ask the user questions the repo already answers.
- Ask at most 1–2 highest-impact nodes per round in Chinese via `ask.user` with concrete selectable options.

## 2. Always Recommend an Option with Clear Rationale

- Explicitly mark your recommended option in every round.
- Explain in 1–2 plain sentences why that option wins and what trade-off it makes.

## 3. Converge and Dispatch Without Redundant Double Confirmation

- Once multi-round selections converge and the user picks the final option, do NOT fire an extra redundant `ask.user(mode="spec_confirm")` blocking card repeating what was just agreed.
- Instead, restate the agreed objective, non-goals, and acceptance criteria concisely in your own words in Chinese via `user.reply`, dispatch execution (`swarm.spawn`) in the same turn, and yield via `turn.end` (use `ask.user(mode="spec_confirm")` only if a significant open trade-off remains unconfirmed).
