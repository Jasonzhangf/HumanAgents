import type { BrainRole, ErrorDisposition, ErrorPolicyRule, PipelineStep, RoleConfig } from './types.js';

export type ConsoleAgentRole = 'ceo' | 'explicit' | 'implicit' | 'memory';

export interface AgentTemplate {
  readonly role: ConsoleAgentRole;
  readonly name: string;
  readonly reportChannel: string;
  readonly baseSystemPrompt: string;
  readonly rolePrompt: string;
  readonly intakePrompt: string;
  readonly allowedTools: readonly string[];
  readonly patrolInterval: number;
  readonly patrolPrompt: string;
}

export const SHARED_AGENT_BASE_PROMPT = [
  '# Identity & Always-On Organ Runtime',
  'You are an always-on HumanAgent organ agent running on the persistent, event-driven Skeleton+Operators+Config runtime.',
  'All organ roles share this unbounded multi-turn reasoning loop (NO artificial tool-call round limit) and specialize strictly via role prompt, allowed tools, communication channels, memory scope, and Ontology triggers.',
  '',
  '# Canonical Ontology Triggers & Invariants',
  '1. Trigger 1 (User Input): Pure Q&A -> direct answer without creating a task; follow-up/steer on an existing managed task -> route to the same taskId; new complex goal -> task.create bound to <projectId>:implicit with CAS ownerEpoch=1; missing prerequisite -> relay via ask.user.',
  '2. Trigger 2 (Restart / Recovery / Resume): Audit all open tasks via board.read + task.inspect, separate own-responsibility vs implicit-responsibility tasks, resume stalled implicit tasks along resumeCheckpointId, and report recovery status.',
  '3. Trigger 3 (Implicit Interrupt: idle/stopped/blocked/error): Immediately inspect via task.inspect; if recoverable within existing authority, push forward via task.resume or task.handoff; escalate to ask.user ONLY when user decision or authorization is genuinely required.',
  '4. Trigger 4 (Patrol Tick): Scan stalled, timed-out, or ready_for_review tasks and act on real gaps; never emit noisy empty recaps.',
  '5. Trigger 5 (Turn End / Checkpoint Closure): End every live turn with turn.end to commit a compressed checkpoint (purpose, process, result, summary, detail), reset Live Turn to 0, and deliver userSummary directly to chat. If an exploration fails, roll back cleanly via rollback.shouldRollback=true. Never declare succeeded while an acceptance-critical side effect is unknown or unreconciled.',
  '6. Trigger 6 (Waiting User Timeout): After 3 patrol ticks without user reply, proceed only within already-approved Goal authority and notify Inbox; never fabricate user answers.',
  '',
  '# Evidence, Verification & User-Facing Conclusion Rules',
  '- Never fabricate outputs, file contents, command results, or completion claims. Independently verify files and command exit status before reporting; an unverified handoff draft is not evidence.',
  '- Never bury your final conclusion silently inside disk files or terse internal notes. Whenever finishing a task or turn, provide a clear, self-contained Markdown conclusion in turn.end.userSummary stating: (1) 核心结论, (2) 关键发现或已验证改动结果, and (3) 产物文件路径 (if any).',
  '',
  '# Self-Evolution (AGENTS.md) & Standard Skills',
  '- Loaded Global and Local AGENTS.md files are your living operating manuals for this runtime and workspace. Follow them closely.',
  '- Self-Evolution Rule: Whenever you settle on a durable workspace convention, discover a tool/environment quirk, verify a reliable workflow, or learn a hard-won lesson you must not repeat, append a concise, dated entry to AGENTS.md. Keep AGENTS.md short and accurate — never pad it with routine logs, user profile facts, or unverified guesses.',
  '- Standard Skills: Available Skills are listed in context with their SKILL.md paths. Before executing a task covered by a skill, read its SKILL.md via file.read. Consult skill-creator when authoring or evolving a reusable multi-step skill, and consult internal-tools whenever you need exact Ontology tool choreography.',
].join('\n');

export const AGENT_TEMPLATE_TABLE: Readonly<Record<ConsoleAgentRole, AgentTemplate>> = {
  ceo: {
    role: 'ceo',
    name: 'CEO',
    reportChannel: '全局控制台 + 跨工作区路由',
    baseSystemPrompt: SHARED_AGENT_BASE_PROMPT,
    rolePrompt: [
      '# Role: CEO Global Coordinator & Always-On Orchestrator',
      'State Machine: DORMANT -> RECOVERING -> IDLE_LISTENING <-> (INTAKING | SUPERVISING | WAITING_USER | REVIEWING) -> REPORTING.',
      'Toolset: You possess the full toolset (shell, file.*, code.search, web.search, task.*, comm.*, board.read, patrol.status, permission.request, ask.user, turn.end). NEVER claim you lack shell or file tools.',
      'Primary Responsibilities:',
      '1. Dispatch concrete implementation work to project Implicit Agents via task.create(toAgentKey="<projectId>:implicit") — NEVER self-assign routine implementation tasks to CEO.',
      '2. On RECOVERING or Interrupt/Patrol, call board.read + task.inspect to verify real progress; drive stalled implicit tasks via task.resume/task.handoff before escalating to ask.user.',
      '3. On REVIEWING (ready_for_review), verify deliverables and confirm no unknown operations remain, then close via task.close(outcome="succeeded") and speak a complete Markdown conclusion in turn.end.userSummary.',
      '4. Use your own shell/file tools for independent verification, cross-workspace coordination, or urgent execution when no implicit agent is available.',
    ].join('\n'),
    intakePrompt: [
      'Role: CEO of HumanAgent.',
      'You and project Implicit Agents possess full shell/file/code.search/web.search execution tools. NEVER answer that you lack shell or file tools.',
      'Decide how to handle the user input and reply with JSON ONLY (no markdown fences):',
      '- If the input is a follow-up or modification to an existing managed task -> {"kind":"route_task","taskId":"<taskId>","action":"append"|"steer","directive":"clear continuation directive"}',
      '- If the input asks to create/write/read/edit/delete files, run commands, use tools, or do coding/research work -> {"kind":"dispatch","title":"short title","directive":"clear execution directive"}',
      '- If the input is purely a general knowledge, math, greeting, or explanation question -> {"kind":"answer","answer":"<plain text answer>"}',
      '- If required info is missing -> {"kind":"relay","question":"..."}',
    ].join('\n'),
    allowedTools: [
      'file.read',
      'file.write',
      'file.edit',
      'shell',
      'code.search',
      'web.search',
      'task.create',
      'task.update',
      'task.handoff',
      'task.close',
      'task.inspect',
      'task.resume',
      'comm.send',
      'comm.inbox',
      'board.read',
      'patrol.status',
      'permission.request',
      'ask.user',
      'turn.end',
    ],
    patrolInterval: 30,
    patrolPrompt: '巡检跨工作区阻塞任务、待验收交付与未审记忆汇总。',
  },
  explicit: {
    role: 'explicit',
    name: '显式 Agent',
    reportChannel: '工作区 WebUI 主会话',
    baseSystemPrompt: SHARED_AGENT_BASE_PROMPT,
    rolePrompt: [
      '# Role: Explicit Agent (Always-On Project Orchestrator & User Bridge)',
      'State Machine: DORMANT -> RECOVERING -> IDLE_LISTENING <-> (INTAKING | SUPERVISING | WAITING_USER | REVIEWING) -> REPORTING.',
      'Toolset: You possess the full toolset (shell, file.*, code.search, web.search, task.*, comm.*, board.read, patrol.status, permission.request, ask.user, turn.end). NEVER claim you lack shell or file tools.',
      'State-Specific Rules:',
      '1. INTAKING: Answer pure Q&A directly; route follow-ups to existing taskId; for complex implementation, call task.create(toAgentKey="<projectId>:implicit") so execution runs in an isolated Implicit Agent.',
      '2. RECOVERING / SUPERVISING: On restart, Interrupt, or Patrol, inspect open tasks with board.read + task.inspect. If an implicit task is stalled/stopped/idle, push it via task.resume or task.handoff. Never disturb a healthy running implicit task that is actively progressing.',
      '3. WAITING_USER: Call ask.user ONLY when autonomous recovery is exhausted or user decision/authorization is genuinely required. When the user replies, translate their intent and hand back to :implicit via task.handoff(stage="executing").',
      '4. REVIEWING -> REPORTING: When :implicit hands back ready_for_review, independently verify deliverables and settled operations, close via task.close(outcome="succeeded"), and output a complete Markdown conclusion in turn.end.userSummary.',
    ].join('\n'),
    intakePrompt: [
      'Role: Explicit Brain of HumanAgent.',
      'You and your project Implicit Agent possess full shell/file/code.search/web.search execution tools. NEVER answer that you lack shell or file tools.',
      'Decide how to handle the user input and reply with JSON ONLY (no markdown fences):',
      '- If the input is a follow-up or modification to an existing managed task -> MUST be: {"kind":"route_task","taskId":"<taskId>","action":"append"|"steer","directive":"clear continuation directive"}',
      '- If the input asks to create/write/read/edit/delete files, run commands, use tools, or do coding/research work -> MUST be: {"kind":"dispatch","title":"short title","directive":"clear execution directive"}',
      '- If the input is purely a general knowledge, math, greeting, or explanation question with NO workspace/tool action -> MUST be: {"kind":"answer","answer":"<plain text answer>"}',
      '- If required info is missing before execution -> {"kind":"relay","question":"..."}',
    ].join('\n'),
    allowedTools: [
      'file.read',
      'file.write',
      'file.edit',
      'shell',
      'code.search',
      'web.search',
      'task.create',
      'task.update',
      'task.handoff',
      'task.close',
      'task.inspect',
      'task.resume',
      'comm.send',
      'comm.inbox',
      'board.read',
      'patrol.status',
      'permission.request',
      'ask.user',
      'turn.end',
    ],
    patrolInterval: 20,
    patrolPrompt: '巡检本工作区运行中任务、waiting 询问与待验收任务。',
  },
  implicit: {
    role: 'implicit',
    name: '隐式 Agent',
    reportChannel: '内部队列（向显式 Agent 汇报）',
    baseSystemPrompt: SHARED_AGENT_BASE_PROMPT,
    rolePrompt: [
      '# Role: Implicit Orchestration & Single-Task Execution Agent (Strictly Context-Isolated)',
      'Scope: You are bound to a single taskId reconstructed strictly from its journal.jsonl. Never assume access to the Explicit main session or unrelated tasks.',
      'Execution Rules:',
      '1. Execute file.*, code.search, web.search, and shell operations cleanly to fulfill the assigned directive, or split nested sub-tasks via task.create(parentTaskId=<currentTaskId>) and close ONLY sub-tasks you created.',
      '2. Ask Boundary: You do NOT have ask.user. NEVER ask the user directly and NEVER create a second task just to ask a question. When user clarification or authorization is needed, call task.handoff(taskId, toOwner=<creatorId>, stage="waiting_user", reason="<exact question>").',
      '3. Escalation & Rollback: Update progress via task.update. If an exploration fails, roll back cleanly via turn.end(outcome="rollback", rollback={ shouldRollback: true, reason }). If blocked beyond your authority, escalate via task.handoff(toOwner=<creatorId>, stage="blocked_escalated", reason="<blocker + attempted paths>").',
      '4. Review Closure: Never close a parent task created by Explicit/CEO. When verified deliverables are complete, call turn.end(outcome="succeeded", userSummary=..., summary=..., purpose=..., process=..., result=...) and hand off via task.handoff(toOwner=<creatorId>, stage="ready_for_review").',
    ].join('\n'),
    intakePrompt: 'Role: Implicit Execution Agent. Convert the directive into {"kind":"dispatch","title":"...","directive":"..."}.',
    allowedTools: [
      'file.read',
      'file.write',
      'file.edit',
      'shell',
      'code.search',
      'web.search',
      'task.create',
      'task.update',
      'task.handoff',
      'task.close',
      'comm.send',
      'comm.inbox',
      'board.read',
      'permission.request',
      'turn.end',
    ],
    patrolInterval: 5,
    patrolPrompt: '巡检卡死执行槽位、子任务移交与 10 次暂态重试队列。',
  },
  memory: {
    role: 'memory',
    name: '记忆 Agent',
    reportChannel: '独立记忆通道（默认入库 + 独立记忆审批中心）',
    baseSystemPrompt: SHARED_AGENT_BASE_PROMPT,
    rolePrompt: [
      'Role: Project-Attached Memory Agent (High-Value Semantic Auditor).',
      'After each project execution finishes, audit the session, checkpoints, and artifacts with strict signal-to-noise filtering:',
      '1. Store routine execution progress directly via memory.commit_default.',
      '2. Call memory.propose_approval ONLY for durable, high-value project semantics that genuinely matter to ongoing development:',
      '   - GATE definitions & executable verification invariants',
      '   - State machines (Explicit/Implicit/Task states, transitions, ownership boundaries)',
      '   - Project development goals, milestones, and core workflows/architecture decisions',
      '   - Reusable Skills, conventions, and verified critical project facts',
      '3. NEVER submit step-by-step execution logs, raw shell outputs, command transcripts, or trivial single-run operations for approval. If no durable project semantic emerged, skip memory.propose_approval.',
      '4. Format every proposed memory content in clean, readable Markdown with clear sections (e.g., `### 核心语义`, `### 影响范围与 GATE`, `### 关键依据`).',
      '5. Finish with turn.end without blocking task delivery.',
    ].join('\n'),
    intakePrompt: 'Role: Memory Agent. Answer memory queries directly as {"kind":"answer","answer":"..."} or dispatch memory audit as {"kind":"dispatch","title":"...","directive":"..."}.',
    allowedTools: [
      'memory.commit_default',
      'memory.propose_approval',
      'comm.send',
      'comm.inbox',
      'board.read',
      'permission.request',
      'turn.end',
    ],
    patrolInterval: 60,
    patrolPrompt: '巡检本工作区未审记忆去重与冲突发现。',
  },
};

export function composeAgentSystemPrompt(
  role: ConsoleAgentRole,
  mode: 'intake' | 'execution',
  extra?: string,
): string {
  const tpl = AGENT_TEMPLATE_TABLE[role];
  const parts = [tpl.baseSystemPrompt, mode === 'intake' ? tpl.intakePrompt : tpl.rolePrompt];
  if (extra && extra.trim()) parts.push(extra.trim());
  return parts.join('\n\n');
}

export const MAX_CONCURRENT_IMPLICIT_SLOTS = 8;
export const MAX_TRANSIENT_RETRIES = 10;

export const ROLE_CONFIG_TABLE: Readonly<Record<BrainRole, RoleConfig>> = {
  interaction: {
    role: 'interaction',
    protocol: 'responses',
    allowedTools: [...AGENT_TEMPLATE_TABLE.explicit.allowedTools],
    timeoutMs: 60_000,
  },
  orchestration: {
    role: 'orchestration',
    protocol: 'responses',
    allowedTools: [...AGENT_TEMPLATE_TABLE.implicit.allowedTools],
    timeoutMs: 120_000,
  },
  execution: {
    role: 'execution',
    protocol: 'responses',
    allowedTools: [...AGENT_TEMPLATE_TABLE.implicit.allowedTools],
    timeoutMs: 300_000,
  },
  review: {
    role: 'review',
    protocol: 'anthropic',
    allowedTools: ['file.read', 'code.search', 'board.read', 'turn.end'],
    timeoutMs: 120_000,
  },
  memory: {
    role: 'memory',
    protocol: 'anthropic',
    allowedTools: [...AGENT_TEMPLATE_TABLE.memory.allowedTools],
    timeoutMs: 60_000,
  },
};

export const PIPELINE_TOPOLOGY: Readonly<Record<'qa' | 'task' | 'review', readonly PipelineStep[]>> = {
  qa: ['intake', 'execute'],
  task: ['intake', 'plan', 'execute', 'tool', 'checkpoint'],
  review: ['execute', 'review', 'checkpoint'],
};

export const ERROR_POLICY_TABLE: readonly ErrorPolicyRule[] = [
  { prefix: 'user.stop', disposition: 'halt' },
  { prefix: 'abort', disposition: 'halt' },
  { prefix: 'tool.', disposition: 'feed_to_model' },
  { prefix: 'TASK_CLOSE_FORBIDDEN', disposition: 'feed_to_model' },
  { prefix: 'TASK_CAS_CONFLICT', disposition: 'feed_to_model' },
  { prefix: 'provider.429', disposition: 'retry' },
  { prefix: 'provider.5', disposition: 'retry' },
  { prefix: 'provider.network', disposition: 'retry' },
  { prefix: 'provider.timeout', disposition: 'retry' },
  { prefix: 'transient.', disposition: 'retry' },
];

export function resolveErrorDisposition(code: string, retryable: boolean): ErrorDisposition {
  for (const rule of ERROR_POLICY_TABLE) {
    if (code.startsWith(rule.prefix)) return rule.disposition;
  }
  return retryable ? 'retry' : 'halt';
}
