import type { BrainRole, ErrorDisposition, ErrorPolicyRule, PipelineStep, RoleConfig } from './types.js';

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
