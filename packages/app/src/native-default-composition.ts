import { createHash } from 'node:crypto';
import { createJsonlNativeSaveProgressPort } from '../../adapters/jsonl/src/native-save-progress.js';
import { createNativeBoundarySaveController } from '../../runtime/src/checkpoints/boundary-save.js';
import {
  isNativeSegmentSaveIntentV2,
  type NativeSaveIntent,
  type NativeSaveIntentV1,
  type NativeSavePhase,
  type NativeSavePhaseReceipt,
  type NativeSavePorts,
  type NativeSegmentSaveIntentV2,
} from '../../runtime/src/checkpoints/native-save-contract.js';
import type { CheckpointClosureRecord } from '../../runtime/src/checkpoints/closure.js';
import type {
  ActiveTurnJournalPort,
  ActiveTurnJournalRecord,
  ActiveTurnSegmentJournalPort,
} from '../../runtime/src/context/active-turn-journal.js';
import {
  contextViewIdentityV1,
  historyPublicationIdentityV1,
  projectAdmittedTurnIdentityV1,
} from '../../runtime/src/context/semantic-history.js';
import {
  canonicalJsonStringify,
  scopeDigest,
  type ActiveTurnBinding,
  type CheckpointReceiptRelationshipV1,
  type CheckpointTimeAuthority,
  type CheckpointTimeAuthorityMetadata,
  type PreparedRecoveryCapture,
  type RawContentReadPort,
  type ScopeRef,
} from '../../contracts/src/index.js';
import {
  activeTurnSegmentCommitId,
  type PreparedActiveTurnSegmentCaptureV2,
} from '../../contracts/src/active-turn-segments.js';
import {
  JsonlOrganJournal,
  type JournalRecord,
} from '../../adapters/jsonl/src/index.js';
import {
  createJsonlCheckpointClosurePort,
  createJsonlCheckpointJournal,
  createJsonlSemanticHistoryJournal,
} from './checkpoint-journal.js';
import {
  createNativeRecoveryAssets,
  recoveryAssetsReceiptRef,
  segmentRecoveryAssetsReceiptRef,
} from './native-recovery-assets.js';
import type { OperationCompletionJournalPort } from '../../runtime/src/gateway/operation-completion.js';

function sameScope(left: ScopeRef, right: ScopeRef): boolean {
  const sameId = (
    a: { readonly scope: string; readonly value: string } | undefined,
    b: { readonly scope: string; readonly value: string } | undefined,
  ): boolean => a === undefined ? b === undefined : b !== undefined && a.scope === b.scope && a.value === b.value;
  return sameId(left.organId, right.organId)
    && sameId(left.taskId, right.taskId)
    && sameId(left.cycleId, right.cycleId)
    && sameId(left.operationId, right.operationId);
}

function semanticRecordDigest(value: string): `sha256:${string}` {
  if (!value.trim()) {
    throw new Error(`native semantic record digest is invalid: ${value}`);
  }
  return value as `sha256:${string}`;
}

function closureJournalRecord(
  records: readonly JournalRecord[],
  closureId: string,
): JournalRecord | undefined {
  return records.find((record) => {
    if (record.kind !== 'event' || record.payload?.['kind'] !== 'checkpoint-closure') return false;
    const closure = record.payload['closure'];
    if (typeof closure !== 'object' || closure === null) return false;
    const candidate = closure as { readonly closureId?: unknown; readonly deadEndRef?: unknown };
    return (typeof candidate.closureId === 'string' && candidate.closureId === closureId)
      || (typeof candidate.deadEndRef === 'string' && candidate.deadEndRef === closureId);
  });
}

/**
 * Unified App composition for native boundary saves (V1 original turn and V2 resumed segment).
 */
export function createJsonlNativeTurnSave(input: {
  readonly filePath: string;
  readonly journal: JsonlOrganJournal;
  readonly artifactsRoot: string;
  readonly activeTurnJournal: ActiveTurnJournalPort;
  readonly activeTurnJournalFor?: (turnId: string) => Pick<ActiveTurnJournalPort, 'replay'>;
  readonly segmentJournal?: ActiveTurnSegmentJournalPort;
  /** Actual shared completion port; recovery-assets cold reads resolve real completion truth through it. */
  readonly completionJournal?: OperationCompletionJournalPort;
  readonly rawContent: RawContentReadPort;
  readonly timeAuthority: CheckpointTimeAuthority;
  /** Exact frozen producer capture, selected by the intent's captureRef. */
  readonly readPreparedCapture: (captureRef: string) => Promise<PreparedRecoveryCapture | PreparedActiveTurnSegmentCaptureV2>;
  /** Runtime closure owner supplies the actual closure decision after checkpoint read. */
  readonly prepareClosure: (
    intent: NativeSaveIntent,
    checkpoint: CheckpointReceiptRelationshipV1,
  ) => Promise<CheckpointClosureRecord>;
}) {
  const journal = input.journal;
  const checkpoints = createJsonlCheckpointJournal({ filePath: input.filePath, journal });
  const closures = createJsonlCheckpointClosurePort({ filePath: input.filePath, journal });
  const recovery = createNativeRecoveryAssets({
    journalPath: input.filePath,
    journal,
    assetRoot: input.artifactsRoot,
    ...(input.completionJournal === undefined ? {} : { completionJournal: input.completionJournal }),
  });
  const semantic = createJsonlSemanticHistoryJournal({
    filePath: input.filePath,
    journal,
    artifactsRoot: input.artifactsRoot,
    activeTurnJournal: input.activeTurnJournal,
    ...(input.activeTurnJournalFor === undefined ? {} : { activeTurnJournalFor: input.activeTurnJournalFor }),
    rawContent: input.rawContent,
    timeAuthority: input.timeAuthority,
  });
  const progress = createJsonlNativeSaveProgressPort({ journal });

  async function verifiedRecords(): Promise<readonly JournalRecord[]> {
    return journal.readRecords();
  }

  async function originalBinding(): Promise<ActiveTurnBinding> {
    const records = await input.activeTurnJournal.replay();
    const record = records.find(
      (candidate): candidate is Extract<ActiveTurnJournalRecord, { kind: 'binding-opened' }> =>
        candidate.kind === 'binding-opened',
    );
    if (!record) throw new Error('native turn save requires the actual original binding-opened record');
    return record.binding;
  }

  async function checkpoint(intent: NativeSaveIntent): Promise<CheckpointReceiptRelationshipV1> {
    const relationship = await checkpoints.readNativeCheckpoint({ checkpoint: intent.key.checkpoint });
    if (!relationship) throw new Error('native stage requires the exact committed checkpoint');
    return relationship;
  }

  async function capture(intent: NativeSaveIntent): Promise<{
    readonly prepared: PreparedRecoveryCapture | PreparedActiveTurnSegmentCaptureV2;
    readonly ref: string;
  }> {
    const prepared = await input.readPreparedCapture(intent.recoveryAssets.captureRef);
    if (isNativeSegmentSaveIntentV2(intent)) {
      const segPrepared = prepared as PreparedActiveTurnSegmentCaptureV2;
      if (segPrepared.body.segmentId !== intent.source.opened.segmentId
        || segPrepared.body.cut.pauseId !== intent.key.boundaryId
        || segPrepared.body.binding.execution.runtimeId !== intent.source.opened.binding.execution.runtimeId
        || segPrepared.body.binding.execution.executionEpoch !== intent.source.opened.binding.execution.executionEpoch) {
        throw new Error('native capture does not match the fixed segment source');
      }
      const ref = segmentRecoveryAssetsReceiptRef({
        businessTurnId: intent.key.turn.turnId,
        segmentId: segPrepared.body.segmentId,
        boundaryId: intent.key.boundaryId,
        cut: segPrepared.body.cut,
        captureDigest: `sha256:${createHash('sha256').update(canonicalJsonStringify(segPrepared.body)).digest('hex')}`,
        controlRecordCount: segPrepared.controlRecordCount,
      });
      return { prepared: segPrepared, ref };
    }
    const v1Prepared = prepared as PreparedRecoveryCapture;
    if (v1Prepared.body.binding.admittedTurn.turnId !== intent.key.turn.turnId
      || v1Prepared.body.cut.pauseId !== intent.key.boundaryId
      || !sameScope(v1Prepared.body.binding.scope, intent.key.turn.scopeRef)) {
      throw new Error('native capture does not match the fixed original turn');
    }
    const ref = recoveryAssetsReceiptRef({
      turnId: intent.key.turn.turnId,
      boundaryId: intent.key.boundaryId,
      cut: v1Prepared.body.cut,
      captureDigest: `sha256:${createHash('sha256').update(canonicalJsonStringify(v1Prepared.body)).digest('hex')}`,
      controlRecordCount: v1Prepared.controlRecordCount,
    });
    return { prepared: v1Prepared, ref };
  }

  async function receipt(
    phase: NativeSavePhase,
    intent: NativeSaveIntent,
    record: JournalRecord,
    committedAt: string,
    authority: CheckpointTimeAuthorityMetadata,
  ): Promise<NativeSavePhaseReceipt> {
    if (!record.commitId || !sameScope(record.scope, intent.key.turn.scopeRef)) {
      throw new Error('native phase record identity/scope mismatch');
    }
    return {
      phase,
      commitIdentity: record.commitId,
      journalReceiptRef: `humanagent://journal-record/v1/${await scopeDigest(record.scope)}/${record.seq}/${record.recordDigest.slice('sha256:'.length)}`,
      journalSeq: record.seq,
      recordDigest: record.recordDigest,
      committedAt,
      intentDigest: intent.inputIntentDigest,
      timeAuthority: authority,
    };
  }

  async function exact(phase: NativeSavePhase, intent: NativeSaveIntent): Promise<NativeSavePhaseReceipt | null> {
    if (phase === 'recovery-assets') {
      const selected = await capture(intent);
      const record = (await verifiedRecords()).find((candidate) => candidate.commitId === selected.ref);
      if (!record) return null;
      if (isNativeSegmentSaveIntentV2(intent)) {
        const read = await recovery.readSegmentRecoveryAssetsExact(selected.ref);
        return receipt(phase, intent, record, read.prepared.body.cut.frozenAt, intent.checkpoint.timeAuthority);
      }
      const read = await recovery.readRecoveryAssetsExact(selected.ref);
      return receipt(phase, intent, record, read.prepared.body.cut.frozenAt, intent.checkpoint.timeAuthority);
    }
    if (phase === 'checkpoint') {
      const relationship = await checkpoints.readNativeCheckpoint({ checkpoint: intent.key.checkpoint });
      if (!relationship) return null;
      const record = (await verifiedRecords()).find((candidate) => candidate.commitId === relationship.envelope.identity);
      if (!record) throw new Error('native checkpoint receipt has no Journal record');
      return receipt(phase, intent, record, relationship.envelope.committedAt, relationship.envelope.timeAuthority);
    }
    const relationship = await checkpoint(intent);
    if (phase === 'closure') {
      const closure = await closures.read(intent.closure.closureId);
      if (!closure) return null;
      if (!('closureKind' in closure) || closure.closureKind !== 'checkpoint'
        || closure.checkpointId.value !== intent.key.checkpoint.id.value
        || closure.source !== intent.closure.source
        || closure.summary !== intent.closure.closureSummary
        || closure.evidenceRefs.length !== intent.closure.closureEvidenceRefs.length
        || closure.evidenceRefs.some((e, i) => e.evidenceId.value !== intent.closure.closureEvidenceRefs[i]?.evidenceId.value)) {
        throw new Error('native closure does not match the fixed closure selectors');
      }
      if (!isNativeSegmentSaveIntentV2(intent)) {
        const committed = await checkpoints.readCommitted(intent.key.checkpoint.scope, intent.key.checkpoint.id);
        if (!committed) throw new Error('native closure requires the exact full checkpoint receipt');
        const binding = await checkpoints.readCheckpointRecoveryBinding(intent.key.checkpoint.scope, committed.commitRef);
        if (!binding || !closure.recoveryBinding || binding.turnRecoveryRef !== intent.recoveryAssets.captureRef
          || binding.turnRecoveryRef !== closure.recoveryBinding.turnRecoveryRef) {
          throw new Error('native closure requires the exact physical checkpoint/capture binding');
        }
      }
      const record = closureJournalRecord(await verifiedRecords(), intent.closure.closureId);
      if (!record) throw new Error('native closure has no Journal record');
      return receipt(phase, intent, record, relationship.envelope.committedAt, relationship.envelope.timeAuthority);
    }
    if (phase === 'context-view') {
      const identity = await contextViewIdentityV1({ turn: intent.key.turn, checkpoint: intent.key.checkpoint });
      const body = await semantic.readContextViewByIdentity!({ scope: intent.key.turn.scopeRef, identity });
      if (!body) return null;
      const record = (await verifiedRecords()).find((candidate) => candidate.commitId === identity);
      if (!record) throw new Error('semantic context-view body has no Journal record');
      return receipt(phase, intent, record, body.committedAt, body.timeAuthority);
    }
    const identity = await historyPublicationIdentityV1({ turn: intent.key.turn, checkpoint: intent.key.checkpoint });
    const body = await semantic.readHistoryPublicationByIdentity!({ scope: intent.key.turn.scopeRef, identity });
    if (!body) return null;
    const record = (await verifiedRecords()).find((candidate) => candidate.commitId === identity);
    if (!record) throw new Error('semantic history-publication body has no Journal record');
    return receipt(phase, intent, record, body.committedAt, body.timeAuthority);
  }

  async function commit(phase: NativeSavePhase, intent: NativeSaveIntent): Promise<NativeSavePhaseReceipt> {
    if (phase === 'recovery-assets') {
      const selected = await capture(intent);
      if (isNativeSegmentSaveIntentV2(intent)) {
        await recovery.writeSegmentCapturePhase({
          businessTurnId: intent.key.turn.turnId,
          segmentId: intent.key.segment.segmentId,
          boundaryId: intent.key.boundaryId,
          prepared: selected.prepared as PreparedActiveTurnSegmentCaptureV2,
        });
      } else {
        await recovery.commitCapturePhase({
          turnId: intent.key.turn.turnId,
          boundaryId: intent.key.boundaryId,
          prepared: selected.prepared as PreparedRecoveryCapture,
        });
      }
    } else if (phase === 'checkpoint') {
      await checkpoints.commitNativeCheckpoint({
        ownerId: intent.ownerId,
        checkpoint: intent.checkpoint.checkpoint,
        timeAuthority: input.timeAuthority,
      });
    } else if (phase === 'closure') {
      const closure = await input.prepareClosure(intent, await checkpoint(intent));
      await closures.commit(closure);
    } else if (phase === 'context-view') {
      if (isNativeSegmentSaveIntentV2(intent)) {
        await semantic.commitContextViewV2!({
          ownerId: intent.ownerId,
          accepted: {
            version: 2,
            segment: intent.source,
            checkpoint: await checkpoint(intent),
            acceptance: intent.contextView.acceptance,
            semantics: intent.contextView.semantics,
            adoptedChildren: intent.contextView.adoptedChildren,
            recovery: intent.contextView.recovery,
          },
        });
      } else {
        const binding = await originalBinding();
        await semantic.commitContextView({
          ownerId: intent.ownerId,
          accepted: {
            version: 1,
            admittedTurn: binding.admittedTurn,
            checkpoint: await checkpoint(intent),
            acceptance: intent.contextView.accepted.acceptance,
            semantics: intent.contextView.accepted.semantics,
            adoptedChildren: intent.contextView.accepted.adoptedChildren,
            recovery: intent.contextView.accepted.recovery,
          },
        });
      }
    } else {
      const view = await exact('context-view', intent);
      if (!view) throw new Error('history publication requires an actual context-view receipt');
      const viewRef = {
        identity: await contextViewIdentityV1({ turn: intent.key.turn, checkpoint: intent.key.checkpoint }),
        receipt: {
          phase: 'context-view' as const,
          commitIdentity: view.commitIdentity,
          journalReceiptRef: view.journalReceiptRef,
          journalSeq: view.journalSeq,
          recordDigest: semanticRecordDigest(view.recordDigest),
          committedAt: view.committedAt,
          timeAuthority: view.timeAuthority,
        },
      };
      if (isNativeSegmentSaveIntentV2(intent)) {
        await semantic.commitHistoryPublicationV2!({
          ownerId: intent.ownerId,
          turn: intent.key.turn,
          segment: intent.source,
          checkpoint: await checkpoint(intent),
          contextView: viewRef,
        });
      } else {
        await semantic.commitHistoryPublication({
          ownerId: intent.ownerId,
          turn: intent.key.turn,
          checkpoint: await checkpoint(intent),
          contextView: viewRef,
        });
      }
    }
    const actual = await exact(phase, intent);
    if (!actual) throw new Error(`native ${phase} owner returned without an exact receipt`);
    return actual;
  }

  async function assertSaveIntent(intent: NativeSaveIntent): Promise<void> {
    if (isNativeSegmentSaveIntentV2(intent)) {
      if (!input.segmentJournal) throw new Error('segment save requires segmentJournal');
      const initialSource = await input.segmentJournal.readInitialSegmentSource(intent.key.turn.turnId);
      const opened = (await input.segmentJournal.readSegments(intent.key.turn.turnId))
        .find((record) => record.segmentId === intent.key.segment.segmentId);
      const openedRecord = (await verifiedRecords()).find((record) =>
        record.commitId === activeTurnSegmentCommitId(intent.key.segment.segmentId, 'segment-opened'));
      if (!initialSource || !opened || !openedRecord
        || opened.segmentId !== intent.source.opened.segmentId
        || openedRecord.commitId !== intent.source.openedCommitRef.commitId) {
        throw new Error('native save source does not match the actual original binding and opened segment');
      }
      return;
    }
    const v1: NativeSaveIntentV1 = intent;
    if (v1.recoveryAssets.turnId !== v1.key.turn.turnId || v1.recoveryAssets.boundaryId !== v1.key.boundaryId) {
      throw new Error('native recovery-assets selectors do not match the save key');
    }
    const binding = await originalBinding();
    if (projectAdmittedTurnIdentityV1(binding.admittedTurn).turnId !== v1.key.turn.turnId
      || !sameScope(binding.scope, v1.key.turn.scopeRef)) {
      throw new Error('native save key does not match the actual original admission');
    }
    if (v1.key.checkpoint.id.value !== v1.checkpoint.checkpoint.id.value
      || !sameScope(v1.key.checkpoint.scope, v1.checkpoint.checkpoint.scope)
      || v1.closure.checkpoint.id.value !== v1.key.checkpoint.id.value
      || !sameScope(v1.closure.checkpoint.scope, v1.key.checkpoint.scope)) {
      throw new Error('native checkpoint selectors do not match the save key');
    }
    const relationship = await checkpoints.readNativeCheckpoint({ checkpoint: v1.key.checkpoint });
    if (!relationship) throw new Error('v1 native save requires the exact committed checkpoint before the intent');
    if (relationship.envelope.identity !== v1.contextView.accepted.checkpoint.envelope.identity) {
      throw new Error('v1 accepted view checkpoint does not match the exact committed checkpoint');
    }
    if (binding.admittedTurn.turnId !== v1.contextView.accepted.admittedTurn.turnId
      || binding.admittedTurn.executionEpoch !== v1.contextView.accepted.admittedTurn.executionEpoch) {
      throw new Error('v1 accepted view admitted turn does not match the actual original admission');
    }
    await exact('closure', v1).then((actual) => {
      if (!actual) throw new Error('v1 native save requires the committed canonical bound closure');
    });
  }

  const ports: NativeSavePorts = {
    'recovery-assets': { commit: (intent) => commit('recovery-assets', intent), readExact: (intent) => exact('recovery-assets', intent) },
    checkpoint: { commit: (intent) => commit('checkpoint', intent), readExact: (intent) => exact('checkpoint', intent) },
    closure: { commit: (intent) => commit('closure', intent), readExact: (intent) => exact('closure', intent) },
    'context-view': { commit: (intent) => commit('context-view', intent), readExact: (intent) => exact('context-view', intent) },
    'history-publication': { commit: (intent) => commit('history-publication', intent), readExact: (intent) => exact('history-publication', intent) },
  };
  const controller = createNativeBoundarySaveController(progress, ports);
  return {
    ports,
    progress,
    semantic,
    controller: {
      async run(intent: NativeSaveIntent) {
        await assertSaveIntent(intent);
        return controller.run(intent);
      },
    },
  };
}
