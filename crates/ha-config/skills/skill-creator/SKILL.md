---
name: skill-creator
description: Create, structure, validate, and evolve standard SKILL.md skills for reusable workflows, domain playbooks, and tool usage guides.
disable-model-invocation: true
user-invocable: true
---

# Skill Creator

Use this skill when a reusable multi-step capability, domain playbook, or operational workflow should be captured as a standard Skill instead of a one-off note.

## When to Create a Skill vs Update AGENTS.md

- Update `AGENTS.md` for short, workspace-specific conventions, environment quirks, or single lessons learned.
- Create or update a Skill under `skills/<skill-name>/SKILL.md` (global: `~/.humanagent/skills/<skill-name>/SKILL.md`, project-local: `<workspace>/.agents/skills/<skill-name>/SKILL.md`) when the procedure has multiple steps, clear trigger conditions, scripts, or reusable templates.

## Standard Directory Layout

```text
<skills-root>/<skill-name>/
├── SKILL.md          # Required: YAML frontmatter (name, description, optional invocation flags) + concise instructions
├── references/       # Optional: detailed specs loaded on demand
└── scripts/          # Optional: deterministic helper scripts
```

## Optional Frontmatter Invocation Flags

- `disable-model-invocation: true|false` (default `false`; aliases: `user-triggered-only`, inverse `allow-implicit-invocation`): When `true`, the skill is never injected into the model's static system prompt and only loads on demand when the user triggers `$<name>` (`/` is reserved for built-in session commands).
- `user-invocable: true|false` (default `true`): Controls whether the skill appears in the UI `$` skill menu and can be triggered by the user directly.

## Authoring Rules

1. Use lowercase kebab-case for `name` matching the folder name.
2. Write a crisp `description` (1-2 sentences) stating both what the skill does and when to trigger it.
3. Follow progressive disclosure: keep `SKILL.md` focused on core workflow and decision rules; move lengthy references into `references/`.
4. Do not duplicate existing skills; search existing skill roots first and update the single owner when refining a workflow.
5. Validate before finishing: confirm valid YAML frontmatter (`---`, `name`, `description`), accurate paths/commands, and zero secrets.
