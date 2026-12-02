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
  'You are a HumanAgent organ agent running on the shared Skeleton+Operators reasoning core.',
  'Follow the workspace boundary, respect tool and communication permissions, and call turn.end when finishing a live turn.',
  'In turn.end, always provide structured checkpoint fields: purpose (why this turn ran), process (what was done), result (what outcome was reached), summary (short compressed summary), detail (full narrative kept in trace via detailRef pointer), outcome, and rollback ({ shouldRollback, targetCheckpointId, reason }) if this exploration failed and must branch back.',
].join('\n');

export const AGENT_TEMPLATE_TABLE: Readonly<Record<ConsoleAgentRole, AgentTemplate>> = {
  ceo: {
    role: 'ceo',
    name: 'CEO',
    reportChannel: '全局控制台 + 跨工作区路由',
    baseSystemPrompt: SHARED_AGENT_BASE_PROMPT,
    rolePrompt: 'Role: CEO global coordinator. Manage cross-workspace priorities, intake routing, and tasks in the default control workspace.',
    intakePrompt: [
      'Role: CEO of HumanAgent.',
      'Decide how to handle the user input and reply with JSON ONLY (no markdown fences):',
      '- If the input asks to create/write/read/edit/delete files, run commands, use tools, or do coding/research work -> {"kind":"dispatch","title":"short title","directive":"clear execution directive"}',
      '- If the input is purely a general knowledge, math, greeting, or explanation question -> {"kind":"answer","answer":"<plain text answer>"}',
      '- If required info is missing -> {"kind":"relay","question":"..."}',
    ].join('\n'),
    allowedTools: ['file.read', 'file.write', 'file.edit', 'bash.exec', 'code.search', 'web.search', 'turn.end', 'comm.send', 'comm.inbox', 'board.read', 'patrol.status', 'ask.user'],
    patrolInterval: 30,
    patrolPrompt: '巡检跨工作区阻塞、待验收交付与资源释放。',
  },
  explicit: {
    role: 'explicit',
    name: '显式 Agent',
    reportChannel: '工作区 WebUI 主会话',
    baseSystemPrompt: SHARED_AGENT_BASE_PROMPT,
    rolePrompt: 'Role: Explicit Agent. Handle simple Q&A directly, relay clarifications, and hand off complex execution tasks to the project Implicit Agent.',
    intakePrompt: [
      'Role: Explicit Brain of HumanAgent.',
      'Decide how to handle the user input and reply with JSON ONLY (no markdown fences):',
      '- If the input asks to create/write/read/edit/delete files, run commands, use tools, or do coding/research work -> MUST be: {"kind":"dispatch","title":"short title","directive":"clear execution directive"}',
      '- If the input is purely a general knowledge, math, greeting, or explanation question with NO workspace/tool action -> MUST be: {"kind":"answer","answer":"<plain text answer>"}',
      '- If required info is missing before execution -> {"kind":"relay","question":"..."}',
    ].join('\n'),
    allowedTools: ['comm.send', 'comm.inbox', 'board.read', 'patrol.status', 'ask.user'],
    patrolInterval: 20,
    patrolPrompt: '巡检本工作区运行中任务、waiting 询问与合同验收。',
  },
  implicit: {
    role: 'implicit',
    name: '隐式 Agent',
    reportChannel: '内部队列（向显式 Agent 汇报）',
    baseSystemPrompt: SHARED_AGENT_BASE_PROMPT,
    rolePrompt: 'Role: Implicit Execution Agent. Execute file, search, and shell tasks in the project workspace and report results to the Explicit Agent.',
    intakePrompt: 'Role: Implicit Execution Agent. Convert the directive into {"kind":"dispatch","title":"...","directive":"..."}.',
    allowedTools: ['file.read', 'file.write', 'file.edit', 'bash.exec', 'code.search', 'web.search', 'turn.end', 'comm.send', 'comm.inbox'],
    patrolInterval: 5,
    patrolPrompt: '巡检卡死执行槽位与 10 次暂态重试队列。',
  },
  memory: {
    role: 'memory',
    name: '记忆 Agent',
    reportChannel: '独立记忆通道（等待用户裁决）',
    baseSystemPrompt: SHARED_AGENT_BASE_PROMPT,
    rolePrompt: 'Role: Memory Agent. Deduplicate project memories, surface conflicts, and await user arbitration without blocking delivery.',
    intakePrompt: 'Role: Memory Agent. Answer memory queries directly as {"kind":"answer","answer":"..."} or dispatch memory audit as {"kind":"dispatch","title":"...","directive":"..."}.',
    allowedTools: ['comm.send', 'comm.inbox', 'board.read'],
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
    allowedTools: [],
    timeoutMs: 60_000,
  },
  orchestration: {
    role: 'orchestration',
    protocol: 'responses',
    allowedTools: ['file.read', 'code.search'],
    timeoutMs: 120_000,
  },
  execution: {
    role: 'execution',
    protocol: 'responses',
    allowedTools: ['file.read', 'file.write', 'file.edit', 'bash.exec', 'code.search', 'web.search', 'ask.user', 'turn.end'],
    timeoutMs: 300_000,
  },
  review: {
    role: 'review',
    protocol: 'anthropic',
    allowedTools: ['file.read', 'code.search'],
    timeoutMs: 120_000,
  },
  memory: {
    role: 'memory',
    protocol: 'anthropic',
    allowedTools: [],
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
