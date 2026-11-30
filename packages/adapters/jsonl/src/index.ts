/// <reference path="./node-modules.d.ts" />

import { link, mkdir, open, readFile, rename, rm } from 'node:fs/promises';
import { createHash, randomUUID } from 'node:crypto';
import { dirname } from 'node:path';
import { kill, pid } from 'node:process';
import {
  assertCheckpointLink,
  assertEvidenceRef,
  assertSameScope,
  validateCanonicalMemoryScope,
  validateEpisodicMemorySource,
  type CanonicalMemoryScope,
  type Checkpoint,
  type CheckpointCommitEnvelopeV1,
  type EpisodicMemorySource,
  type ScopeRef,
} from '@humanagent/contracts';
import type {
  EventPublishJournalPort,
} from '../../../runtime/src/events/coordinator.js';
import type {
  EventRecord,
} from '../../../runtime/src/events/types.js';
import type {
  AppendEventRequest,
  ReadEventInput,
  ReadEventsInput,
} from '../../../runtime/src/events/ports.js';
import { JournalIntegrityError } from './errors.js';

export { JournalIntegrityError } from './errors.js';

export type JournalRecordKind = 'checkpoint' | 'event';

export interface JournalRecord {
  readonly version: 1;
  readonly seq: number;
  readonly kind: JournalRecordKind;
  readonly scope: ScopeRef;
  readonly memoryScope?: CanonicalMemoryScope;
  readonly memorySource?: EpisodicMemorySource;
  readonly commitId?: string;
  readonly commitFactDigest?: string;
  readonly checkpoint?: Checkpoint;
  readonly nativeCheckpointEnvelope?: CheckpointCommitEnvelopeV1;
  readonly payload?: Record<string, unknown>;
  readonly previousRecordDigest: string | null;
  readonly recordDigest: string;
}

export interface JournalAppendInput {
  readonly commitId?: string;
  readonly kind: JournalRecordKind;
  readonly scope: ScopeRef;
  readonly memoryScope?: CanonicalMemoryScope;
  readonly memorySource?: EpisodicMemorySource;
  readonly checkpoint?: Checkpoint;
  readonly nativeCheckpointEnvelope?: CheckpointCommitEnvelopeV1;
  readonly payload?: Record<string, unknown>;
}

export interface JournalTransactionContext {
  readonly records: readonly JournalRecord[];
}

export interface JournalVerification {
  readonly valid: boolean;
  readonly records: readonly JournalRecord[];
  readonly error?: string;
  readonly trailingLine?: string;
}

export class JournalCommitConflictError extends JournalIntegrityError {
  constructor(
    public readonly commitId: string,
    public readonly existingRecord: JournalRecord,
    options?: ErrorOptions,
  ) {
    super(`commit conflict for ${commitId}`, options);
    this.name = 'JournalCommitConflictError';
  }
}

const LOCK_RETRY_MS = 20;
const LOCK_WAIT_MS = 5_000;
const VERIFIED_JOURNAL_CACHE_LIMIT = 32;

interface VerifiedJournalCacheEntry {
  readonly key: string;
  readonly pending: Promise<JournalVerification>;
}

const verifiedJournals = new Map<string, VerifiedJournalCacheEntry>();

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function randomToken(): string {
  return randomUUID();
}

function assertJournalContract<T>(assertion: () => T): T {
  try {
    return assertion();
  } catch (error) {
    if (error instanceof JournalIntegrityError) throw error;
    const message = error instanceof Error ? error.message : String(error);
    throw new JournalIntegrityError(message, { cause: error });
  }
}

function digestRecord(record: Omit<JournalRecord, 'recordDigest'>): string {
  return `sha256:${createHash('sha256').update(JSON.stringify(record)).digest('hex')}`;
}

function digestCommitFact(
  input: Pick<
    JournalAppendInput,
    'kind' | 'scope' | 'memoryScope' | 'memorySource' | 'checkpoint' | 'nativeCheckpointEnvelope' | 'payload'
  >,
): string {
  const fact: Record<string, unknown> = {
    kind: input.kind,
    scope: input.scope,
    checkpoint: input.checkpoint ?? null,
    payload: input.payload ?? null,
  };
  // Preserve the original v1 digest for records without a memory envelope.
  if (input.memoryScope !== undefined) fact.memoryScope = input.memoryScope;
  if (input.memorySource !== undefined) fact.memorySource = input.memorySource;
  if (input.nativeCheckpointEnvelope !== undefined) fact.nativeCheckpointEnvelope = input.nativeCheckpointEnvelope;
  return `sha256:${createHash('sha256').update(JSON.stringify(fact)).digest('hex')}`;
}

function validateCommitId(commitId: string): void {
  if (typeof commitId !== 'string' || !commitId.trim() || commitId.includes('\n') || commitId.includes('\r')) {
    throw new JournalIntegrityError('invalid journal commitId');
  }
}

function checkpointKey(checkpoint: Checkpoint): string {
  return `${checkpoint.id.scope}:${checkpoint.id.value}`;
}

function resolveCheckpointPredecessor(checkpoint: Checkpoint, checkpoints: ReadonlyMap<string, Checkpoint>): Checkpoint | null {
  if (checkpoint.previousCheckpointId === null) return null;
  const previous = checkpoints.get(`${checkpoint.previousCheckpointId.scope}:${checkpoint.previousCheckpointId.value}`);
  if (!previous) throw new JournalIntegrityError('broken checkpoint predecessor');
  return previous;
}

function validateRecord(record: JournalRecord, previous: JournalRecord | null, checkpoints: ReadonlyMap<string, Checkpoint>): void {
  if (record.version !== 1 || !Number.isSafeInteger(record.seq) || record.seq < 1) throw new JournalIntegrityError('invalid journal record');
  if (record.seq !== (previous ? previous.seq + 1 : 1)) throw new JournalIntegrityError('duplicate or non-contiguous journal sequence');
  if (record.previousRecordDigest !== (previous?.recordDigest ?? null)) throw new JournalIntegrityError('broken journal predecessor link');
  if (record.recordDigest !== digestRecord({ ...record, recordDigest: undefined } as Omit<JournalRecord, 'recordDigest'>)) throw new JournalIntegrityError('journal record digest mismatch');
  if (record.commitFactDigest !== undefined || record.commitId !== undefined) {
    if (record.commitId === undefined || record.commitFactDigest === undefined) throw new JournalIntegrityError('journal commit fields are incomplete');
    validateCommitId(record.commitId);
    if (record.commitFactDigest !== digestCommitFact(record)) throw new JournalIntegrityError('journal commit fact digest mismatch');
  }
  assertScopeRef(record.scope);
  validateMemoryEnvelope(record);
  if (record.kind === 'checkpoint') {
    if (!record.checkpoint) throw new JournalIntegrityError('checkpoint record missing checkpoint');
    if (record.payload !== undefined) throw new JournalIntegrityError('checkpoint record cannot contain payload');
    assertScopeRef(record.checkpoint.scope);
    assertSameScope(record.scope, record.checkpoint.scope);
    if (record.checkpoint.scope.cycleId && record.checkpoint.scope.cycleId.value !== record.checkpoint.cycleId.value) throw new JournalIntegrityError('checkpoint cycle scope mismatch');
    if (record.scope.cycleId && record.scope.cycleId.value !== record.checkpoint.cycleId.value) throw new JournalIntegrityError('checkpoint cycle scope mismatch');
    assertJournalContract(() => {
      assertEvidenceRef(record.checkpoint!.recoveryStateRef);
      assertSameScope(record.checkpoint!.scope, record.checkpoint!.recoveryStateRef.scope);
      for (const evidenceRef of record.checkpoint!.evidenceRefs) {
        assertEvidenceRef(evidenceRef);
        assertSameScope(record.checkpoint!.scope, evidenceRef.scope);
      }
      assertCheckpointLink(record.checkpoint!, resolveCheckpointPredecessor(record.checkpoint!, checkpoints));
    });
    if (record.nativeCheckpointEnvelope !== undefined) {
      if (record.commitId === undefined) throw new JournalIntegrityError('native checkpoint envelope requires a commit id');
      if (record.commitId !== record.nativeCheckpointEnvelope.identity) {
        throw new JournalIntegrityError('native checkpoint envelope identity does not match commit id');
      }
    }
  } else if (record.checkpoint) throw new JournalIntegrityError('event record cannot contain checkpoint');
  else if (record.nativeCheckpointEnvelope) throw new JournalIntegrityError('event record cannot contain checkpoint envelope');
  else if (record.payload === undefined) throw new JournalIntegrityError('event record missing payload');
}

function validateMemoryEnvelope(record: Pick<JournalRecord, 'scope' | 'memoryScope' | 'memorySource'>): void {
  if ((record.memoryScope === undefined) !== (record.memorySource === undefined)) {
    throw new JournalIntegrityError('journal memory scope and source must be present together');
  }
  if (record.memoryScope === undefined || record.memorySource === undefined) return;
  assertJournalContract(() => validateCanonicalMemoryScope(record.memoryScope!));
  assertJournalContract(() => validateEpisodicMemorySource(record.memorySource!));
  const expectedSourceProjectKey = record.memoryScope.namespace === 'project'
    ? record.memoryScope.projectKey
    : record.memoryScope.sourceProjectKey;
  if (expectedSourceProjectKey !== undefined && record.memorySource.projectKey !== expectedSourceProjectKey) {
    throw new JournalIntegrityError('journal memory source project does not match memory scope');
  }
  if (record.memoryScope.namespace === 'global') {
    if (record.memoryScope.sourceOrganId !== undefined
      && (record.scope.organId.scope !== 'organ' || record.scope.organId.value !== record.memoryScope.sourceOrganId.value)) {
      throw new JournalIntegrityError('journal memory source organ does not match record scope');
    }
  }
  if (record.memorySource.taskId !== undefined && (
    record.scope.taskId?.scope !== record.memorySource.taskId.scope
    || record.scope.taskId.value !== record.memorySource.taskId.value
  )) {
    throw new JournalIntegrityError('journal memory source task does not match record scope');
  }
  if (record.memorySource.cycleId !== undefined && (
    record.scope.cycleId?.scope !== record.memorySource.cycleId.scope
    || record.scope.cycleId.value !== record.memorySource.cycleId.value
  )) {
    throw new JournalIntegrityError('journal memory source cycle does not match record scope');
  }
  if (record.memoryScope.namespace === 'project') {
    if (record.scope.organId.scope !== 'organ' || record.scope.organId.value !== record.memoryScope.organId.value) {
      throw new JournalIntegrityError('journal memory scope organ does not match record scope');
    }
    if (record.memoryScope.taskId !== undefined) {
      if (
        record.scope.taskId?.scope !== record.memoryScope.taskId.scope
        || record.scope.taskId.value !== record.memoryScope.taskId.value
      ) {
        throw new JournalIntegrityError('journal memory scope task does not match record scope');
      }
    }
  }
}

function assertScopeRef(scope: ScopeRef): void {
  assertScopedId(scope.organId, 'organ');
  if (scope.taskId !== undefined) assertScopedId(scope.taskId, 'task');
  if (scope.cycleId !== undefined) assertScopedId(scope.cycleId, 'cycle');
  if (scope.operationId !== undefined) assertScopedId(scope.operationId, 'operation');
  assertSameScope(scope);
}

function assertScopedId(value: { readonly scope: string; readonly value: string }, expected: string): void {
  if (value.scope !== expected || typeof value.value !== 'string' || value.value.trim() === '' || /[\r\n]/.test(value.value)) {
    throw new JournalIntegrityError('invalid journal scope');
  }
}

function parse(content: string): JournalVerification {
  if (content === '') return { valid: true, records: [] };
  const lines = content.split('\n');
  const trailingLine = lines[lines.length - 1] === '' ? undefined : lines.pop();
  const records: JournalRecord[] = [];
  const checkpoints = new Map<string, Checkpoint>();
  try {
    for (let index = 0; index < lines.length; index++) {
      const line = lines[index];
      if (!line) {
        if (index !== lines.length - 1) throw new JournalIntegrityError('blank journal line');
        continue;
      }
      const record = JSON.parse(line) as JournalRecord;
      validateRecord(record, records.at(-1) ?? null, checkpoints);
      records.push(record);
      if (record.kind === 'checkpoint' && record.checkpoint) checkpoints.set(checkpointKey(record.checkpoint), record.checkpoint);
    }
  } catch (error) {
    return { valid: false, records, error: error instanceof Error ? error.message : String(error), trailingLine };
  }
  return { valid: trailingLine === undefined, records, ...(trailingLine === undefined ? {} : { error: 'incomplete trailing journal line', trailingLine }) };
}

function recoverCommittedContent(content: string): { readonly content: string; readonly truncated: boolean } {
  if (content === '') return { content, truncated: false };
  const trailingLine = content.split('\n').at(-1) ?? '';
  if (trailingLine !== '') return { content: content.slice(0, content.length - trailingLine.length), truncated: true };
  return { content, truncated: false };
}

interface LockInfo {
  readonly pid: number;
  readonly startedAt: string;
  readonly token?: string;
}

function readLockInfo(content: string): LockInfo | null {
  try {
    const parsed = JSON.parse(content) as Partial<LockInfo>;
    if (
      typeof parsed.pid === 'number'
      && typeof parsed.startedAt === 'string'
      && Number.isFinite(Date.parse(parsed.startedAt))
      && (parsed.token === undefined || (typeof parsed.token === 'string' && parsed.token.length > 0))
    ) {
      return { pid: parsed.pid, startedAt: parsed.startedAt, ...(parsed.token === undefined ? {} : { token: parsed.token }) };
    }
    return null;
  } catch {
    return null;
  }
}

function processAlive(pid: number): boolean {
  try {
    kill(pid, 0);
    return true;
  } catch (error) {
    return (error as { code?: string }).code === 'EPERM';
  }
}

async function readLock(path: string): Promise<LockInfo | null> {
  try {
    return readLockInfo(await readFile(path, 'utf8'));
  } catch {
    return null;
  }
}

async function evictDeadLock(lockPath: string, expected: LockInfo): Promise<boolean> {
  const guardPath = `${lockPath}.evict`;
  try {
    await mkdir(guardPath);
  } catch (error) {
    if ((error as { code?: string }).code === 'EEXIST') return false;
    throw error;
  }
  try {
    const current = await readLock(lockPath);
    if (!current) return false;
    if (current.pid !== expected.pid || current.token !== expected.token) return false;
    if (processAlive(current.pid)) return false;
    const stalePath = `${lockPath}.stale-${pid}-${Date.now().toString(36)}-${randomToken()}`;
    try {
      await rename(lockPath, stalePath);
    } catch (error) {
      if ((error as { code?: string }).code === 'ENOENT') return true;
      throw error;
    }
    await rm(stalePath, { force: true });
    return true;
  } finally {
    await rm(guardPath, { recursive: true, force: true });
  }
}

async function acquireLock(journalPath: string): Promise<{ path: string; token: string }> {
  const lockPath = `${journalPath}.lock`;
  const startedAt = new Date().toISOString();
  const token = randomToken();
  const deadline = Date.now() + LOCK_WAIT_MS;
  await mkdir(dirname(journalPath), { recursive: true });
  for (;;) {
    const tempLockPath = `${lockPath}.tmp-${pid}-${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
    try {
      const handle = await open(tempLockPath, 'wx');
      try {
        await handle.writeFile(JSON.stringify({ pid, startedAt, token }));
        await handle.sync();
      } finally {
        await handle.close();
      }
      try {
        await link(tempLockPath, lockPath);
      } catch (error) {
        if ((error as { code?: string }).code !== 'EEXIST') throw error;
        await rm(tempLockPath, { force: true }).catch(() => undefined);
        const current = await readLock(lockPath);
        if (current && !processAlive(current.pid)) {
          if (await evictDeadLock(lockPath, current)) continue;
        }
        if (Date.now() >= deadline) throw new JournalIntegrityError('journal lock timeout');
        await sleep(LOCK_RETRY_MS);
        continue;
      }
      await rm(tempLockPath, { force: true }).catch(() => undefined);
      return { path: lockPath, token };
    } catch (error) {
      if ((error as { code?: string }).code === 'EEXIST') {
        await rm(tempLockPath, { force: true }).catch(() => undefined);
        continue;
      }
      await rm(tempLockPath, { force: true }).catch(() => undefined);
      throw error;
    }
  }
}

async function releaseLock(lock: { readonly path: string; readonly token: string }): Promise<void> {
  const current = await readLock(lock.path);
  if (current !== null && current.pid === pid && current.token === lock.token) {
    await rm(lock.path, { force: true });
  }
}

async function readVerifiedJournal(filePath: string): Promise<JournalVerification> {
  const raw = await readFile(filePath, 'utf8').catch((error: unknown) => (error as { code?: string }).code === 'ENOENT' ? '' : Promise.reject(error));
  return parse(raw);
}

async function verifiedJournalCacheKey(filePath: string): Promise<string> {
  let handle;
  try {
    handle = await open(filePath, 'r');
    const info = await (handle as unknown as {
      stat(): Promise<{ readonly dev: number; readonly ino: number; readonly size: number; readonly mtimeMs: number }>;
    }).stat();
    return `${info.dev}:${info.ino}:${info.size}:${info.mtimeMs}`;
  } catch (error) {
    if ((error as { code?: string }).code === 'ENOENT') return 'absent';
    throw error;
  } finally {
    await handle?.close();
  }
}

function rememberVerifiedJournal(filePath: string, entry: VerifiedJournalCacheEntry): void {
  verifiedJournals.delete(filePath);
  verifiedJournals.set(filePath, entry);
  while (verifiedJournals.size > VERIFIED_JOURNAL_CACHE_LIMIT) {
    const oldest = verifiedJournals.keys().next();
    if (oldest.done) return;
    verifiedJournals.delete(oldest.value);
  }
}

async function cachedVerifiedJournal(filePath: string): Promise<JournalVerification> {
  const key = await verifiedJournalCacheKey(filePath);
  const cached = verifiedJournals.get(filePath);
  if (cached !== undefined && cached.key === key) {
    rememberVerifiedJournal(filePath, cached);
    return cached.pending;
  }
  const entry: VerifiedJournalCacheEntry = { key, pending: readVerifiedJournal(filePath) };
  rememberVerifiedJournal(filePath, entry);
  try {
    return await entry.pending;
  } catch (error) {
    if (verifiedJournals.get(filePath) === entry) verifiedJournals.delete(filePath);
    throw error;
  }
}

async function rememberVerifiedJournalState(filePath: string, verification: JournalVerification): Promise<void> {
  rememberVerifiedJournal(filePath, {
    key: await verifiedJournalCacheKey(filePath),
    pending: Promise.resolve(verification),
  });
}

async function replaceFileDurably(filePath: string, content: string): Promise<void> {
  const tempPath = `${filePath}.recover-${pid}-${Date.now().toString(36)}-${randomToken()}`;
  try {
    const handle = await open(tempPath, 'wx');
    try {
      await handle.writeFile(content);
      await handle.sync();
    } finally {
      await handle.close();
    }
    await rename(tempPath, filePath);
    const directory = await open(dirname(filePath), 'r');
    try {
      await directory.sync();
    } finally {
      await directory.close();
    }
  } catch (error) {
    await rm(tempPath, { force: true }).catch(() => undefined);
    throw error;
  }
}

export class JsonlOrganJournal {
  constructor(private readonly filePath: string) {}

  async verify(): Promise<JournalVerification> { return cachedVerifiedJournal(this.filePath); }

  async readRecords(): Promise<readonly JournalRecord[]> {
    const key = await verifiedJournalCacheKey(this.filePath);
    const cached = verifiedJournals.get(this.filePath);
    if (cached !== undefined && cached.key === key) {
      const result = await cached.pending;
      if (!result.valid) throw new JournalIntegrityError(result.error ?? 'journal is invalid');
      return result.records;
    }
    const raw = await readFile(this.filePath, 'utf8').catch((error: unknown) =>
      (error as { code?: string }).code === 'ENOENT' ? '' : Promise.reject(error),
    );
    if (!raw.trim()) return [];
    return raw.trimEnd().split('\n').map((line) => JSON.parse(line) as JournalRecord);
  }

  async recover(): Promise<JournalVerification> {
    const lock = await acquireLock(this.filePath);
    try {
      const raw = await readFile(this.filePath, 'utf8').catch((error: unknown) => (error as { code?: string }).code === 'ENOENT' ? '' : Promise.reject(error));
      const recovered = recoverCommittedContent(raw);
      const verification = parse(recovered.content);
      if (!verification.valid) throw new JournalIntegrityError(verification.error ?? 'journal is invalid');
      if (recovered.truncated) await replaceFileDurably(this.filePath, recovered.content);
      await rememberVerifiedJournalState(this.filePath, verification);
      return verification;
    } finally {
      await releaseLock(lock);
    }
  }

  async findByCommitId(commitId: string): Promise<JournalRecord | null> {
    validateCommitId(commitId);
    const records = await this.readRecords();
    return records.find((record) => record.commitId === commitId) ?? null;
  }

  async append(input: JournalAppendInput): Promise<JournalRecord> {
    return this.transaction(() => input, async (transactionInput, append) => append(transactionInput));
  }

  async transaction<T, R>(
    read: (context: JournalTransactionContext) => T | Promise<T>,
    apply: (input: T, append: (input: JournalAppendInput) => Promise<JournalRecord>) => Promise<R>,
  ): Promise<R> {
    const lock = await acquireLock(this.filePath);
    try {
      let verification = await cachedVerifiedJournal(this.filePath);
      if (!verification.valid) throw new JournalIntegrityError(verification.error ?? 'journal is invalid');
      const input = await read({ records: verification.records });
      return await apply(input, async (next) => {
        const appended = await this.appendLocked(next, verification);
        verification = appended.verification;
        return appended.record;
      });
    } finally {
      await releaseLock(lock);
    }
  }

  private async appendLocked(
    input: JournalAppendInput,
    verification: JournalVerification,
  ): Promise<{ readonly record: JournalRecord; readonly verification: JournalVerification }> {
    const commitId = input.commitId;
    if (commitId !== undefined) validateCommitId(commitId);
    if (input.kind === 'checkpoint' && input.payload !== undefined) throw new JournalIntegrityError('checkpoint record cannot contain payload');
    if (input.kind === 'event' && input.checkpoint !== undefined) throw new JournalIntegrityError('event record cannot contain checkpoint');
    if (input.kind === 'event' && input.nativeCheckpointEnvelope !== undefined) throw new JournalIntegrityError('event record cannot contain checkpoint envelope');
    if (!verification.valid) throw new JournalIntegrityError(verification.error ?? 'journal is invalid');
    if (commitId !== undefined) {
      const existing = verification.records.find((record) => record.commitId === commitId);
      if (existing) {
        if (existing.commitFactDigest === digestCommitFact(input)) {
          const handle = await open(this.filePath, 'a');
          try {
            await handle.sync();
          } finally {
            await handle.close();
          }
          return { record: existing, verification };
        }
        throw new JournalCommitConflictError(commitId, existing);
      }
    }
    const previous = verification.records.at(-1) ?? null;
    const { kind, scope, memoryScope, memorySource, checkpoint, nativeCheckpointEnvelope, payload } = input;
    assertScopeRef(scope);
    validateMemoryEnvelope({ scope, memoryScope, memorySource });
    const recordWithoutDigest = {
      version: 1 as const,
      seq: (previous?.seq ?? 0) + 1,
      kind,
      scope,
      memoryScope,
      memorySource,
      commitId,
      commitFactDigest: commitId === undefined ? undefined : digestCommitFact(input),
      checkpoint,
      nativeCheckpointEnvelope,
      payload,
      previousRecordDigest: previous?.recordDigest ?? null,
    };
    const checkpoints = new Map<string, Checkpoint>();
    for (const record of verification.records) {
      if (record.kind === 'checkpoint' && record.checkpoint) checkpoints.set(checkpointKey(record.checkpoint), record.checkpoint);
    }
    if (input.kind === 'checkpoint') {
      if (!input.checkpoint) throw new JournalIntegrityError('checkpoint record missing checkpoint');
      assertJournalContract(() => {
        assertEvidenceRef(input.checkpoint!.recoveryStateRef);
        assertSameScope(input.checkpoint!.scope, input.checkpoint!.recoveryStateRef.scope);
        for (const evidenceRef of input.checkpoint!.evidenceRefs) {
          assertEvidenceRef(evidenceRef);
          assertSameScope(input.checkpoint!.scope, evidenceRef.scope);
        }
        assertCheckpointLink(input.checkpoint!, resolveCheckpointPredecessor(input.checkpoint!, checkpoints));
      });
    }
    const record = { ...recordWithoutDigest, recordDigest: digestRecord(recordWithoutDigest) };
    validateRecord(record, previous, checkpoints);
    await mkdir(dirname(this.filePath), { recursive: true });
    const handle = await open(this.filePath, 'a');
    try {
      await handle.writeFile(`${JSON.stringify(record)}\n`);
      await handle.sync();
    } finally {
      await handle.close();
    }
    const committedVerification: JournalVerification = {
      valid: true,
      records: [...verification.records, JSON.parse(JSON.stringify(record)) as JournalRecord],
    };
    await rememberVerifiedJournalState(this.filePath, committedVerification);
    return { record, verification: committedVerification };
  }

  async latest(): Promise<JournalRecord | null> { const result = await this.verify(); if (!result.valid) throw new JournalIntegrityError(result.error ?? 'journal is invalid'); return result.records.at(-1) ?? null; }
  async replay(): Promise<readonly JournalRecord[]> { const result = await this.verify(); if (!result.valid) throw new JournalIntegrityError(result.error ?? 'journal is invalid'); return result.records; }

  async replayMemory(scope?: CanonicalMemoryScope): Promise<readonly JournalRecord[]> {
    const records = await this.replay();
    const memoryRecords = records.filter((record) => record.memoryScope !== undefined && record.memorySource !== undefined);
    if (scope === undefined) return memoryRecords;
    return memoryRecords.filter((record) => sameCanonicalMemoryScope(record.memoryScope!, scope));
  }
}

function sameCanonicalMemoryScope(left: CanonicalMemoryScope, right: CanonicalMemoryScope): boolean {
  if (left.namespace !== right.namespace) return false;
  if (left.namespace === 'global' && right.namespace === 'global') return left.globalId === right.globalId;
  if (left.namespace !== 'project' || right.namespace !== 'project') return false;
  return left.projectKey === right.projectKey
    && left.organId.scope === right.organId.scope
    && left.organId.value === right.organId.value
    && left.taskId?.value === right.taskId?.value;
}

function eventRecord(record: JournalRecord): EventRecord {
  if (record.kind !== 'event' || record.payload?.type !== 'event') {
    throw new JournalIntegrityError('event publication journal contains a non-event record');
  }
  return record.payload.event as EventRecord;
}

export function createJsonlEventPublicationJournal(input: {
  readonly filePath: string;
}): EventPublishJournalPort {
  if (!input.filePath.trim()) throw new JournalIntegrityError('event publication journal path is required');
  const journal = new JsonlOrganJournal(input.filePath);

  async function records(): Promise<readonly EventRecord[]> {
    const verification = await journal.verify();
    if (!verification.valid) throw new JournalIntegrityError(verification.error ?? 'event publication journal is invalid');
    return verification.records
      .filter((record) => record.kind === 'event' && record.payload?.type === 'event')
      .map(eventRecord);
  }

  return {
    async appendEvent(input: AppendEventRequest): Promise<EventRecord> {
      return journal.transaction<
        { readonly event: EventRecord; readonly append: boolean },
        EventRecord
      >(({ records: all }) => {
        const existing = all
          .filter((record) => record.kind === 'event' && record.payload?.type === 'event')
          .map(eventRecord)
          .find((record) =>
            record.streamId === input.event.streamId && record.messageId === input.event.messageId);
        if (existing) {
          const expected = {
            ...input.event,
            publisherId: input.publisherId,
            sequence: existing.sequence,
            committedAt: existing.committedAt,
          };
          if (JSON.stringify(existing) !== JSON.stringify(expected)) {
            throw new JournalIntegrityError(`event identity conflicts with committed history: ${input.event.messageId}`);
          }
          return { event: existing, append: false };
        }
        const prior = all
          .filter((record) => record.kind === 'event' && record.payload?.type === 'event')
          .map(eventRecord)
          .filter((record) => record.streamId === input.event.streamId)
          .sort((left, right) => left.sequence - right.sequence);
        return {
          event: {
            ...input.event,
            publisherId: input.publisherId,
            sequence: (prior.at(-1)?.sequence ?? 0) + 1,
            committedAt: new Date().toISOString(),
          },
          append: true,
        };
      }, async (plan, append) => {
        if (!plan.append) return plan.event;
        const appended = await append({
          commitId: `event-publication:${input.event.streamId.length}:${input.event.streamId}:${input.event.messageId}`,
          kind: 'event',
          scope: plan.event.scope,
          payload: {
            type: 'event',
            event: plan.event,
          },
        });
        return eventRecord(appended);
      });
    },

    async readEvents(input: ReadEventsInput): Promise<readonly EventRecord[]> {
      return (await records())
        .filter((record) => record.streamId === input.streamId && record.sequence > input.afterSequence)
        .sort((left, right) => left.sequence - right.sequence)
        .slice(0, input.limit);
    },

    async readEvent(input: ReadEventInput): Promise<EventRecord | null> {
      return (await records()).find((record) =>
        record.streamId === input.streamId && record.messageId === input.messageId) ?? null;
    },
  };
}

export { JsonlTaskPlanRevisionJournal } from './task-plan-revisions.js';
export type { ExecutionPlanRevisionAppendInput, TaskPlanRevisionAppendInput } from './task-plan-revisions.js';
export { JsonlTaskIdentityJournal } from './task-identities.js';
export type { TaskIdentityAppendInput } from './task-identities.js';
export { JsonlOperationCompletionJournal } from './operation-completion.js';
export { JsonlInteractionParentTurnJournal } from './interaction-parent-turn-journal.js';
export {
  EXPLICIT_BRAIN_CHECKPOINT_INTERVAL,
  EXPLICIT_BRAIN_DELTA_ENCODING,
  EXPLICIT_BRAIN_MAX_DELTA_BYTES,
  applyExplicitBrainStateRecord,
  encodeExplicitBrainStateRecord,
  readLatestExplicitBrainStateFromFile,
  scanJournalLinesBackwards,
} from './explicit-brain-state-journal.js';
export type {
  DecodedExplicitBrainStateRecord,
  EncodedExplicitBrainStateRecord,
  ExplicitBrainStateBaseline,
  ExplicitBrainStateCodecOptions,
  ExplicitBrainStateTailRead,
} from './explicit-brain-state-journal.js';
export { createJsonlToolEffectLedgerJournal } from './effect-ledger-recovery.js';
export { OrganJournalTable, type OrganJournalTableOptions } from './table.js';
export type {
  PersistedToolEffectCachedOutput,
  PersistedToolEffectLedgerRecord,
  ToolEffectLedgerAppendInput,
  ToolEffectLedgerJournalPort,
} from './effect-ledger-recovery.js';
