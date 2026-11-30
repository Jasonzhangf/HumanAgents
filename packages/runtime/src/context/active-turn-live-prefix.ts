import type {
  AcceptedTurnEntry,
  ActiveTurnBinding,
  ChildInvocationRecord,
  RawAsset,
  RawContentReadPort,
  RuntimeRequestLifecyclePhase,
  RuntimeRequestRecord,
  ScopeRef,
} from '../../../contracts/src/index.js';
import { RuntimeActiveTurnError } from './active-turn-context.js';
import { foldActiveTurn, type ResolvedActiveTurnCore } from './active-turn-materializer.js';

/**
 * A live read boundary over the committed active-turn projection.
 *
 * The prefix is not a capture. It carries no `pauseId`, `frozenAt` or
 * `producersDrained` field. It names the last committed accepted sequence and
 * the committed control record count that the read observed. A later append
 * never mutates a returned prefix.
 */
export interface ActiveTurnLivePrefixWatermark {
  readonly lastAcceptedSeq: number;
  readonly controlRecordCount: number;
}

/**
 * A typed reference to work the live prefix still owes. Each reference points
 * at an existing request or child-invocation record. There is no second
 * registry and no model outcome is inferred from a pending promise.
 */
export type ActiveTurnProductionObligationRef =
  | {
      readonly kind: 'request';
      readonly requestId: string;
      readonly phase: RuntimeRequestLifecyclePhase;
      /** The segment that still owes this request; empty only for a single-segment turn. */
      readonly segmentId?: string;
    }
  | {
      readonly kind: 'child-invocation';
      readonly invocationId: string;
      readonly phase: 'pending';
      /** The segment that still owes this child invocation. */
      readonly segmentId?: string;
    };

/**
 * The live accepted-prefix shape. `source` is an opaque Runtime segment
 * identity. The initial segment uses the active turn's current turn reference;
 * D-S supplies a resumed-segment identity through the same field.
 */
export interface ActiveTurnLivePrefix {
  readonly kind: 'live-accepted-prefix';
  readonly source: string;
  readonly binding: ActiveTurnBinding;
  readonly initialInput?: RawAsset;
  readonly entries: readonly AcceptedTurnEntry[];
  readonly requests: readonly RuntimeRequestRecord[];
  readonly childInvocations: readonly ChildInvocationRecord[];
  readonly watermark: ActiveTurnLivePrefixWatermark;
  readonly obligations: readonly ActiveTurnProductionObligationRef[];
}

/** The live materialization result, distinguished by its live watermark cut. */
export interface ResolvedLiveAcceptedPrefix extends ResolvedActiveTurnCore {
  readonly kind: 'live-accepted-prefix';
  readonly cut: ActiveTurnLivePrefixWatermark;
}

export function sameActiveTurnScope(left: ScopeRef, right: ScopeRef): boolean {
  return left.organId.value === right.organId.value
    && left.taskId?.value === right.taskId?.value
    && left.cycleId?.value === right.cycleId?.value
    && left.operationId?.value === right.operationId?.value;
}

/**
 * Resolves a live prefix through the shared active-turn folding. It reads the
 * exact raw assets the prefix references and keeps the prefix watermark as the
 * cut. It never closes admission, drains producers or fabricates a capture.
 */
export async function materializeLiveAcceptedPrefix(input: {
  readonly prefix: ActiveTurnLivePrefix;
  readonly rawContent: RawContentReadPort;
}): Promise<ResolvedLiveAcceptedPrefix> {
  const { prefix, rawContent } = input;
  if (!prefix.initialInput) {
    throw new RuntimeActiveTurnError(
      'active-turn.live-prefix.input-missing',
      'live prefix has no committed initial input',
    );
  }
  const core = await foldActiveTurn({
    binding: prefix.binding,
    initialInput: prefix.initialInput,
    entries: prefix.entries,
    requests: prefix.requests,
    childInvocations: prefix.childInvocations,
    cut: prefix.watermark,
    checkpointPath: [],
    completionRefs: [],
    rawContent,
  });
  return { kind: 'live-accepted-prefix', ...core };
}
