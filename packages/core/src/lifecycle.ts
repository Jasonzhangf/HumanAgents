import type { LifecycleState } from '../../contracts/src/index.js';
import { LifecycleError } from './errors.js';

export type OrganRuntimeState = 'starting' | 'ready' | 'stopping' | 'stopped' | 'failed';

export const TERMINAL_LIFECYCLE_STATES: readonly LifecycleState[] = [
  'succeeded',
  'failed',
  'cancelled',
  'stopped',
];

const WORK_TRANSITIONS: Readonly<Record<LifecycleState, readonly LifecycleState[]>> = {
  created: ['admitted', 'cancelled', 'failed', 'stopped'],
  admitted: ['running', 'settling', 'waiting', 'blocked', 'cancelled', 'failed', 'unknown'],
  running: ['settling'],
  settling: ['running', 'succeeded', 'waiting', 'blocked', 'failed', 'cancelled', 'stopped', 'unknown'],
  waiting: ['admitted', 'running', 'settling', 'blocked', 'cancelled', 'failed', 'stopped'],
  blocked: ['admitted', 'waiting', 'settling', 'succeeded', 'failed', 'cancelled', 'stopped'],
  succeeded: [],
  failed: [],
  cancelled: [],
  stopped: [],
  unknown: ['admitted', 'waiting', 'blocked', 'failed', 'cancelled', 'stopped'],
  stale: [],
};

export const TASK_CLOSE_OUTCOMES = ['succeeded', 'failed', 'cancelled', 'stopped'] as const;
export type TaskCloseOutcome = (typeof TASK_CLOSE_OUTCOMES)[number];

export type TaskBlockerCategory =
  | 'none'
  | 'effect-unknown-hold'
  | 'stop-cleanup-pending'
  | 'restart-recovery-required'
  | 'review-gate-waiting'
  | 'orchestration-blocked'
  | 'awaiting-user-input'
  | 'execution-failed'
  | 'unknown-blocker';

export type ManagerLifecycleStep =
  | 'organize'
  | 'dispatch'
  | 'diagnose'
  | 'resolve'
  | 'recover'
  | 'close'
  | 'remove';

/**
 * Validates a manager-initiated task close transition. Active execution states
 * (`admitted`, `running`, `settling`) must complete stop/settlement first;
 * closing as `succeeded` requires verified deliverable or committed succeeded
 * checkpoint with zero held stop/effect obligations.
 */
export function assertTaskCloseTransition(input: {
  readonly from: LifecycleState;
  readonly outcome: TaskCloseOutcome;
  readonly hasVerifiedDeliverable: boolean;
  readonly hasPendingStop: boolean;
  readonly hasUnknownMutatingEffect: boolean;
}): TaskCloseOutcome {
  if (!TASK_CLOSE_OUTCOMES.includes(input.outcome)) {
    throw new LifecycleError(`unsupported task close outcome: ${String(input.outcome)}`);
  }
  if (input.from === 'admitted' || input.from === 'running' || input.from === 'settling') {
    throw new LifecycleError(`cannot close task while execution is ${input.from}; stop and settle active execution first`);
  }
  if (input.hasPendingStop && input.outcome !== 'stopped' && input.outcome !== 'cancelled') {
    throw new LifecycleError('cannot close task before pending stop settlement completes');
  }
  if (input.outcome === 'succeeded') {
    if (input.from !== 'succeeded' && (!input.hasVerifiedDeliverable || input.hasUnknownMutatingEffect)) {
      throw new LifecycleError('cannot close task as succeeded without a verified deliverable and reconciled effects');
    }
  }
  if (input.from === 'stopped') {
    return input.outcome;
  }
  if (input.from !== input.outcome) {
    assertTransitionLifecycle(input.from, input.outcome);
  }
  return input.outcome;
}

export function classifyTaskBlocker(input: {
  readonly state: LifecycleState;
  readonly errorCode?: string;
  readonly errorMessage?: string;
  readonly recoveryOutcome?: string;
  readonly postCommitRecoveryPending?: boolean;
  readonly hasPendingInputRequest?: boolean;
  readonly currentState?: string;
  readonly allowedActions?: readonly string[];
}): TaskBlockerCategory {
  if (input.hasPendingInputRequest) return 'awaiting-user-input';
  if (input.recoveryOutcome === 'recovery-hold-effect-unknown') return 'effect-unknown-hold';
  if (input.allowedActions?.includes('retry-stop') || input.errorCode === 'provider.close.failed'
    || input.errorCode?.startsWith('inspection.stop-settlement') === true) {
    return 'stop-cleanup-pending';
  }
  if (input.currentState === '进程已重启或缺少终态 checkpoint'
    || input.errorCode === 'execution.context-commit-hook.blocked'
    || input.postCommitRecoveryPending === true) {
    return 'restart-recovery-required';
  }
  if (input.errorCode === 'orchestration.dispatch.failed' && input.errorMessage?.includes('review gate')) {
    return 'review-gate-waiting';
  }
  if (input.errorCode?.startsWith('orchestration.') === true || input.errorCode?.startsWith('review-') === true
    || input.errorCode?.startsWith('merge-') === true) {
    return 'orchestration-blocked';
  }
  if (input.state === 'blocked' || input.state === 'failed' || input.state === 'unknown') {
    return input.errorCode ? 'execution-failed' : 'unknown-blocker';
  }
  return 'none';
}

export function planBlockedManagerSteps(input: {
  readonly state: LifecycleState;
  readonly category: TaskBlockerCategory;
  readonly hasVerifiedDeliverable: boolean;
}): readonly ManagerLifecycleStep[] {
  if (input.state === 'succeeded' || input.state === 'stopped' || input.state === 'cancelled' || input.state === 'failed') {
    return ['diagnose', 'remove'];
  }
  if (input.state === 'created') {
    return ['organize', 'dispatch', 'close'];
  }
  if (input.state === 'waiting') {
    return input.category === 'awaiting-user-input'
      ? ['diagnose', 'organize', 'close']
      : ['diagnose', 'organize', 'dispatch', 'recover', 'close'];
  }
  if (input.state === 'admitted' || input.state === 'running' || input.state === 'settling') {
    return ['diagnose', 'close'];
  }
  if (input.category === 'effect-unknown-hold') {
    return ['diagnose', 'resolve', 'recover', 'close'];
  }
  if (input.category === 'stop-cleanup-pending') {
    return ['diagnose', 'resolve', 'close'];
  }
  const steps: ManagerLifecycleStep[] = ['diagnose', 'resolve', 'organize', 'recover', 'dispatch', 'close'];
  void input.hasVerifiedDeliverable;
  return steps;
}

const ORGAN_TRANSITIONS: Readonly<Record<OrganRuntimeState, readonly OrganRuntimeState[]>> = {
  starting: ['ready', 'failed'],
  ready: ['stopping', 'failed'],
  stopping: ['stopped', 'failed'],
  stopped: [],
  failed: [],
};

export function isTerminalLifecycleState(state: LifecycleState): boolean {
  return TERMINAL_LIFECYCLE_STATES.includes(state);
}

export function canTransitionLifecycle(from: LifecycleState, to: LifecycleState): boolean {
  return WORK_TRANSITIONS[from].includes(to);
}

export function assertTransitionLifecycle(from: LifecycleState, to: LifecycleState): void {
  if (!canTransitionLifecycle(from, to)) {
    throw new LifecycleError(`illegal lifecycle transition: ${from} -> ${to}`);
  }
}

export function transitionLifecycle(from: LifecycleState, to: LifecycleState): LifecycleState {
  assertTransitionLifecycle(from, to);
  return to;
}

export function canTransitionOrgan(from: OrganRuntimeState, to: OrganRuntimeState): boolean {
  return ORGAN_TRANSITIONS[from].includes(to);
}

export function assertTransitionOrgan(from: OrganRuntimeState, to: OrganRuntimeState): void {
  if (!canTransitionOrgan(from, to)) {
    throw new LifecycleError(`illegal organ transition: ${from} -> ${to}`);
  }
}
