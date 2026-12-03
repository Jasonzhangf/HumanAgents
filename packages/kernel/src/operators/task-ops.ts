import { randomUUID } from 'node:crypto';
import type { JsonlStore } from '../jsonl-store.js';
import type {
  ImageAttachment,
  TaskAuthorityRole,
  TaskParticipant,
  TaskSnapshot,
  TaskStage,
} from '../types.js';

/**
 * Three-tier task closure authority check:
 * - Normal task completion: closed by task creator (`creatorId`).
 * - Override / governance closure: project creator (`project_creator`), project `manager` (`managerId`), or `admin` (`ceo`).
 * - Executors / workers can NEVER close a task unless they are also the creator of that (sub-)task.
 */
export function canActorCloseTask(
  snap: TaskSnapshot,
  callerId: string,
  callerRoles: readonly TaskAuthorityRole[] = [],
): boolean {
  if (!callerId) return false;
  if (snap.creatorId && callerId === snap.creatorId) return true;
  if (snap.managerId && callerId === snap.managerId) return true;
  if (callerId === 'admin' || callerId === 'project_creator' || callerId === 'manager' || callerId.endsWith(':ceo')) {
    return true;
  }
  if (callerRoles.some((r) => r === 'creator' || r === 'project_creator' || r === 'manager' || r === 'admin')) {
    return true;
  }
  const mounted = (snap.participants ?? []).find((p) => p.actorId === callerId);
  if (mounted && (mounted.role === 'creator' || mounted.role === 'project_creator' || mounted.role === 'manager' || mounted.role === 'admin')) {
    return true;
  }
  return false;
}

export interface TaskCreateInput {
  readonly taskId?: string;
  readonly title: string;
  readonly directive: string;
  readonly projectId?: string;
  readonly parentTaskId?: string;
  readonly creatorId?: string;
  readonly managerId?: string;
  readonly initialOwner?: string;
  readonly agentKey?: string;
  readonly workspaceCwd?: string;
  readonly userMsgSeq?: number;
  readonly participants?: readonly TaskParticipant[];
  readonly requiresCreatorClose?: boolean;
  readonly subagentRole?: TaskSnapshot['subagentRole'];
  readonly providerId?: string;
  readonly modelOverride?: string;
  readonly dependsOn?: readonly string[];
  readonly writeScope?: readonly string[];
  readonly images?: readonly ImageAttachment[];
}

export function taskCreateOp(store: JsonlStore, input: TaskCreateInput): TaskSnapshot {
  const taskId = input.taskId ?? `task-${randomUUID().slice(0, 8)}`;
  const now = new Date().toISOString();
  const creatorId = input.creatorId ?? input.agentKey ?? 'user';
  const currentOwner = input.initialOwner ?? input.agentKey ?? creatorId;
  const managerId = input.managerId ?? (input.projectId ? `${input.projectId}:explicit` : undefined);
  const requiresCreatorClose =
    typeof input.requiresCreatorClose === 'boolean'
      ? input.requiresCreatorClose
      : Boolean(creatorId && currentOwner && creatorId !== currentOwner);

  const participantMap = new Map<string, TaskParticipant>();
  participantMap.set(creatorId, { actorId: creatorId, role: 'creator', joinedAt: now });
  if (managerId && !participantMap.has(managerId)) {
    participantMap.set(managerId, { actorId: managerId, role: 'manager', joinedAt: now });
  }
  if (currentOwner && !participantMap.has(currentOwner)) {
    participantMap.set(currentOwner, { actorId: currentOwner, role: 'executor', joinedAt: now });
  }
  for (const p of input.participants ?? []) {
    participantMap.set(p.actorId, p);
  }

  const { snapshot } = store.casTaskTransition(taskId, 0, 'task.created', () => ({
    title: input.title,
    directive: input.directive,
    ...(input.projectId ? { projectId: input.projectId } : {}),
    ...(input.parentTaskId ? { parentTaskId: input.parentTaskId } : {}),
    creatorId,
    ...(managerId ? { managerId } : {}),
    currentOwner,
    stage: 'dispatching' as TaskStage,
    requiresCreatorClose,
    ...(input.subagentRole ? { subagentRole: input.subagentRole } : {}),
    ...(input.providerId ? { providerId: input.providerId } : {}),
    ...(input.modelOverride ? { modelOverride: input.modelOverride } : {}),
    ...(input.dependsOn && input.dependsOn.length > 0 ? { dependsOn: [...input.dependsOn] } : {}),
    ...(input.writeScope && input.writeScope.length > 0 ? { writeScope: [...input.writeScope] } : {}),
    ...(input.images && input.images.length > 0 ? { images: [...input.images] } : {}),
    participants: [...participantMap.values()],
    ...(input.agentKey ?? currentOwner ? { agentKey: input.agentKey ?? currentOwner } : {}),
    ...(input.workspaceCwd ? { workspaceCwd: input.workspaceCwd } : {}),
    ...(typeof input.userMsgSeq === 'number' ? { userMsgSeq: input.userMsgSeq } : {}),
  }));
  return snapshot;
}

export interface TaskUpdateInput {
  readonly taskId: string;
  readonly callerId: string;
  readonly progressNote?: string;
  readonly stage?: Exclude<TaskStage, 'closed'>;
  readonly directive?: string;
  readonly addParticipants?: readonly { readonly actorId: string; readonly role: TaskAuthorityRole }[];
  readonly resumeCheckpointId?: string;
}

export function taskUpdateOp(store: JsonlStore, input: TaskUpdateInput): TaskSnapshot {
  const current = store.rebuildTaskSnapshot(input.taskId);
  if (!current) throw new Error(`unknown task: ${input.taskId}`);
  if (current.stage === 'closed') {
    throw Object.assign(new Error(`TASK_ALREADY_CLOSED: ${input.taskId}`), { code: 'TASK_ALREADY_CLOSED' });
  }
  const now = new Date().toISOString();
  const mergedParticipants: TaskParticipant[] = [...(current.participants ?? [])];
  if (input.callerId && !mergedParticipants.some((p) => p.actorId === input.callerId)) {
    mergedParticipants.push({ actorId: input.callerId, role: 'executor', joinedAt: now });
  }
  for (const add of input.addParticipants ?? []) {
    if (!mergedParticipants.some((p) => p.actorId === add.actorId)) {
      mergedParticipants.push({ actorId: add.actorId, role: add.role, joinedAt: now });
    }
  }
  store.append(store.journalPath(input.taskId), 'task.updated', {
    updatedBy: input.callerId,
    ...(input.progressNote !== undefined ? { progressNote: input.progressNote } : {}),
    ...(input.stage ? { stage: input.stage } : {}),
    ...(input.directive ? { directive: input.directive } : {}),
    ...(input.resumeCheckpointId ? { resumeCheckpointId: input.resumeCheckpointId } : {}),
    participants: mergedParticipants,
  });
  return store.rebuildTaskSnapshot(input.taskId)!;
}

export interface TaskHandoffInput {
  readonly taskId: string;
  readonly fromActorId: string;
  readonly toOwner: string;
  readonly proxyAgent?: string;
  readonly expectedEpoch?: number;
  readonly stage: Exclude<TaskStage, 'closed'>;
  readonly reason?: string;
  readonly progressNote?: string;
  readonly resumeCheckpointId?: string;
  readonly allowReopen?: boolean;
}

export function taskHandoffOp(store: JsonlStore, input: TaskHandoffInput): TaskSnapshot {
  const { snapshot } = store.casTaskTransition(input.taskId, input.expectedEpoch, 'task.handoff', (current) => {
    if (!current) throw new Error(`unknown task: ${input.taskId}`);
    if (current.stage === 'closed' && !input.allowReopen) {
      throw Object.assign(new Error(`TASK_ALREADY_CLOSED: ${input.taskId}`), { code: 'TASK_ALREADY_CLOSED' });
    }
    return {
      fromOwner: current.currentOwner ?? input.fromActorId,
      byActorId: input.fromActorId,
      toOwner: input.toOwner,
      ...(input.proxyAgent ? { proxyAgent: input.proxyAgent } : {}),
      stage: input.stage,
      ...(input.reason ? { reason: input.reason } : {}),
      ...(input.progressNote ? { progressNote: input.progressNote } : {}),
      ...(input.resumeCheckpointId ?? current.resumeCheckpointId
        ? { resumeCheckpointId: input.resumeCheckpointId ?? current.resumeCheckpointId }
        : {}),
    };
  });
  return snapshot;
}

export function taskAcquireLeaseOp(
  store: JsonlStore,
  input: { readonly taskId: string; readonly holder: string; readonly expectedEpoch?: number; readonly recovered?: boolean },
): { readonly runId: string; readonly snapshot: TaskSnapshot } {
  const runId = `run-${randomUUID().slice(0, 8)}`;
  const kind = input.recovered ? 'task.lease_recovered' : 'task.lease_acquired';
  const { snapshot } = store.casTaskTransition(input.taskId, input.expectedEpoch, kind, (current) => {
    if (!current) throw new Error(`unknown task: ${input.taskId}`);
    return {
      runId,
      holder: input.holder,
      pid: process.pid,
      ...(current.resumeCheckpointId ? { resumeCheckpointId: current.resumeCheckpointId } : {}),
    };
  });
  return { runId, snapshot };
}

export interface TaskCloseInput {
  readonly taskId: string;
  readonly callerId: string;
  readonly callerRoles?: readonly TaskAuthorityRole[];
  readonly expectedEpoch?: number;
  readonly outcome?: 'succeeded' | 'stopped' | 'failed';
  readonly summary?: string;
}

export function taskCloseOp(store: JsonlStore, input: TaskCloseInput): TaskSnapshot {
  const { snapshot } = store.casTaskTransition(input.taskId, input.expectedEpoch, 'task.closed', (current) => {
    if (!current) throw new Error(`unknown task: ${input.taskId}`);
    if (!canActorCloseTask(current, input.callerId, input.callerRoles)) {
      throw Object.assign(
        new Error(
          `TASK_CLOSE_FORBIDDEN: caller "${input.callerId}" cannot close task "${input.taskId}" (creator="${current.creatorId ?? 'unknown'}", manager="${current.managerId ?? 'none'}"). Executors must hand off ready_for_review to the creator.`,
        ),
        { code: 'TASK_CLOSE_FORBIDDEN', taskId: input.taskId, callerId: input.callerId, creatorId: current.creatorId },
      );
    }
    return {
      closedBy: input.callerId,
      outcome: input.outcome ?? 'succeeded',
      ...(input.summary ? { summary: input.summary } : {}),
      ...(current.resumeCheckpointId ? { resumeCheckpointId: current.resumeCheckpointId } : {}),
    };
  });
  return snapshot;
}
