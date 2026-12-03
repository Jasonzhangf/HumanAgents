import {
  appendFileSync,
  closeSync,
  existsSync,
  mkdirSync,
  openSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
  writeSync,
} from 'node:fs';
import { dirname, join } from 'node:path';
import type {
  CheckpointData,
  FailedAttemptMemory,
  JournalEntry,
  PendingAskQuestion,
  TaskAuthorityRole,
  TaskContract,
  TaskLease,
  TaskParticipant,
  TaskSnapshot,
  TaskStage,
  TaskStatus,
} from './types.js';

function isPidAlive(pid: number): boolean {
  if (!Number.isInteger(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (err) {
    return (err as { code?: string })?.code === 'EPERM';
  }
}

export class JsonlStore {
  private readonly seqs = new Map<string, number>();

  constructor(private readonly rootDir: string) {
    mkdirSync(rootDir, { recursive: true });
  }

  get dataRoot(): string {
    return this.rootDir;
  }

  taskDir(taskId: string): string {
    return join(this.rootDir, 'tasks', taskId);
  }

  journalPath(taskId: string): string {
    return join(this.taskDir(taskId), 'journal.jsonl');
  }

  tracePath(taskId: string): string {
    return join(this.taskDir(taskId), 'trace.jsonl');
  }

  taskLockPath(taskId: string): string {
    const safe = taskId.replace(/[^a-zA-Z0-9._-]/g, '_');
    return join(this.rootDir, 'locks', `task-${safe}.lock`);
  }

  /**
   * Cross-process atomic file lock under ~/.humanagent/locks/task-<id>.lock.
   * Reclaims stale locks if the holding PID exited or lock exceeded staleMs.
   */
  withTaskFileLock<R>(taskId: string, fn: () => R, staleMs = 30_000): R {
    const lockPath = this.taskLockPath(taskId);
    mkdirSync(dirname(lockPath), { recursive: true });
    let fd: number | undefined;
    for (let attempt = 0; attempt < 8; attempt += 1) {
      try {
        fd = openSync(lockPath, 'wx', 0o600);
        writeSync(fd, JSON.stringify({ pid: process.pid, ts: Date.now(), taskId }) + '\n');
        break;
      } catch (err) {
        if ((err as { code?: string })?.code !== 'EEXIST') throw err;
        try {
          const raw = readFileSync(lockPath, 'utf8');
          const parsed = JSON.parse(raw) as { pid?: number; ts?: number };
          const age = Date.now() - (typeof parsed.ts === 'number' ? parsed.ts : statSync(lockPath).mtimeMs);
          if ((typeof parsed.pid === 'number' && !isPidAlive(parsed.pid)) || age > staleMs) {
            rmSync(lockPath, { force: true });
            continue;
          }
        } catch {
          rmSync(lockPath, { force: true });
          continue;
        }
      }
    }
    if (fd === undefined) {
      throw Object.assign(new Error(`TASK_LOCK_BUSY: unable to acquire file lock for ${taskId}`), {
        code: 'TASK_LOCK_BUSY',
      });
    }
    try {
      return fn();
    } finally {
      try {
        closeSync(fd);
      } catch {
        // Ignore close failure.
      }
      rmSync(lockPath, { force: true });
    }
  }

  /**
   * Persistent Compare-And-Swap transition on tasks/<taskId>/journal.jsonl.
   * Atomically checks expectedEpoch against persisted ownerEpoch, increments ownerEpoch,
   * and writes the transition + breakpoint cursor in a single append-only record.
   */
  casTaskTransition<T extends Record<string, unknown>>(
    taskId: string,
    expectedEpoch: number | undefined,
    kind: string,
    buildData: (current: TaskSnapshot | undefined, nextEpoch: number) => T,
  ): { readonly entry: JournalEntry<T & { readonly ownerEpoch: number }>; readonly snapshot: TaskSnapshot } {
    return this.withTaskFileLock(taskId, () => {
      this.seqs.delete(this.journalPath(taskId));
      const current = this.rebuildTaskSnapshot(taskId);
      const actualEpoch = current?.ownerEpoch ?? 0;
      if (expectedEpoch !== undefined && expectedEpoch !== actualEpoch) {
        throw Object.assign(
          new Error(`TASK_CAS_CONFLICT: task ${taskId} expected ownerEpoch=${expectedEpoch}, actual=${actualEpoch}`),
          { code: 'TASK_CAS_CONFLICT', taskId, expectedEpoch, actualEpoch },
        );
      }
      const nextEpoch = actualEpoch + 1;
      const payload = {
        ...buildData(current, nextEpoch),
        ownerEpoch: nextEpoch,
      };
      const entry = this.append(this.journalPath(taskId), kind, payload);
      const snapshot = this.rebuildTaskSnapshot(taskId)!;
      return { entry, snapshot };
    });
  }

  append<T extends Record<string, unknown>>(filePath: string, kind: string, data: T): JournalEntry<T> {
    mkdirSync(dirname(filePath), { recursive: true });
    const nextSeq = this.nextSeq(filePath);
    const entry: JournalEntry<T> = {
      seq: nextSeq,
      ts: new Date().toISOString(),
      kind,
      data,
    };
    appendFileSync(filePath, `${JSON.stringify(entry)}\n`, 'utf8');
    return entry;
  }

  replay<T = Record<string, unknown>>(filePath: string): JournalEntry<T>[] {
    if (!existsSync(filePath)) return [];
    const raw = readFileSync(filePath, 'utf8');
    const entries: JournalEntry<T>[] = [];
    for (const line of raw.split('\n')) {
      const trimmed = line.trim();
      if (!trimmed) continue;
      try {
        const parsed = JSON.parse(trimmed) as JournalEntry<T>;
        if (typeof parsed.seq === 'number' && typeof parsed.kind === 'string') {
          entries.push(parsed);
        }
      } catch {
        // Row-level crash recovery: tolerate truncated trailing line.
      }
    }
    const last = entries.at(-1);
    if (last) this.seqs.set(filePath, last.seq);
    return entries;
  }

  tail<T = Record<string, unknown>>(filePath: string, limit = 100): JournalEntry<T>[] {
    const all = this.replay<T>(filePath);
    return limit > 0 && all.length > limit ? all.slice(-limit) : all;
  }

  replace<T = Record<string, unknown>>(filePath: string, entries: readonly JournalEntry<T>[]): void {
    mkdirSync(dirname(filePath), { recursive: true });
    const body = entries.map((e) => JSON.stringify(e)).join('\n') + (entries.length > 0 ? '\n' : '');
    writeFileSync(filePath, body, 'utf8');
    const last = entries.at(-1);
    this.seqs.set(filePath, last ? last.seq : 0);
  }

  listTaskIds(): string[] {
    const tasksRoot = join(this.rootDir, 'tasks');
    if (!existsSync(tasksRoot)) return [];
    return readdirSync(tasksRoot, { withFileTypes: true })
      .filter((d) => d.isDirectory() && existsSync(this.journalPath(d.name)))
      .map((d) => d.name);
  }

  rebuildTaskSnapshot(taskId: string): TaskSnapshot | undefined {
    const entries = this.replay(this.journalPath(taskId));
    if (entries.length === 0) return undefined;
    let title = taskId;
    let directive = '';
    let status: TaskStatus = 'created';
    let stage: TaskStage | undefined;
    let output = '';
    let turnCount = 0;
    let retryCount = 0;
    const createdAt = entries[0]!.ts;
    let updatedAt = createdAt;
    let checkpoint: CheckpointData | undefined;
    const checkpoints: CheckpointData[] = [];
    const failedAttempts: FailedAttemptMemory[] = [];
    let contract: TaskContract | undefined;
    let activeNodeId: string | undefined;
    let agentKey: string | undefined;
    let workspaceCwd: string | undefined;
    let userMsgSeq: number | undefined;
    let projectId: string | undefined;
    let parentTaskId: string | undefined;
    let creatorId: string | undefined;
    let managerId: string | undefined;
    let currentOwner: string | undefined;
    let proxyAgent: string | undefined;
    let ownerEpoch = 0;
    let resumeCheckpointId: string | undefined;
    let activeLease: TaskLease | undefined;
    const participantMap = new Map<string, TaskParticipant>();
    let pendingAsk: PendingAskQuestion | undefined;
    let progressNote: string | undefined;
    let closedBy: string | undefined;
    let closedAt: string | undefined;
    let requiresCreatorClose = false;
    let autoRecoveryCount = 0;
    let error: TaskSnapshot['error'];
    let blockerDiagnosis: TaskSnapshot['blockerDiagnosis'];
    let waitingQuestion: string | undefined;
    let subagentRole: TaskSnapshot['subagentRole'];
    let providerId: string | undefined;
    let modelOverride: string | undefined;
    let dependsOn: string[] | undefined;
    let writeScope: string[] | undefined;
    let images: TaskSnapshot['images'];

    const addParticipant = (actorId: string | undefined, role: TaskAuthorityRole, ts: string): void => {
      if (!actorId) return;
      if (!participantMap.has(actorId)) {
        participantMap.set(actorId, { actorId, role, joinedAt: ts });
      }
    };

    for (const entry of entries) {
      updatedAt = entry.ts;
      const d = entry.data;
      if (typeof d.ownerEpoch === 'number' && d.ownerEpoch >= ownerEpoch) {
        ownerEpoch = d.ownerEpoch;
      }
      if (typeof d.resumeCheckpointId === 'string' && d.resumeCheckpointId) {
        resumeCheckpointId = d.resumeCheckpointId;
      }

      if (entry.kind === 'task.created') {
        if (typeof d.title === 'string') title = d.title;
        if (typeof d.directive === 'string') directive = d.directive;
        if (typeof d.agentKey === 'string') agentKey = d.agentKey;
        if (typeof d.workspaceCwd === 'string') workspaceCwd = d.workspaceCwd;
        if (typeof d.userMsgSeq === 'number') userMsgSeq = d.userMsgSeq;
        if (typeof d.projectId === 'string') projectId = d.projectId;
        if (typeof d.parentTaskId === 'string') parentTaskId = d.parentTaskId;
        if (typeof d.creatorId === 'string') creatorId = d.creatorId;
        if (typeof d.managerId === 'string') managerId = d.managerId;
        if (typeof d.currentOwner === 'string') currentOwner = d.currentOwner;
        else if (agentKey) currentOwner = agentKey;
        if (typeof d.requiresCreatorClose === 'boolean') requiresCreatorClose = d.requiresCreatorClose;
        if (d.subagentRole === 'planner' || d.subagentRole === 'reviewer' || d.subagentRole === 'worker') subagentRole = d.subagentRole;
        if (typeof d.providerId === 'string' && d.providerId.trim()) providerId = d.providerId.trim();
        if (typeof d.modelOverride === 'string' && d.modelOverride.trim()) modelOverride = d.modelOverride.trim();
        if (Array.isArray(d.dependsOn)) dependsOn = d.dependsOn.map(String).filter(Boolean);
        if (Array.isArray(d.writeScope)) writeScope = d.writeScope.map(String).filter(Boolean);
        if (Array.isArray(d.images)) images = d.images as TaskSnapshot['images'];
        if (ownerEpoch === 0) ownerEpoch = 1;
        stage = (typeof d.stage === 'string' ? (d.stage as TaskStage) : undefined) ?? 'dispatching';
        status = 'created';
        addParticipant(creatorId, 'creator', entry.ts);
        addParticipant(managerId, 'manager', entry.ts);
        addParticipant(currentOwner, currentOwner === creatorId ? 'creator' : 'executor', entry.ts);
        if (Array.isArray(d.participants)) {
          for (const p of d.participants as TaskParticipant[]) {
            if (p && typeof p.actorId === 'string' && typeof p.role === 'string') {
              participantMap.set(p.actorId, p);
            }
          }
        }
      } else if (entry.kind === 'task.updated') {
        if (typeof d.progressNote === 'string') progressNote = d.progressNote;
        if (typeof d.stage === 'string' && d.stage !== 'closed') stage = d.stage as TaskStage;
        if (typeof d.directive === 'string' && d.directive.trim()) directive = d.directive;
        if (Array.isArray(d.participants)) {
          for (const p of d.participants as TaskParticipant[]) {
            if (p && typeof p.actorId === 'string' && typeof p.role === 'string') {
              participantMap.set(p.actorId, p);
            }
          }
        }
      } else if (entry.kind === 'task.handoff') {
        if (typeof d.toOwner === 'string') {
          currentOwner = d.toOwner;
          if (d.toOwner !== 'user') {
            addParticipant(d.toOwner, d.toOwner === creatorId ? 'creator' : 'executor', entry.ts);
            if (d.stage === 'executing' || d.stage === 'dispatching') {
              agentKey = d.toOwner;
            }
          }
        }
        proxyAgent = typeof d.proxyAgent === 'string' ? d.proxyAgent : undefined;
        if (typeof d.stage === 'string') stage = d.stage as TaskStage;
        if (typeof d.progressNote === 'string') progressNote = d.progressNote;
        activeLease = undefined;
        if (stage === 'ready_for_review') {
          status = 'ready_for_review';
          waitingQuestion = undefined;
          pendingAsk = undefined;
        } else if (stage === 'blocked_escalated') {
          status = 'blocked';
        } else if (stage === 'waiting_user') {
          status = 'waiting';
        } else if (stage === 'executing' || stage === 'dispatching') {
          pendingAsk = undefined;
          waitingQuestion = undefined;
          if (status === 'stopped' || status === 'failed' || status === 'succeeded' || status === 'waiting' || status === 'blocked') {
            status = 'queued';
          }
        }
      } else if (entry.kind === 'task.lease_acquired' || entry.kind === 'task.lease_recovered') {
        if (typeof d.holder === 'string') {
          currentOwner = d.holder;
          addParticipant(d.holder, d.holder === creatorId ? 'creator' : 'executor', entry.ts);
        }
        proxyAgent = undefined;
        stage = 'executing';
        status = 'running';
        activeLease = {
          runId: typeof d.runId === 'string' ? d.runId : `run-${entry.seq}`,
          holder: typeof d.holder === 'string' ? d.holder : (currentOwner ?? agentKey ?? 'kernel'),
          pid: typeof d.pid === 'number' ? d.pid : 0,
          acquiredAt: entry.ts,
          turnCountAtStart: turnCount,
        };
      } else if (entry.kind === 'task.lease_released') {
        activeLease = undefined;
      } else if (entry.kind === 'pm.auto_recovery') {
        autoRecoveryCount += 1;
      } else if (entry.kind === 'task.contract') {
        contract = d as unknown as TaskContract;
      } else if (entry.kind === 'task.queued') {
        if (status !== 'succeeded' && stage !== 'closed') {
          status = 'queued';
          if (!stage || stage === 'dispatching') stage = 'dispatching';
        }
      } else if (entry.kind === 'task.started') {
        status = 'running';
        stage = 'executing';
        error = undefined;
        blockerDiagnosis = undefined;
        waitingQuestion = undefined;
        pendingAsk = undefined;
      } else if (entry.kind === 'model.text') {
        if (typeof d.text === 'string') output += d.text;
        turnCount += 1;
      } else if (entry.kind === 'task.retry') {
        retryCount = typeof d.attempt === 'number' ? d.attempt : retryCount + 1;
      } else if (entry.kind === 'task.waiting') {
        status = 'waiting';
        stage = 'waiting_user';
        waitingQuestion = typeof d.question === 'string' ? d.question : undefined;
        currentOwner = 'user';
        proxyAgent = typeof d.proxyAgent === 'string' ? d.proxyAgent : (creatorId ?? agentKey);
        activeLease = undefined;
        if (d.pendingAsk && typeof d.pendingAsk === 'object') {
          pendingAsk = d.pendingAsk as PendingAskQuestion;
        } else if (waitingQuestion) {
          pendingAsk = {
            questionId: typeof d.questionId === 'string' ? d.questionId : `ask-${entry.seq}`,
            question: waitingQuestion,
            askedBy: proxyAgent ?? 'explicit',
            ...(Array.isArray(d.options) ? { options: d.options as PendingAskQuestion['options'] } : {}),
            allowCustomAnswer: d.allowCustomAnswer !== false,
            ...(typeof d.callId === 'string' ? { callId: d.callId } : {}),
            ...(typeof d.pendingPath === 'string' ? { pendingPath: d.pendingPath } : {}),
            createdAt: entry.ts,
          };
        }
      } else if (entry.kind === 'task.input') {
        waitingQuestion = undefined;
        pendingAsk = undefined;
        if (currentOwner === 'user') {
          currentOwner = agentKey ?? proxyAgent ?? creatorId;
          proxyAgent = undefined;
        }
      } else if (entry.kind === 'task.error') {
        error = {
          code: typeof d.code === 'string' ? d.code : 'task.error',
          message: typeof d.message === 'string' ? d.message : 'unknown error',
          retryable: d.retryable === true,
        };
      } else if (entry.kind === 'pm.diagnosis' && typeof d.diagnosis === 'string') {
        blockerDiagnosis = {
          diagnosis: d.diagnosis,
          ...(typeof d.guidance === 'string' ? { guidance: d.guidance } : {}),
          ...(typeof d.action === 'string' ? { action: d.action } : {}),
        };
      } else if (entry.kind === 'checkpoint.failed_attempt') {
        failedAttempts.push(d as unknown as FailedAttemptMemory);
      } else if (entry.kind === 'checkpoint') {
        const ckpt = d as unknown as CheckpointData;
        activeLease = undefined;
        if (ckpt.outcome === 'rollback') {
          checkpoint = checkpoints.at(-1);
          const targetId = ckpt.rollback?.targetCheckpointId;
          const targetNodeId = ckpt.rollback?.targetNodeId;
          if (targetId) {
            const idx = checkpoints.findIndex((c) => c.checkpointId === targetId);
            if (idx >= 0) {
              checkpoints.splice(idx + 1);
              checkpoint = checkpoints[idx]!;
            }
          } else if (targetNodeId) {
            const idx = checkpoints.findIndex((c) => c.nodeId === targetNodeId);
            if (idx >= 0) {
              checkpoints.splice(idx + 1);
              checkpoint = checkpoints[idx]!;
            }
          }
          activeNodeId = targetNodeId ?? checkpoint?.nodeId ?? targetId;
          resumeCheckpointId = checkpoint?.checkpointId;
          status = 'queued';
          stage = 'executing';
        } else {
          checkpoint = ckpt;
          checkpoints.push(ckpt);
          activeNodeId = ckpt.nodeId ?? activeNodeId;
          resumeCheckpointId = ckpt.checkpointId;
          if (ckpt.outcome === 'succeeded' && requiresCreatorClose && stage !== 'closed') {
            status = 'ready_for_review';
            stage = 'ready_for_review';
            if (creatorId) currentOwner = creatorId;
          } else {
            status = ckpt.outcome;
            if (ckpt.outcome === 'succeeded') {
              stage = 'closed';
            } else if (ckpt.outcome === 'blocked' || ckpt.outcome === 'failed') {
              stage = 'blocked_escalated';
            }
          }
        }
      } else if (entry.kind === 'task.closed') {
        const closeStatus = d.outcome === 'failed' ? 'failed' : d.outcome === 'stopped' ? 'stopped' : 'succeeded';
        status = closeStatus;
        stage = 'closed';
        closedBy = typeof d.closedBy === 'string' ? d.closedBy : creatorId;
        closedAt = entry.ts;
        currentOwner = closedBy ?? currentOwner;
        proxyAgent = undefined;
        activeLease = undefined;
        pendingAsk = undefined;
        waitingQuestion = undefined;
        if (typeof d.summary === 'string' && d.summary.trim() && !output.trim()) {
          output = d.summary.trim();
        }
      }
    }

    const participants = [...participantMap.values()];

    return {
      taskId,
      title,
      directive,
      ...(projectId ? { projectId } : {}),
      ...(parentTaskId ? { parentTaskId } : {}),
      ...(creatorId ? { creatorId } : {}),
      ...(managerId ? { managerId } : {}),
      ...(currentOwner ? { currentOwner } : {}),
      ...(proxyAgent ? { proxyAgent } : {}),
      ownerEpoch,
      ...(stage ? { stage } : {}),
      ...(resumeCheckpointId ? { resumeCheckpointId } : {}),
      ...(activeLease ? { activeLease } : {}),
      ...(participants.length > 0 ? { participants } : {}),
      ...(pendingAsk ? { pendingAsk } : {}),
      ...(progressNote ? { progressNote } : {}),
      ...(closedBy ? { closedBy } : {}),
      ...(closedAt ? { closedAt } : {}),
      ...(requiresCreatorClose ? { requiresCreatorClose } : {}),
      ...(subagentRole ? { subagentRole } : {}),
      ...(providerId ? { providerId } : {}),
      ...(modelOverride ? { modelOverride } : {}),
      ...(dependsOn && dependsOn.length > 0 ? { dependsOn } : {}),
      ...(writeScope && writeScope.length > 0 ? { writeScope } : {}),
      ...(images && images.length > 0 ? { images } : {}),
      ...(agentKey ? { agentKey } : {}),
      ...(workspaceCwd ? { workspaceCwd } : {}),
      ...(typeof userMsgSeq === 'number' ? { userMsgSeq } : {}),
      ...(autoRecoveryCount > 0 ? { autoRecoveryCount } : {}),
      status,
      output,
      turnCount,
      retryCount,
      createdAt,
      updatedAt,
      ...(activeNodeId ? { activeNodeId } : {}),
      ...(contract ? { contract } : {}),
      ...(checkpoint ? { checkpoint } : {}),
      ...(checkpoints.length > 0 ? { checkpoints } : {}),
      ...(failedAttempts.length > 0 ? { failedAttempts } : {}),
      ...(error ? { error } : {}),
      ...(blockerDiagnosis ? { blockerDiagnosis } : {}),
      ...(waitingQuestion ? { waitingQuestion } : {}),
    };
  }

  private nextSeq(filePath: string): number {
    const cached = this.seqs.get(filePath);
    if (cached !== undefined) {
      const next = cached + 1;
      this.seqs.set(filePath, next);
      return next;
    }
    const existing = this.replay(filePath);
    const next = (existing.at(-1)?.seq ?? 0) + 1;
    this.seqs.set(filePath, next);
    return next;
  }
}
