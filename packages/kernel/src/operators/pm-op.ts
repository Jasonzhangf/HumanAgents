import { randomUUID } from 'node:crypto';
import { ROLE_CONFIG_TABLE } from '../config-table.js';
import type { PendingAskOption, TaskContract, TaskSnapshot } from '../types.js';

export function buildTaskContract(input: {
  readonly title: string;
  readonly directive: string;
  readonly acceptanceCriteria?: readonly string[];
}): TaskContract {
  return {
    contractId: `contract-${randomUUID().slice(0, 8)}`,
    title: input.title,
    directive: input.directive,
    acceptanceCriteria:
      input.acceptanceCriteria && input.acceptanceCriteria.length > 0
        ? input.acceptanceCriteria
        : [`完成指令目标：${input.title}`, '所有工具执行与检查点均已落盘可查'],
    allowedTools: [...ROLE_CONFIG_TABLE.execution.allowedTools],
    createdAt: new Date().toISOString(),
  };
}

export interface BlockerDiagnosis {
  readonly diagnosis: string;
  readonly action: 'retry_with_guidance' | 'escalate_to_user' | 'rollback_and_retry';
  readonly guidance?: string;
  readonly question?: string;
  readonly options?: readonly PendingAskOption[];
}

/**
 * Explicit Agent baseline blocker triage:
 * - First attempts autonomous progression (rollback_and_retry or retry_with_guidance).
 * - Escalates via ask.user ONLY when autonomous progression is exhausted or external decision is needed.
 */
export function analyzeTaskBlocker(task: TaskSnapshot): BlockerDiagnosis {
  const errMsg = task.error?.message ?? task.checkpoint?.summary ?? '未知阻塞';
  if (errMsg.includes('max tool rounds') && (task.autoRecoveryCount ?? 0) < 1) {
    return {
      diagnosis: `任务「${task.title}」工具轮次已达上限，显式 Agent 先行触发自动回退调整策略。`,
      action: 'rollback_and_retry',
      guidance: '请回退到上一个稳定检查点并收敛执行步骤，避免重复无效路径。',
    };
  }
  if (task.error?.retryable && (task.autoRecoveryCount ?? 0) < 2) {
    return {
      diagnosis: `任务「${task.title}」遇到可恢复异常（${errMsg}），显式 Agent 自动重排继续推进。`,
      action: 'retry_with_guidance',
      guidance: '已重新绑定执行租约并继续推进当前任务。',
    };
  }
  return {
    diagnosis: `任务「${task.title}」执行受阻且无法自动消解：${errMsg}`,
    action: 'escalate_to_user',
    guidance: '需用户补充决策后由显式 Agent 理解并回传编排执行。',
    question: `任务「${task.title}」遇到阻塞（${errMsg.slice(0, 120)}），请选择后续处理方式或直接输入补充说明：`,
    options: [
      { id: 'adjust', label: '调整方案继续执行', description: '绕开当前受阻路径，采用替代实现继续推进' },
      { id: 'rollback', label: '回退至上一断点重做', description: '从最近一次稳定检查点重新执行' },
      { id: 'stop', label: '暂停并保留当前断点', description: '释放运行槽位，保留当前进度等待后续指示' },
    ],
  };
}
