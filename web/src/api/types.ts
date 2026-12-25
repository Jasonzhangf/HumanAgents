export type AgentRole = 'ceo' | 'explicit' | 'implicit' | 'auditor' | 'patrol' | 'memory' | 'tech_master' | string;

export interface AgentNode {
  key: string;
  role: AgentRole;
  name: string;
  live?: boolean;
  runtimeStatus?: string | null;
  liveTaskCount?: number;
  reportChannel?: string;
  canQueryForeignProjectScope?: boolean;
}

export interface ProjectNode {
  id: string;
  name: string;
  cwd?: string;
  agents?: AgentNode[];
  liveTaskCount?: number;
}

export interface WorkspaceNode {
  id: string;
  name: string;
  cwd?: string;
  machineName?: string | null;
  projects?: ProjectNode[];
}

export interface WorkspaceRegistry {
  workspaces: WorkspaceNode[];
  globalProjects: ProjectNode[];
}

export interface AgentStatusProjection {
  liveCount: number;
  reasoningCount: number;
  waitingCount: number;
  runtimeStatus: string;
  activeTaskIds: string[];
}

export interface ReasoningTarget {
  taskId?: string;
  agentKey?: string;
  title?: string;
}

export interface ProjectStatusProjection {
  liveCount: number;
  waitingCount: number;
  isBusy?: boolean;
  reasoningTasks?: ReasoningTarget[];
}

export interface GlobalStatusProjection {
  liveCount: number;
  waitingCount: number;
  activeProjectCount: number;
}

export interface AuthoritativeStatusProjection {
  tasksVersion: number;
  global: GlobalStatusProjection;
  projects: Record<string, ProjectStatusProjection>;
  agents: Record<string, AgentStatusProjection>;
}

export interface PendingAsk {
  question?: string;
  options?: Array<{ label: string }>;
}

export interface AvailableOperation {
  op: string;
  enabled: boolean;
  reason?: string;
}

export interface TaskProjection {
  taskId: string;
  title: string;
  directive?: string;
  status: string;
  boardLane?: string;
  semanticStage?: string;
  projectId?: string | null;
  attributedProjectId?: string | null;
  attributedAgentKey?: string | null;
  agentKey?: string | null;
  ownerRole?: string;
  ownerDisplayName?: string;
  currentOwner?: string | null;
  runtimeStatus?: string;
  isLive?: boolean;
  isTerminal?: boolean;
  stage?: string | null;
  createdAt?: string;
  updatedAt?: string;
  lastActivityAt?: string | null;
  waitingQuestion?: string | null;
  pendingAsk?: PendingAsk | null;
  progressNote?: string | null;
  output?: string;
  error?: unknown;
  liveStats?: Record<string, unknown>;
  availableOperations?: AvailableOperation[];
  [key: string]: unknown;
}

export interface ActiveIntake {
  requestId?: string;
  agentKey?: string;
  projectId?: string;
  stage?: string;
  previewText?: string;
  startedAt?: string;
  taskId?: string | null;
  [key: string]: unknown;
}

export interface SnapshotResponse {
  ok: boolean;
  unchanged?: boolean;
  tasksVersion: number;
  projection?: AuthoritativeStatusProjection;
  activeTasks?: TaskProjection[];
  activeIntakes?: ActiveIntake[];
}

export interface ChatMessageData {
  role?: string;
  content?: string;
  taskId?: string;
  taskTitle?: string;
  taskOutcome?: string;
  isTaskConclusion?: boolean;
  eventCard?: unknown;
  presentations?: unknown[];
  images?: Array<{ dataUrl?: string; name?: string; mime?: string }>;
  [key: string]: unknown;
}

export interface ChatEntry {
  seq: number;
  ts?: string;
  kind: string;
  data: ChatMessageData;
}

export interface SessionSummary {
  sessionId: string;
  title?: string;
  updatedAt?: string;
  createdAt?: string;
  isMain?: boolean;
  messageCount?: number;
  lastMessagePreview?: string;
  hasLiveTask?: boolean;
}

export interface ContextBudget {
  usedTokens?: number;
  windowTokens?: number;
  usedPercent?: number;
  estimatedTokens?: number;
  [key: string]: unknown;
}

export interface ChatHistoryResponse {
  ok?: boolean;
  messages?: ChatEntry[];
  tasks?: TaskProjection[];
  hasMoreBefore?: boolean;
  oldestSeq?: number;
  latestSeq?: number;
  totalMessages?: number;
  incremental?: boolean;
  sessionId?: string;
  sessions?: SessionSummary[];
  contextBudget?: ContextBudget;
  isMainSession?: boolean;
}

export interface MetaResponse {
  ok: boolean;
  service?: string;
  apiSemver?: string;
  apiVersion?: string;
  daemonVersion?: string;
  mode?: string;
  nodeId?: string;
  role?: string;
  advertiseUrl?: string | null;
  uiBundle?: {
    ok: boolean;
    uiVersion?: string | null;
    missingFiles?: string[];
    reason?: string | null;
    uiApiVersion?: string | null;
  };
}

export type UiVariant = 'legacy' | 'next';

export interface UiModeResponse {
  ok: boolean;
  mode: UiVariant;
  active: UiVariant | 'none';
  available: { legacy: boolean; next: boolean };
  error?: string;
}

export interface RuntimeStatus {
  ok: boolean;
  activeCount?: number;
  queuedCount?: number;
  maxConcurrent?: number;
  defaultProvider?: string;
  defaultModel?: string;
  engine?: string;
  sandboxMode?: string;
  pauseState?: unknown;
  contextWindowTokens?: number;
  [key: string]: unknown;
}

export interface JournalEntry {
  seq: number;
  ts?: string;
  kind: string;
  data?: Record<string, unknown>;
}

export interface TaskDetailResponse {
  task?: TaskProjection;
  journal?: JournalEntry[];
  trace?: unknown[];
}

export interface ApprovalItem {
  taskId?: string;
  title?: string;
  reason?: string;
  kind?: string;
  kindLabel?: string;
  agentKey?: string;
  agentLabel?: string;
  requestedBy?: string;
  requestedByLabel?: string;
  createdAt?: string;
  options?: string[];
  [key: string]: unknown;
}

export interface ApprovalTicketGroup {
  ticketKey?: string;
  ticketTitle?: string;
  items?: ApprovalItem[];
  [key: string]: unknown;
}

export interface ApprovalProjectGroup {
  projectId?: string;
  projectName?: string;
  items?: ApprovalItem[];
  tickets?: ApprovalTicketGroup[];
  [key: string]: unknown;
}

export interface ApprovalInboxResponse {
  projects?: ApprovalProjectGroup[];
  tickets?: unknown[];
  totalItems?: number;
  totalTickets?: number;
}

export interface ChatPostResponse {
  decision?: { kind?: string };
  requestId?: string;
  sessionId?: string;
  task?: TaskProjection;
  message?: string;
}
