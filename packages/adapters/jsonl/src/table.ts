import type { ScopeRef } from '@humanagent/contracts';
import { JournalCommitConflictError, JournalIntegrityError, type JournalRecord, type JsonlOrganJournal } from './index.js';

export interface OrganJournalTableOptions<T> {
  readonly journal: JsonlOrganJournal;
  readonly recordType: string;
  readonly decode: (record: JournalRecord) => T | undefined;
  readonly encode: (item: T) => Record<string, unknown>;
}

/**
 * Lightweight typed table over the authoritative Organ Journal.
 * Centralizes verify-on-read, record filtering, commitId lookup, and idempotent append.
 */
export class OrganJournalTable<T> {
  constructor(private readonly options: OrganJournalTableOptions<T>) {}

  async verifiedRecords(): Promise<readonly JournalRecord[]> {
    const verification = await this.options.journal.verify();
    if (!verification.valid) {
      throw new JournalIntegrityError(verification.error ?? `corrupt journal for ${this.options.recordType}`);
    }
    return verification.records;
  }

  decodeAll(records: readonly JournalRecord[]): T[] {
    const out: T[] = [];
    for (const record of records) {
      if (record.kind !== 'event' || record.payload?.type !== this.options.recordType) continue;
      const decoded = this.options.decode(record);
      if (decoded !== undefined) out.push(decoded);
    }
    return out;
  }

  async list(): Promise<T[]> {
    return this.decodeAll(await this.verifiedRecords());
  }

  async findByCommitId(commitId: string): Promise<{ readonly record: JournalRecord; readonly item: T } | undefined> {
    const records = await this.verifiedRecords();
    const record = records.find((entry) => entry.commitId === commitId);
    if (!record) return undefined;
    if (record.kind !== 'event' || record.payload?.type !== this.options.recordType) {
      throw new JournalIntegrityError(`commit ${commitId} belongs to another fact`);
    }
    const item = this.options.decode(record);
    if (item === undefined) {
      throw new JournalIntegrityError(`commit ${commitId} failed to decode ${this.options.recordType}`);
    }
    return { record, item };
  }

  async appendIdempotent(input: {
    readonly scope: ScopeRef;
    readonly commitId: string;
    readonly item: T;
    readonly sameItem: (existing: T, candidate: T) => boolean;
    readonly conflictMessage: string;
  }): Promise<T> {
    return this.options.journal.transaction(
      ({ records }) => {
        const existingRecord = records.find((record) => record.commitId === input.commitId);
        if (!existingRecord) return { append: true as const };
        if (existingRecord.kind !== 'event' || existingRecord.payload?.type !== this.options.recordType) {
          throw new JournalCommitConflictError(`commit ${input.commitId} belongs to another fact`, existingRecord);
        }
        const existing = this.options.decode(existingRecord);
        if (existing === undefined || !input.sameItem(existing, input.item)) {
          throw new JournalCommitConflictError(input.conflictMessage, existingRecord);
        }
        return { append: false as const, existing };
      },
      async (plan, append) => {
        if (!plan.append) return plan.existing;
        await append({
          kind: 'event',
          scope: input.scope,
          commitId: input.commitId,
          payload: { type: this.options.recordType, ...this.options.encode(input.item) },
        });
        return input.item;
      },
    );
  }
}
