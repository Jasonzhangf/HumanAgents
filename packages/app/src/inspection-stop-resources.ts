import {
  type ActiveTurnBinding,
  type ScopeRef,
  type TaskIdentityScope,
} from '../../contracts/src/index.js';
import { listTaskActiveTurnBindings } from '../../adapters/jsonl/src/active-turn.js';
import { JournalIntegrityError, type JsonlOrganJournal } from '../../adapters/jsonl/src/index.js';
import type {
  InspectionRuntimeResourceReader,
  InspectionStopCaptureSource,
} from '../../runtime/src/agent-loop/inspection-runtime-helpers.js';
import type {
  ReviewedBoundaryRecoveryAssetsPort,
} from '../../runtime/src/agent-loop/reviewed-milestone-boundary.js';
import type { CommittedCheckpointRecord } from '../../runtime/src/checkpoints/ports.js';
import { projectAdmittedTurnIdentityV1 } from '../../runtime/src/context/semantic-history.js';
import type { OperationCompletionJournalPort } from '../../runtime/src/gateway/operation-completion.js';
import {
  createNativeRecoveryAssets,
} from './native-recovery-assets.js';

export interface InspectionStopResourceReaderInput {
  readonly journal: JsonlOrganJournal;
  readonly journalPath: string;
  readonly assetRoot: string;
  readonly completionJournalPath?: string;
  readonly completionJournal?: OperationCompletionJournalPort;
}

function taskIdentityScope(scope: ScopeRef): TaskIdentityScope {
  if (scope.taskId === undefined) {
    throw new JournalIntegrityError('inspection stop resource requires an exact task scope');
  }
  return { organId: scope.organId, taskId: scope.taskId };
}

function sameFullScope(left: ScopeRef, right: ScopeRef): boolean {
  return left.organId.value === right.organId.value
    && left.taskId?.value === right.taskId?.value
    && left.cycleId?.value === right.cycleId?.value
    && left.operationId?.value === right.operationId?.value;
}

/**
 * App-side physical locator for one inspection stop checkpoint. It maps the
 * checkpoint's committed task scope and execution epoch to the exact committed
 * active-turn binding or segment. Recovery, cut, occurrence and business
 * consistency stay with the Runtime helper.
 */
export function createInspectionStopResourceReader(
  input: InspectionStopResourceReaderInput,
): Pick<InspectionRuntimeResourceReader, 'forCheckpoint'> {
  const native = createNativeRecoveryAssets({
    journal: input.journal,
    journalPath: input.journalPath,
    assetRoot: input.assetRoot,
    ...(input.completionJournal === undefined
      ? (input.completionJournalPath === undefined ? {} : { completionJournalPath: input.completionJournalPath })
      : { completionJournal: input.completionJournal }),
  });

  const assets: ReviewedBoundaryRecoveryAssetsPort = {
    readRecoveryAssetsExact: async (receiptRef) => await native.readRecoveryAssetsExact(receiptRef),
  };

  async function forCheckpoint(
    checkpoint: CommittedCheckpointRecord,
  ): Promise<InspectionStopCaptureSource | null> {
    const scope = taskIdentityScope(checkpoint.checkpoint.scope);
    const executionEpoch = checkpoint.checkpoint.executionEpoch;
    const candidates: ActiveTurnBinding[] = [];

    for (const entry of await listTaskActiveTurnBindings({ journal: input.journal, scope })) {
      if (sameFullScope(entry.binding.scope, checkpoint.checkpoint.scope)
        && entry.binding.execution.executionEpoch === executionEpoch) {
        candidates.push(entry.binding);
      }
    }

    if (candidates.length > 1) {
      throw new JournalIntegrityError(
        'inspection stop resource physical binding is ambiguous: multiple candidates for the same task scope and execution epoch',
      );
    }
    if (candidates.length === 0) return null;
    const binding = candidates[0]!;
    const turn = projectAdmittedTurnIdentityV1(binding.admittedTurn);
    const turnId = binding.admittedTurn.turnId;
    const verification = await input.journal.verify();
    if (!verification.valid) {
      throw new JournalIntegrityError(`inspection stop journal verify failed: ${verification.error ?? 'unknown'}`);
    }
    const receiptRecord = verification.records.find((record) =>
      record.kind === 'event'
      && record.payload?.type === 'native-recovery-assets'
      && typeof (record.payload as { readonly turnId?: unknown }).turnId === 'string'
      && (record.payload as { readonly turnId: string }).turnId === turnId
      && typeof record.commitId === 'string');
    if (receiptRecord?.commitId === undefined) {
      return null;
    }
    const readback = await native.readRecoveryAssetsExact(receiptRecord.commitId);
    return {
      turn,
      boundaryId: readback.receipt.boundaryId,
      recoveryAssetsReceiptRef: readback.receipt.commitIdentity,
      assets,
    };
  }

  return { forCheckpoint };
}
