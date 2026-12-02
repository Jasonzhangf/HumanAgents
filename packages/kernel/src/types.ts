export type ProviderProtocol = 'responses' | 'anthropic';

export type BrainRole = 'interaction' | 'orchestration' | 'execution' | 'review' | 'memory';

export type TaskStatus =
  | 'created'
  | 'queued'
  | 'running'
  | 'waiting'
  | 'blocked'
  | 'stopped'
  | 'succeeded'
  | 'failed';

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
    readonly lastSeq: number;
    readonly pendingInput?: string;
    readonly lastError?: string;
  };
}

export interface TaskSnapshot {
  readonly taskId: string;
  readonly title: string;
  readonly directive: string;
  readonly agentKey?: string;
  readonly workspaceCwd?: string;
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

export interface ModelMessage {
  readonly role: 'system' | 'user' | 'assistant' | 'tool';
  readonly content: string;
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
  readonly signal?: AbortSignal;
}

export interface ToolDefinition {
  readonly name: string;
  readonly description: string;
  readonly parameters: Record<string, unknown>;
}

export type ModelEvent =
  | { readonly type: 'text_delta'; readonly delta: string }
  | { readonly type: 'tool_call'; readonly call: ToolCall }
  | { readonly type: 'completed'; readonly text: string; readonly toolCalls: readonly ToolCall[] }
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

export type SandboxMode = 'workspace-write' | 'read-only' | 'unrestricted';

export interface SandboxConfig {
  readonly mode: SandboxMode;
  readonly network: boolean;
  readonly allowEnvKeys: readonly string[];
  readonly extraAllowedPaths?: readonly string[];
}

export interface OperatorContext {
  readonly taskId: string;
  readonly workspaceRoot: string;
  readonly sandbox?: SandboxConfig;
  readonly signal: AbortSignal;
  readonly emit: (kind: string, data: Record<string, unknown>) => void;
  readonly trace: (kind: string, data: Record<string, unknown>) => void;
  readonly registerCleanup: (fn: () => Promise<void> | void) => void;
}
