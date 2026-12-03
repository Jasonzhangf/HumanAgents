import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { join, resolve } from 'node:path';

export interface LoadedAgentsDoc {
  readonly scope: 'global' | 'local' | 'compatible-global';
  readonly path: string;
  readonly content: string;
}

export interface DiscoveredSkill {
  readonly name: string;
  readonly description: string;
  readonly path: string;
  readonly scope: 'local' | 'global' | 'compatible-global';
}

export interface LoadedWorkspaceContext {
  readonly agentsDocs: readonly LoadedAgentsDoc[];
  readonly skills: readonly DiscoveredSkill[];
}

const MAX_AGENTS_MD_CHARS = 24_000;

export const DEFAULT_GLOBAL_AGENTS_MD = `# AGENTS.md

Your operating manual for this workspace and runtime, written and maintained by you.
Your main instructions cover how you work in general. This file is where you keep the specific, durable lessons, tool quirks, and conventions you pick up as you work — the kind of thing you want a future session to know.
It is about how you get work done here, not about the user's personal profile or your personality.

## Conventions

Add a concise entry whenever you settle on something worth keeping, for example:
- A convention you have settled on (e.g. where artifacts/exports live and how they are cleaned up)
- A tool, CLI, or environment quirk worth remembering
- A verified workflow that worked, or a mistake not to repeat

Keep it short and accurate. Do not pad it with routine execution logs or unverified guesses; a short, accurate file beats a long, stale one.

## Environment & Tool Quirks

- Always verify tool outputs and file existence independently before reporting completion; a handoff draft without verified evidence is not proof.
- Avoid putting unescaped backticks inside double-quoted shell strings; use single quotes or heredocs for literal text.

## Lessons Learned

- (Record dated, concrete, verified lessons here as you discover them.)
`;

export const BUILTIN_SKILL_CREATOR_MD = `---
name: skill-creator
description: Create, structure, validate, and evolve standard SKILL.md skills for reusable workflows, domain playbooks, and tool usage guides.
---

# Skill Creator

Use this skill when a reusable multi-step capability, domain playbook, or operational workflow should be captured as a standard Skill instead of a one-off note.

## When to Create a Skill vs Update AGENTS.md

- Update \`AGENTS.md\` for short, workspace-specific conventions, environment quirks, or single lessons learned.
- Create or update a Skill under \`skills/<skill-name>/SKILL.md\` (global: \`~/.humanagent/skills/<skill-name>/SKILL.md\`, project-local: \`<workspace>/.agents/skills/<skill-name>/SKILL.md\`) when the procedure has multiple steps, clear trigger conditions, scripts, or reusable templates.

## Standard Directory Layout

\`\`\`text
<skills-root>/<skill-name>/
├── SKILL.md          # Required: YAML frontmatter (name, description) + concise instructions
├── references/       # Optional: detailed specs loaded on demand
└── scripts/          # Optional: deterministic helper scripts
\`\`\`

## Authoring Rules

1. Use lowercase kebab-case for \`name\` matching the folder name.
2. Write a crisp \`description\` (1-2 sentences) stating both what the skill does and when to trigger it.
3. Follow progressive disclosure: keep \`SKILL.md\` focused on core workflow and decision rules; move lengthy references into \`references/\`.
4. Do not duplicate existing skills; search existing skill roots first and update the single owner when refining a workflow.
5. Validate before finishing: confirm valid YAML frontmatter (\`---\`, \`name\`, \`description\`), accurate paths/commands, and zero secrets.
`;

export const BUILTIN_INTERNAL_TOOLS_MD = `---
name: internal-tools
description: Complete operating guide for HumanAgent internal tools including file/shell execution, task dispatch and handoff, permission requests, memory proposals, and turn closure.
---

# HumanAgent Internal Tools Guide

Read this guide whenever you need to coordinate tasks, dispatch work to Implicit Agents, request permissions, or close turns cleanly.

## 1. Workspace Execution Tools

- \`file.read({ path })\`: Read UTF-8 files (including \`SKILL.md\`, \`AGENTS.md\`, and project source files).
- \`file.write({ path, content })\`: Create or overwrite a UTF-8 file.
- \`file.edit({ path, target, replacement })\`: Exact string replacement in an existing file.
- \`shell({ command })\`: Execute shell commands in the active workspace. Quote literal text with single quotes or heredocs.
- \`code.search({ query, scope?, limit? })\`: Fast full-text search across BOTH code and non-code text files (\`.md\`, \`.toml\`, \`.json\`, logs, prose).
- \`code.symbols({ scope?, language?, symbol?, file?, includeText?, limit? })\`: Rust batch symbol table, imports, and cross-file references (TS/JS, Rust, Python, C++).
- \`code.calls({ entrySymbol, entryFile?, direction?, maxDepth?, scope?, limit? })\`: Rust call-chain & DAG depth tracer separating \`known\` edges from \`unresolved\` dynamic calls.
- \`code.value_flow({ anchorSymbol, anchorFile?, direction?, scope?, limit? })\`: Rust value-change tracer classifying \`write\`, \`mutate\`, \`param\`, \`return\`, and \`read\` sites.
- \`code.query({ symbol, scope?, file?, maxDepth?, includeText?, limit? })\`: 1-shot composite locator returning declarations, cross-file refs, callers/callees, value-flow, and Markdown/text matches.
- \`web.search({ query })\`: Perform lightweight web search when external facts are needed.

## 2. Two-Tier Request Routing, Manager Accountability & Single-Line Escalation

- **Single-Line Hierarchy**: \`User <-> CEO (Global Manager & CWD Router) <-> Project Explicit Agent (Sole Project Manager & Session Router) <-> Implicit Agent (Executor) <-> Sub-task/Subagent\`.
- **Tier 1 (Global / CEO -> Project CWD Router)**: Identify which registered project/CWD a request belongs to and forward it to that project's Explicit Agent (\`<projectId>:explicit\`) via \`route_project\`. Never bypass the project Explicit Agent to dispatch straight to \`:implicit\`.
- **Tier 2 (Project Explicit -> Live / Historical / New Session Router)**: Within the project's CWD, match in strict order: (1) active Live task -> \`route_task(append|steer)\`; (2) relevant Recent Historical session -> \`route_task(revive)\` to wake up and continue from its checkpoints; (3) unrelated new work -> \`dispatch\` a new task to \`<projectId>:implicit\`.
- **Manager Accountability & Upward Escalation**: Each Explicit Agent is the sole accountable Manager for its project's final delivery. Whenever any subordinate node blocks, stalls, stops, errors, or idles, it escalates strictly one level up to its immediate parent manager. That manager must exhaust every autonomous path within its authority (\`task.inspect\`, \`task.resume\`, \`task.handoff\`, resource coordination) before escalating one level further up (\`Project Explicit -> CEO -> User\`).
- \`task.create({ title, directive, toAgentKey, parentTaskId? })\`:
  - Explicit and CEO agents MUST pass \`toAgentKey: "<projectId>:implicit"\` so implementation work is bound to the Implicit Agent — NEVER assign concrete execution tasks to yourself.
  - Implicit agents may split nested sub-tasks using \`parentTaskId\`.
- \`task.update({ taskId?, progressNote, stage? })\`: Record structured progress notes and lifecycle stages (\`dispatching\`, \`executing\`, \`waiting_user\`, \`blocked_escalated\`, \`ready_for_review\`).
- \`task.handoff({ taskId?, toOwner, stage, expectedEpoch?, reason?, progressNote? })\`:
  - Atomically transfer \`currentOwner\` via CAS \`ownerEpoch\`.
  - Implicit agents use this to escalate blockers (\`blocked_escalated\`), ask user questions via Explicit (\`waiting_user\`), or submit completed work (\`ready_for_review\`).
  - Explicit/CEO agents use this to relay user replies or execution guidance back to \`:implicit\`.
- \`task.inspect({ taskId })\` & \`task.resume({ taskId, guidance? })\`: Explicit/CEO supervision tools to inspect live state/checkpoints and push stalled or stopped tasks forward.
- \`task.close({ taskId?, outcome, expectedEpoch?, summary? })\`: Permitted ONLY for the task creator or project manager/admin after verifying deliverables. Executors never self-close parent tasks.

## 3. Communication, Board & Permissions

- \`comm.send({ toAgentKey, body, subject?, taskId? })\` & \`comm.inbox({ taskId?, unprocessedOnly?, ackMessageId? })\`: Structured inter-agent messaging with delivery receipts.
- \`board.read({ projectId? })\` & \`patrol.status({ projectId? })\`: Inspect live task ownership, stages, and patrol schedules.
- \`ask.user({ question, options? })\`: Explicit/CEO only. Call only when user decision or missing external info is genuinely required.
- \`permission.request({ scope, resource, reason })\`: Request user authorization for a specific \`path\`, \`network\`, \`command\`, or \`operation\` when blocked by permissions.

## 4. Memory & Turn Closure

- \`memory.commit_default({ title, content, category?, sourceTaskId? })\`: Store routine project summaries directly.
- \`memory.propose_approval({ title, content, category?, sourceTaskId? })\`: Propose high-value durable project semantics (gates, architecture, conventions, risks) in structured Markdown for user approval. Never submit raw execution logs.
- \`turn.end({ userSummary, summary, purpose, process, result, detail?, outcome, rollback? })\`:
  - Always finish every live turn with \`turn.end\`.
  - \`userSummary\` MUST be a clear, self-contained Markdown conclusion rendered directly to the user in chat.
`;

export function ensureDefaultAgentsAndSkills(dataRoot: string): void {
  const skillsRoot = join(dataRoot, 'skills');
  mkdirSync(skillsRoot, { recursive: true });

  const globalAgentsPath = join(dataRoot, 'AGENTS.md');
  if (!existsSync(globalAgentsPath)) {
    writeFileSync(globalAgentsPath, DEFAULT_GLOBAL_AGENTS_MD, 'utf8');
  }

  const builtins: readonly { readonly dir: string; readonly content: string }[] = [
    { dir: 'skill-creator', content: BUILTIN_SKILL_CREATOR_MD },
    { dir: 'internal-tools', content: BUILTIN_INTERNAL_TOOLS_MD },
  ];
  for (const item of builtins) {
    const dirPath = join(skillsRoot, item.dir);
    const filePath = join(dirPath, 'SKILL.md');
    if (!existsSync(filePath)) {
      mkdirSync(dirPath, { recursive: true });
      writeFileSync(filePath, item.content, 'utf8');
    }
  }
}

function readCappedFile(filePath: string): string | null {
  try {
    if (!existsSync(filePath)) return null;
    const raw = readFileSync(filePath, 'utf8').trim();
    if (!raw) return null;
    if (raw.length <= MAX_AGENTS_MD_CHARS) return raw;
    return `${raw.slice(0, MAX_AGENTS_MD_CHARS)}\n\n...[truncated at ${MAX_AGENTS_MD_CHARS} chars]`;
  } catch {
    return null;
  }
}

function parseSkillFrontmatter(raw: string, fallbackName: string): { readonly name: string; readonly description: string } {
  const trimmed = raw.trimStart();
  if (trimmed.startsWith('---')) {
    const endIdx = trimmed.indexOf('\n---', 3);
    if (endIdx > 0) {
      const fm = trimmed.slice(3, endIdx);
      let name = '';
      let description = '';
      for (const line of fm.split('\n')) {
        const idx = line.indexOf(':');
        if (idx <= 0) continue;
        const key = line.slice(0, idx).trim().toLowerCase();
        const val = line.slice(idx + 1).trim().replace(/^['"]|['"]$/g, '');
        if (key === 'name' && val) name = val;
        if (key === 'description' && val) description = val;
      }
      if (name || description) {
        return { name: name || fallbackName, description: description || `Skill ${name || fallbackName}` };
      }
    }
  }
  const firstLine = trimmed.split('\n').map((l) => l.replace(/^#+\s*/, '').trim()).find(Boolean) ?? fallbackName;
  return { name: fallbackName, description: firstLine.slice(0, 160) };
}

function scanSkillsDir(dirPath: string, scope: DiscoveredSkill['scope']): DiscoveredSkill[] {
  const found: DiscoveredSkill[] = [];
  if (!existsSync(dirPath)) return found;
  try {
    const entries = readdirSync(dirPath, { withFileTypes: true });
    for (const ent of entries) {
      const skillFile = join(dirPath, ent.name, 'SKILL.md');
      if (!existsSync(skillFile)) continue;
      try {
        const raw = readFileSync(skillFile, 'utf8');
        const meta = parseSkillFrontmatter(raw, ent.name);
        found.push({
          name: meta.name,
          description: meta.description,
          path: resolve(skillFile),
          scope,
        });
      } catch {
        // Skip unreadable skill files.
      }
    }
  } catch {
    // Skip unreadable skill root.
  }
  return found.sort((a, b) => a.name.localeCompare(b.name));
}

const FOREIGN_HOST_SKILLS = new Set(['agy', 'agy-customizations', 'antigravity-guide', 'dsh-create']);

export function loadWorkspaceContextFiles(dataRoot: string, workspaceRoot?: string): LoadedWorkspaceContext {
  const resolvedDataRoot = resolve(dataRoot);
  const resolvedWorkspace = workspaceRoot ? resolve(workspaceRoot) : undefined;
  const defaultUserDataRoot = resolve(join(homedir(), '.humanagent'));
  const includeCompatibleGlobal = resolvedDataRoot === defaultUserDataRoot;

  const agentsDocs: LoadedAgentsDoc[] = [];
  const seenAgentPaths = new Set<string>();
  const tryLoadAgents = (filePath: string, scope: LoadedAgentsDoc['scope']) => {
    const abs = resolve(filePath);
    if (seenAgentPaths.has(abs)) return;
    const content = readCappedFile(abs);
    if (!content) return;
    seenAgentPaths.add(abs);
    agentsDocs.push({ scope, path: abs, content });
  };

  // Load ONLY HumanAgent's own global operating manual (<dataRoot>/AGENTS.md) and local workspace AGENTS.md.
  // Never load foreign host ~/.agents/AGENTS.md (Codex/Antigravity) to prevent identity/prompt pollution.
  tryLoadAgents(join(resolvedDataRoot, 'AGENTS.md'), 'global');
  if (resolvedWorkspace && resolvedWorkspace !== resolvedDataRoot) {
    tryLoadAgents(join(resolvedWorkspace, 'AGENTS.md'), 'local');
  }

  // Priority: local > global (~/.humanagent/skills) > compatible global (~/.agents/skills, excluding foreign host skills)
  const skillMap = new Map<string, DiscoveredSkill>();
  const registerSkills = (items: readonly DiscoveredSkill[], filterForeign = false) => {
    for (const item of items) {
      if (filterForeign && FOREIGN_HOST_SKILLS.has(item.name.toLowerCase())) continue;
      if (!skillMap.has(item.name)) {
        skillMap.set(item.name, item);
      }
    }
  };

  if (resolvedWorkspace && resolvedWorkspace !== resolvedDataRoot) {
    registerSkills(scanSkillsDir(join(resolvedWorkspace, '.agents', 'skills'), 'local'));
    registerSkills(scanSkillsDir(join(resolvedWorkspace, 'skills'), 'local'));
  }
  registerSkills(scanSkillsDir(join(resolvedDataRoot, 'skills'), 'global'));
  if (includeCompatibleGlobal) {
    registerSkills(scanSkillsDir(join(homedir(), '.agents', 'skills'), 'compatible-global'), true);
  }

  const skills = [...skillMap.values()].sort((a, b) => a.name.localeCompare(b.name));
  return { agentsDocs, skills };
}

export function formatLoadedContextForPrompt(ctx: LoadedWorkspaceContext): string {
  const sections: string[] = [];
  if (ctx.agentsDocs.length > 0) {
    const blocks = ctx.agentsDocs.map(
      (doc) => `### AGENTS.md (${doc.scope}: ${doc.path})\n${doc.content}`,
    );
    sections.push(`## Loaded Operating Manuals (AGENTS.md)\n${blocks.join('\n\n')}`);
  }
  if (ctx.skills.length > 0) {
    const lines = ctx.skills.map((s) => `- ${s.name} (${s.path}): ${s.description}`);
    sections.push(
      [
        '## Available Skills (Standard SKILL.md)',
        'When a skill applies to your current task, read its SKILL.md via file.read before proceeding:',
        ...lines,
      ].join('\n'),
    );
  }
  return sections.join('\n\n');
}
