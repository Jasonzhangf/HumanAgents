import { appendFileSync, existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import type { CheckpointData, FailedAttemptMemory, JournalEntry, TaskContract, TaskSnapshot, TaskStatus } from './types.js';

export class JsonlStore {
  private readonly seqs = new Map<string, number>();

  constructor(private readonly rootDir: string) {
    mkdirSync(rootDir, { recursive: true });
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
    let autoRecoveryCount = 0;
    let error: TaskSnapshot['error'];
    let blockerDiagnosis: TaskSnapshot['blockerDiagnosis'];
    let waitingQuestion: string | undefined;

    for (const entry of entries) {
      updatedAt = entry.ts;
      const d = entry.data;
      if (entry.kind === 'task.created') {
        if (typeof d.title === 'string') title = d.title;
        if (typeof d.directive === 'string') directive = d.directive;
        if (typeof d.agentKey === 'string') agentKey = d.agentKey;
        if (typeof d.workspaceCwd === 'string') workspaceCwd = d.workspaceCwd;
        status = 'created';
      } else if (entry.kind === 'pm.auto_recovery') {
        autoRecoveryCount += 1;
      } else if (entry.kind === 'task.contract') {
        contract = d as unknown as TaskContract;
      } else if (entry.kind === 'task.queued') {
        status = 'queued';
      } else if (entry.kind === 'task.started') {
        status = 'running';
        error = undefined;
        blockerDiagnosis = undefined;
        waitingQuestion = undefined;
      } else if (entry.kind === 'model.text') {
        if (typeof d.text === 'string') output += d.text;
        turnCount += 1;
      } else if (entry.kind === 'task.retry') {
        retryCount = typeof d.attempt === 'number' ? d.attempt : retryCount + 1;
      } else if (entry.kind === 'task.waiting') {
        status = 'waiting';
        waitingQuestion = typeof d.question === 'string' ? d.question : undefined;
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
        checkpoint = ckpt;
        if (ckpt.outcome === 'rollback') {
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
          activeNodeId = targetNodeId ?? checkpoint.nodeId ?? targetId;
          status = 'queued';
        } else {
          checkpoints.push(ckpt);
          activeNodeId = ckpt.nodeId ?? activeNodeId;
          status = ckpt.outcome;
        }
      }
    }

    return {
      taskId,
      title,
      directive,
      ...(agentKey ? { agentKey } : {}),
      ...(workspaceCwd ? { workspaceCwd } : {}),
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
