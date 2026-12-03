export type ProviderProtocol = 'responses' | 'anthropic';

export type BrainRole = 'interaction' | 'orchestration' | 'execution' | 'review' | 'memory';

export type TaskStatus =
  | 'created'
  | 'queued'
  | 'running'
  | 'waiting'
  | 'blocked'
  | 'ready_for_review'
  | 'stopped'
  | 'succeeded'
  | 'failed';

export type TaskStage =
  | 'dispatching'
  | 'executing'
  | 'waiting_user'
  | 'blocked_escalated'
  | 'ready_for_review'
  | 'closed';

export type TaskAuthorityRole =
  | 'creator'
  | 'project_creator'
  | 'manager'
  | 'admin'
  | 'executor'
  | 'observer';

export type SubagentRole = 'planner' | 'reviewer' | 'worker';

export type AgentRuntimeStatus = 'idle' | 'busy' | 'offline';

export interface TaskParticipant {
  readonly actorId: string;
  readonly role: TaskAuthorityRole;
  readonly joinedAt: string;
}

export interface TaskLease {
  readonly runId: string;
  readonly holder: string;
  readonly pid: number;
  readonly acquiredAt: string;
  readonly turnCountAtStart: number;
}

export interface PendingAskOption {
  readonly id: string;
  readonly label: string;
  readonly description?: string;
}

export interface PendingAskQuestion {
  readonly questionId: string;
  readonly question: string;
  readonly askedBy: string;
  readonly options?: readonly PendingAskOption[];
  readonly allowCustomAnswer: boolean;
  readonly callId?: string;
  readonly pendingPath?: string;
  readonly createdAt: string;
}

export type MemoryCategory =
  | 'architecture'
  | 'decision'
  | 'convention'
  | 'risk'
  | 'progress'
  | 'general';

export type MemoryCandidateStatus = 'pending' | 'approved' | 'removed';

export interface MemoryCandidate {
  readonly candidateId: string;
  readonly projectId: string;
  readonly projectName: string;
  readonly category: MemoryCategory;
  readonly title: string;
  readonly content: string;
  readonly sourceTaskId?: string;
  readonly createdBy: string;
  readonly status: MemoryCandidateStatus;
  readonly createdAt: string;
  readonly updatedAt: string;
}

export interface ProjectMemoryRecord {
  readonly memoryId: string;
  readonly projectId: string;
  readonly category: MemoryCategory;
  readonly title: string;
  readonly content: string;
  readonly source: 'project_default' | 'user_approved';
  readonly sourceTaskId?: string;
  readonly candidateId?: string;
  readonly createdAt: string;
}

export interface JournalEntry<T = Record<string, unknown>> {
  readonly seq: number;
  readonly ts: string;
  readonly kind: string;
  readonly data: T;
}

export type ToolCategory = 'read' | 'write' | 'search' | 'command' | 'control';

export interface ToolSemantic {
  readonly category?: ToolCategory;
  readonly title: string;
  readonly action: string;
  readonly summary?: string;
  readonly targetPath?: string;
  readonly diff?: string;
  readonly preview?: string;
}

export interface TurnDetailRef {
  readonly detailId: string;
  readonly traceSeq: number;
}

export interface RollbackDirective {
  readonly shouldRollback: boolean;
  readonly targetCheckpointId?: string;
  readonly targetNodeId?: string;
  readonly reason: string;
}

export interface FailedAttemptMemory {
  readonly checkpointId: string;
  readonly parentCheckpointId?: string;
  readonly nodeId?: string;
  readonly reason: string;
  readonly summary: string;
  readonly purpose?: string;
  readonly process?: string;
  readonly result?: string;
  readonly detailRef?: TurnDetailRef;
  readonly ts: string;
}

export interface TaskContract {
  readonly contractId: string;
  readonly title: string;
  readonly directive: string;
  readonly acceptanceCriteria: readonly string[];
  readonly allowedTools: readonly string[];
  readonly createdAt: string;
}

export interface CheckpointData {
  readonly checkpointId: string;
  readonly nodeId?: string;
  readonly outcome: 'succeeded' | 'stopped' | 'blocked' | 'failed' | 'rollback';
  readonly summary: string;
  readonly turnCount: number;
  readonly compressed?: {
    readonly summary: string;
    readonly purpose?: string;
    readonly process?: string;
    readonly result?: string;
    readonly keyFacts: readonly string[];
    readonly artifacts: readonly string[];
    readonly fileChanges?: readonly { readonly path: string; readonly added: number; readonly removed: number; readonly diff?: string }[];
  };
  readonly detailRef?: TurnDetailRef;
  readonly rollback?: RollbackDirective;
  readonly recoveryState: {
    readonly lastSeq: string | number extends never ? never : number;
    readonly pendingInput?: string;
    readonly lastError?: string;
  };
}

export interface TaskSnapshot {
  readonly taskId: string;
  readonly title: string;
  readonly directive: string;
  readonly projectId?: string;
  readonly parentTaskId?: string;
  readonly creatorId?: string;
  readonly managerId?: string;
  readonly currentOwner?: string;
  readonly proxyAgent?: string;
  readonly ownerEpoch?: number;
  readonly stage?: TaskStage;
  readonly resumeCheckpointId?: string;
  readonly activeLease?: TaskLease;
  readonly participants?: readonly TaskParticipant[];
  readonly pendingAsk?: PendingAskQuestion;
  readonly progressNote?: string;
  readonly closedBy?: string;
  readonly closedAt?: string;
  readonly requiresCreatorClose?: boolean;
  readonly subagentRole?: SubagentRole;
  readonly providerId?: string;
  readonly modelOverride?: string;
  readonly dependsOn?: readonly string[];
  readonly writeScope?: readonly string[];
  readonly images?: readonly ImageAttachment[];
  readonly agentKey?: string;
  readonly workspaceCwd?: string;
  readonly userMsgSeq?: number;
  readonly autoRecoveryCount?: number;
  readonly status: TaskStatus;
  readonly output: string;
  readonly turnCount: number;
  readonly retryCount: number;
  readonly createdAt: string;
  readonly updatedAt: string;
  readonly activeNodeId?: string;
  readonly contract?: TaskContract;
  readonly checkpoint?: CheckpointData;
  readonly checkpoints?: readonly CheckpointData[];
  readonly failedAttempts?: readonly FailedAttemptMemory[];
  readonly error?: { readonly code: string; readonly message: string; readonly retryable: boolean };
  readonly blockerDiagnosis?: { readonly diagnosis: string; readonly guidance?: string; readonly action?: string };
  readonly waitingQuestion?: string;
}

export interface ToolCall {
  readonly callId: string;
  readonly name: string;
  readonly arguments: Record<string, unknown>;
}

export interface ToolResult {
  readonly callId: string;
  readonly name: string;
  readonly ok: boolean;
  readonly output: string;
  readonly semantic?: ToolSemantic;
}

export interface ImageAttachment {
  readonly id?: string;
  readonly name?: string;
  readonly mimeType: string;
  readonly dataUrl: string;
  readonly sizeBytes?: number;
}

export interface ModelMessage {
  readonly role: 'system' | 'user' | 'assistant' | 'tool';
  readonly content: string;
  readonly images?: readonly ImageAttachment[];
  readonly toolCalls?: readonly ToolCall[];
  readonly toolCallId?: string;
}

export interface ModelEndpointConfig {
  readonly protocol: ProviderProtocol;
  readonly baseUrl: string;
  readonly apiKey?: string;
  readonly model: string;
  readonly timeoutMs?: number;
}

export interface ModelRequest {
  readonly endpoint: ModelEndpointConfig;
  readonly messages: readonly ModelMessage[];
  readonly tools?: readonly ToolDefinition[];
  readonly stream?: boolean;
  readonly cacheKey?: string;
  readonly signal?: AbortSignal;
}

export interface ToolDefinition {
  readonly name: string;
  readonly description: string;
  readonly parameters: Record<string, unknown>;
}

export interface ModelUsage {
  readonly inputTokens?: number;
  readonly outputTokens?: number;
  readonly cachedInputTokens?: number;
  readonly totalTokens?: number;
}

export type ModelEvent =
  | { readonly type: 'text_delta'; readonly delta: string }
  | { readonly type: 'tool_call'; readonly call: ToolCall }
  | { readonly type: 'completed'; readonly text: string; readonly toolCalls: readonly ToolCall[]; readonly usage?: ModelUsage }
  | { readonly type: 'error'; readonly code: string; readonly message: string; readonly retryable: boolean };

export interface RoleConfig {
  readonly role: BrainRole;
  readonly protocol: ProviderProtocol;
  readonly allowedTools: readonly string[];
  readonly timeoutMs: number;
}

export type ErrorDisposition = 'retry' | 'feed_to_model' | 'halt';

export interface ErrorPolicyRule {
  readonly prefix: string;
  readonly disposition: ErrorDisposition;
}

export type PipelineStep = 'intake' | 'plan' | 'execute' | 'tool' | 'review' | 'checkpoint';

export type SandboxMode = 'turbo' | 'workspace-write' | 'read-only' | 'unrestricted';

export interface SandboxConfig {
  readonly mode: SandboxMode;
  readonly network: boolean;
  readonly allowEnvKeys: readonly string[];
  readonly extraAllowedPaths?: readonly string[];
}

export interface ProjectConcurrencyConfig {
  readonly highConcurrency: boolean;
  readonly maxConcurrency: number;
}

export interface CheckpointIndexLayer {
  readonly indexId: string;
  readonly createdAt: string;
  readonly trigger: 'checkpoint_100' | 'context_80pct';
  readonly count: number;
  readonly fromCheckpointId: string;
  readonly toCheckpointId: string;
  readonly checkpointIds: readonly string[];
  readonly timeRange: { readonly start: string; readonly end: string };
  readonly summary: string;
  readonly sourcePath: string;
}

export interface OperatorContext {
  readonly taskId: string;
  readonly agentKey?: string;
  readonly projectId?: string;
  readonly workspaceRoot: string;
  readonly logsRoot?: string;
  readonly sandbox?: SandboxConfig;
  readonly signal: AbortSignal;
  readonly emit: (kind: string, data: Record<string, unknown>) => void;
  readonly trace: (kind: string, data: Record<string, unknown>) => void;
  readonly registerCleanup: (fn: () => Promise<void> | void) => void;
  readonly invokeKernelTool?: (name: string, args: Record<string, unknown>, callId: string) => Promise<ToolResult | undefined>;
}

export type ExplicitAgentState =
  | 'DORMANT'
  | 'RECOVERING'
  | 'IDLE_LISTENING'
  | 'INTAKING'
  | 'SUPERVISING'
  | 'WAITING_USER'
  | 'REVIEWING'
  | 'REPORTING';

export type ExplicitInterruptKind = 'implicit_idle' | 'stopped' | 'blocked' | 'error';

export interface ExplicitRecoveryReport {
  readonly trigger: string;
  readonly explicitKey: string;
  readonly auditedTaskIds: readonly string[];
  readonly resumedTaskIds: readonly string[];
  readonly waitingTaskIds: readonly string[];
  readonly blockedTaskIds: readonly string[];
  readonly reviewTaskIds: readonly string[];
  readonly summary: string;
}

export interface DebugRequestDiff {
  readonly prevRequestId: string;
  readonly currRequestId: string;
  readonly added: readonly string[];
  readonly removed: readonly string[];
  readonly changed: readonly string[];
  readonly requestAdded?: readonly string[];
  readonly requestRemoved?: readonly string[];
  readonly requestChanged?: readonly string[];
  readonly responseChanged?: readonly string[];
}
