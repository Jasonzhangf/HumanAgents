import { isAbsolute } from 'node:path';
import type {
  DraftConfirmation,
  DraftPreviewReceipt,
  DraftRejectClosure,
  DraftRevision,
  DraftRevisionInput,
  ExecutionPolicyDefinition,
  ExplicitInteractionToolActivity,
  ExplicitTurnPartialResult,
  ExplicitTurnEndRequestRelation,
  InteractionRequestKind,
  ProductMessageActor,
  RequirementIntent,
  TaskId,
  TaskFlowBinding,
} from '../../../contracts/src/index.js';
import {
  canonicalJsonStringify,
  validateDraftConfirmation,
  validateDraftPreviewReceipt,
  validateDraftRejectClosure,
  validateProductMessageActor,
  validateExplicitTurnPartialResult,
} from '../../../contracts/src/index.js';
import {
  assertDraftRevisionCurrent,
  allocateRequestNumber,
  createDraftRevision,
  DraftRevisionError,
  refineDraftRevision,
} from '../../../core/src/index.js';
import { ExplicitIntakeError } from './errors.js';

const INTERACTION_REQUEST_KINDS: ReadonlySet<InteractionRequestKind> = new Set([
  'new-task-create',
  'new-task-preview',
  'existing-task-change',
  'status-query',
  'clarification',
  'refinement',
]);

const DRAFT_REQUEST_KINDS: ReadonlySet<InteractionRequestKind> = new Set([
  'new-task-preview',
  'new-task-create',
  'existing-task-change',
  'refinement',
]);

/**
 * Durable store for the explicit-intake snapshot. The host already persists the
 * same snapshot inside its `explicit-brain.state` record (`intake:
 * exportState()`), so this port is the narrow boundary a host wires to that
 * existing journal. It stores the existing ExplicitIntakeState shape; it does
 * not define a second journal format.
 */
export interface ExplicitIntakeJournalPort {
  save(state: ExplicitIntakeState): void;
  load(): ExplicitIntakeState | undefined;
}

export type InteractionId = string;
export type ExplicitInteractionState =
  | 'received'
  | 'matching'
  | 'status-checking'
  | 'awaiting-intent'
  | 'awaiting-clarification'
  | 'awaiting-confirmation'
  | 'confirmed'
  | 'dispatched'
  | 'answered'
  | 'status-only'
  | 'partial'
  | 'rejected';

const TERMINAL_INTERACTION_STATES: ReadonlySet<ExplicitInteractionState> = new Set([
  'confirmed',
  'dispatched',
  'answered',
  'status-only',
  'rejected',
]);

/**
 * The resolved conversation project target carried by an explicit input. The
 * app's input entry resolves the requested workspace through the config owner,
 * so the intake only stores the canonical identity and never re-derives paths.
 * Absence means the conversation targets the serve-bound default workspace.
 */
export interface ExplicitInputWorkspace {
  readonly workspaceCwd: string;
  readonly projectKey: string;
}

export interface ExplicitInput {
  readonly sourceRef: string;
  readonly rawInput: string;
  readonly channel: 'business' | 'control';
  readonly controlCommand?: 'steer' | 'stop' | 'revoke-permission';
  /** Stable idempotency for a real client submission; absent keeps legacy receive semantics. */
  readonly idempotencyKey?: string;
  /** Topic that owns this input. Stable-key submissions must bind it explicitly. */
  readonly topicRef?: string;
  /**
   * Typed creation/query identity carried from the real entry point. A
   * `new-task-preview` must never be collapsed into a generic status query;
   * only the final `new-task-create` submit authorizes a new task.
   */
  readonly requestKind?: InteractionRequestKind;
  readonly occurredAt?: string;
  /**
   * Resolved project target for this conversation. When present the explicit
   * brain treats this project directory as the project context of the input;
   * when absent the conversation targets the serve-bound default workspace.
   */
  readonly workspace?: ExplicitInputWorkspace;
  /**
   * Owner-decoded actor for this input. The real HTTP entry derives a human
   * actor from the verified product principal and never accepts it from the
   * client; legacy or unauthenticated callers leave it absent. Absence stays
   * absent on disk so an old interaction is never rewritten as human.
   */
  readonly actor?: ProductMessageActor;
}

export interface MatchedTask {
  readonly taskId: TaskId;
  readonly relation: 'current' | 'related' | 'historical';
  readonly status: string;
}

export interface MatchResult {
  readonly normalizedInput: string;
  readonly matchedTasks: readonly MatchedTask[];
  readonly knownFacts: readonly string[];
}

export interface RequirementDraft {
  readonly draftId: string;
  readonly inputRevision: number;
  readonly sourceRef: string;
  readonly normalizedInput: string;
  readonly matchedTasks: readonly MatchedTask[];
  readonly knownFacts: readonly string[];
  readonly proposedIntent: RequirementIntent;
  readonly proposal: string;
  readonly decisionRefs: readonly string[];
  readonly state: ExplicitInteractionState;
}

export interface Proposal {
  readonly proposedIntent: RequirementIntent;
  readonly proposal: string;
  readonly decisionRefs?: readonly string[];
}

export type ExplicitInteractionStepKind =
  | 'request.dispatching'
  | 'request.dispatched'
  | 'response.reasoning'
  | 'response.streaming'
  | 'tool.started'
  | 'tool.finished'
  | 'helper.dispatched'
  | 'helper.request'
  | 'helper.response'
  | 'helper.accepted'
  | 'request.settled'
  | 'turn.completed';

export interface ExplicitInteractionStepInput {
  readonly kind: ExplicitInteractionStepKind;
  readonly summary: string;
  readonly unprojected?: boolean;
  readonly requestId?: string;
  readonly turnId?: string;
  readonly helperCallId?: string;
  readonly tool?: ExplicitInteractionToolActivity;
}

export interface ExplicitInteractionStep extends ExplicitInteractionStepInput {
  readonly seq: number;
  readonly occurredAt: string;
}

export interface ExplicitInteractionFailureRecord {
  readonly code: string;
  readonly message: string;
  readonly summary: string;
  readonly checkpointRef?: string;
  readonly occurredAt: string;
}

export interface ExplicitInteractionRoundOutcome {
  readonly outcome: 'failed' | 'partial' | 'answered' | 'status-only';
  readonly summary: string;
  readonly code?: string;
  readonly checkpointRef?: string;
  readonly recordedAt: string;
}

export interface ExplicitInteractionSnapshot {
  readonly interactionId: InteractionId;
  readonly inputRevision: number;
  readonly requestNumber?: number;
  readonly state: ExplicitInteractionState;
  readonly sourceRef: string;
  readonly rawInput: string;
  readonly requestKind?: InteractionRequestKind;
  readonly occurredAt?: string;
  readonly actor?: ProductMessageActor;
  readonly workspace?: ExplicitInputWorkspace;
  readonly owner: 'explicit-intake' | 'human' | 'runtime-coordinator';
  readonly nextAction: string;
  readonly condition?: string;
  readonly reason?: string;
  readonly partial?: ExplicitInteractionPartial;
  readonly failure?: ExplicitInteractionFailureRecord;
  readonly roundHistory?: readonly ExplicitInteractionRoundOutcome[];
  readonly roundCheckpointRef?: string;
  readonly reply?: string;
  readonly clarifications?: readonly ClarificationExchange[];
  readonly draft?: RequirementDraft;
  readonly revision?: DraftRevision;
  readonly preview?: DraftPreviewReceipt;
  readonly confirmations?: readonly DraftConfirmation[];
  readonly rejections?: readonly DraftRejectClosure[];
  readonly confirmation?: ConfirmedRequirementDraft;
  readonly steps: readonly ExplicitInteractionStep[];
  readonly history: readonly ExplicitInteractionState[];
  readonly requestRelation?: ExplicitInteractionRequestRelation;
}

export type ExplicitInteractionRequestRelation =
  | { readonly kind: 'new' }
  | {
      readonly kind: 'continue';
      readonly candidateId: string;
      readonly candidateKind: 'previous' | 'historical';
      readonly targetInteractionId: InteractionId;
      readonly taskId?: string;
      readonly requestId?: string;
    };

export interface ClarificationExchange {
  readonly question: string;
  readonly options?: readonly string[];
  readonly answer?: string;
}

export interface ConfirmRequirementDraft {
  readonly draftId: string;
  /**
   * The interaction this confirmation is addressed to. The HTTP route carries
   * it in the path, so an addressed confirmation must name the draft that
   * interaction currently owns. It is optional only for direct in-process
   * callers that confirm a draft they already hold.
   */
  readonly interactionId?: InteractionId;
  readonly inputRevision: number;
  readonly confirmationRef: string;
  readonly confirmedBy: string;
  readonly confirmedAt: string;
  readonly payloadRef: string;
}

export interface ConfirmedRequirementDraft {
  readonly interactionId: InteractionId;
  readonly draftId: string;
  readonly inputRevision: number;
  readonly normalizedInput: string;
  readonly intent: RequirementIntent;
  readonly taskRef?: TaskId;
  readonly payloadRef: string;
  readonly confirmationRef: string;
  readonly confirmedBy: string;
  readonly confirmedAt: string;
}

export interface StatusQueryReceipt {
  readonly kind: 'status-only';
  readonly interactionId: InteractionId;
  readonly owner: 'explicit-intake';
  readonly nextAction: 'present-status';
}

/** A typed, durable recovery handle for an explicit turn that exhausted format correction. */
export interface ExplicitInteractionPartial extends ExplicitTurnPartialResult {
  readonly resumed?: boolean;
}

export interface ExplicitIntakeState {
  readonly nextInteractionSeq: number;
  readonly nextDraftSeq: number;
  readonly nextRequestNumber?: number;
  readonly interactions: readonly ExplicitInteractionRecordState[];
}

interface ExplicitInteractionRecordState {
  readonly interactionId: InteractionId;
  readonly requestNumber?: number;
  readonly inputRevision: number;
  readonly sourceRef: string;
  readonly rawInput: string;
  readonly requestKind?: InteractionRequestKind;
  readonly occurredAt?: string;
  readonly actor?: ProductMessageActor;
  readonly workspace?: ExplicitInputWorkspace;
  readonly idempotency?: ExplicitInteractionIdempotency;
  readonly state: ExplicitInteractionState;
  readonly owner: 'explicit-intake' | 'human' | 'runtime-coordinator';
  readonly nextAction: string;
  readonly condition?: string;
  readonly reason?: string;
  readonly partial?: ExplicitInteractionPartial;
  readonly failure?: ExplicitInteractionFailureRecord;
  readonly roundHistory?: readonly ExplicitInteractionRoundOutcome[];
  readonly roundCheckpointRef?: string;
  readonly reply?: string;
  readonly clarifications?: readonly ClarificationExchange[];
  readonly draft?: RequirementDraft;
  readonly revision?: DraftRevision;
  readonly preview?: DraftPreviewReceipt;
  readonly confirmations?: readonly DraftConfirmation[];
  readonly rejections?: readonly DraftRejectClosure[];
  readonly revisionEdits?: readonly RevisionEditRecord[];
  readonly confirmation?: ConfirmedRequirementDraft;
  readonly steps: readonly ExplicitInteractionStep[];
  readonly history: readonly ExplicitInteractionState[];
  readonly requestRelation?: ExplicitInteractionRequestRelation;
}

interface InteractionRecord {
  readonly interactionId: InteractionId;
  requestNumber?: number;
  readonly inputRevision: number;
  readonly sourceRef: string;
  readonly rawInput: string;
  readonly requestKind?: InteractionRequestKind;
  readonly occurredAt?: string;
  readonly actor?: ProductMessageActor;
  readonly workspace?: ExplicitInputWorkspace;
  readonly idempotency?: ExplicitInteractionIdempotency;
  state: ExplicitInteractionState;
  owner: 'explicit-intake' | 'human' | 'runtime-coordinator';
  nextAction: string;
  condition?: string;
  reason?: string;
  partial?: ExplicitInteractionPartial;
  failure?: ExplicitInteractionFailureRecord;
  roundHistory?: ExplicitInteractionRoundOutcome[];
  roundCheckpointRef?: string;
  reply?: string;
  clarifications?: ClarificationExchange[];
  draft?: RequirementDraft;
  revision?: DraftRevision;
  preview?: DraftPreviewReceipt;
  confirmations?: DraftConfirmation[];
  rejections?: DraftRejectClosure[];
  revisionEdits?: RevisionEditRecord[];
  confirmation?: ConfirmedRequirementDraft;
  steps: ExplicitInteractionStep[];
  readonly history: ExplicitInteractionState[];
  requestRelation?: ExplicitInteractionRequestRelation;
}

interface ExplicitInteractionIdempotency {
  readonly key: string;
  readonly requestDigest: string;
  readonly userRef: string;
  readonly workspaceRef: string;
  readonly topicRef: string;
}

interface RevisionEditRecord {
  readonly idempotencyKey: string;
  readonly requestDigest: string;
  readonly revision: DraftRevision;
}

function revisionEditRequestDigest(input: DraftRevisionInput): string {
  return canonicalJsonStringify(input);
}

/**
 * Structured intent for the typed draft boundary. The real entry point (UI/API)
 * supplies this after normalization; intake turns it into an immutable
 * {@link DraftRevision} through the core invariant module.
 */
export interface DraftIntent {
  readonly title?: string;
  readonly goal: string;
  readonly scope: string;
  readonly constraints?: readonly string[];
  readonly deliverables?: readonly string[];
  readonly normalizedInput: string;
  readonly proposedIntent: RequirementIntent;
  readonly proposal: string;
  readonly matchedTasks?: readonly MatchedTask[];
  readonly knownFacts?: readonly string[];
  readonly decisionRefs?: readonly string[];
  readonly executionPolicy?: ExecutionPolicyDefinition;
  readonly executionControlRef?: string;
  readonly taskFlow?: TaskFlowBinding;
}

export interface ConfirmDraftRevisionInput {
  readonly interactionId: InteractionId;
  readonly draftId: string;
  readonly draftRevisionVersion: number;
  readonly draftRevisionHash: string;
  readonly confirmationRef: string;
  readonly confirmedBy: string;
  readonly confirmedAt: string;
  readonly payloadRef: string;
}

export interface RejectDraftInput {
  readonly interactionId: InteractionId;
  readonly reason: string;
  readonly rejectionId?: string;
  readonly closedAt?: string;
}

export class ExplicitIntake {
  private readonly interactions = new Map<InteractionId, InteractionRecord>();
  private readonly draftInteractions = new Map<string, InteractionId>();
  private nextInteractionSeq = 1;
  private nextDraftSeq = 1;
  private nextRequestNumber = 1;

  constructor(
    private readonly journal?: ExplicitIntakeJournalPort,
    private readonly now: () => Date = () => new Date(),
  ) {
    const restored = journal?.load();
    if (restored) this.restoreState(restored);
  }

  exportState(): ExplicitIntakeState {
    return {
      nextInteractionSeq: this.nextInteractionSeq,
      nextDraftSeq: this.nextDraftSeq,
      nextRequestNumber: this.nextRequestNumber,
      interactions: [...this.interactions.values()].map((interaction) => structuredClone(interaction)),
    };
  }

  snapshotInteractionRecord(interactionId: InteractionId): ExplicitInteractionSnapshot | undefined {
    const existing = this.interactions.get(interactionId);
    return existing === undefined ? undefined : structuredClone(existing);
  }

  restoreInteractionRecord(interactionId: InteractionId, snapshot: ExplicitInteractionSnapshot | undefined): void {
    const current = this.interactions.get(interactionId);
    if (current?.draft) this.draftInteractions.delete(current.draft.draftId);
    if (snapshot === undefined) {
      this.interactions.delete(interactionId);
      return;
    }
    const restored = structuredClone(snapshot) as InteractionRecord;
    if (!Array.isArray(restored.steps)) restored.steps = [];
    this.interactions.set(interactionId, restored);
    if (restored.draft) this.draftInteractions.set(restored.draft.draftId, restored.interactionId);
  }

  restoreState(state: ExplicitIntakeState): void {
    this.interactions.clear();
    this.draftInteractions.clear();
    this.nextInteractionSeq = state.nextInteractionSeq;
    this.nextDraftSeq = state.nextDraftSeq;
    this.nextRequestNumber = state.nextRequestNumber ?? 1;
    for (const input of state.interactions) {
      const interaction = structuredClone(input) as InteractionRecord;
      if (!Array.isArray(interaction.steps)) interaction.steps = [];
      this.interactions.set(interaction.interactionId, interaction);
      if (interaction.draft) this.draftInteractions.set(interaction.draft.draftId, interaction.interactionId);
      if (interaction.revision) this.draftInteractions.set(interaction.revision.draftId, interaction.interactionId);
    }
  }

  private persist(): void {
    this.journal?.save(this.exportState());
  }

  async receive(input: ExplicitInput, inputRevision = 1): Promise<InteractionId> {
    if (input.channel !== 'business') {
      throw new ExplicitIntakeError(
        'control-channel-required',
        `${input.controlCommand ?? 'control command'} must use the control channel`,
        {
          owner: 'explicit-intake',
          nextAction: 'route-to-control-channel',
          condition: 'business-channel-only',
        },
      );
    }
    if (!input.sourceRef || !input.sourceRef.trim() || !input.rawInput || !input.rawInput.trim()) {
      throw new ExplicitIntakeError(
        'input-required',
        'explicit input requires a source and raw input',
        {
          owner: 'explicit-intake',
          nextAction: 'request-complete-input',
          condition: 'non-empty-source-and-input',
        },
      );
    }
    if (!Number.isSafeInteger(inputRevision) || inputRevision < 1) {
      throw new ExplicitIntakeError(
        'input-revision-invalid',
        'explicit input revision must be a positive safe integer',
        {
          owner: 'explicit-intake',
          nextAction: 'provide-the-current-input-revision',
          condition: 'positive-input-revision',
        },
      );
    }
    if (input.requestKind !== undefined && !INTERACTION_REQUEST_KINDS.has(input.requestKind)) {
      throw new ExplicitIntakeError(
        'invalid-request-kind',
        'explicit input requestKind must be one of the typed interaction request kinds',
        {
          owner: 'explicit-intake',
          nextAction: 'provide-a-typed-request-kind',
          condition: 'typed-request-kind',
        },
      );
    }
    if (input.workspace !== undefined) {
      if (!isAbsolute(input.workspace.workspaceCwd) || !input.workspace.workspaceCwd.trim()
        || !input.workspace.projectKey || !input.workspace.projectKey.trim()) {
        throw new ExplicitIntakeError(
          'workspace-invalid',
          'explicit input workspace must carry an absolute workspace and a non-empty project key',
          {
            owner: 'explicit-intake',
            nextAction: 'provide-a-resolved-workspace-target',
            condition: 'resolved-workspace-with-project-key',
          },
        );
      }
    }
    if (input.actor !== undefined) {
      try {
        validateProductMessageActor(input.actor);
      } catch (error) {
        throw new ExplicitIntakeError(
          'actor-invalid',
          error instanceof Error ? error.message : String(error),
          {
            owner: 'explicit-intake',
            nextAction: 'provide-an-owner-decoded-actor',
            condition: 'decoded-actor-with-real-source',
            cause: error,
          },
        );
      }
    }

    const idempotencyKey = input.idempotencyKey?.trim();
    const topicRef = input.topicRef?.trim();
    const idempotencyUserRef = input.actor?.kind === 'human' ? input.actor.sourceRef : undefined;
    if (input.idempotencyKey !== undefined
      && (!idempotencyKey || !topicRef || !idempotencyUserRef || input.workspace === undefined)) {
      throw new ExplicitIntakeError(
        'idempotency-scope-incomplete',
        'a stable receive key requires the submitting user, workspace and Topic',
        {
          owner: 'explicit-intake',
          nextAction: 'provide-the-verified-user-workspace-and-topic',
          condition: 'complete-idempotency-scope',
        },
      );
    }
    if (idempotencyKey !== undefined && topicRef !== undefined) {
      const requestDigest = canonicalJsonStringify({
        inputRevision,
        sourceRef: input.sourceRef,
        rawInput: input.rawInput,
        requestKind: input.requestKind,
      });
      const userRef = idempotencyUserRef;
      const workspaceRef = canonicalJsonStringify(input.workspace);
      const existing = [...this.interactions.values()].find((interaction) =>
        interaction.idempotency?.key === idempotencyKey
        && interaction.idempotency.userRef === userRef
        && interaction.idempotency.workspaceRef === workspaceRef
        && interaction.idempotency.topicRef === topicRef);
      if (existing !== undefined) {
        if (existing.idempotency!.requestDigest !== requestDigest) {
          throw new ExplicitIntakeError(
            'idempotency-conflict',
            'the stable receive key was already accepted with different content',
            {
              owner: 'explicit-intake',
              nextAction: 'reuse-the-original-content-or-provide-a-new-stable-key',
              condition: `interaction-${existing.interactionId}-owns-idempotency-key`,
            },
          );
        }
        return existing.interactionId;
      }
    }

    const interactionId = `interaction-${this.nextInteractionSeq}`;
    const occurredAt = input.occurredAt ?? this.now().toISOString();
    const idempotency = idempotencyKey === undefined || topicRef === undefined ? undefined : {
      key: idempotencyKey,
      requestDigest: canonicalJsonStringify({
        inputRevision,
        sourceRef: input.sourceRef,
        rawInput: input.rawInput,
        requestKind: input.requestKind,
      }),
      userRef: idempotencyUserRef!,
      workspaceRef: canonicalJsonStringify(input.workspace),
      topicRef,
    };
    this.persistMutation(() => {
      this.nextInteractionSeq += 1;
      this.interactions.set(interactionId, {
        interactionId,
        inputRevision,
        sourceRef: input.sourceRef,
        rawInput: input.rawInput,
        ...(input.requestKind === undefined ? {} : { requestKind: input.requestKind }),
        occurredAt,
        ...(input.workspace === undefined ? {} : { workspace: input.workspace }),
        ...(idempotency === undefined ? {} : { idempotency }),
        ...(input.actor === undefined ? {} : { actor: input.actor }),
        state: 'received',
        owner: 'explicit-intake',
        nextAction: 'start-matching',
        condition: 'matching-requested',
        steps: [],
        history: ['received'],
      });
    });
    return interactionId;
  }

  async inspect(input: InteractionId): Promise<ExplicitInteractionSnapshot> {
    const interaction = this.requireInteraction(input);
    return structuredClone({
      interactionId: interaction.interactionId,
      inputRevision: interaction.inputRevision,
      requestNumber: interaction.requestNumber,
      state: interaction.state,
      sourceRef: interaction.sourceRef,
      rawInput: interaction.rawInput,
      requestKind: interaction.requestKind,
      occurredAt: interaction.occurredAt,
      actor: interaction.actor,
      workspace: interaction.workspace,
      owner: interaction.owner,
      nextAction: interaction.nextAction,
      condition: interaction.condition,
      reason: interaction.reason,
      partial: interaction.partial,
      failure: interaction.failure,
      roundHistory: interaction.roundHistory,
      roundCheckpointRef: interaction.roundCheckpointRef,
      reply: interaction.reply,
      clarifications: interaction.clarifications,
      draft: interaction.draft,
      revision: interaction.revision,
      preview: interaction.preview,
      confirmations: interaction.confirmations,
      rejections: interaction.rejections,
      confirmation: interaction.confirmation,
      steps: interaction.steps,
      history: interaction.history,
      requestRelation: interaction.requestRelation,
    });
  }

  recordRequestRelation(
    input: InteractionId,
    choice: Extract<ExplicitTurnEndRequestRelation, { readonly kind: 'continue' }>,
    target: {
      readonly candidateKind: 'previous' | 'historical';
      readonly targetInteractionId: InteractionId;
      readonly taskId?: string;
      readonly requestId?: string;
    },
  ): ExplicitInteractionRequestRelation {
    const interaction = this.requireState(input, ['matching'], 'record request relation');
    const relation: ExplicitInteractionRequestRelation = {
      kind: 'continue',
      candidateId: choice.candidateId,
      candidateKind: target.candidateKind,
      targetInteractionId: target.targetInteractionId,
      ...(target.taskId === undefined ? {} : { taskId: target.taskId }),
      ...(target.requestId === undefined ? {} : { requestId: target.requestId }),
    };
    this.persistMutation(() => {
      interaction.requestRelation = relation;
    });
    return relation;
  }

  recordNewRequestRelation(input: InteractionId): ExplicitInteractionRequestRelation {
    const interaction = this.requireState(input, ['matching'], 'record request relation');
    const relation: ExplicitInteractionRequestRelation = { kind: 'new' };
    this.persistMutation(() => {
      interaction.requestRelation = relation;
    });
    return relation;
  }

  /**
   * Record one live explicit-brain step for the owning interaction. The
   * sequence and occurrence time come from the intake's own store and clock;
   * the caller only supplies the real lifecycle kind, human-readable summary
   * and the identity it actually observed.
   */
  recordStep(interactionId: InteractionId, step: ExplicitInteractionStepInput): ExplicitInteractionStep {
    const interaction = this.requireInteraction(interactionId);
    const recorded: ExplicitInteractionStep = {
      ...step,
      seq: interaction.steps.length + 1,
      occurredAt: this.now().toISOString(),
    };
    this.persistMutation(() => {
      interaction.steps.push(recorded);
    });
    return recorded;
  }

  inputRevision(input: InteractionId): number {
    return this.requireInteraction(input).inputRevision;
  }

  beginMatchingSync(input: InteractionId): void {
    const interaction = this.requireState(input, ['received'], 'begin matching');
    this.transition(interaction, 'matching', 'explicit-intake', 'inspect-candidates', 'task-match-available', (candidate) => {
      candidate.failure = undefined;
      candidate.roundCheckpointRef = undefined;
    });
  }

  async beginMatching(input: InteractionId): Promise<void> {
    this.beginMatchingSync(input);
  }

  recordMatch(input: InteractionId, result: MatchResult): void {
    const interaction = this.requireState(input, ['matching'], 'record match');
    if (!result.normalizedInput || !result.normalizedInput.trim()) {
      throw this.invalidState('record match', 'normalized input is required', 'request-normalized-input');
    }
    const draft: RequirementDraft = {
      draftId: `draft-${this.nextDraftSeq}`,
      inputRevision: interaction.inputRevision,
      sourceRef: interaction.sourceRef,
      normalizedInput: result.normalizedInput,
      matchedTasks: [...result.matchedTasks],
      knownFacts: [...result.knownFacts],
      proposedIntent: 'create',
      proposal: '',
      decisionRefs: [],
      state: 'awaiting-intent',
    };
    this.transition(interaction, 'awaiting-intent', 'explicit-intake', 'ask-intent', 'user-intent-choice', (candidate) => {
      candidate.draft = draft;
      this.nextDraftSeq += 1;
      this.draftInteractions.set(draft.draftId, candidate.interactionId);
    });
  }

  beginStatusCheck(input: InteractionId): void {
    const interaction = this.requireState(input, ['matching', 'awaiting-intent'], 'begin status check');
    this.transition(interaction, 'status-checking', 'explicit-intake', 'read-status', 'status-projection-available');
  }

  completeStatusOnly(input: InteractionId, answer?: string): StatusQueryReceipt {
    const interaction = this.requireState(input, ['status-checking'], 'complete status query');
    if (answer !== undefined) {
      if (!answer.trim()) throw this.invalidState('complete status query', 'status answer is required', 'provide-status-answer');
    }
    this.transition(interaction, 'status-only', 'explicit-intake', 'present-status', undefined, (candidate) => {
      if (answer !== undefined) candidate.reply = answer;
      candidate.failure = undefined;
      candidate.roundHistory = [
        ...(candidate.roundHistory ?? []),
        {
          outcome: 'status-only',
          summary: answer?.trim() || candidate.reply?.trim() || '状态核对已完成',
          recordedAt: this.now().toISOString(),
        },
      ];
      this.assignRequestNumberFor(candidate);
    });
    return {
      kind: 'status-only',
      interactionId: interaction.interactionId,
      owner: 'explicit-intake',
      nextAction: 'present-status',
    };
  }

  /**
   * Terminal state for a general question the explicit brain answered directly.
   * The answer ends the interaction without creating a requirement draft,
   * revision, envelope, task or subscription. It is reachable only from
   * `matching`, so a status query (`status-checking`) and a requirement draft
   * (`awaiting-intent`/`awaiting-confirmation`) keep their own paths.
   */
  completeAnswer(input: InteractionId, answer: string): void {
    const interaction = this.requireState(input, ['matching'], 'complete answer');
    if (!answer || !answer.trim()) {
      throw this.invalidState('complete answer', 'answer is required', 'provide-answer');
    }
    this.transition(interaction, 'answered', 'explicit-intake', 'present-answer', undefined, (candidate) => {
      candidate.reply = answer;
      candidate.failure = undefined;
      candidate.roundHistory = [
        ...(candidate.roundHistory ?? []),
        {
          outcome: 'answered',
          summary: answer,
          recordedAt: this.now().toISOString(),
        },
      ];
      this.assignRequestNumberFor(candidate);
    });
  }

  recordPartial(input: InteractionId, partial: ExplicitInteractionPartial): void {
    const interaction = this.requireState(input, ['matching'], 'record partial turn');
    validateExplicitTurnPartialResult(partial);
    if (partial.interactionId !== interaction.interactionId || partial.inputRevision !== interaction.inputRevision) {
      throw this.invalidState('record partial turn', 'partial belongs to a different interaction revision', 'provide-typed-partial-fact');
    }
    this.transition(interaction, 'partial', 'explicit-intake', 'continue-partial-turn', 'partial-turn-recovery-available', (candidate) => {
      candidate.partial = partial;
      candidate.failure = undefined;
      candidate.reply = undefined;
      candidate.roundHistory = [
        ...(candidate.roundHistory ?? []),
        {
          outcome: 'partial',
          summary: partial.userMessage,
          recordedAt: this.now().toISOString(),
        },
      ];
    });
  }

  /** Record a failed interpretation attempt's durable summary and optional journal checkpoint while keeping `matching` recoverable for retry. */
  recordFailure(input: InteractionId, failure: {
    readonly code: string;
    readonly message: string;
    readonly summary: string;
    readonly checkpointRef?: string;
  }): ExplicitInteractionFailureRecord {
    const interaction = this.requireInteraction(input);
    const occurredAt = this.now().toISOString();
    const record: ExplicitInteractionFailureRecord = {
      code: failure.code,
      message: failure.message,
      summary: failure.summary,
      ...(failure.checkpointRef === undefined ? {} : { checkpointRef: failure.checkpointRef }),
      occurredAt,
    };
    this.persistMutation(() => {
      interaction.failure = record;
      interaction.roundCheckpointRef = failure.checkpointRef;
      interaction.roundHistory = [
        ...(interaction.roundHistory ?? []),
        {
          outcome: 'failed',
          summary: failure.summary,
          code: failure.code,
          ...(failure.checkpointRef === undefined ? {} : { checkpointRef: failure.checkpointRef }),
          recordedAt: occurredAt,
        },
      ];
    });
    return structuredClone(record);
  }

  /** Clear active turn failure before starting a fresh attempt while preserving historical roundHistory. */
  clearActiveFailure(input: InteractionId): boolean {
    const interaction = this.requireInteraction(input);
    if (interaction.failure === undefined && interaction.roundCheckpointRef === undefined) return false;
    this.persistMutation(() => {
      interaction.failure = undefined;
      interaction.roundCheckpointRef = undefined;
    });
    return true;
  }

  /** Record a durable committed checkpoint reference for this interaction round without changing lifecycle state. */
  recordRoundCheckpoint(input: InteractionId, checkpointRef: string): void {
    if (!checkpointRef.trim()) return;
    const interaction = this.requireInteraction(input);
    if (interaction.roundCheckpointRef === checkpointRef && interaction.failure?.checkpointRef === checkpointRef) return;
    this.persistMutation(() => {
      interaction.roundCheckpointRef = checkpointRef;
      if (interaction.failure && interaction.failure.checkpointRef === undefined) {
        interaction.failure = { ...interaction.failure, checkpointRef };
      }
      if (Array.isArray(interaction.roundHistory) && interaction.roundHistory.length > 0) {
        const lastIndex = interaction.roundHistory.length - 1;
        const last = interaction.roundHistory[lastIndex]!;
        if (last.checkpointRef === undefined) {
          interaction.roundHistory = [
            ...interaction.roundHistory.slice(0, lastIndex),
            { ...last, checkpointRef },
          ];
        }
      }
    });
  }

  resumePartial(input: InteractionId, partialRef: string): boolean {
    const interaction = this.requireInteraction(input);
    const partial = interaction.partial;
    if (interaction.state === 'matching' && partial?.partialRef === partialRef && partial.resumed) return false;
    if (interaction.state !== 'partial' || partial === undefined || partial.partialRef !== partialRef) {
      throw this.invalidState('resume partial turn', 'the partial reference is not the current resumable result', 'inspect-the-current-partial-reference');
    }
    this.persistMutation(() => {
      interaction.partial = { ...partial, resumed: true };
      interaction.failure = undefined;
      interaction.roundCheckpointRef = undefined;
      interaction.state = 'matching';
      interaction.owner = 'explicit-intake';
      interaction.nextAction = 'resume-explicit-turn';
      interaction.condition = 'partial-resume-requested';
      interaction.history.push('matching');
    });
    return true;
  }

  abortPartialResume(input: InteractionId): boolean {
    const interaction = this.requireInteraction(input);
    if (interaction.state !== 'matching' || interaction.partial?.resumed !== true) return false;
    this.persistMutation(() => {
      interaction.state = 'partial';
      interaction.partial = { ...interaction.partial!, resumed: false };
      interaction.owner = 'explicit-intake';
      interaction.nextAction = 'continue-partial-turn';
      interaction.condition = 'partial-resume-failed';
      interaction.history.push('partial');
    });
    return true;
  }

  /**
   * Assign the user-facing request number at the authoritative success commit.
   * Idempotent: the same interaction returns its existing number without
   * advancing the sequence. The caller persists the state in the same save as
   * the success fact (see the app's `persistExplicitBrainState`).
   */
  assignRequestNumber(interactionId: InteractionId): number {
    const interaction = this.requireState(
      interactionId,
      ['answered', 'status-only', 'confirmed', 'dispatched'],
      'assign request number',
    );
    if (interaction.requestNumber !== undefined) return interaction.requestNumber;
    let assigned: number | undefined;
    this.persistMutation(() => {
      assigned = this.assignRequestNumberFor(interaction);
    });
    return assigned!;
  }

  async requestClarification(input: InteractionId, question: string, options?: readonly string[]): Promise<void> {
    const interaction = this.requireState(input, ['matching'], 'request clarification');
    if (!question || !question.trim()) {
      throw this.invalidState('request clarification', 'clarification question is required', 'provide-clarification-question');
    }
    if (options !== undefined && (!Array.isArray(options) || options.some((entry) => typeof entry !== 'string' || !entry.trim()))) {
      throw this.invalidState('request clarification', 'clarification options must be non-empty strings', 'provide-valid-clarification-options');
    }
    const normalizedOptions = options && options.length > 0 ? options.map((entry) => entry.trim()) : undefined;
    this.transition(interaction, 'awaiting-clarification', 'human', 'provide-clarification', 'clarification-required', (candidate) => {
      candidate.reply = question;
      candidate.failure = undefined;
      candidate.clarifications = [
        ...(candidate.clarifications ?? []),
        {
          question,
          ...(normalizedOptions === undefined ? {} : { options: normalizedOptions }),
        },
      ];
    });
  }

  async answerClarification(
    input: InteractionId,
    answer: string,
    expected?: { readonly expectedQuestion?: string; readonly expectedClarificationIndex?: number },
  ): Promise<void> {
    const interaction = this.requireState(input, ['awaiting-clarification'], 'answer clarification');
    if (!answer || !answer.trim()) {
      throw this.invalidState('answer clarification', 'clarification answer is required', 'provide-clarification');
    }
    const clarifications = interaction.clarifications ?? [];
    const current = clarifications.at(-1);
    if (!current || current.answer !== undefined) {
      throw this.invalidState('answer clarification', 'clarification question is missing', 'return-to-matching');
    }
    if (expected?.expectedClarificationIndex !== undefined
      && expected.expectedClarificationIndex !== clarifications.length - 1) {
      throw this.invalidState('answer clarification', 'clarification question has already changed', 'refresh-current-clarification');
    }
    if (expected?.expectedQuestion !== undefined && current.question !== expected.expectedQuestion) {
      throw this.invalidState('answer clarification', 'clarification question does not match the current question', 'refresh-current-clarification');
    }
    this.transition(interaction, 'matching', 'explicit-intake', 'interpret-clarification', 'clarification-provided', (candidate) => {
      candidate.clarifications = [
        ...clarifications.slice(0, -1),
        {
          question: current.question,
          ...(current.options === undefined ? {} : { options: current.options }),
          answer,
        },
      ];
      candidate.reply = undefined;
      candidate.failure = undefined;
      candidate.roundCheckpointRef = undefined;
    });
  }

  async propose(input: InteractionId, proposal: Proposal): Promise<void> {
    const interaction = this.requireState(input, ['awaiting-intent', 'awaiting-confirmation'], 'propose requirement');
    if (!proposal.proposal || !proposal.proposal.trim()) {
      throw this.invalidState('propose requirement', 'proposal is required', 'request-proposal');
    }
    const draft = interaction.draft;
    if (!draft) {
      throw this.invalidState('propose requirement', 'requirement draft is missing', 'return-to-matching');
    }
    const nextDraft: RequirementDraft = {
      ...draft,
      proposedIntent: proposal.proposedIntent,
      proposal: proposal.proposal,
      decisionRefs: [...(proposal.decisionRefs ?? [])],
      state: 'awaiting-confirmation',
    };
    this.transition(interaction, 'awaiting-confirmation', 'human', 'confirm-or-revise', 'explicit-user-confirmation', (candidate) => {
      candidate.draft = nextDraft;
      candidate.failure = undefined;
    });
  }

  async revise(input: InteractionId, proposal: Proposal): Promise<InteractionId> {
    const interaction = this.requireState(input, ['awaiting-confirmation'], 'revise requirement');
    await this.propose(interaction.interactionId, proposal);
    return interaction.interactionId;
  }

  async reject(input: InteractionId, reason: string): Promise<void> {
    const interaction = this.requireInteraction(input);
    if (TERMINAL_INTERACTION_STATES.has(interaction.state)) {
      throw this.invalidState('reject requirement', `cannot reject from ${interaction.state}`, 'inspect-terminal-interaction');
    }
    if (!reason || !reason.trim()) {
      throw this.invalidState('reject requirement', 'rejection reason is required', 'record-rejection-reason');
    }
    this.transition(interaction, 'rejected', 'explicit-intake', 'close-interaction', 'rejection-recorded', (candidate) => {
      candidate.reason = reason;
    });
  }

  async prepareConfirmation(input: ConfirmRequirementDraft): Promise<ConfirmedRequirementDraft> {
    const interactionId = this.draftInteractions.get(input.draftId);
    if (!interactionId) {
      throw new ExplicitIntakeError(
        'draft-not-found',
        'confirmed draft does not exist',
        {
          owner: 'explicit-intake',
          nextAction: 'return-to-matching',
          condition: 'existing-draft',
        },
      );
    }

    // A route that addresses one interaction while carrying another
    // interaction's draft must fail closed, not silently confirm the foreign
    // interaction and leave the addressed one untouched.
    if (input.interactionId !== undefined && input.interactionId !== interactionId) {
      throw new ExplicitIntakeError(
        'confirmation-stale',
        'confirmed draft does not belong to this interaction',
        {
          owner: 'human',
          nextAction: 'reconfirm-the-current-draft-revision',
          condition: `interaction-${interactionId}-owns-draft`,
        },
      );
    }

    const interaction = this.requireInteraction(interactionId);
    if (interaction.revision) {
      throw new ExplicitIntakeError(
        'typed-draft-final-submit-required',
        'typed draft revisions must use exact revision confirmation and final submission',
        {
          owner: 'human',
          nextAction: 'confirm-and-submit-the-exact-draft-revision',
          condition: 'typed-draft-final-submit-required',
        },
      );
    }
    const draft = interaction.draft;
    if (!draft) {
      throw this.invalidState('confirm requirement', 'requirement draft is missing', 'return-to-matching');
    }
    // The draft must still be the owning interaction's current draft: a
    // superseded draft from an earlier matching round is not confirmable even
    // when the route names the right interaction.
    if (draft.draftId !== input.draftId) {
      throw new ExplicitIntakeError(
        'confirmation-stale',
        'confirmed draft is no longer the current draft of this interaction',
        {
          owner: 'human',
          nextAction: 'reconfirm-the-current-draft-revision',
          condition: 'current-draft-of-interaction',
        },
      );
    }
    if (input.inputRevision !== draft.inputRevision) {
      throw new ExplicitIntakeError(
        'confirmation-stale',
        `confirmation revision ${input.inputRevision} does not match draft revision ${draft.inputRevision}`,
        {
          owner: 'human',
          nextAction: 'reconfirm-the-current-draft-revision',
          condition: `input-revision-${draft.inputRevision}`,
        },
      );
    }
    if (interaction.state === 'confirmed') {
      const confirmation = interaction.confirmation;
      if (confirmation
        && confirmation.confirmationRef === input.confirmationRef
        && confirmation.confirmedBy === input.confirmedBy
        && confirmation.confirmedAt === input.confirmedAt
        && confirmation.payloadRef === input.payloadRef) {
        return confirmation;
      }
      throw new ExplicitIntakeError(
        'confirmation-stale',
        'confirmed requirement does not match the original confirmation',
        {
          owner: 'human',
          nextAction: 'inspect-the-confirmed-requirement',
          condition: 'same-confirmation-identity',
        },
      );
    }
    if (interaction.state !== 'awaiting-confirmation') {
      throw this.invalidState('confirm requirement', `cannot confirm requirement from ${interaction.state}`, 'inspect-interaction-state');
    }
    if (!input.confirmationRef || !input.confirmationRef.trim()
      || !input.confirmedBy || !input.confirmedBy.trim()
      || !input.confirmedAt || !Number.isFinite(Date.parse(input.confirmedAt))) {
      throw new ExplicitIntakeError(
        'explicit-confirmation-required',
        'confirmationRef, confirmedBy, and confirmedAt are required',
        {
          owner: 'human',
          nextAction: 'provide-explicit-confirmation',
          condition: 'explicit-user-confirmation',
        },
      );
    }

    const confirmation: ConfirmedRequirementDraft = {
      interactionId,
      draftId: draft.draftId,
      inputRevision: input.inputRevision,
      normalizedInput: draft.normalizedInput,
      intent: draft.proposedIntent,
      taskRef: draft.matchedTasks.find((task) => task.relation === 'current')?.taskId,
      payloadRef: input.payloadRef,
      confirmationRef: input.confirmationRef,
      confirmedBy: input.confirmedBy,
      confirmedAt: input.confirmedAt,
    };
    this.transition(interaction, 'confirmed', 'explicit-intake', 'dispatch-confirmed-requirement', undefined, (candidate) => {
      candidate.confirmation = confirmation;
    });
    return confirmation;
  }

  async markDispatched(interactionId: InteractionId): Promise<void> {
    const interaction = this.requireState(interactionId, ['confirmed'], 'mark requirement dispatched');
    this.transition(interaction, 'dispatched', 'runtime-coordinator', 'consume-inbox');
  }

  async markDraftDispatched(draftId: string): Promise<void> {
    const interactionId = this.draftInteractions.get(draftId);
    if (!interactionId) {
      throw new ExplicitIntakeError(
        'draft-not-found',
        'dispatched draft does not exist',
        {
          owner: 'explicit-intake',
          nextAction: 'inspect-interaction-state',
          condition: 'existing-draft',
        },
      );
    }
    const interaction = this.requireInteraction(interactionId);
    if (interaction.state === 'dispatched') return;
    await this.markDispatched(interactionId);
  }

  /**
   * The current immutable draft revision, or undefined when this interaction
   * has no typed draft (e.g. a plain status query).
   */
  currentDraftRevision(interactionId: InteractionId): DraftRevision | undefined {
    const revision = this.requireInteraction(interactionId).revision;
    return revision === undefined ? undefined : structuredClone(revision);
  }

  /**
   * Create the first reviewable revision of a new-task preview. This is not an
   * authorization point: the returned receipt is always `authorized: false`,
   * nothing enters the requirement inbox, and only the final
   * `new-task-create` submit may dispatch.
   */
  async createDraft(interactionId: InteractionId, intent: DraftIntent): Promise<DraftPreviewReceipt> {
    const interaction = this.requireInteraction(interactionId);
    this.requireDraftRequestKind(interaction, 'create draft');
    if (interaction.revision) {
      throw new ExplicitIntakeError(
        'draft-already-created',
        'interaction already owns a draft revision',
        {
          owner: 'explicit-intake',
          nextAction: 'refine-the-existing-draft',
          condition: 'single-draft-per-interaction',
        },
      );
    }
    if (interaction.confirmation) {
      throw new ExplicitIntakeError(
        'draft-confirmation-already-prepared',
        'cannot create a typed draft after a legacy confirmation was prepared',
        {
          owner: 'explicit-intake',
          nextAction: 'inspect-the-confirmed-requirement',
          condition: 'unconfirmed-interaction',
        },
      );
    }
    if (TERMINAL_INTERACTION_STATES.has(interaction.state)) {
      throw new ExplicitIntakeError(
        'draft-not-creatable',
        `cannot create a draft from ${interaction.state}`,
        {
          owner: 'explicit-intake',
          nextAction: 'inspect-interaction-state',
          condition: 'nonterminal-interaction',
        },
      );
    }
    if (!intent.goal.trim() || !intent.scope.trim() || !intent.normalizedInput.trim() || !intent.proposal.trim()) {
      throw new ExplicitIntakeError(
        'draft-intent-incomplete',
        'draft intent requires goal, scope, normalizedInput, and proposal',
        {
          owner: 'explicit-intake',
          nextAction: 'provide-the-complete-normalized-intent',
          condition: 'complete-draft-intent',
        },
      );
    }
    // Own the nested task identity before it becomes durable intake state;
    // callers may mutate their original DraftIntent after confirmation.
    const matchedTasks = structuredClone(intent.matchedTasks ?? []);
    const revision = createDraftRevision({
      draftId: `draft-${this.nextDraftSeq}`,
      inputRevision: interaction.inputRevision,
      goal: intent.goal,
      scope: intent.scope,
      constraints: intent.constraints,
      deliverables: intent.deliverables,
      normalizedInput: intent.normalizedInput,
      proposedIntent: intent.proposedIntent,
      proposal: intent.proposal,
      matchedTasks: matchedTasks.map((task) => task.taskId.value),
      knownFacts: intent.knownFacts,
      decisionRefs: intent.decisionRefs,
      executionPolicy: intent.executionPolicy,
      executionControlRef: intent.executionControlRef,
      taskFlow: intent.taskFlow,
      ...(intent.title === undefined ? {} : { title: intent.title }),
      immutableOriginalRef: `raw-input:${interaction.interactionId}:${interaction.inputRevision}`,
    });
    const createdAt = interaction.occurredAt ?? new Date().toISOString();
    const preview: DraftPreviewReceipt = {
      previewId: `preview:${revision.draftId}:${revision.revisionVersion}`,
      interactionId: interaction.interactionId,
      draftId: revision.draftId,
      revisionVersion: revision.revisionVersion,
      revisionHash: revision.revisionHash,
      createdAt,
      authorized: false,
      context: {
        requestKind: 'new-task-preview',
        interactionId: interaction.interactionId,
        inputRevision: interaction.inputRevision,
        sourceRef: interaction.sourceRef,
        channelId: 'explicit-intake',
        createdAt,
        authorized: false,
      },
    };
    validateDraftPreviewReceipt(preview);
    this.transition(
      interaction,
      'awaiting-confirmation',
      'human',
      'edit-refine-confirm-or-reject',
      'explicit-user-confirmation',
      (candidate) => {
        this.nextDraftSeq += 1;
        candidate.revision = revision;
        candidate.revisionEdits = [];
        candidate.confirmations = [];
        candidate.rejections = [];
        candidate.draft = {
          draftId: revision.draftId,
          inputRevision: revision.inputRevision,
          sourceRef: candidate.sourceRef,
          normalizedInput: revision.normalizedInput,
          matchedTasks,
          knownFacts: [...(intent.knownFacts ?? [])],
          proposedIntent: revision.proposedIntent,
          proposal: revision.proposal,
          decisionRefs: [...(intent.decisionRefs ?? [])],
          state: 'awaiting-intent',
        };
        this.draftInteractions.set(revision.draftId, candidate.interactionId);
        candidate.preview = preview;
      },
    );
    return structuredClone(preview);
  }

  /**
   * Apply a typed edit/refinement to the current revision. A stale base
   * version/hash is rejected by the core invariant and the current revision is
   * left untouched, so the user's edit is preserved for inspection.
   */
  async refineDraft(interactionId: InteractionId, input: DraftRevisionInput): Promise<DraftRevision> {
    const interaction = this.requireInteraction(interactionId);
    const revision = interaction.revision;
    if (!revision) {
      throw new ExplicitIntakeError(
        'draft-not-found',
        'interaction has no draft revision to refine',
        {
          owner: 'explicit-intake',
          nextAction: 'create-the-draft-first',
          condition: 'existing-draft-revision',
        },
      );
    }
    if (interaction.state === 'confirmed' || interaction.state === 'dispatched' || interaction.state === 'rejected') {
      throw new ExplicitIntakeError(
        'draft-not-editable',
        `cannot refine a draft from ${interaction.state}`,
        {
          owner: 'explicit-intake',
          nextAction: 'inspect-interaction-state',
          condition: 'editable-draft',
        },
      );
    }
    const requestDigest = revisionEditRequestDigest(input);
    const replayed = (interaction.revisionEdits ?? []).find((entry) => entry.idempotencyKey === input.idempotencyKey);
    if (replayed) {
      if (replayed.requestDigest !== requestDigest) {
        throw new ExplicitIntakeError(
          'idempotency-conflict',
          'draft refinement idempotency key was reused with different content',
          {
            owner: 'explicit-intake',
            nextAction: 'use-a-new-idempotency-key',
            condition: 'same-complete-refinement-request',
          },
        );
      }
      return structuredClone(replayed.revision);
    }

    const next = refineDraftRevision(revision, input);
    this.persistMutation(() => {
      interaction.revisionEdits = [
        ...(interaction.revisionEdits ?? []),
        { idempotencyKey: input.idempotencyKey, requestDigest, revision: next },
      ];
      interaction.revision = next;
      if (interaction.draft) {
        interaction.draft = {
          ...interaction.draft,
          normalizedInput: next.normalizedInput,
          proposedIntent: next.proposedIntent,
          proposal: next.proposal,
          knownFacts: [...next.knownFacts],
        };
      }
    });
    return structuredClone(next);
  }

  /**
   * Confirm the exact current revision. The confirmation binds the revision
   * version and hash; an old confirmation can never authorize a newer edit.
   * Confirming is not dispatching — the final submit does that.
   */
  async confirmDraftRevision(input: ConfirmDraftRevisionInput): Promise<DraftConfirmation> {
    const interaction = this.requireInteraction(input.interactionId);
    const revision = interaction.revision;
    if (!revision || revision.draftId !== input.draftId) {
      throw new ExplicitIntakeError(
        'draft-not-found',
        'confirmed draft does not exist on this interaction',
        {
          owner: 'explicit-intake',
          nextAction: 'inspect-interaction-state',
          condition: 'existing-draft-revision',
        },
      );
    }
    try {
      assertDraftRevisionCurrent(revision, {
        revisionVersion: input.draftRevisionVersion,
        revisionHash: input.draftRevisionHash,
      });
    } catch (error) {
      if (error instanceof DraftRevisionError && error.code === 'stale-revision') {
        throw new DraftRevisionError({
          code: 'confirmation-stale',
          message: 'confirmation is not bound to the current draft revision',
          draftId: revision.draftId,
          expectedRevisionVersion: input.draftRevisionVersion,
          actualRevisionVersion: revision.revisionVersion,
          actualRevisionHash: revision.revisionHash,
        });
      }
      throw error;
    }
    if (interaction.state === 'rejected') {
      throw new ExplicitIntakeError(
        'draft-not-confirmable',
        'cannot confirm a draft from rejected',
        {
          owner: 'explicit-intake',
          nextAction: 'inspect-interaction-state',
          condition: 'confirmable-draft',
        },
      );
    }
    if (!input.confirmationRef.trim() || !input.confirmedBy.trim() || !Number.isFinite(Date.parse(input.confirmedAt))) {
      throw new ExplicitIntakeError(
        'explicit-confirmation-required',
        'confirmationRef, confirmedBy, and confirmedAt are required',
        {
          owner: 'human',
          nextAction: 'provide-explicit-confirmation',
          condition: 'explicit-user-confirmation',
        },
      );
    }
    const existing = (interaction.confirmations ?? []).find((entry) => entry.confirmationRef === input.confirmationRef);
    if (existing) {
      if (existing.confirmedBy === input.confirmedBy
        && existing.confirmedAt === input.confirmedAt
        && existing.payloadRef === input.payloadRef
        && existing.draftRevisionHash === revision.revisionHash) {
        return structuredClone(existing);
      }
      throw new ExplicitIntakeError(
        'confirmation-stale',
        'confirmation reference was reused with different content',
        {
          owner: 'human',
          nextAction: 'reconfirm-the-current-draft-revision',
          condition: 'same-confirmation-identity',
        },
      );
    }
    if (interaction.state === 'confirmed') {
      throw new ExplicitIntakeError(
        'confirmation-stale',
        'draft revision already has a different confirmation',
        {
          owner: 'human',
          nextAction: 'reconfirm-the-current-draft-revision',
          condition: 'same-confirmation-identity',
        },
      );
    }
    if (interaction.state === 'dispatched') {
      throw new ExplicitIntakeError(
        'draft-not-confirmable',
        `cannot confirm a draft from ${interaction.state}`,
        {
          owner: 'explicit-intake',
          nextAction: 'inspect-interaction-state',
          condition: 'confirmable-draft',
        },
      );
    }
    const confirmation: DraftConfirmation = {
      confirmationRef: input.confirmationRef,
      confirmedBy: input.confirmedBy,
      confirmedAt: input.confirmedAt,
      payloadRef: input.payloadRef,
      draftId: revision.draftId,
      draftRevisionVersion: revision.revisionVersion,
      draftRevisionHash: revision.revisionHash,
      interactionId: interaction.interactionId,
    };
    validateDraftConfirmation(confirmation);
    const taskRef = interaction.draft?.matchedTasks.find((task) => task.relation === 'current')?.taskId;
    this.transition(interaction, 'confirmed', 'human', 'submit-final-create', undefined, (candidate) => {
      candidate.confirmations = [...(candidate.confirmations ?? []), confirmation];
      candidate.revision = { ...revision, state: 'confirmed' };
      candidate.confirmation = {
        interactionId: candidate.interactionId,
        draftId: revision.draftId,
        inputRevision: revision.inputRevision,
        normalizedInput: revision.normalizedInput,
        intent: revision.proposedIntent,
        taskRef,
        payloadRef: input.payloadRef,
        confirmationRef: input.confirmationRef,
        confirmedBy: input.confirmedBy,
        confirmedAt: input.confirmedAt,
      };
    });
    return structuredClone(confirmation);
  }

  /**
   * Formal reject/closure. The closure is durable and the draft never enters
   * the requirement inbox; a rejected draft cannot later be confirmed.
   */
  async rejectDraft(input: RejectDraftInput): Promise<DraftRejectClosure> {
    const interaction = this.requireInteraction(input.interactionId);
    const revision = interaction.revision;
    if (!revision) {
      throw new ExplicitIntakeError(
        'draft-not-found',
        'interaction has no draft revision to reject',
        {
          owner: 'explicit-intake',
          nextAction: 'create-the-draft-first',
          condition: 'existing-draft-revision',
        },
      );
    }
    if (interaction.state === 'dispatched' || revision.state === 'submitted') {
      throw new ExplicitIntakeError(
        'draft-not-rejectable',
        'cannot reject a submitted draft',
        {
          owner: 'explicit-intake',
          nextAction: 'inspect-interaction-state',
          condition: 'unsubmitted-draft',
        },
      );
    }
    if (!input.reason.trim()) {
      throw new ExplicitIntakeError(
        'rejection-reason-required',
        'rejection reason is required',
        {
          owner: 'human',
          nextAction: 'record-rejection-reason',
          condition: 'explicit-rejection-reason',
        },
      );
    }
    const rejectionId = input.rejectionId ?? `rejection:${revision.draftId}:${revision.revisionVersion}`;
    const existing = (interaction.rejections ?? []).find((entry) => entry.rejectionId === rejectionId);
    if (existing) {
      if (existing.reason === input.reason
        && existing.draftId === revision.draftId
        && existing.draftRevisionVersion === revision.revisionVersion
        && existing.draftRevisionHash === revision.revisionHash
        && (input.closedAt === undefined || existing.closedAt === input.closedAt)) {
        return structuredClone(existing);
      }
      throw new ExplicitIntakeError(
        'rejection-conflict',
        'rejection reference was reused with different content',
        {
          owner: 'human',
          nextAction: 'inspect-the-recorded-rejection',
          condition: 'same-rejection-identity',
        },
      );
    }
    const closure: DraftRejectClosure = {
      rejectionId,
      reason: input.reason,
      closedAt: input.closedAt ?? new Date().toISOString(),
      durable: true,
      draftId: revision.draftId,
      draftRevisionVersion: revision.revisionVersion,
      draftRevisionHash: revision.revisionHash,
    };
    validateDraftRejectClosure(closure);
    if (interaction.state === 'rejected') {
      throw new ExplicitIntakeError(
        'draft-not-rejectable',
        'draft already has a different rejection closure',
        {
          owner: 'explicit-intake',
          nextAction: 'inspect-interaction-state',
          condition: 'single-rejection-closure',
        },
      );
    }
    this.transition(
      interaction,
      'rejected',
      'explicit-intake',
      'close-interaction',
      'rejection-recorded',
      (candidate) => {
        candidate.rejections = [...(candidate.rejections ?? []), closure];
        candidate.revision = { ...revision, state: 'rejected' };
        candidate.reason = input.reason;
      },
    );
    return structuredClone(closure);
  }

  /**
   * Mark the interaction's revision as submitted after the single authorized
   * dispatch. Idempotent: repeated calls keep the same terminal state.
   */
  async markRevisionSubmitted(interactionId: InteractionId): Promise<void> {
    const interaction = this.requireInteraction(interactionId);
    if (interaction.state === 'dispatched') return;
    const revision = interaction.revision;
    if (interaction.state !== 'confirmed' || !revision || revision.state !== 'confirmed') {
      throw this.invalidState(
        'mark requirement submitted',
        `cannot mark requirement submitted from ${interaction.state}`,
        'complete-the-authorized-final-submit-first',
      );
    }
    this.transition(interaction, 'dispatched', 'runtime-coordinator', 'consume-inbox', undefined, (candidate) => {
      candidate.revision = { ...revision, state: 'submitted' };
    });
  }

  private requireDraftRequestKind(interaction: InteractionRecord, action: string): void {
    const kind = interaction.requestKind;
    if (kind === undefined || !DRAFT_REQUEST_KINDS.has(kind)) {
      throw new ExplicitIntakeError(
        'typed-request-kind-required',
        `${action} requires a typed draft requestKind`,
        {
          owner: 'explicit-intake',
          nextAction: 'provide-a-draft-request-kind',
          condition: 'new-task-preview-or-create',
        },
      );
    }
  }

  private requireInteraction(input: InteractionId): InteractionRecord {
    const interaction = this.interactions.get(input);
    if (!interaction) {
      throw new ExplicitIntakeError(
        'interaction-not-found',
        'explicit interaction does not exist',
        {
          owner: 'explicit-intake',
          nextAction: 'receive-input',
          condition: 'existing-interaction',
        },
      );
    }
    return interaction;
  }

  private requireState(input: InteractionId, allowed: readonly ExplicitInteractionState[], action: string): InteractionRecord {
    const interaction = this.requireInteraction(input);
    if (!allowed.includes(interaction.state)) {
      throw this.invalidState(action, `cannot ${action} from ${interaction.state}`, 'inspect-interaction-state');
    }
    return interaction;
  }

  private invalidState(action: string, message: string, nextAction: string): ExplicitIntakeError {
    return new ExplicitIntakeError(
      'invalid-state',
      `${action}: ${message}`,
      {
        owner: 'explicit-intake',
        nextAction,
        condition: 'valid-interaction-state',
      },
    );
  }

  private transition(
    interaction: InteractionRecord,
    state: ExplicitInteractionState,
    owner: 'explicit-intake' | 'human' | 'runtime-coordinator',
    nextAction: string,
    condition?: string,
    mutateBeforeTransition?: (interaction: InteractionRecord) => void,
  ): void {
    this.persistMutation(() => {
      mutateBeforeTransition?.(interaction);
      interaction.state = state;
      interaction.owner = owner;
      interaction.nextAction = nextAction;
      interaction.condition = condition;
      interaction.history.push(state);
      if (interaction.draft) {
        interaction.draft = { ...interaction.draft, state };
      }
    });
  }

  private assignRequestNumberFor(interaction: InteractionRecord): number {
    const allocation = allocateRequestNumber(this.nextRequestNumber, interaction.requestNumber);
    interaction.requestNumber = allocation.requestNumber;
    this.nextRequestNumber = allocation.nextRequestNumber;
    return allocation.requestNumber;
  }

  private persistMutation(mutate: () => void): void {
    const previous = this.exportState();
    try {
      mutate();
      this.persist();
    } catch (error) {
      this.restoreState(previous);
      throw error;
    }
  }
}
