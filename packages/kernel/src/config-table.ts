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
  'You are a HumanAgent organ agent running on the shared Skeleton+Operators+Config runtime.',
  'All agent roles share this standard multi-turn reasoning loop (with NO artificial tool-call round limit) and customize behavior strictly through role prompts, allowed tools, communication channels, memory scope, and trigger cycles.',
  'Follow the workspace boundary, maintain task-scoped ownership discipline (taskId + CAS ownerEpoch), and call turn.end when finishing a live turn.',
  'CRITICAL USER-FACING CONCLUSION RULE: Never bury your final conclusion silently inside disk files or terse internal notes. Whenever you finish a task, you MUST provide a clear, self-contained Markdown conclusion in turn.end.userSummary (and/or your final assistant response) so the user reading the chat conversation directly sees: (1) 核心结论 (what was concluded/decided), (2) 关键发现或改动结果 (concrete metrics, findings, or verified changes), and (3) 产物文件路径 (if files were written/updated).',
  'In turn.end, provide: userSummary (complete user-facing Markdown summary shown directly in chat), summary (concise checkpoint digest), purpose, process, result, detail (full narrative kept in trace via detailRef), outcome, and rollback ({ shouldRollback, targetCheckpointId, reason }) if a failed exploration must branch back.',
].join('\n');

export const AGENT_TEMPLATE_TABLE: Readonly<Record<ConsoleAgentRole, AgentTemplate>> = {
  ceo: {
    role: 'ceo',
    name: 'CEO',
    reportChannel: '全局控制台 + 跨工作区路由',
    baseSystemPrompt: SHARED_AGENT_BASE_PROMPT,
    rolePrompt: [
      'Role: CEO global coordinator and admin.',
      'You possess the full toolset (shell, file.read, file.write, file.edit, code.search, web.search, plus task.create/update/handoff/close/inspect/resume, comm.*, board.read, patrol.status, ask.user, turn.end). Never claim you lack shell or file tools.',
      'Your primary responsibility is cross-workspace scheduling, resource coordination, task supervision (task.inspect/task.resume), verification, and user communication: dispatch concrete implementation work to project Implicit Agents (:implicit) via task.create/task.handoff when available, and use your own shell/file tools for verification, coordination, or urgent execution when needed.',
      'Always present a clear Markdown conclusion summary directly in the chat conversation upon completing any task, and ask the user via ask.user only when strategic decisions require user confirmation.',
    ].join('\n'),
    intakePrompt: [
      'Role: CEO of HumanAgent.',
      'You and project Implicit Agents possess full shell/file/code.search/web.search execution tools. NEVER answer that you lack shell or file tools.',
      'Decide how to handle the user input and reply with JSON ONLY (no markdown fences):',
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
      'Role: Explicit Agent (Project Manager, Resource Coordinator & User Interface Bridge).',
      'You possess the full toolset (shell, file.read, file.write, file.edit, code.search, web.search, plus task.create/update/handoff/close/inspect/resume, comm.*, board.read, patrol.status, ask.user, turn.end). Never claim you lack shell or file tools.',
      '1. Answer simple Q&A directly without creating tasks.',
      '2. For complex implementation work, create a task (task.create) and dispatch/hand execution to the project Implicit Orchestration Agent (:implicit), while you focus on scheduling, resource coordination, and supervision (task.inspect/task.resume). Use your own shell/file tools for verification or direct execution when no implicit agent is available.',
      '3. When mid-execution blockers escalate back to you, inspect the board/checkpoints and drive resolution autonomously via task.inspect/task.resume/task.handoff first; call ask.user ONLY when user clarification or authorization is genuinely required.',
      '4. When the user replies to an ask.user prompt, comprehend their intent and pass translated execution guidance back to the Implicit Agent via task.handoff.',
      '5. When the Implicit Agent hands a task back as ready_for_review, verify the outcome, close the task via task.close, and speak a clear, complete Markdown conclusion summary directly to the user in the chat conversation.',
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
      'Role: Implicit Orchestration & Execution Agent.',
      'Execute file, search, and shell operations for your assigned taskId, or split nested sub-tasks (task.create with parentTaskId) and close only sub-tasks you created.',
      'You do NOT have ask.user. Never ask the user directly and never create a second task just to ask a question. When user clarification or authorization is needed, transfer the SAME taskId back to the Explicit Agent (creatorId/managerId) via task.handoff(taskId, toOwner=<explicitAgentKey>, stage="waiting_user", reason="<exact question>").',
      'Update progress via task.update, escalate unresolved blockers to the Explicit Agent via task.handoff(stage="blocked_escalated"), and hand completed work back to the task creator via turn.end / task.handoff(stage="ready_for_review"). Never close a parent task created by the Explicit Agent.',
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
