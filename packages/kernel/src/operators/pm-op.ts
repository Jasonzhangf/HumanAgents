import { randomUUID } from 'node:crypto';
import { ROLE_CONFIG_TABLE } from '../config-table.js';
import type { TaskContract, TaskSnapshot } from '../types.js';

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
}

/** Explicit Brain (PM) analyzes blocked/failed tasks and recommends progression. */
export function analyzeTaskBlocker(task: TaskSnapshot): BlockerDiagnosis {
  const errMsg = task.error?.message ?? task.checkpoint?.summary ?? '未知阻塞';
  if (errMsg.includes('max tool rounds')) {
    return {
      diagnosis: `任务「${task.title}」工具轮次已达上限，可能陷入重复尝试。`,
      action: 'rollback_and_retry',
      guidance: '请回退到上一个稳定检查点并调整执行策略，避免重复调用同一失败路径。',
    };
  }
  if (task.error?.retryable) {
    return {
      diagnosis: `任务「${task.title}」遇到暂态错误（${errMsg}），可重新调度。`,
      action: 'retry_with_guidance',
      guidance: '已重新安排执行槽位，继续推进任务。',
    };
  }
  return {
    diagnosis: `任务「${task.title}」执行受阻：${errMsg}`,
    action: 'escalate_to_user',
    guidance: '请补充指示或确认是否停止并释放资源。',
  };
}
