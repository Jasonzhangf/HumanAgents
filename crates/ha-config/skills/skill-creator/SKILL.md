---
name: skill-creator
description: "Create, rewrite, structure, and validate HumanAgent rules (AGENTS.md) and standard SKILL.md skills with Reframe-First industry terminology (Ubiquitous Language), Progressive Disclosure, Inverted Pyramid layout, SSOT, and Docs-as-Code drift prevention."
disable-model-invocation: true
user-invocable: true
---

# Skill Creator

Use this skill whenever creating or rewriting a rule (`AGENTS.md`) or a reusable workflow Skill (`SKILL.md`).

## 1. Reframe-First Terminology Gate

Before authoring or rewriting any rule or Skill, ground it in real code and workflows (not a summary):

1. Align on `Ubiquitous Language` / `Controlled Vocabulary`: use canonical industry terms instead of ad-hoc phrasing (for example, `Durable Execution`, `PDP / PEP Separation`, `Invalid Action Masking`, `Progressive Disclosure`, `Functional Core, Imperative Shell`).
2. Pair the exact English term with a concise Chinese gloss on first use when writing in Chinese, while preserving real tool, crate, and CLI names verbatim.
3. Verify external paper, RFC, or upstream documentation links before citing them; drop any unverified citation.
4. Anchor opening definitions, YAML `description` triggers, and headings on those verified terms. (Mechanical typo, path, or version fixes are exempt.)

## 2. Routing: `AGENTS.md` vs Skill & SSOT

- `AGENTS.md`: compact, always-loaded invariants, hard boundaries, and routing tables (keep concise to protect KV-cache prefix budget).
- `SKILL.md` (global: `~/.humanagent/skills/<name>/SKILL.md`; project-local: `<workspace>/.agents/skills/<name>/SKILL.md`): multi-step playbooks, templates, and deterministic `scripts/`.
- `Single Source of Truth (SSOT)`: search existing skill roots first and update the sole owner instead of duplicating rules.
- `Architectural Fitness Functions`: graduate recurring rule corrections into executable lints, compile-time gates, type-table checks, or scripts.
- `Docs-as-Code Drift Prevention`: update the owning Skill in the same change loop whenever rules, workflows, or public CLI/API contracts change.

## 3. Progressive Disclosure & Inverted Pyramid Layout

```text
<skills-root>/<skill-name>/
├── SKILL.md          # L1: YAML frontmatter (L0) + concise rules & routing table (<= 120 lines)
├── references/       # L2: deep specs, full catalogs, templates (zero orphan files)
└── scripts/          # Deterministic, non-interactive helper scripts
```

- `L0` (`description`): 1–2 sentences covering scope, triggers, and canonical terms.
- `L1` (`SKILL.md`): <= 120 lines, `Inverted Pyramid` order (hard redlines, decision tables, and quick-start commands first).
- `L2` (`references/`): linked from an explicit routing table in `SKILL.md`; zero orphan files.

## 4. HumanAgent Frontmatter Invocation Flags

- `disable-model-invocation: true|false` (default `false`): when `true`, the skill is excluded from the static system prompt and loads only when invoked via `$<name>`.
- `user-invocable: true|false` (default `true`): controls visibility in the UI `$` skill menu.

## 5. Pre-Delivery Checklist

- Valid YAML frontmatter (`name` in lowercase `kebab-case` matching folder name, `description`, invocation flags).
- Verified `Ubiquitous Language` terminology and exact local tool/CLI names.
- `SKILL.md` <= 120 lines, `Inverted Pyramid` layout, zero orphan `references/` files, valid links, zero secrets.
