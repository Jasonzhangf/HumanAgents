import type { CheckpointBoundaryOutcome, DurablePhaseOutcome } from '../../../contracts/src/index.js';
import type { NativeSaveKey } from './native-save-contract.js';

export type NativeBoundarySaveResult =
  | {
      readonly state: 'complete';
      readonly key: NativeSaveKey;
      readonly outcome: CheckpointBoundaryOutcome;
      readonly durablePhases: readonly DurablePhaseOutcome[];
      readonly recoveryResponsibilityRef: string;
      readonly receiptRefs: NativeSaveReceiptRefs;
      /** Native save never decides task success or next-turn admission by itself. */
      readonly readiness: 'pending-owner-facts';
    }
  | {
      readonly state: 'hold';
      readonly reason: 'save-incomplete' | 'progress-unknown';
      readonly key: NativeSaveKey;
      readonly firstErrorRef: string;
      readonly recoveryResponsibilityRef: string;
      readonly durablePhases: readonly DurablePhaseOutcome[];
    };

export interface NativeSaveReceiptRefs {
  readonly recoveryAssets: string;
  readonly checkpoint: string;
  readonly closure: string;
  readonly contextView: string;
  readonly historyPublication: string;
}
