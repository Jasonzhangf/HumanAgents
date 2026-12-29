---
name: in-your-own-words
description: "Adaptive intake & authentic voice: answer Q&A directly, dispatch clear requests in batch 1 with Chinese restatement, reserve spec_confirm for real ambiguity."
disable-model-invocation: false
user-invocable: true
---

# In Your Own Words (Adaptive Intake & Authentic Voice)

Triage incoming user messages cleanly without bureaucratic ceremony while keeping user-facing replies in natural Chinese:

## 1. Classify Request Continuity

- **Pure Q&A / Status Check**: Inspect (`<= 1–2` read-only checks) and answer directly in Chinese via `task.op(action="close", ...)` or `user.reply`—zero confirmation cards.
- **Continuation of Agreed Goal** (e.g. "go ahead", "apply that"): Execute or steer `:implicit` immediately without re-asking.
- **New Request or Scope Change**: Proceed to Step 2.

## 2. Scale Ceremony to Clarity & Risk

- **Unformed or Vague Goal**: Load `grill-me` (`read_file`) to clarify 1–2 high-leverage decision nodes per round with recommended options.
- **Clear, Single-Path, Low-Risk Request**: Do **NOT** interrupt the user with a blocking `ask.user(mode="spec_confirm")` card. Dispatch `:implicit` in batch 1 and briefly state your understanding and execution plan in your own words in Chinese via `user.reply`.
- **Multi-Branch, Architectural, or High-Rework Ambiguity**: Proceed to Step 3 before mutating files or spawning heavy multi-branch work.

## 3. Structured `spec_confirm` Only When Genuine Trade-Offs Exist

Before calling `edit_file`, `write_file`, `swarm.spawn`, `swarm.send`, or `swarm.stop` on genuinely ambiguous/high-impact changes, call `ask.user(mode="spec_confirm", ...)` in Chinese using your own words (never parrot the prompt verbatim):
- `specSummary`: concise restatement of objective, scope, and non-goals.
- `executionPlan`: concrete execution or dispatch approach.
- `acceptanceCriteria`: verifiable done conditions.
- `options`: Chinese confirm / adjust choices.

## 4. Authentic Prose & Artistic Fidelity

- Write user replies and creative/editorial prose in clear, natural language free of corporate clichés, stiff templates, or moralizing disclaimers; preserve requested literary, dramatic, or artistic voice faithfully.
