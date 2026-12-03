import { randomUUID } from 'node:crypto';
import { dirname, join } from 'node:path';
import {
  AGENT_TEMPLATE_TABLE,
  composeAgentSystemPrompt,
  MAX_CONCURRENT_IMPLICIT_SLOTS,
  READ_ONLY_SUBAGENT_TOOLS,
  ROLE_CONFIG_TABLE,
  resolveErrorDisposition,
  SHARED_AGENT_BASE_PROMPT,
  SUBAGENT_ROLE_PROMPTS,
  type ConsoleAgentRole,
} from './config-table.js';
import { JsonlStore } from './jsonl-store.js';
import { anthropicCodecOp } from './operators/anthropic-codec.js';
import { commitCheckpoint } from './operators/checkpoint-op.js';
import { ackAgentMessage, readAgentInbox, sendAgentMessage } from './operators/comm-ops.js';
import {
  ensureDefaultAgentsAndSkills,
  formatLoadedContextForPrompt,
  loadWorkspaceContextFiles,
} from './operators/context-loader.js';
import { intakeOp, type ExplicitIntakeDecision } from './operators/intake-op.js';
import { analyzeTaskBlocker, buildTaskContract } from './operators/pm-op.js';
import { responsesCodecOp } from './operators/responses-codec.js';
import { runWithRetry } from './operators/retry-op.js';
import {
  canActorCloseTask,
  taskAcquireLeaseOp,
  taskCloseOp,
  taskCreateOp,
  taskHandoffOp,
  taskUpdateOp,
} from './operators/task-ops.js';
import { CORE_TOOL_DEFINITIONS, normalizeToolName, runToolOperator } from './operators/tool-ops.js';
import { resolveToolSemantic } from './operators/tool-semantics.js';
import { ResourceScope } from './resource-scope.js';
import { toProjectKey, WorkspaceStore } from './workspace-store.js';
import {
  DEFAULT_CONTEXT_WINDOW_TOKENS,
  DEFAULT_PROJECT_HIGH_CONCURRENCY,
  DEFAULT_PROJECT_MAX_CONCURRENCY,
} from './config-loader.js';
import type {
  AgentRuntimeStatus,
  BrainRole,
  CheckpointData,
  CheckpointIndexLayer,
  DebugRequestDiff,
  ExplicitAgentState,
  ExplicitInterruptKind,
  ExplicitRecoveryReport,
  ImageAttachment,
  JournalEntry,
  MemoryCandidate,
  ModelEndpointConfig,
  ModelEvent,
  ModelMessage,
  ModelRequest,
  ModelUsage,
  OperatorContext,
  PendingAskOption,
  PendingAskQuestion,
  ProjectConcurrencyConfig,
  ProjectMemoryRecord,
  SandboxConfig,
  TaskAuthorityRole,
  TaskSnapshot,
  TaskStage,
  TaskStatus,
  ToolCall,
  ToolCategory,
  ToolDefinition,
  ToolResult,
  ToolSemantic,
} from './types.js';
import type { GroupedPendingMemoryView } from './operators/memory-ops.js';

export type ModelStreamer = (req: ModelRequest) => AsyncGenerator<ModelEvent>;

export interface TaskRunnerOptions {
  readonly dataRoot: string;
  readonly logsRoot?: string;
  readonly workspaceRoot: string;
  readonly endpoints: Readonly<Partial<Record<BrainRole, ModelEndpointConfig>>> & { readonly default: ModelEndpointConfig };
  readonly providers?: Readonly<Record<string, ModelEndpointConfig>>;
  readonly subagentDefaults?: Readonly<Partial<Record<TaskSnapshot['subagentRole'] & string, { readonly provider?: string; readonly model?: string }>>>;
  readonly maxConcurrent?: number;
  readonly contextWindowTokens?: number;
  readonly defaultProjectHighConcurrency?: boolean;
  readonly defaultProjectMaxConcurrency?: number;
  readonly projectConcurrency?: Readonly<Record<string, ProjectConcurrencyConfig>>;
  readonly retryBaseDelayMs?: number;
  readonly idleThresholdMs?: number;
  readonly sandbox?: SandboxConfig;
  readonly modelStreamer?: ModelStreamer;
  readonly autoCreatorReview?: boolean;
  readonly skipRecovery?: boolean;
}

export function buildDebugRequestDiff(prevEntry: JournalEntry, currEntry: JournalEntry): DebugRequestDiff {
  const pData = (prevEntry?.data ?? {}) as Record<string, unknown>;
  const cData = (currEntry?.data ?? {}) as Record<string, unknown>;
  const prevReqId = String(pData.requestId ?? `seq-${prevEntry?.seq ?? 0}`);
  const currReqId = String(cData.requestId ?? `seq-${currEntry?.seq ?? 0}`);
  const toMessageLines = (d: Record<string, unknown>): string[] => {
    const reqObj = d.request as { messages?: readonly { role?: string; content?: string; toolCalls?: unknown[] }[] } | undefined;
    if (reqObj && Array.isArray(reqObj.messages)) {
      return reqObj.messages.map((m, i) => {
        const tc = Array.isArray(m.toolCalls) && m.toolCalls.length > 0 ? ` [toolCalls:${m.toolCalls.length}]` : '';
        return `[#${i + 1} ${String(m.role ?? '')}] ${String(m.content ?? '').slice(0, 240)}${tc}`;
      });
    }
    const layers = Array.isArray(d.layers) ? (d.layers as Array<{ order?: number; role?: string; content?: string }>) : [];
    return layers.map((l, i) => `[#${l.order ?? i + 1} ${String(l.role ?? '')}] ${String(l.content ?? '').slice(0, 240)}`);
  };
  const prevLines = toMessageLines(pData);
  const currLines = toMessageLines(cData);
  const prevSet = new Set(prevLines);
  const currSet = new Set(currLines);
  const requestAdded = currLines.filter((l) => !prevSet.has(l));
  const requestRemoved = prevLines.filter((l) => !currSet.has(l));
  const requestChanged: string[] = [];

  const pReq = (pData.request ?? {}) as {
    systemPrompt?: string;
    tools?: readonly { name?: string }[];
    checkpoints?: readonly { checkpointId?: string }[];
  };
  const cReq = (cData.request ?? {}) as {
    systemPrompt?: string;
    tools?: readonly { name?: string }[];
    checkpoints?: readonly { checkpointId?: string }[];
  };
  if (typeof pReq.systemPrompt === 'string' && typeof cReq.systemPrompt === 'string' && pReq.systemPrompt !== cReq.systemPrompt) {
    requestChanged.push(`systemPrompt: ${pReq.systemPrompt.length} chars -> ${cReq.systemPrompt.length} chars`);
  }
  const pToolNames = new Set((pReq.tools ?? []).map((t) => String(t.name ?? '')).filter(Boolean));
  const cToolNames = new Set((cReq.tools ?? []).map((t) => String(t.name ?? '')).filter(Boolean));
  for (const t of cToolNames) {
    if (!pToolNames.has(t)) requestAdded.push(`[tool] ${t}`);
  }
  for (const t of pToolNames) {
    if (!cToolNames.has(t)) requestRemoved.push(`[tool] ${t}`);
  }
  const pCkpts = new Set((pReq.checkpoints ?? []).map((c) => String(c.checkpointId ?? '')).filter(Boolean));
  const cCkpts = new Set((cReq.checkpoints ?? []).map((c) => String(c.checkpointId ?? '')).filter(Boolean));
  for (const c of cCkpts) {
    if (!pCkpts.has(c)) requestAdded.push(`[checkpoint] ${c}`);
  }
  for (const c of pCkpts) {
    if (!cCkpts.has(c)) requestRemoved.push(`[checkpoint] ${c}`);
  }

  const responseChanged: string[] = [];
  const pRespObj = (pData.response && typeof pData.response === 'object' ? pData.response : null) as
    | { text?: unknown; toolCalls?: readonly { name?: string }[] }
    | null;
  const cRespObj = (cData.response && typeof cData.response === 'object' ? cData.response : null) as
    | { text?: unknown; toolCalls?: readonly { name?: string }[] }
    | null;
  const pResp = typeof pRespObj?.text === 'string' ? pRespObj.text : String(pData.response ?? '');
  const cResp = typeof cRespObj?.text === 'string' ? cRespObj.text : String(cData.response ?? '');
  if (pResp !== cResp) {
    responseChanged.push(`text: ${pResp.slice(0, 120) || '（空）'} -> ${cResp.slice(0, 120) || '（空）'}`);
  }
  const pCalls = (pRespObj?.toolCalls ?? []).map((tc) => String(tc.name ?? '')).filter(Boolean).join(', ');
  const cCalls = (cRespObj?.toolCalls ?? []).map((tc) => String(tc.name ?? '')).filter(Boolean).join(', ');
  if (pCalls !== cCalls) {
    responseChanged.push(`toolCalls: [${pCalls || '无'}] -> [${cCalls || '无'}]`);
  }

  const changed = [
    ...requestChanged,
    ...responseChanged.map((r) => `response.${r}`),
  ];
  return {
    prevRequestId: prevReqId,
    currRequestId: currReqId,
    added: requestAdded,
    removed: requestRemoved,
    changed,
    requestAdded,
    requestRemoved,
    requestChanged,
    responseChanged,
  };
}

export type TaskListener = (entry: JournalEntry) => void;
export type GlobalEventListener = (evt: { readonly taskId?: string; readonly entry: JournalEntry; readonly semanticStage?: string }) => void;

export function toSemanticStage(status: TaskStatus, phase?: 'model' | 'tool', stage?: TaskStage): string {
  if (status === 'ready_for_review' || stage === 'ready_for_review') return '待创建者验收';
  if (status === 'created' || status === 'queued') return '已入队等待执行';
  if (status === 'running') return phase === 'tool' ? '执行工具等待结果' : '发出请求等待响应';
  if (status === 'waiting' || stage === 'waiting_user') return '等待补充信息';
  if (status === 'blocked' || stage === 'blocked_escalated') return '受阻待显式协调';
  if (status === 'stopped') return '已收拢停止';
  if (status === 'succeeded') return '已完成';
  return '执行失败';
}

export interface AgentTurnRunOptions {
  readonly agentKey?: string;
  readonly role: ConsoleAgentRole;
  readonly endpoint: ModelEndpointConfig;
  readonly systemPrompt: string;
  readonly initialMessages: readonly ModelMessage[];
  readonly allowedTools: readonly string[];
  readonly workspaceRoot: string;
  readonly taskId?: string;
  readonly projectId?: string;
  readonly scope: ResourceScope;
  readonly phaseSink?: (phase: 'model' | 'tool') => void;
  readonly onAskUser?: (call: ToolCall, ask: PendingAskQuestion) => Promise<void> | void;
  readonly onTurnEnd?: (call: ToolCall, finalText: string) => Promise<void> | void;
  readonly onFinalTextWithoutTools?: (finalText: string) => Promise<void> | void;
  readonly onSandboxApprovalRequired?: (call: ToolCall, pendingPath: string) => Promise<void> | void;
}

export class TaskRunner {
  readonly store: JsonlStore;
  readonly workspaces: WorkspaceStore;
  private readonly tasks = new Map<string, TaskSnapshot>();
  private readonly scopes = new Map<string, ResourceScope>();
  private readonly phases = new Map<string, 'model' | 'tool'>();
  private readonly activeModelCalls = new Map<string, { readonly ts: string; readonly model: string; readonly messageCount: number }>();
  private readonly listeners = new Map<string, Set<TaskListener>>();
  private readonly globalListeners = new Set<GlobalEventListener>();
  private readonly queue: string[] = [];
  private readonly active = new Set<string>();
  private readonly patrolRunning = new Set<string>();
  private readonly memoryRunning = new Set<string>();
  private readonly maxConcurrent: number;
  private readonly contextWindowTokens: number;
  private readonly logsRoot: string;
  private readonly defaultProjectHighConcurrency: boolean;
  private readonly defaultProjectMaxConcurrency: number;
  private readonly projectConcurrencyOverrides: Readonly<Record<string, ProjectConcurrencyConfig>>;
  private sandboxMode: SandboxConfig['mode'];
  private readonly autoCreatorReview: boolean;
  private readonly idleThresholdMs: number;
  private readonly explicitStates = new Map<string, ExplicitAgentState>();
  private readonly busyAgentCounts = new Map<string, number>();
  private readonly agentRequestSeqs = new Map<string, number>();
  private readonly interruptCooldown = new Map<string, number>();
  private readonly startedAt = Date.now();
  private readonly chatFilePath: string;

  constructor(private readonly options: TaskRunnerOptions) {
    this.store = new JsonlStore(options.dataRoot);
    ensureDefaultAgentsAndSkills(options.dataRoot);
    this.workspaces = new WorkspaceStore(options.dataRoot, options.workspaceRoot, this.store);
    this.chatFilePath = join(options.dataRoot, 'main-chat.jsonl');
    this.logsRoot = options.logsRoot ?? join(options.dataRoot, 'logs');
    this.maxConcurrent = options.maxConcurrent ?? MAX_CONCURRENT_IMPLICIT_SLOTS;
    this.contextWindowTokens = options.contextWindowTokens ?? DEFAULT_CONTEXT_WINDOW_TOKENS;
    this.defaultProjectHighConcurrency = options.defaultProjectHighConcurrency ?? DEFAULT_PROJECT_HIGH_CONCURRENCY;
    this.defaultProjectMaxConcurrency = Math.min(this.maxConcurrent, options.defaultProjectMaxConcurrency ?? DEFAULT_PROJECT_MAX_CONCURRENCY);
    this.projectConcurrencyOverrides = options.projectConcurrency ?? {};
    this.sandboxMode = options.sandbox?.mode ?? 'turbo';
    this.autoCreatorReview = options.autoCreatorReview !== false;
    this.idleThresholdMs = options.idleThresholdMs ?? 120_000;
    if (!options.skipRecovery) {
      this.recoverInterruptedTasks();
    } else {
      for (const taskId of this.store.listTaskIds()) {
        const snap = this.store.rebuildTaskSnapshot(taskId);
        if (snap) this.tasks.set(taskId, snap);
      }
    }
  }

  getSandboxMode(): SandboxConfig['mode'] {
    return this.sandboxMode;
  }

  setSandboxMode(mode: SandboxConfig['mode']): SandboxConfig['mode'] {
    this.sandboxMode = mode;
    return this.sandboxMode;
  }

  private markAgentBusy(agentKey?: string): void {
    if (!agentKey) return;
    const found = this.workspaces.findAgent(agentKey);
    if (found && !found.agent.live) {
      this.workspaces.setAgentRuntime(agentKey, 'activate');
    }
    this.busyAgentCounts.set(agentKey, (this.busyAgentCounts.get(agentKey) ?? 0) + 1);
  }

  private unmarkAgentBusy(agentKey?: string): void {
    if (!agentKey) return;
    const next = Math.max(0, (this.busyAgentCounts.get(agentKey) ?? 0) - 1);
    if (next === 0) this.busyAgentCounts.delete(agentKey);
    else this.busyAgentCounts.set(agentKey, next);
  }

  getAgentRuntimeStatus(agentKey: string): AgentRuntimeStatus {
    const found = this.workspaces.findAgent(agentKey);
    if (found && !found.agent.live) return 'offline';
    if ((this.busyAgentCounts.get(agentKey) ?? 0) > 0) return 'busy';
    for (const activeId of this.active) {
      const t = this.tasks.get(activeId);
      if (t && (t.agentKey === agentKey || t.currentOwner === agentKey) && t.status !== 'waiting') {
        return 'busy';
      }
    }
    return 'idle';
  }

  getExplicitAgentState(agentKey: string): ExplicitAgentState {
    const existing = this.explicitStates.get(agentKey);
    if (existing) return existing;
    const found = this.workspaces.findAgent(agentKey);
    return found?.agent.live ? 'IDLE_LISTENING' : 'DORMANT';
  }

  private setExplicitState(agentKey: string | undefined, state: ExplicitAgentState): void {
    if (!agentKey) return;
    const found = this.workspaces.findAgent(agentKey);
    const role = found?.agent.role;
    if (role !== 'explicit' && role !== 'ceo' && !agentKey.endsWith(':explicit') && !agentKey.endsWith(':ceo')) return;
    this.explicitStates.set(agentKey, state);
  }

  private nextDebugRequestId(agentKey?: string): { readonly requestId: string; readonly agentSeq: number } {
    const k = agentKey ?? 'default';
    const next = (this.agentRequestSeqs.get(k) ?? 0) + 1;
    this.agentRequestSeqs.set(k, next);
    return { requestId: `req-${randomUUID().slice(0, 8)}`, agentSeq: next };
  }

  async runExplicitRecoveryAudit(explicitKey: string, trigger = 'resume'): Promise<ExplicitRecoveryReport> {
    this.setExplicitState(explicitKey, 'RECOVERING');
    const managed = [...this.tasks.values()].filter(
      (t) =>
        t.stage !== 'closed' &&
        (t.creatorId === explicitKey || t.managerId === explicitKey || t.proxyAgent === explicitKey || t.agentKey === explicitKey),
    );
    const auditedTaskIds: string[] = [];
    const resumedTaskIds: string[] = [];
    const waitingTaskIds: string[] = [];
    const blockedTaskIds: string[] = [];
    const reviewTaskIds: string[] = [];

    for (const t of managed) {
      auditedTaskIds.push(t.taskId);
      if (t.status === 'waiting' || t.stage === 'waiting_user') {
        waitingTaskIds.push(t.taskId);
      } else if (t.status === 'blocked' || t.status === 'failed' || t.stage === 'blocked_escalated') {
        blockedTaskIds.push(t.taskId);
      } else if (t.status === 'ready_for_review' || t.stage === 'ready_for_review') {
        reviewTaskIds.push(t.taskId);
        if (this.autoCreatorReview && t.creatorId) {
          void this.runCreatorReviewAndClose(t.taskId);
        }
      } else if (t.status === 'stopped' || (!this.active.has(t.taskId) && !this.queue.includes(t.taskId) && (t.status === 'running' || t.status === 'queued'))) {
        this.resumeTask(t.taskId);
        resumedTaskIds.push(t.taskId);
      }
    }

    const summary = [
      `[恢复审视报告 · ${trigger}]`,
      `- 已核对未关闭任务：${auditedTaskIds.length} 条`,
      `- 已原路恢复执行：${resumedTaskIds.length > 0 ? resumedTaskIds.join(', ') : '无'}`,
      `- 待用户补充（waiting）：${waitingTaskIds.length > 0 ? waitingTaskIds.join(', ') : '无'}`,
      `- 受阻待协调（blocked）：${blockedTaskIds.length > 0 ? blockedTaskIds.join(', ') : '无'}`,
      `- 待验收关闭（ready_for_review）：${reviewTaskIds.length > 0 ? reviewTaskIds.join(', ') : '无'}`,
    ].join('\n');

    this.appendChat('assistant', summary, { isRecoveryReport: true }, explicitKey);
    if (waitingTaskIds.length > 0) this.setExplicitState(explicitKey, 'WAITING_USER');
    else if (resumedTaskIds.length > 0 || blockedTaskIds.length > 0) this.setExplicitState(explicitKey, 'SUPERVISING');
    else if (reviewTaskIds.length > 0) this.setExplicitState(explicitKey, 'REVIEWING');
    else this.setExplicitState(explicitKey, 'IDLE_LISTENING');

    return {
      trigger,
      explicitKey,
      auditedTaskIds,
      resumedTaskIds,
      waitingTaskIds,
      blockedTaskIds,
      reviewTaskIds,
      summary,
    };
  }

  async triggerExplicitInterrupt(
    explicitKey: string,
    event: { readonly kind: ExplicitInterruptKind; readonly taskId: string; readonly detail: string },
  ): Promise<void> {
    const dedupKey = `${explicitKey}:${event.taskId}:${event.kind}`;
    const now = Date.now();
    const lastTs = this.interruptCooldown.get(dedupKey) ?? 0;
    if (now - lastTs < 15_000) return;
    this.interruptCooldown.set(dedupKey, now);

    this.store.append(this.workspaces.inboxPath(explicitKey), 'explicit.interrupt', {
      taskId: event.taskId,
      interruptKind: event.kind,
      detail: event.detail,
      ts: new Date(now).toISOString(),
    });
    this.setExplicitState(explicitKey, 'SUPERVISING');

    const snap = this.tasks.get(event.taskId);
    if (!snap || snap.stage === 'closed' || !this.options.modelStreamer) return;

    const found = this.workspaces.findAgent(explicitKey);
    const ep = this.options.endpoints.interaction ?? this.options.endpoints.default;
    const scope = new ResourceScope();
    const role = found?.agent.role ?? 'explicit';
    const sysPrompt = AGENT_TEMPLATE_TABLE[role].rolePrompt;
    const parentManagerHint =
      role === 'explicit'
        ? '- 若确实超出本项目职责/授权范围无法推进，可向上一级管理者 gp-mvp:ceo 升级（comm.send / task.handoff），或仅在必须由用户亲自决策/授权时调用 ask.user。'
        : '- 若必须由用户亲自决策或补充信息，请调用 ask.user 询问用户。';
    const prompt = `[SUPERVISION_INTERRUPT · ${event.kind}]\n作为该项目的唯一交付负责人（Manager），你管理的任务 ${event.taskId}（${snap.title}）触发了单线向上升级中断：${event.detail}\n\n请严格按 Manager 职责推进：\n1. 先调用 task.inspect(taskId="${event.taskId}") 查清下级执行者当前状态、检查点与阻塞原因；\n2. 围绕项目最终交付目标，优先在自身职责范围内想尽一切合规办法自主推动前进（调用 task.resume(taskId="${event.taskId}", guidance="...") 或 task.handoff 调整方案/协调资源）；\n3. ${parentManagerHint}`;
    try {
      await this.runAgentTurn({
        agentKey: explicitKey,
        role: found?.agent.role ?? 'explicit',
        endpoint: ep,
        systemPrompt: sysPrompt,
        initialMessages: [
          { role: 'system', content: `${SHARED_AGENT_BASE_PROMPT}\n\n${sysPrompt}` },
          { role: 'user', content: prompt },
        ],
        allowedTools: found?.agent.allowedTools ?? AGENT_TEMPLATE_TABLE.explicit.allowedTools,
        workspaceRoot: snap.workspaceCwd ?? this.options.workspaceRoot,
        taskId: event.taskId,
        projectId: snap.projectId ?? found?.project.id,
        scope,
        onAskUser: (_call, pendingAsk) => {
          const updated = this.transitionToWaitingUser(event.taskId, { ...pendingAsk, askedBy: explicitKey }, explicitKey);
          this.appendChat('assistant', pendingAsk.question, { taskId: event.taskId, pendingAsk: updated.pendingAsk }, explicitKey);
          this.setExplicitState(explicitKey, 'WAITING_USER');
        },
      });
    } catch {
      // Supervision turn failure must not crash caller
    } finally {
      await scope.abortAndDispose('explicit_interrupt_done');
      if (this.getExplicitAgentState(explicitKey) === 'SUPERVISING') {
        this.setExplicitState(explicitKey, 'IDLE_LISTENING');
      }
    }
  }

  /**
   * Deterministic startup recovery from persistent CAS lock + resumeCheckpointId:
   * - Tasks interrupted mid-execution (`activeLease` present or `running`/`queued` while non-closed)
   *   reclaim their lease (`ownerEpoch + 1`) under the persisted `currentOwner` and resume from `resumeCheckpointId`.
   * - Tasks in `waiting_user` preserve `currentOwner = 'user'` + `pendingAsk` without invoking any model.
   * - Tasks in `ready_for_review` wake their `creatorId` to complete verification and closure.
   */
  private recoverInterruptedTasks(): void {
    const pendingReviews: string[] = [];
    for (const taskId of this.store.listTaskIds()) {
      let snap = this.store.rebuildTaskSnapshot(taskId);
      if (!snap) continue;
      const needsExecutionRecovery =
        snap.stage !== 'closed' &&
        snap.status !== 'waiting' &&
        snap.status !== 'ready_for_review' &&
        snap.status !== 'stopped' &&
        snap.status !== 'succeeded' &&
        snap.status !== 'failed' &&
        (snap.activeLease !== undefined || snap.status === 'running' || snap.status === 'queued');

      if (needsExecutionRecovery) {
        const crashedSideEffects = this.collectUncleanTurnTools(taskId, snap.resumeCheckpointId);
        if (crashedSideEffects.length > 0) {
          this.store.append(this.store.journalPath(taskId), 'recovery.interrupted_turn', {
            fromCheckpointId: snap.resumeCheckpointId ?? null,
            previousOwner: snap.currentOwner ?? snap.agentKey ?? null,
            completedToolsBeforeCrash: crashedSideEffects,
          });
        }
        const holder = snap.currentOwner && snap.currentOwner !== 'user'
          ? snap.currentOwner
          : (snap.agentKey ?? 'gp-mvp:ceo');
        const recovered = taskAcquireLeaseOp(this.store, {
          taskId,
          holder,
          expectedEpoch: snap.ownerEpoch,
          recovered: true,
        });
        snap = recovered.snapshot;
        this.tasks.set(taskId, snap);
        if (!this.queue.includes(taskId)) this.queue.push(taskId);
        continue;
      }

      this.tasks.set(taskId, snap);
      if (snap.status === 'ready_for_review' && this.autoCreatorReview && snap.creatorId) {
        pendingReviews.push(taskId);
      }
    }
    if (this.queue.length > 0) {
      queueMicrotask(() => this.drainQueue());
    }
    for (const reviewTaskId of pendingReviews) {
      queueMicrotask(() => {
        void this.runCreatorReviewAndClose(reviewTaskId);
      });
    }
  }

  private collectUncleanTurnTools(taskId: string, resumeCheckpointId?: string): string[] {
    const journal = this.store.replay(this.store.journalPath(taskId));
    let startIdx = 0;
    if (resumeCheckpointId) {
      const idx = journal.findIndex(
        (e) => e.kind === 'checkpoint' && (e.data as { checkpointId?: string }).checkpointId === resumeCheckpointId,
      );
      if (idx >= 0) startIdx = idx + 1;
    }
    const tools: string[] = [];
    for (const entry of journal.slice(startIdx)) {
      if (entry.kind === 'tool.result' && entry.data.ok === true && typeof entry.data.name === 'string') {
        tools.push(entry.data.name);
      }
    }
    return tools;
  }

  private projectTask(t: TaskSnapshot): TaskSnapshot & { readonly semanticStage: string; readonly runtimeStatus: AgentRuntimeStatus } {
    const isActivelyRunning = this.active.has(t.taskId) && t.status !== 'waiting';
    const isQueuedInQueue = this.queue.includes(t.taskId) && !this.active.has(t.taskId);
    let status: TaskStatus = t.status;
    if (isActivelyRunning) {
      status = 'running';
    } else if (isQueuedInQueue) {
      status = 'queued';
    } else if (t.status === 'running') {
      // Framework truth: no active runner loop owns this taskId right now.
      status = 'stopped';
    }
    const runtimeStatus: AgentRuntimeStatus = isActivelyRunning
      ? 'busy'
      : isQueuedInQueue || status === 'waiting' || status === 'ready_for_review' || status === 'blocked'
        ? 'idle'
        : 'offline';
    return {
      ...t,
      status,
      runtimeStatus,
      semanticStage: toSemanticStage(status, this.phases.get(t.taskId), t.stage),
    };
  }

  getSemanticStage(taskId: string): string {
    const snap = this.tasks.get(taskId);
    if (!snap) return '未知状态';
    const isQueuedInQueue = this.queue.includes(taskId) && !this.active.has(taskId);
    if ((snap.status === 'queued' || isQueuedInQueue) && this.active.size > 0) {
      const ownerKey = snap.currentOwner && snap.currentOwner !== 'user' ? snap.currentOwner : snap.agentKey;
      const activeSnaps = [...this.active]
        .map((id) => this.tasks.get(id))
        .filter((t): t is TaskSnapshot => Boolean(t && t.status !== 'waiting'));
      const blocker =
        activeSnaps.find((t) => (t.currentOwner && t.currentOwner !== 'user' ? t.currentOwner : t.agentKey) === ownerKey) ??
        activeSnaps[0];
      if (blocker) return `排队中（等待「${blocker.title.slice(0, 14)}」完成）`;
    }
    return toSemanticStage(snap.status, this.phases.get(taskId), snap.stage);
  }

  listTasks(projectId?: string): Array<TaskSnapshot & { readonly semanticStage: string }> {
    const all = [...this.tasks.values()]
      .sort((a, b) => b.updatedAt.localeCompare(a.updatedAt))
      .map((t) => this.projectTask(t));
    return projectId ? this.workspaces.filterTasksForProject(projectId, all) : all;
  }

  getTask(taskId: string): (TaskSnapshot & { readonly semanticStage: string }) | undefined {
    const t = this.tasks.get(taskId);
    return t ? this.projectTask(t) : undefined;
  }

  getLatestCheckpoint(taskId: string): CheckpointData | undefined {
    return this.tasks.get(taskId)?.checkpoint;
  }

  getStructuredContext(taskId: string): Array<{
    readonly order: number;
    readonly layer: string;
    readonly role: string;
    readonly bytes: number;
    readonly summary: string;
  }> {
    const snap = this.tasks.get(taskId);
    if (!snap) return [];
    const ckptCount = snap.checkpoints?.length ?? (snap.checkpoint ? 1 : 0);
    const failedCount = snap.failedAttempts?.length ?? 0;
    const journal = this.readJournal(taskId);
    const liveEntries = journal.filter((e) => e.kind === 'tool.call' || e.kind === 'tool.result' || e.kind === 'model.text');
    const ownerInfo = `owner=${snap.currentOwner ?? snap.agentKey ?? 'none'} epoch=${snap.ownerEpoch ?? 0} stage=${snap.stage ?? snap.status}`;
    const layers = [
      {
        order: 1,
        layer: '系统与角色提示词层 (Shared Agent Base)',
        role: 'system',
        text: SHARED_AGENT_BASE_PROMPT,
        summary: `共享推理骨架 + 角色定制 (${snap.agentKey ?? 'execution'})`,
      },
      {
        order: 2,
        layer: '任务合同与持久化责任锁层 (CAS Ledger)',
        role: 'system',
        text: `${JSON.stringify(snap.contract ?? { directive: snap.directive })}\n${ownerInfo}`,
        summary: `${snap.contract ? `${snap.contract.contractId}: ${snap.contract.title}` : snap.title} [${ownerInfo}]`,
      },
      {
        order: 3,
        layer: '已提交检查点摘要层 (Committed Checkpoints)',
        role: 'system',
        text: JSON.stringify(snap.checkpoints ?? []),
        summary: `共 ${ckptCount} 个已提交检查点 (断点=${snap.resumeCheckpointId ?? '初始'})`,
      },
      {
        order: 4,
        layer: '失败分支回退记忆层 (Failed Attempts)',
        role: 'system',
        text: JSON.stringify(snap.failedAttempts ?? []),
        summary: `共 ${failedCount} 条失败分支避坑记忆`,
      },
      {
        order: 5,
        layer: '当前未完成轮完整流层 (Live Turn Stream)',
        role: 'user',
        text: JSON.stringify(liveEntries),
        summary: `指令 + ${liveEntries.length} 条当轮工具/输出事件`,
      },
    ];
    return layers.map((l) => ({
      order: l.order,
      layer: l.layer,
      role: l.role,
      bytes: Buffer.from(l.text, 'utf8').length,
      summary: l.summary,
    }));
  }

  getDebugContextView(
    agentKey: string,
    taskOrOpts?: string | { readonly taskId?: string; readonly isolateQa?: boolean },
  ): {
    readonly persistent: {
      readonly systemPrompt: string;
      readonly contractSummary: string;
      readonly checkpoints: readonly {
        readonly checkpointId: string;
        readonly outcome: string;
        readonly summary: string;
        readonly purpose?: string;
        readonly process?: string;
        readonly result?: string;
        readonly detailId?: string;
      }[];
      readonly failedAttempts: readonly {
        readonly checkpointId: string;
        readonly reason: string;
        readonly summary: string;
        readonly detailId?: string;
      }[];
    };
    readonly dynamic: {
      readonly activeTaskId: string | null;
      readonly directive: string;
      readonly semanticStage: string;
      readonly currentOwner: string | null;
      readonly ownerEpoch: number;
      readonly liveStepCount: number;
    };
    readonly staticSections: {
      readonly systemPrompt: string;
      readonly rolePrompt: string;
      readonly tools: readonly { readonly name: string; readonly description: string }[];
      readonly agentsMd: readonly { readonly scope: string; readonly path: string; readonly content: string; readonly tokens: number }[];
      readonly skills: readonly { readonly name: string; readonly description: string; readonly path: string; readonly scope: string }[];
    };
    readonly checkpoints: readonly {
      readonly checkpointId: string;
      readonly outcome: string;
      readonly summary: string;
      readonly tokens: number;
      readonly compressed?: { readonly purpose?: string; readonly process?: string; readonly result?: string; readonly summary?: string };
      readonly detailRef?: { readonly detailId: string };
    }[];
    readonly failedAttempts: readonly {
      readonly checkpointId: string;
      readonly reason: string;
      readonly summary: string;
      readonly detailRef?: { readonly detailId: string };
    }[];
    readonly liveTurn: readonly { readonly role: string; readonly content: string }[];
    readonly contextBudget: {
      readonly windowTokens: number;
      readonly usedTokens: number;
      readonly usedPercent: number;
      readonly systemPromptTokens: number;
      readonly rolePromptTokens: number;
      readonly agentsMdTokens: number;
      readonly skillsTokens: number;
      readonly toolsTokens: number;
      readonly checkpointsTotalTokens: number;
      readonly liveTurnTokens: number;
    };
  } {
    const taskId = typeof taskOrOpts === 'string' ? taskOrOpts : taskOrOpts?.taskId;
    const isolateQa = typeof taskOrOpts === 'object' && Boolean(taskOrOpts?.isolateQa);
    const found = this.workspaces.findAgent(agentKey);
    const role = found?.agent.role ?? 'explicit';
    const candidateTasks = this.listTasks(found?.project.id).filter(
      (t) => t.agentKey === agentKey || t.currentOwner === agentKey,
    );
    const snap = isolateQa && !taskId
      ? undefined
      : ((taskId ? this.tasks.get(taskId) : undefined) ?? candidateTasks[0]);
    const sysPrompt = composeAgentSystemPrompt(role, 'execution', this.buildSessionCheckpointSummary(agentKey, snap?.taskId));
    const roleCfg = ROLE_CONFIG_TABLE.execution;
    const allowedTools = found?.agent.allowedTools ?? roleCfg.allowedTools;
    const tools = CORE_TOOL_DEFINITIONS
      .filter((t) => allowedTools.includes(t.name) || allowedTools.includes(normalizeToolName(t.name)))
      .map((t) => ({ name: t.name, description: t.description }));
    const ckpts = (snap?.checkpoints ?? (snap?.checkpoint ? [snap.checkpoint] : [])).map((c) => ({
      checkpointId: c.checkpointId,
      outcome: c.outcome,
      summary: c.compressed?.summary ?? c.summary,
      ...(c.compressed?.purpose ? { purpose: c.compressed.purpose } : {}),
      ...(c.compressed?.process ? { process: c.compressed.process } : {}),
      ...(c.compressed?.result ? { result: c.compressed.result } : {}),
      ...(c.detailRef?.detailId ? { detailId: c.detailRef.detailId } : {}),
    }));
    const failed = (snap?.failedAttempts ?? []).map((f) => ({
      checkpointId: f.checkpointId,
      reason: f.reason,
      summary: f.summary,
      ...(f.detailRef?.detailId ? { detailId: f.detailRef.detailId } : {}),
    }));
    const steps = snap ? this.getTaskSteps(snap.taskId) : [];
    const liveMsgs = snap ? this.buildModelContext(snap.taskId, snap).slice(2).map((m) => ({
      role: m.role,
      content: m.content || JSON.stringify(m.toolCalls ?? []),
    })) : [];
    const estTokens = (s: string): number => (s ? Math.max(1, Math.ceil(Buffer.from(s, 'utf8').length / 3.5)) : 0);
    const wsRoot = snap?.workspaceCwd ?? found?.project.cwd ?? this.options.workspaceRoot;
    const loadedCtx = loadWorkspaceContextFiles(this.options.dataRoot, wsRoot);
    const agentsMd = loadedCtx.agentsDocs.map((doc) => ({
      scope: doc.scope,
      path: doc.path,
      content: doc.content,
      tokens: estTokens(doc.content),
    }));
    const agentsMdTokens = agentsMd.reduce((sum, d) => sum + d.tokens, 0);
    const skillsText = loadedCtx.skills.map((s) => `- ${s.name} (${s.path}): ${s.description}`).join('\n');
    const skillsTokens = estTokens(skillsText);
    const systemPromptTokens = estTokens(SHARED_AGENT_BASE_PROMPT);
    const rolePromptTokens = estTokens(sysPrompt);
    const toolsTokens = estTokens(JSON.stringify(tools));
    const mappedCheckpoints = (snap?.checkpoints ?? (snap?.checkpoint ? [snap.checkpoint] : [])).map((c) => {
      const ckptText = [
        c.checkpointId,
        c.outcome,
        c.compressed?.purpose ?? '',
        c.compressed?.process ?? '',
        c.compressed?.result ?? c.compressed?.summary ?? c.summary,
      ].join('\n');
      return {
        checkpointId: c.checkpointId,
        outcome: c.outcome,
        summary: c.compressed?.summary ?? c.summary,
        tokens: estTokens(ckptText),
        ...(c.compressed ? { compressed: c.compressed } : {}),
        ...(c.detailRef ? { detailRef: c.detailRef } : {}),
      };
    });
    const checkpointsTotalTokens = mappedCheckpoints.reduce((sum, c) => sum + c.tokens, 0);
    const liveTurnTokens = liveMsgs.reduce((sum, m) => sum + estTokens(`${m.role}:${m.content}`), 0);
    const windowTokens = this.contextWindowTokens;
    const usedTokens = systemPromptTokens + rolePromptTokens + agentsMdTokens + skillsTokens + toolsTokens + checkpointsTotalTokens + liveTurnTokens;
    const usedPercent = Number(((usedTokens / windowTokens) * 100).toFixed(1));
    return {
      persistent: {
        systemPrompt: sysPrompt,
        contractSummary: snap?.contract ? `${snap.contract.contractId} · ${snap.contract.title}` : (snap?.title ?? '（当前无挂载任务合同）'),
        checkpoints: ckpts,
        failedAttempts: failed,
      },
      dynamic: {
        activeTaskId: snap?.taskId ?? null,
        directive: snap?.directive ?? '',
        semanticStage: snap ? this.getSemanticStage(snap.taskId) : '空闲待命',
        currentOwner: snap?.currentOwner ?? null,
        ownerEpoch: snap?.ownerEpoch ?? 0,
        liveStepCount: steps.length,
      },
      staticSections: {
        systemPrompt: SHARED_AGENT_BASE_PROMPT,
        rolePrompt: sysPrompt,
        tools,
        agentsMd,
        skills: loadedCtx.skills,
      },
      checkpoints: mappedCheckpoints,
      failedAttempts: (snap?.failedAttempts ?? []).map((f) => ({
        checkpointId: f.checkpointId,
        reason: f.reason,
        summary: f.summary,
        ...(f.detailRef ? { detailRef: f.detailRef } : {}),
      })),
      liveTurn: liveMsgs,
      contextBudget: {
        windowTokens,
        usedTokens,
        usedPercent,
        systemPromptTokens,
        rolePromptTokens,
        agentsMdTokens,
        skillsTokens,
        toolsTokens,
        checkpointsTotalTokens,
        liveTurnTokens,
      },
    };
  }

  async releaseTaskResources(taskId: string): Promise<void> {
    const scope = this.scopes.get(taskId);
    if (scope) {
      this.scopes.delete(taskId);
      await scope.abortAndDispose('released');
    }
    this.active.delete(taskId);
    this.phases.delete(taskId);
  }

  status(): {
    readonly ok: true;
    readonly uptimeMs: number;
    readonly activeCount: number;
    readonly queuedCount: number;
    readonly maxConcurrent: number;
    readonly sandboxMode: SandboxConfig['mode'];
    readonly patrolActiveCount: number;
    readonly pendingMemoryApprovals: number;
    readonly tasks: Array<TaskSnapshot & { readonly semanticStage: string }>;
    readonly totalTasks: number;
  } {
    return {
      ok: true,
      uptimeMs: Date.now() - this.startedAt,
      activeCount: this.active.size,
      queuedCount: this.queue.length,
      maxConcurrent: this.maxConcurrent,
      sandboxMode: this.sandboxMode,
      patrolActiveCount: this.patrolRunning.size,
      pendingMemoryApprovals: this.workspaces.listPendingMemoryApprovals().length,
      tasks: this.listTasks(),
      totalTasks: this.tasks.size,
    };
  }

  private sessionFilePath(agentKey?: string): string {
    return agentKey ? this.workspaces.sessionPath(agentKey) : this.chatFilePath;
  }

  private agentDebugTracePath(agentKey?: string): string {
    const safe = (agentKey ?? 'main').replace(/[^a-zA-Z0-9._-]/g, '_');
    return join(this.options.dataRoot, 'debug', `${safe}.trace.jsonl`);
  }

  removeSessionMessage(agentKey: string | undefined, seq: number): JournalEntry[] {
    const file = this.sessionFilePath(agentKey);
    const kept = this.store.replay(file).filter((e) => e.seq !== seq);
    this.store.replace(file, kept);
    return kept;
  }

  removeTaskCheckpoint(taskId: string, checkpointId: string): TaskSnapshot | undefined {
    const journalPath = this.store.journalPath(taskId);
    const entries = this.store.replay(journalPath);
    if (entries.length === 0) return undefined;
    const kept = entries.filter((e) => {
      if (e.kind === 'checkpoint' && (e.data as { checkpointId?: string }).checkpointId === checkpointId) return false;
      if (e.kind === 'checkpoint.failed_attempt') {
        const d = e.data as { checkpointId?: string; parentCheckpointId?: string };
        if (d.checkpointId === checkpointId || d.parentCheckpointId === checkpointId) return false;
      }
      return true;
    });
    this.store.replace(journalPath, kept);
    const rebuilt = this.store.rebuildTaskSnapshot(taskId);
    if (rebuilt) this.tasks.set(taskId, rebuilt);
    return rebuilt;
  }

  removeTaskEntry(taskId: string, seq: number): TaskSnapshot | undefined {
    const journalPath = this.store.journalPath(taskId);
    const entries = this.store.replay(journalPath);
    if (entries.length === 0) return undefined;
    const kept = entries.filter((e) => e.seq !== seq);
    this.store.replace(journalPath, kept);
    const rebuilt = this.store.rebuildTaskSnapshot(taskId);
    if (rebuilt) this.tasks.set(taskId, rebuilt);
    return rebuilt;
  }

  removeTask(taskId: string): boolean {
    const existed = this.tasks.delete(taskId);
    if (existed) {
      this.store.replace(this.store.journalPath(taskId), []);
    }
    return existed;
  }

  forkSessionAt(agentKey: string, seq: number): { readonly forkId: string; readonly agentKey: string; readonly messages: JournalEntry[] } {
    const path = this.sessionFilePath(agentKey);
    const sliced = this.store.replay(path).filter((e) => e.seq <= seq);
    const forkId = `fork-${randomUUID().slice(0, 8)}`;
    const archivePath = join(dirname(path), 'forks', `${forkId}.jsonl`);
    this.store.replace(archivePath, sliced);
    const inheritedLines = sliced
      .filter((e) => (e.data?.role === 'user' || e.data?.role === 'assistant') && typeof e.data?.content === 'string')
      .slice(-10)
      .map((e) => `${e.data.role}: ${String(e.data.content).slice(0, 240)}`);
    this.store.replace(path, []);
    const marker = this.appendChat(
      'system',
      `已从 #${seq} 分叉重开会话（继承前序 ${inheritedLines.length} 条上下文）`,
      { forkId, inheritedContext: inheritedLines.join('\n') },
      agentKey,
    );
    return { forkId, agentKey, messages: [marker] };
  }

  async rerunSessionFrom(agentKey: string | undefined, seq: number, overrideText?: string): Promise<unknown> {
    const file = this.sessionFilePath(agentKey);
    const entries = this.store.replay(file);
    const target = entries.find((e) => e.seq === seq);
    const inputText = overrideText?.trim() || (typeof target?.data?.content === 'string' ? target.data.content : '');
    if (!inputText) throw new Error(`no message content at seq ${seq}`);
    const kept = entries.filter((e) => e.seq < seq);
    this.store.replace(file, kept);
    return this.receiveExplicitInput(inputText, { agentKey });
  }

  getAgentDebugRequests(agentKey?: string, limit = 30): JournalEntry[] {
    return this.store.tail(this.agentDebugTracePath(agentKey), limit);
  }

  readChatHistory(limit = 200, agentKey?: string): JournalEntry[] {
    return this.store.tail(this.sessionFilePath(agentKey), limit);
  }

  private appendChat(
    role: 'user' | 'assistant' | 'system',
    content: string,
    extra?: Record<string, unknown>,
    agentKey?: string,
  ): JournalEntry {
    const entry = this.store.append(this.sessionFilePath(agentKey), 'chat.message', {
      role,
      content,
      ...(agentKey ? { agentKey } : {}),
      ...extra,
    });
    for (const listener of this.globalListeners) listener({ entry });
    return entry;
  }

  /**
   * Standard Explicit Agent user-reply comprehension & translation before handing back to Implicit Agent.
   */
  private async comprehendUserReplyViaExplicit(input: {
    readonly snap: TaskSnapshot;
    readonly userReply: string;
    readonly explicitKey?: string;
  }): Promise<string> {
    const raw = input.userReply.trim();
    if (!raw) return raw;
    // Match option ID if user selected a structured option ID
    const matchedOpt = input.snap.pendingAsk?.options?.find((o) => o.id === raw || o.label === raw);
    const normalizedUserText = matchedOpt
      ? `${matchedOpt.label}${matchedOpt.description ? `（${matchedOpt.description}）` : ''}`
      : raw;

    const endpoint = this.options.endpoints.interaction ?? this.options.endpoints.default;
    const role: ConsoleAgentRole = input.explicitKey
      ? (this.workspaces.findAgent(input.explicitKey)?.agent.role ?? 'explicit')
      : 'explicit';
    const sysPrompt = composeAgentSystemPrompt(
      role,
      'execution',
      '[EXPLICIT_REPLY_COMPREHENSION]\n理解用户针对等待问题的回答，提炼为清晰、无歧义的执行补充指令，直接输出提炼后的指令正文（不要多余客套）。',
    );
    const promptBody = [
      `任务ID: ${input.snap.taskId}`,
      `原定目标: ${input.snap.directive}`,
      `待答问题: ${input.snap.waitingQuestion ?? input.snap.pendingAsk?.question ?? '请补充信息'}`,
      `用户原始回答：${normalizedUserText}`,
    ].join('\n');

    try {
      const scope = new ResourceScope();
      let translated = '';
      await this.runAgentTurn({
        agentKey: input.explicitKey,
        role,
        endpoint,
        systemPrompt: sysPrompt,
        initialMessages: [
          { role: 'system', content: sysPrompt },
          { role: 'user', content: promptBody },
        ],
        allowedTools: [],
        workspaceRoot: input.snap.workspaceCwd ?? this.options.workspaceRoot,
        taskId: input.snap.taskId,
        projectId: input.snap.projectId,
        scope,
        onFinalTextWithoutTools: (txt) => {
          translated = txt.trim();
        },
      });
      await scope.dispose();
      return translated || normalizedUserText;
    } catch {
      return normalizedUserText;
    }
  }

  async receiveExplicitInput(
    text: string,
    options?: {
      readonly taskId?: string;
      readonly agentKey?: string;
      readonly mode?: 'auto' | 'steer' | 'queue';
      readonly images?: readonly ImageAttachment[];
      readonly hopDepth?: number;
      readonly forwardedFrom?: string;
    },
  ): Promise<{
    readonly interactionId: string;
    readonly decision: ExplicitIntakeDecision | { readonly kind: 'resumed' | 'steered'; readonly taskId: string };
    readonly task?: TaskSnapshot & { readonly semanticStage: string };
    readonly routedProjectId?: string;
    readonly routedToAgentKey?: string;
  }> {
    const interactionId = `interaction-${randomUUID().slice(0, 8)}`;
    const agentKey = options?.agentKey;
    let workspaceCwd: string | undefined;
    let projectId: string | undefined;
    let managerId: string | undefined;
    if (agentKey) {
      const found = this.workspaces.findAgent(agentKey);
      if (found) {
        if (!found.agent.live) this.workspaces.setAgentRuntime(agentKey, 'activate');
        workspaceCwd = found.project.cwd;
        projectId = found.project.id;
        managerId = found.project.managerId;
      }
    }
    const priorHistory = this.readChatHistory(12, agentKey);

    // Waiting-user task: Explicit Agent comprehends user reply first, then atomically hands back to executor!
    const waitingTarget =
      (options?.taskId ? this.tasks.get(options.taskId) : undefined) ??
      (agentKey
        ? [...this.tasks.values()].find(
            (t) => t.status === 'waiting' && (t.proxyAgent === agentKey || t.creatorId === agentKey || t.agentKey === agentKey),
          )
        : undefined);

    if (waitingTarget && waitingTarget.status === 'waiting') {
      const proxyExplicit = waitingTarget.pendingAsk?.askedBy ?? waitingTarget.proxyAgent ?? agentKey ?? waitingTarget.creatorId ?? 'explicit';
      this.appendChat('user', text, { taskId: waitingTarget.taskId }, proxyExplicit);
      const comprehended = await this.comprehendUserReplyViaExplicit({
        snap: waitingTarget,
        userReply: text,
        explicitKey: proxyExplicit,
      });
      const task = this.appendInput(waitingTarget.taskId, comprehended, {
        rawUserText: text,
        comprehendedBy: proxyExplicit,
      });
      this.appendChat(
        'system',
        `显式 Agent 已理解补充说明并移交任务 ${waitingTarget.taskId} 继续执行：${comprehended}`,
        { taskId: waitingTarget.taskId },
        proxyExplicit,
      );
      return {
        interactionId,
        decision: { kind: 'resumed', taskId: waitingTarget.taskId },
        task: { ...task, semanticStage: this.getSemanticStage(task.taskId) },
      };
    }

    const userChatMeta = {
      ...(options?.taskId ? { taskId: options.taskId } : {}),
      ...(options?.images && options.images.length > 0 ? { images: options.images } : {}),
    };
    const userEntry = this.appendChat('user', text, Object.keys(userChatMeta).length > 0 ? userChatMeta : undefined, agentKey);
    const userMsgSeq = userEntry.seq;
    const userPreview = text.replace(/\s+/g, ' ').trim().slice(0, 80);

    // Direct follow-up conversation inside a specific Implicit Runtime (1 runtime = 1 task, append to same taskId).
    if (agentKey && agentKey.endsWith(':implicit') && options?.taskId) {
      const target = this.tasks.get(options.taskId);
      if (target) {
        const isTerminal =
          target.status === 'succeeded' || target.status === 'stopped' || target.status === 'failed' || target.stage === 'closed';
        const updated = this.appendInput(target.taskId, text, {
          rawUserText: text,
          comprehendedBy: agentKey,
          reviveHistorical: isTerminal,
          ...(options?.images && options.images.length > 0 ? { images: options.images } : {}),
        });
        this.appendChat(
          'system',
          isTerminal
            ? `已在当前隐式 Runtime 唤醒任务 ${target.taskId} 并追加指令继续执行`
            : `已在当前隐式 Runtime 向任务 ${target.taskId} 追加指令`,
          { taskId: target.taskId },
          agentKey,
        );
        return {
          interactionId,
          decision: { kind: 'resumed', taskId: target.taskId },
          task: this.projectTask(updated),
        };
      }
    }

    const activeTask = this.findActiveTaskForAgent(agentKey);
    if (activeTask && options?.mode === 'steer') {
      await this.stop(activeTask.taskId, 'steered');
      const resumed = this.resumeTask(activeTask.taskId, text);
      this.appendChat('system', `已执行 Steering 转向，任务 ${activeTask.taskId} 保留检查点并按新指令继续`, { taskId: activeTask.taskId }, agentKey);
      return {
        interactionId,
        decision: { kind: 'steered', taskId: activeTask.taskId },
        task: { ...resumed, semanticStage: this.getSemanticStage(resumed.taskId) },
      };
    }

    const endpoint = this.options.endpoints.interaction ?? this.options.endpoints.default;
    const agentRole = agentKey ? (this.workspaces.findAgent(agentKey)?.agent.role ?? 'explicit') : 'explicit';
    this.setExplicitState(agentKey, 'INTAKING');
    const sessionCkpts = this.buildSessionCheckpointSummary(agentKey);
    const intakePrompt = composeAgentSystemPrompt(agentRole, 'intake', sessionCkpts);
    const hopDepth = options?.hopDepth ?? 0;
    const allManagedTasks = this.listTasks(projectId).filter(
      (t) => t.creatorId === agentKey || t.managerId === agentKey || t.agentKey === agentKey,
    );
    const isTerminalStatus = (status: string, stage?: string): boolean =>
      status === 'succeeded' || status === 'stopped' || status === 'failed' || stage === 'closed';
    const managedTasks = allManagedTasks
      .filter((t) => !isTerminalStatus(t.status, t.stage))
      .slice(0, 12)
      .map((t) => ({
        taskId: t.taskId,
        title: t.title,
        status: t.status,
        stage: t.stage,
        currentOwner: t.currentOwner,
        summary: t.checkpoint?.summary,
      }));
    const historicalTasks = allManagedTasks
      .filter((t) => isTerminalStatus(t.status, t.stage))
      .slice(0, 10)
      .map((t) => ({
        taskId: t.taskId,
        title: t.title,
        status: t.status,
        stage: t.stage,
        currentOwner: t.currentOwner,
        summary: t.checkpoint?.compressed?.summary ?? t.checkpoint?.summary ?? t.output,
      }));
    const availableProjects = hopDepth < 2
      ? this.workspaces.list().workspaces.flatMap((ws) =>
          ws.projects.flatMap((p) => {
            const exp = p.agents.find((a) => a.role === 'explicit');
            if (!exp || exp.key === agentKey || exp.key === options?.forwardedFrom) return [];
            return [{ projectId: p.id, projectName: p.name, cwd: p.cwd, explicitKey: exp.key }];
          }),
        )
      : [];
    const availableTargets = this.workspaces.list().workspaces.flatMap((ws) =>
      ws.projects.flatMap((p) => {
        const imp = p.agents.find((a) => a.role === 'implicit');
        return imp ? [{ projectName: p.name, cwd: p.cwd, implicitKey: imp.key }] : [];
      }),
    );
    const historyMessages = priorHistory.flatMap((e) => {
      if ((e.data?.role === 'user' || e.data?.role === 'assistant') && typeof e.data?.content === 'string') {
        return [{ role: e.data.role as 'user' | 'assistant', content: String(e.data.content) }];
      }
      if (e.data?.role === 'system' && typeof e.data?.inheritedContext === 'string' && e.data.inheritedContext.trim()) {
        return [{ role: 'assistant' as const, content: `[分叉继承上下文]\n${e.data.inheritedContext}` }];
      }
      return [];
    });

    const currentFound = agentKey ? this.workspaces.findAgent(agentKey) : undefined;
    const currentWsRoot = workspaceCwd ?? currentFound?.project.cwd ?? this.options.workspaceRoot;
    const localAgentsDoc = loadWorkspaceContextFiles(this.options.dataRoot, currentWsRoot).agentsDocs.find(
      (d) => d.scope === 'local',
    );
    const currentContext = {
      agentKey: agentKey ?? 'gp-mvp:ceo',
      role: agentRole,
      projectId: projectId ?? currentFound?.project.id ?? 'gp-mvp',
      projectName: currentFound?.project.name ?? '全局控制台',
      cwd: currentWsRoot,
      ...(localAgentsDoc ? { localAgentsMd: localAgentsDoc.content } : {}),
    };

    let intakeRequestId: string | undefined;
    const decision = await runWithRetry(
      async () => {
        this.markAgentBusy(agentKey);
        try {
          let intakeMeta: { readonly systemPrompt: string; readonly usage?: ModelUsage; readonly cacheHitRate: number | null } | undefined;
          const d = await intakeOp({
            text,
            ...(options?.images && options.images.length > 0 ? { images: options.images } : {}),
            cacheKey: `ha-intake-${agentKey ?? 'ceo'}`,
            endpoint,
            systemPrompt: intakePrompt,
            currentContext,
            historyMessages,
            managedTasks,
            historicalTasks,
            availableProjects,
            availableTargets,
            signal: AbortSignal.timeout(120_000),
            modelStreamer: this.options.modelStreamer,
            onMeta: (m) => {
              intakeMeta = m;
            },
          });
          const actualSysPrompt = intakeMeta?.systemPrompt ?? intakePrompt;
          const reqMeta = this.nextDebugRequestId(agentKey);
          intakeRequestId = reqMeta.requestId;
          const layers = [
            { order: 1, layer: '系统与会话检查点提示词', role: 'system', content: actualSysPrompt },
            { order: 2, layer: '近期会话历史', role: 'history', content: historyMessages.map((m) => `${m.role}: ${m.content}`).join('\n') || '（无历史）' },
            { order: 3, layer: '当前用户输入', role: 'user', content: text },
          ];
          this.store.append(this.agentDebugTracePath(agentKey), 'debug.exchange', {
            requestId: reqMeta.requestId,
            agentSeq: reqMeta.agentSeq,
            agentKey: agentKey ?? null,
            phase: 'intake',
            userMsgSeq,
            userPreview,
            ...(options?.taskId ? { taskId: options.taskId } : {}),
            model: endpoint.model,
            protocol: endpoint.protocol,
            layers,
            request: {
              systemPrompt: actualSysPrompt,
              rolePrompt: actualSysPrompt,
              tools: [],
              checkpoints: [],
              messages: [...historyMessages, { role: 'user', content: text }],
            },
            response: {
              text: JSON.stringify(d, null, 2),
              toolCalls: [],
              ...(intakeMeta?.usage ? { usage: intakeMeta.usage } : {}),
              cacheHitRate: intakeMeta?.cacheHitRate ?? null,
            },
          });
          return d;
        } catch (err) {
          if (err instanceof Error && (err.name === 'TimeoutError' || err.name === 'AbortError')) {
            throw Object.assign(err, { retryable: true });
          }
          throw err;
        } finally {
          this.unmarkAgentBusy(agentKey);
        }
      },
      { maxRetries: 3, baseDelayMs: 500, signal: new AbortController().signal },
    );

    const forwardToProjectExplicit = async (
      targetProj: { readonly projectId: string; readonly projectName: string; readonly cwd: string; readonly explicitKey: string },
      forwardDirective: string,
      reason?: string,
    ) => {
      const targetFound = this.workspaces.findAgent(targetProj.explicitKey);
      if (targetFound && !targetFound.agent.live) {
        this.workspaces.setAgentRuntime(targetProj.explicitKey, 'activate');
      }
      if (agentKey) {
        sendAgentMessage({
          store: this.store,
          workspaces: this.workspaces,
          fromAgentKey: agentKey,
          toAgentKey: targetProj.explicitKey,
          kind: 'directive',
          subject: `项目/CWD 路由转交：${targetProj.projectName}`,
          body: forwardDirective,
        });
      }
      const forwarded = await this.receiveExplicitInput(forwardDirective, {
        agentKey: targetProj.explicitKey,
        mode: options?.mode,
        ...(options?.images && options.images.length > 0 ? { images: options.images } : {}),
        hopDepth: hopDepth + 1,
        forwardedFrom: agentKey,
      });
      this.setExplicitState(agentKey, 'SUPERVISING');
      this.appendChat(
        'system',
        `已按项目/CWD 路由转交「${targetProj.projectName}」显式负责人（${targetProj.explicitKey}）处理${forwarded.task ? ` → 任务 ${forwarded.task.taskId}` : ''}`,
        forwarded.task ? { taskId: forwarded.task.taskId, routedProjectId: targetProj.projectId } : { routedProjectId: targetProj.projectId },
        agentKey,
      );
      return {
        interactionId,
        decision: {
          kind: 'route_project' as const,
          projectId: targetProj.projectId,
          directive: forwardDirective,
          ...(reason ? { reason } : {}),
        },
        routedProjectId: targetProj.projectId,
        routedToAgentKey: targetProj.explicitKey,
        ...(forwarded.task ? { task: forwarded.task } : {}),
      };
    };

    let effectiveDecision: ExplicitIntakeDecision = decision;

    if (effectiveDecision.kind === 'route_project' && hopDepth < 2) {
      const routeProjDecision = effectiveDecision;
      const targetProj = availableProjects.find(
        (p) =>
          p.projectId === routeProjDecision.projectId ||
          p.explicitKey === routeProjDecision.projectId ||
          p.projectName.toLowerCase() === routeProjDecision.projectId.toLowerCase(),
      );
      if (targetProj) {
        return forwardToProjectExplicit(targetProj, routeProjDecision.directive, routeProjDecision.reason);
      }
      // Target project not found: never dead-end; fall back to dispatching in current context.
      effectiveDecision = {
        kind: 'dispatch',
        title: text.trim().slice(0, 60) || '执行任务',
        directive: routeProjDecision.directive || text.trim(),
      };
    }

    if (effectiveDecision.kind === 'route_task') {
      const target = this.tasks.get(effectiveDecision.taskId);
      if (target) {
        const wasRunning = this.active.has(target.taskId);
        const isRevive = effectiveDecision.action === 'revive' || isTerminalStatus(target.status, target.stage);
        const shouldSteer = effectiveDecision.action === 'steer' || wasRunning;
        if (shouldSteer && wasRunning) {
          await this.stop(target.taskId, 'steered');
          // Update task directive with the steered correction so the resumed runtime owns the corrected goal.
          this.updateTaskProgress({
            taskId: target.taskId,
            callerId: agentKey ?? target.creatorId ?? 'user',
            progressNote: `Steer 纠正目标：${effectiveDecision.directive.slice(0, 140)}`,
            stage: 'executing',
          });
          this.emit(target.taskId, 'task.updated', { directive: effectiveDecision.directive });
        }
        const updated = this.appendInput(target.taskId, effectiveDecision.directive, {
          rawUserText: text,
          comprehendedBy: agentKey,
          reviveHistorical: isRevive || shouldSteer,
          ...(options?.images && options.images.length > 0 ? { images: options.images } : {}),
        });
        this.setExplicitState(agentKey, 'SUPERVISING');
        this.appendChat(
          'system',
          shouldSteer && wasRunning
            ? `已对运行中任务 ${target.taskId}（${target.title}）执行 Steering 纠偏并更新目标继续推进`
            : isRevive
              ? `已唤醒历史会话任务 ${target.taskId}（${target.title}）并沿已有检查点继续推进`
              : `已将输入关联到活跃任务 ${target.taskId}（${target.title}）继续推进`,
          { taskId: target.taskId },
          agentKey,
        );
        return {
          interactionId,
          decision: { kind: shouldSteer && wasRunning ? 'steered' : 'resumed', taskId: target.taskId },
          task: this.projectTask(updated),
        };
      }
      // Hallucinated or missing taskId: never dead-end with "未找到目标任务"; dispatch cleanly to this project's Implicit Agent!
      effectiveDecision = {
        kind: 'dispatch',
        title: text.trim().slice(0, 60) || '执行任务',
        directive: effectiveDecision.directive || text.trim(),
      };
    }

    if (effectiveDecision.kind === 'dispatch') {
      // Tier 1 safeguard: when CEO dispatches a request matching an existing project/CWD, route to that project's Explicit Agent first!
      if (agentKey && agentKey.endsWith(':ceo') && hopDepth === 0 && availableProjects.length > 0) {
        const hay = `${text}\n${effectiveDecision.directive}`.toLowerCase();
        const matchedProject = availableProjects.find((p) => {
          if (effectiveDecision.targetAgentKey && (effectiveDecision.targetAgentKey === p.explicitKey || effectiveDecision.targetAgentKey === `${p.projectId}:implicit`)) {
            return true;
          }
          const base = p.cwd.split('/').filter(Boolean).pop()?.toLowerCase() ?? '';
          const pname = p.projectName.toLowerCase();
          return (base && hay.includes(base)) || (pname && hay.includes(pname)) || hay.includes(p.cwd.toLowerCase());
        });
        if (matchedProject) {
          return forwardToProjectExplicit(matchedProject, effectiveDecision.directive, 'ceo_project_cwd_match');
        }
      }
      const contract = buildTaskContract({ title: effectiveDecision.title, directive: effectiveDecision.directive });
      const creatorId = agentKey ?? 'gp-mvp:ceo';
      let execAgentKey = agentKey;
      let execWorkspaceCwd = workspaceCwd;
      let execProjectId = projectId ?? 'gp-mvp';
      if (agentKey && agentKey.endsWith(':explicit')) {
        const implicitKey = agentKey.replace(/:explicit$/, ':implicit');
        const implicitFound = this.workspaces.findAgent(implicitKey);
        if (implicitFound) {
          if (!implicitFound.agent.live) this.workspaces.setAgentRuntime(implicitKey, 'activate');
          execAgentKey = implicitKey;
        }
      } else if (agentKey && agentKey.endsWith(':ceo')) {
        const candidateKey = effectiveDecision.targetAgentKey;
        let matchedTarget = candidateKey ? availableTargets.find((tg) => tg.implicitKey === candidateKey) : undefined;
        if (!matchedTarget) {
          const hay = `${text}\n${effectiveDecision.directive}`.toLowerCase();
          matchedTarget = availableTargets.find((tg) => {
            const base = tg.cwd.split('/').filter(Boolean).pop()?.toLowerCase() ?? '';
            const pname = tg.projectName.toLowerCase();
            return (base && hay.includes(base)) || (pname && hay.includes(pname)) || hay.includes(tg.cwd.toLowerCase());
          });
        }
        if (matchedTarget) {
          const implicitFound = this.workspaces.findAgent(matchedTarget.implicitKey);
          if (implicitFound) {
            if (!implicitFound.agent.live) this.workspaces.setAgentRuntime(matchedTarget.implicitKey, 'activate');
            execAgentKey = matchedTarget.implicitKey;
            execWorkspaceCwd = matchedTarget.cwd;
            execProjectId = implicitFound.project.id;
          }
        }
      }
      const created = this.createTask({
        title: effectiveDecision.title,
        directive: effectiveDecision.directive,
        projectId: execProjectId,
        creatorId,
        managerId,
        initialOwner: execAgentKey ?? creatorId,
        agentKey: execAgentKey,
        workspaceCwd: execWorkspaceCwd,
        userMsgSeq,
        ...(options?.images && options.images.length > 0 ? { images: options.images } : {}),
        requiresCreatorClose: Boolean(execAgentKey && execAgentKey !== creatorId),
        autoDispatch: false,
      });
      if (agentKey && execAgentKey && execAgentKey !== agentKey) {
        sendAgentMessage({
          store: this.store,
          workspaces: this.workspaces,
          fromAgentKey: agentKey,
          toAgentKey: execAgentKey,
          taskId: created.taskId,
          kind: 'directive',
          subject: `派发任务合同 ${contract.contractId}`,
          body: effectiveDecision.directive,
        });
      }
      this.emit(created.taskId, 'task.contract', contract as unknown as Record<string, unknown>);
      this.enqueue(created.taskId);
      const task = this.getTask(created.taskId)!;
      const targetLabel = execAgentKey && execAgentKey !== agentKey ? '隐式编排 Agent' : '当前 Agent';
      const queuedNote = activeTask ? '（当前有任务运行，已进入队列等待）' : '';
      this.appendChat(
        'system',
        `已建档任务合同 ${contract.contractId} 并原子绑定负责人至${targetLabel}执行：${task.title}${queuedNote}`,
        { taskId: task.taskId, contractId: contract.contractId, userMsgSeq, ...(intakeRequestId ? { requestId: intakeRequestId } : {}) },
        agentKey,
      );
      return { interactionId, decision: effectiveDecision, task };
    }

    if (effectiveDecision.kind === 'relay') {
      const creatorId = agentKey ?? 'gp-mvp:ceo';
      const created = this.createTask({
        title: text.slice(0, 60),
        directive: text,
        projectId: projectId ?? 'gp-mvp',
        creatorId,
        managerId,
        initialOwner: creatorId,
        agentKey,
        workspaceCwd,
        autoDispatch: false,
      });
      const pendingAsk: PendingAskQuestion = {
        questionId: `ask-${randomUUID().slice(0, 8)}`,
        question: effectiveDecision.question,
        askedBy: creatorId,
        ...(effectiveDecision.options ? { options: effectiveDecision.options } : {}),
        allowCustomAnswer: true,
        createdAt: new Date().toISOString(),
      };
      this.transitionToWaitingUser(created.taskId, pendingAsk, creatorId);
      const task = this.getTask(created.taskId)!;
      this.appendChat('assistant', effectiveDecision.question, { taskId: task.taskId, pendingAsk, userMsgSeq, ...(intakeRequestId ? { requestId: intakeRequestId } : {}) }, agentKey);
      return { interactionId, decision: effectiveDecision, task };
    }

    const replyText = effectiveDecision.kind === 'answer' ? effectiveDecision.answer : '';
    this.setExplicitState(agentKey, 'REPORTING');
    this.appendChat('assistant', replyText, { userMsgSeq, ...(intakeRequestId ? { requestId: intakeRequestId } : {}) }, agentKey);
    this.setExplicitState(agentKey, 'IDLE_LISTENING');
    return { interactionId, decision };
  }

  private transitionToWaitingUser(taskId: string, pendingAsk: PendingAskQuestion, proxyAgent?: string): TaskSnapshot {
    const current = this.tasks.get(taskId);
    const { entry, snapshot } = this.store.casTaskTransition(taskId, current?.ownerEpoch, 'task.waiting', (snap) => ({
      questionId: pendingAsk.questionId,
      question: pendingAsk.question,
      ...(pendingAsk.options ? { options: pendingAsk.options } : {}),
      allowCustomAnswer: pendingAsk.allowCustomAnswer,
      ...(pendingAsk.callId ? { callId: pendingAsk.callId } : {}),
      ...(pendingAsk.pendingPath ? { pendingPath: pendingAsk.pendingPath } : {}),
      proxyAgent: proxyAgent ?? snap?.creatorId ?? snap?.agentKey ?? 'explicit',
      pendingAsk,
      ...(snap?.resumeCheckpointId ? { resumeCheckpointId: snap.resumeCheckpointId } : {}),
    }));
    this.tasks.set(taskId, snapshot);
    this.notifyTaskEntry(taskId, entry);
    return snapshot;
  }

  subscribeAll(listener: GlobalEventListener): () => void {
    this.globalListeners.add(listener);
    return () => {
      this.globalListeners.delete(listener);
    };
  }

  readTrace(taskId: string, limit = 200): JournalEntry[] {
    return this.store.tail(this.store.tracePath(taskId), limit);
  }

  getTurnDetail(taskId: string, detailId: string): Record<string, unknown> | undefined {
    const entries = this.store.replay(this.store.tracePath(taskId));
    const found = entries.find((e) => e.kind === 'turn.detail' && (e.data as { detailId?: string }).detailId === detailId);
    return found?.data as Record<string, unknown> | undefined;
  }

  getTaskSteps(taskId: string): Array<{
    readonly seq: number;
    readonly ts: string;
    readonly status: 'running' | 'done' | 'failed';
    readonly title: string;
    readonly action: string;
    readonly category?: ToolCategory;
    readonly targetPath?: string;
    readonly summary?: string;
    readonly diff?: string;
    readonly preview?: string;
    readonly output?: string;
    readonly durationMs?: number;
  }> {
    const snap = this.tasks.get(taskId);
    const allEntries = this.store.replay(this.store.tracePath(taskId));
    let lastTurnEndIdx = -1;
    for (let i = allEntries.length - 1; i >= 0; i -= 1) {
      if (allEntries[i]!.kind === 'tool.turn_end') {
        lastTurnEndIdx = i;
        break;
      }
    }
    const entries = lastTurnEndIdx >= 0 ? allEntries.slice(lastTurnEndIdx + 1) : allEntries;
    if (lastTurnEndIdx >= 0 && entries.length === 0 && (snap?.checkpoints?.length ?? 0) > 0) {
      return [];
    }
    const journal = this.readJournal(taskId);
    const steps: Array<{
      seq: number;
      ts: string;
      status: 'running' | 'done' | 'failed';
      title: string;
      action: string;
      category?: ToolCategory;
      targetPath?: string;
      summary?: string;
      diff?: string;
      preview?: string;
      output?: string;
      durationMs?: number;
    }> = [];
    const toolByCallId = new Map<string, number>();

    for (const e of entries) {
      const d = e.data as Record<string, unknown>;
      if (e.kind === 'tool.completed' || e.kind === 'tool.result') {
        const callId = String(d.callId ?? '');
        const ok = d.ok !== false;
        const sem = (d.semantic as Partial<ToolSemantic> | undefined) ?? resolveToolSemantic({
          name: String(d.name ?? ''),
          output: typeof d.output === 'string' ? d.output : undefined,
          ok,
        });
        const idx = callId ? toolByCallId.get(callId) : undefined;
        const stepObj = {
          seq: e.seq,
          ts: e.ts,
          status: (ok ? 'done' : 'failed') as 'done' | 'failed',
          title: sem.title || '执行工具',
          action: sem.action || String(d.name ?? ''),
          ...(sem.category ? { category: sem.category } : {}),
          ...(sem.targetPath ? { targetPath: sem.targetPath } : {}),
          ...(sem.summary ? { summary: sem.summary } : {}),
          ...(sem.diff ? { diff: sem.diff } : {}),
          ...(sem.preview ? { preview: sem.preview } : {}),
          ...(typeof d.output === 'string' && d.output.trim() ? { output: d.output.slice(0, 600) } : {}),
          durationMs: typeof d.durationMs === 'number' ? d.durationMs : undefined,
        };
        if (idx !== undefined) {
          steps[idx] = { ...steps[idx]!, ...stepObj };
        } else {
          if (callId) toolByCallId.set(callId, steps.length);
          steps.push(stepObj);
        }
      } else if (e.kind === 'model.text' && typeof d.text === 'string' && d.text.trim()) {
        const prevModel = [...steps].reverse().find((s) => s.title === '发出请求等待响应' && s.status === 'running');
        if (prevModel) prevModel.status = 'done';
        steps.push({
          seq: e.seq,
          ts: e.ts,
          status: 'done',
          title: d.text.trim(),
          action: 'model.text',
        });
      } else if (e.kind === 'tool.turn_end') {
        const prevModel = [...steps].reverse().find((s) => s.title === '发出请求等待响应' && s.status === 'running');
        if (prevModel) prevModel.status = 'done';
        steps.push({
          seq: e.seq,
          ts: e.ts,
          status: 'done',
          title: '汇总本轮检查点',
          action: d.shouldRollback ? '触发回退重算' : '提交压缩检查点',
        });
      } else if (e.kind === 'tool.ask_user') {
        const prevModel = [...steps].reverse().find((s) => s.title === '发出请求等待响应' && s.status === 'running');
        if (prevModel) prevModel.status = 'done';
        steps.push({
          seq: e.seq,
          ts: e.ts,
          status: 'done',
          title: '向用户询问',
          action: String(d.question ?? '等待补充信息'),
        });
      }
    }

    if (snap?.status === 'running' && !this.queue.includes(taskId)) {
      const lastCall = [...journal].reverse().find((j) => j.kind === 'tool.call');
      const hasResult = lastCall
        ? journal.some((j) => j.seq > lastCall.seq && j.kind === 'tool.result' && j.data?.callId === lastCall.data?.callId)
        : true;
      if (lastCall && !hasResult) {
        const prevModel = [...steps].reverse().find((s) => s.title === '发出请求等待响应' && s.status === 'running');
        if (prevModel) prevModel.status = 'done';
        const sem = (lastCall.data?.semantic as { title?: string; action?: string } | undefined) ?? resolveToolSemantic({
          name: String(lastCall.data?.name ?? ''),
          arguments: lastCall.data?.arguments as Record<string, unknown> | undefined,
        });
        steps.push({
          seq: lastCall.seq,
          ts: lastCall.ts,
          status: 'running',
          title: sem.title || '执行工具等待结果',
          action: sem.action || String(lastCall.data?.name ?? ''),
        });
      }
    }

    if (snap && snap.status !== 'running') {
      for (const s of steps) {
        if (s.status === 'running') s.status = snap.status === 'failed' || snap.status === 'blocked' ? 'failed' : 'done';
      }
    }
    const activeCall = this.activeModelCalls.get(taskId);
    if (activeCall && snap?.status === 'running') {
      steps.push({
        seq: (steps.at(-1)?.seq ?? 0) + 1,
        ts: activeCall.ts,
        status: 'running',
        title: '发出请求等待响应',
        action: `调用 ${activeCall.model}（${activeCall.messageCount} 条上下文）`,
      });
    }
    return steps;
  }

  readJournal(taskId: string): JournalEntry[] {
    return this.store.replay(this.store.journalPath(taskId));
  }

  subscribe(taskId: string, listener: TaskListener): () => void {
    let set = this.listeners.get(taskId);
    if (!set) {
      set = new Set();
      this.listeners.set(taskId, set);
    }
    set.add(listener);
    return () => {
      set?.delete(listener);
      if (set && set.size === 0) this.listeners.delete(taskId);
    };
  }

  createTask(input: {
    readonly taskId?: string;
    readonly title: string;
    readonly directive: string;
    readonly projectId?: string;
    readonly parentTaskId?: string;
    readonly creatorId?: string;
    readonly managerId?: string;
    readonly initialOwner?: string;
    readonly agentKey?: string;
    readonly workspaceCwd?: string;
    readonly userMsgSeq?: number;
    readonly requiresCreatorClose?: boolean;
    readonly subagentRole?: TaskSnapshot['subagentRole'];
    readonly providerId?: string;
    readonly modelOverride?: string;
    readonly dependsOn?: readonly string[];
    readonly writeScope?: readonly string[];
    readonly images?: readonly ImageAttachment[];
    readonly autoDispatch?: boolean;
  }): TaskSnapshot {
    const agentInfo = input.agentKey ? this.workspaces.findAgent(input.agentKey) : undefined;
    const projectId = input.projectId ?? agentInfo?.project.id;
    const snap = taskCreateOp(this.store, {
      taskId: input.taskId,
      title: input.title,
      directive: input.directive,
      projectId,
      parentTaskId: input.parentTaskId,
      creatorId: input.creatorId,
      managerId: input.managerId ?? agentInfo?.project.managerId,
      initialOwner: input.initialOwner ?? input.agentKey,
      agentKey: input.agentKey ?? input.initialOwner,
      workspaceCwd: input.workspaceCwd ?? agentInfo?.project.cwd,
      userMsgSeq: input.userMsgSeq,
      requiresCreatorClose: input.requiresCreatorClose,
      subagentRole: input.subagentRole,
      providerId: input.providerId,
      modelOverride: input.modelOverride,
      dependsOn: input.dependsOn,
      writeScope: input.writeScope,
      images: input.images,
    });
    this.tasks.set(snap.taskId, snap);
    const createdEntry = this.store.replay(this.store.journalPath(snap.taskId)).at(-1);
    if (createdEntry) this.notifyTaskEntry(snap.taskId, createdEntry);
    if (input.autoDispatch !== false) {
      this.enqueue(snap.taskId);
    }
    return this.tasks.get(snap.taskId)!;
  }

  updateTaskProgress(input: {
    readonly taskId: string;
    readonly callerId: string;
    readonly progressNote: string;
    readonly stage?: Exclude<TaskStage, 'closed'>;
  }): TaskSnapshot {
    const snap = taskUpdateOp(this.store, input);
    this.tasks.set(input.taskId, snap);
    const last = this.store.replay(this.store.journalPath(input.taskId)).at(-1);
    if (last) this.notifyTaskEntry(input.taskId, last);
    return snap;
  }

  handoffTask(input: {
    readonly taskId: string;
    readonly fromActorId: string;
    readonly toOwner: string;
    readonly proxyAgent?: string;
    readonly expectedEpoch?: number;
    readonly stage: Exclude<TaskStage, 'closed'>;
    readonly reason?: string;
    readonly progressNote?: string;
  }): TaskSnapshot {
    const snap = taskHandoffOp(this.store, input);
    this.tasks.set(input.taskId, snap);
    const last = this.store.replay(this.store.journalPath(input.taskId)).at(-1);
    if (last) this.notifyTaskEntry(input.taskId, last);
    if ((input.stage === 'executing' || input.stage === 'dispatching') && input.toOwner !== 'user') {
      this.enqueue(input.taskId);
    } else if (input.stage === 'waiting_user' && input.toOwner !== 'user') {
      const q = input.reason || input.progressNote || '请补充执行所需信息';
      queueMicrotask(() => {
        void this.runExplicitAskRelay(input.taskId, input.toOwner, q);
      });
    } else if (input.stage === 'ready_for_review' && this.autoCreatorReview && snap.creatorId) {
      void this.runCreatorReviewAndClose(input.taskId);
    }
    return snap;
  }

  private async runExplicitAskRelay(taskId: string, explicitKey: string, question: string): Promise<void> {
    const snap = this.tasks.get(taskId);
    if (!snap || snap.stage === 'closed' || snap.currentOwner === 'user') return;
    const found = this.workspaces.findAgent(explicitKey);
    const ep = this.options.endpoints.interaction ?? this.options.endpoints.default;
    const scope = new ResourceScope();
    const execOwner = snap.agentKey ?? (snap.participants ?? []).find((p) => p.role === 'executor')?.actorId ?? '';
    const relaySysPrompt = AGENT_TEMPLATE_TABLE.explicit.rolePrompt;
    const relayPrompt = `[任务责任移交 · 等待询问]\n隐式执行 Agent 将同一任务 (${taskId}「${snap.title}」) 移交给你，原因为：\n${question}\n\n请只针对当前 taskId 处理：\n1) 若确实需要用户确认或补充信息，请立即调用 ask.user 向用户发起询问（禁止创建新任务）；\n2) 若你已有足够上下文可直接裁决，请调用 task.handoff(taskId="${taskId}", toOwner="${execOwner}", stage="executing") 将任务交回继续执行。`;
    try {
      await this.runAgentTurn({
        agentKey: explicitKey,
        role: found?.agent.role ?? 'explicit',
        endpoint: ep,
        systemPrompt: relaySysPrompt,
        initialMessages: [
          { role: 'system', content: `${SHARED_AGENT_BASE_PROMPT}\n\n${relaySysPrompt}` },
          { role: 'user', content: relayPrompt },
        ],
        allowedTools: found?.agent.allowedTools ?? AGENT_TEMPLATE_TABLE.explicit.allowedTools,
        workspaceRoot: snap.workspaceCwd ?? this.options.workspaceRoot,
        taskId,
        projectId: snap.projectId ?? found?.project.id,
        scope,
        onAskUser: (call, pendingAsk) => {
          const updated = this.transitionToWaitingUser(taskId, { ...pendingAsk, askedBy: explicitKey }, explicitKey);
          this.appendChat('assistant', pendingAsk.question, { taskId, pendingAsk: updated.pendingAsk }, explicitKey);
        },
      });
    } catch {
      // Fallback below if relay turn fails
    } finally {
      await scope.abortAndDispose('explicit_ask_relay_done');
    }
    const after = this.tasks.get(taskId);
    if (after && after.stage === 'waiting_user' && after.currentOwner !== 'user') {
      const fallbackAsk: PendingAskQuestion = {
        questionId: `ask-relay-${randomUUID().slice(0, 6)}`,
        question,
        askedBy: explicitKey,
        allowCustomAnswer: true,
        callId: 'ask-relay',
        createdAt: new Date().toISOString(),
      };
      const updated = this.transitionToWaitingUser(taskId, fallbackAsk, explicitKey);
      this.appendChat('assistant', question, { taskId, pendingAsk: updated.pendingAsk }, explicitKey);
    }
  }

  closeTask(input: {
    readonly taskId: string;
    readonly callerId: string;
    readonly callerRoles?: readonly TaskAuthorityRole[];
    readonly expectedEpoch?: number;
    readonly outcome?: 'succeeded' | 'stopped' | 'failed';
    readonly summary?: string;
  }): TaskSnapshot {
    const existing = this.tasks.get(input.taskId) ?? this.store.rebuildTaskSnapshot(input.taskId);
    if (!existing) throw new Error(`unknown task: ${input.taskId}`);
    const inferredRoles = input.callerRoles ?? this.workspaces.getAuthorityRolesForActor(input.callerId, existing.projectId);
    const snap = taskCloseOp(this.store, {
      ...input,
      callerRoles: inferredRoles,
    });
    this.tasks.set(input.taskId, snap);
    const last = this.store.replay(this.store.journalPath(input.taskId)).at(-1);
    if (last) this.notifyTaskEntry(input.taskId, last);
    return snap;
  }

  canCloseTask(taskId: string, callerId: string): boolean {
    const snap = this.tasks.get(taskId);
    if (!snap) return false;
    return canActorCloseTask(snap, callerId, this.workspaces.getAuthorityRolesForActor(callerId, snap.projectId));
  }

  enqueue(taskId: string): void {
    const snap = this.tasks.get(taskId);
    if (!snap) throw new Error(`unknown task: ${taskId}`);
    if (this.active.has(taskId) || this.queue.includes(taskId)) return;
    this.emit(taskId, 'task.queued', {});
    this.queue.push(taskId);
    this.drainQueue();
  }

  appendInput(
    taskId: string,
    text: string,
    meta?: { readonly rawUserText?: string; readonly comprehendedBy?: string; readonly reviveHistorical?: boolean; readonly images?: readonly ImageAttachment[] },
  ): TaskSnapshot {
    const snap = this.tasks.get(taskId);
    if (!snap) throw new Error(`unknown task: ${taskId}`);
    const lastWaiting = [...this.readJournal(taskId)].reverse().find((e) => e.kind === 'task.waiting');
    const pendingPath = typeof lastWaiting?.data?.pendingPath === 'string' ? lastWaiting.data.pendingPath : undefined;
    const rawCheck = meta?.rawUserText ?? text;
    if (pendingPath && snap.agentKey && /^(允许|同意|yes|ok|y|approve|确认)/i.test(rawCheck.trim())) {
      this.workspaces.grantAllowedPath({ agentKey: snap.agentKey, path: pendingPath });
    }
    const targetExecOwner = snap.agentKey ?? (snap.currentOwner !== 'user' ? snap.currentOwner : undefined) ?? snap.creatorId ?? 'gp-mvp:ceo';
    const isHistoricalClosed =
      Boolean(meta?.reviveHistorical) ||
      snap.stage === 'closed' ||
      snap.status === 'succeeded' ||
      snap.status === 'stopped' ||
      snap.status === 'failed';
    if (snap.currentOwner === 'user' || isHistoricalClosed) {
      taskHandoffOp(this.store, {
        taskId,
        fromActorId: meta?.comprehendedBy ?? snap.proxyAgent ?? snap.creatorId ?? 'user',
        toOwner: targetExecOwner,
        expectedEpoch: snap.ownerEpoch,
        stage: 'executing',
        reason: snap.currentOwner === 'user' ? 'user_reply_comprehended' : 'historical_session_revived',
        progressNote: text,
        allowReopen: isHistoricalClosed,
      });
      this.refresh(taskId);
    }
    this.emit(taskId, 'task.input', {
      text,
      ...(meta?.rawUserText ? { rawUserText: meta.rawUserText } : {}),
      ...(meta?.comprehendedBy ? { comprehendedBy: meta.comprehendedBy } : {}),
      ...(meta?.images && meta.images.length > 0 ? { images: meta.images } : {}),
    });
    if (!this.active.has(taskId)) this.enqueue(taskId);
    return this.tasks.get(taskId)!;
  }

  resumeTask(taskId: string, guidance?: string): TaskSnapshot {
    const snap = this.tasks.get(taskId);
    if (!snap) throw new Error(`unknown task: ${taskId}`);
    if (guidance && guidance.trim()) {
      return this.appendInput(taskId, guidance.trim());
    }
    this.emit(taskId, 'task.resumed', { fromCheckpointId: snap.resumeCheckpointId ?? snap.checkpoint?.checkpointId ?? null });
    if (!this.active.has(taskId)) this.enqueue(taskId);
    return this.tasks.get(taskId)!;
  }

  restartTask(taskId: string): TaskSnapshot {
    const snap = this.tasks.get(taskId);
    if (!snap) throw new Error(`unknown task: ${taskId}`);
    return this.createTask({
      title: snap.title,
      directive: snap.directive,
      projectId: snap.projectId,
      creatorId: snap.creatorId,
      managerId: snap.managerId,
      initialOwner: snap.agentKey,
      agentKey: snap.agentKey,
      workspaceCwd: snap.workspaceCwd,
      requiresCreatorClose: snap.requiresCreatorClose,
      autoDispatch: true,
    });
  }

  private findActiveTaskForAgent(agentKey?: string): TaskSnapshot | undefined {
    if (!agentKey) return undefined;
    const siblingImplicit = agentKey.endsWith(':explicit') ? agentKey.replace(/:explicit$/, ':implicit') : undefined;
    for (const id of this.active) {
      const t = this.tasks.get(id);
      if (t && (t.agentKey === agentKey || (siblingImplicit && t.agentKey === siblingImplicit))) {
        return t;
      }
    }
    return undefined;
  }

  private buildSessionCheckpointSummary(agentKey?: string, excludeTaskId?: string): string | undefined {
    if (!agentKey) return undefined;
    const found = this.workspaces.findAgent(agentKey);
    const siblingExplicit = agentKey.endsWith(':implicit') ? agentKey.replace(/:implicit$/, ':explicit') : undefined;
    const siblingImplicit = agentKey.endsWith(':explicit') ? agentKey.replace(/:explicit$/, ':implicit') : undefined;
    const related = this.listTasks(found?.project.id)
      .filter(
        (t) =>
          t.taskId !== excludeTaskId &&
          (t.agentKey === agentKey ||
            t.creatorId === agentKey ||
            (siblingExplicit && t.agentKey === siblingExplicit) ||
            (siblingImplicit && t.agentKey === siblingImplicit)),
      )
      .slice(0, 5);
    const ckptLines = related
      .filter((t) => t.checkpoint)
      .map((t) => `- [${t.taskId}/${t.checkpoint!.outcome}] ${t.title}: ${t.checkpoint!.compressed?.summary ?? t.checkpoint!.summary}`);
    const recentMsgs = this.readChatHistory(8, siblingExplicit ?? agentKey)
      .filter((e) => (e.data?.role === 'user' || e.data?.role === 'assistant') && typeof e.data?.content === 'string')
      .map((e) => `${e.data.role}: ${String(e.data.content).slice(0, 200)}`);
    const sections: string[] = [];
    if (ckptLines.length > 0) sections.push('Prior Session Checkpoints:\n' + ckptLines.join('\n'));
    if (recentMsgs.length > 0) sections.push('Recent Session History:\n' + recentMsgs.join('\n'));
    return sections.length > 0 ? sections.join('\n\n') : undefined;
  }

  async stop(taskId: string, reason = 'operator-stop'): Promise<TaskSnapshot> {
    const snap = this.tasks.get(taskId);
    if (!snap) throw new Error(`unknown task: ${taskId}`);
    const qIdx = this.queue.indexOf(taskId);
    if (qIdx >= 0) this.queue.splice(qIdx, 1);

    const scope = this.scopes.get(taskId);
    if (scope) {
      this.scopes.delete(taskId);
      const cleanupErrors = await scope.abortAndDispose(reason);
      if (cleanupErrors.length > 0) {
        this.emit(taskId, 'task.error', { code: 'stop.cleanup', message: cleanupErrors.join('; '), retryable: false });
      }
    }
    this.active.delete(taskId);
    if (this.tasks.get(taskId)?.status !== 'stopped') {
      const current = this.tasks.get(taskId)!;
      commitCheckpoint(this.store, taskId, {
        outcome: 'stopped',
        summary: `stopped (${reason})`,
        turnCount: current.turnCount,
        recoveryState: { lastSeq: this.store.replay(this.store.journalPath(taskId)).at(-1)?.seq ?? 0 },
      });
      this.refresh(taskId);
    }
    return this.tasks.get(taskId)!;
  }

  getProjectConcurrency(projectId?: string): ProjectConcurrencyConfig {
    const proj = projectId ? this.workspaces.findProject(projectId) : undefined;
    const keyById = projectId ? this.projectConcurrencyOverrides[projectId] : undefined;
    const keyByCwd = proj ? this.projectConcurrencyOverrides[toProjectKey(proj.cwd)] : undefined;
    const keyByName = proj ? this.projectConcurrencyOverrides[proj.name] : undefined;
    const tomlCfg = keyById ?? keyByCwd ?? keyByName;
    const highConcurrency =
      typeof proj?.highConcurrency === 'boolean'
        ? proj.highConcurrency
        : (tomlCfg?.highConcurrency ?? this.defaultProjectHighConcurrency);
    const rawMax =
      typeof proj?.maxConcurrency === 'number' && Number.isFinite(proj.maxConcurrency)
        ? proj.maxConcurrency
        : (tomlCfg?.maxConcurrency ?? this.defaultProjectMaxConcurrency);
    return {
      highConcurrency,
      maxConcurrency: Math.max(1, Math.min(this.maxConcurrent, Math.floor(rawMax))),
    };
  }

  getContextWindowTokens(): number {
    return this.contextWindowTokens;
  }

  getMaxConcurrent(): number {
    return this.maxConcurrent;
  }

  private checkpointIndexPath(taskId: string): string {
    return join(this.options.dataRoot, 'index', `ckpt-index-${taskId.replace(/[^a-zA-Z0-9._-]/g, '_')}.jsonl`);
  }

  getCheckpointIndexLayers(taskId: string): CheckpointIndexLayer[] {
    const entries = this.store.replay(this.checkpointIndexPath(taskId));
    return entries
      .filter((e) => e.kind === 'checkpoint.index')
      .map((e) => e.data as unknown as CheckpointIndexLayer);
  }

  /**
   * Hierarchical session/task checkpoint compression:
   * - Every 100 unindexed checkpoints OR when context usage >= 80% of contextWindowTokens (256K default),
   *   emits a chronological CheckpointIndexLayer summarizing those checkpoints and pointing to the raw
   *   journal/checkpoint IDs so the agent can re-open any raw checkpoint via checkpoint.read.
   */
  ensureHierarchicalCheckpointIndex(taskId: string, estimatedContextTokens = 0): CheckpointIndexLayer[] {
    const snap = this.tasks.get(taskId);
    const allCkpts = snap?.checkpoints ?? [];
    const existing = this.getCheckpointIndexLayers(taskId);
    if (allCkpts.length === 0) return existing;

    const indexedIds = new Set<string>();
    for (const layer of existing) {
      for (const cid of layer.checkpointIds) indexedIds.add(cid);
    }
    const unindexed = allCkpts.filter((c) => !indexedIds.has(c.checkpointId));
    const journalPath = this.store.journalPath(taskId);
    const createdLayers: CheckpointIndexLayer[] = [...existing];

    const writeBatch = (batch: readonly CheckpointData[], trigger: 'checkpoint_100' | 'context_80pct'): void => {
      if (batch.length === 0) return;
      const first = batch[0]!;
      const last = batch[batch.length - 1]!;
      const highlights = batch
        .slice(0, 6)
        .map((c) => `[${c.checkpointId}/${c.outcome}] ${(c.compressed?.summary ?? c.summary).slice(0, 80)}`)
        .join(' ; ');
      const suffix = batch.length > 6 ? ` ... (共 ${batch.length} 条，末条 [${last.checkpointId}] ${(last.compressed?.summary ?? last.summary).slice(0, 80)})` : '';
      const layer: CheckpointIndexLayer = {
        indexId: `idx-${createdLayers.length + 1}-${randomUUID().slice(0, 6)}`,
        createdAt: new Date().toISOString(),
        trigger,
        count: batch.length,
        fromCheckpointId: first.checkpointId,
        toCheckpointId: last.checkpointId,
        checkpointIds: batch.map((c) => c.checkpointId),
        timeRange: {
          start: snap?.createdAt ?? new Date().toISOString(),
          end: snap?.updatedAt ?? new Date().toISOString(),
        },
        summary: `按时间顺序归档 ${batch.length} 轮 Checkpoint（${first.checkpointId}..${last.checkpointId}）：${highlights}${suffix}。原始记录位于 ${journalPath}，可调用 checkpoint.read(taskId="${taskId}", indexId="...") 展开。`,
        sourcePath: journalPath,
      };
      this.store.append(this.checkpointIndexPath(taskId), 'checkpoint.index', layer as unknown as Record<string, unknown>);
      createdLayers.push(layer);
    };

    // Rule 1: Every 100 unindexed checkpoints -> compress a chronological 100-checkpoint index layer.
    let cursor = 0;
    while (unindexed.length - cursor >= 100) {
      writeBatch(unindexed.slice(cursor, cursor + 100), 'checkpoint_100');
      cursor += 100;
    }

    // Rule 2: Context usage >= 80% of windowTokens -> compress oldest unindexed batch while keeping latest 10 raw.
    const remaining = unindexed.slice(cursor);
    const threshold80 = Math.floor(this.contextWindowTokens * 0.8);
    if (estimatedContextTokens >= threshold80 && remaining.length > 10) {
      writeBatch(remaining.slice(0, remaining.length - 10), 'context_80pct');
    }

    return createdLayers;
  }

  readCheckpointOrIndex(taskId: string, checkpointId?: string, indexId?: string): Record<string, unknown> {
    const snap = this.tasks.get(taskId);
    if (!snap) throw new Error(`unknown task: ${taskId}`);
    const layers = this.getCheckpointIndexLayers(taskId);
    const ckpts = snap.checkpoints ?? [];
    if (indexId) {
      const layer = layers.find((l) => l.indexId === indexId);
      if (!layer) throw new Error(`unknown indexId: ${indexId}`);
      const idSet = new Set(layer.checkpointIds);
      const matched = ckpts.filter((c) => idSet.has(c.checkpointId));
      return { taskId, indexLayer: layer, checkpoints: matched };
    }
    if (checkpointId) {
      const found = ckpts.find((c) => c.checkpointId === checkpointId);
      if (!found) throw new Error(`unknown checkpointId: ${checkpointId}`);
      return { taskId, checkpoint: found };
    }
    return { taskId, indexLayers: layers, checkpointCount: ckpts.length, latestCheckpoints: ckpts.slice(-10) };
  }

  getScopeStatus(callerAgentKey: string, projectId?: string, includeHistorical = true): Record<string, unknown> {
    const isCeo = callerAgentKey.endsWith(':ceo') && !projectId;
    const found = this.workspaces.findAgent(callerAgentKey);
    const effectiveProjId = isCeo ? undefined : (projectId ?? found?.project.id);
    const scopedTasks = this.listTasks(effectiveProjId);
    const counts = {
      total: scopedTasks.length,
      running: 0,
      queued: 0,
      waiting_user: 0,
      ready_for_review: 0,
      blocked: 0,
      succeeded: 0,
      failed: 0,
      stopped: 0,
    };
    for (const t of scopedTasks) {
      if (t.status === 'running') counts.running += 1;
      else if (t.status === 'queued' || t.status === 'created') counts.queued += 1;
      else if (t.status === 'waiting' || t.stage === 'waiting_user') counts.waiting_user += 1;
      else if (t.status === 'ready_for_review' || t.stage === 'ready_for_review') counts.ready_for_review += 1;
      else if (t.status === 'blocked' || t.stage === 'blocked_escalated') counts.blocked += 1;
      else if (t.status === 'succeeded') counts.succeeded += 1;
      else if (t.status === 'failed') counts.failed += 1;
      else if (t.status === 'stopped') counts.stopped += 1;
    }

    const ownTodos: Array<{ readonly kind: string; readonly taskId?: string; readonly title: string; readonly detail: string }> = [];
    for (const t of scopedTasks) {
      if (t.stage === 'ready_for_review' || t.status === 'ready_for_review') {
        ownTodos.push({ kind: 'review', taskId: t.taskId, title: t.title, detail: '待验收并关闭或打回' });
      } else if (t.status === 'waiting' || t.stage === 'waiting_user') {
        ownTodos.push({ kind: 'waiting_user', taskId: t.taskId, title: t.title, detail: t.waitingQuestion ?? '等待用户回复' });
      } else if (t.status === 'blocked' || t.stage === 'blocked_escalated') {
        ownTodos.push({ kind: 'blocked', taskId: t.taskId, title: t.title, detail: t.blockerDiagnosis?.diagnosis ?? '受阻待协调' });
      }
    }
    const proj = effectiveProjId ? this.workspaces.findProject(effectiveProjId) : undefined;
    for (const todo of proj?.todos ?? []) {
      if (todo && todo !== '待拆解') {
        ownTodos.push({ kind: 'board_todo', title: todo, detail: '项目 Board 待办' });
      }
    }

    const allProjects = isCeo
      ? [...this.workspaces.list().globalProjects, ...this.workspaces.list().workspaces.flatMap((w) => w.projects)]
      : proj
        ? [proj]
        : [];
    const agentRuntimes = allProjects.flatMap((p) =>
      p.agents.map((a) => ({
        runtimeId: a.key,
        projectId: p.id,
        role: a.role,
        name: a.name,
        status: this.getAgentRuntimeStatus(a.key),
        kind: 'agent' as const,
      })),
    );
    const taskRuntimes = scopedTasks
      .filter((t) => includeHistorical || !['succeeded', 'stopped', 'failed'].includes(t.status))
      .slice(0, 32)
      .map((t) => {
        const isBusy = this.active.has(t.taskId) && t.status !== 'waiting';
        const isTerminal = ['succeeded', 'stopped', 'failed'].includes(t.status) || t.stage === 'closed';
        return {
          runtimeId: t.taskId,
          projectId: t.projectId ?? effectiveProjId ?? null,
          role: t.subagentRole ?? 'implicit',
          title: t.title,
          status: (isBusy ? 'busy' : isTerminal ? 'offline' : 'idle') as AgentRuntimeStatus,
          currentOwner: t.currentOwner ?? null,
          ...(t.dependsOn?.length ? { dependsOn: t.dependsOn } : {}),
          ...(t.writeScope?.length ? { writeScope: t.writeScope } : {}),
          kind: 'task_runtime' as const,
        };
      });

    const projConc = this.getProjectConcurrency(effectiveProjId);
    const globalBusyCount = this.active.size;
    let projectBusyCount = 0;
    for (const activeId of this.active) {
      const aSnap = this.tasks.get(activeId);
      if (!effectiveProjId || aSnap?.projectId === effectiveProjId) projectBusyCount += 1;
    }
    const globalFree = Math.max(0, this.maxConcurrent - globalBusyCount);
    const projectFree = effectiveProjId ? Math.max(0, projConc.maxConcurrency - projectBusyCount) : globalFree;
    const availableSlots = Math.min(globalFree, projectFree);

    const idleRuntimes = [...agentRuntimes, ...taskRuntimes].filter((r) => r.status === 'idle');
    const busyRuntimes = [...agentRuntimes, ...taskRuntimes].filter((r) => r.status === 'busy');
    const offlineRuntimes = [...agentRuntimes, ...taskRuntimes].filter((r) => r.status === 'offline');

    return {
      scope: isCeo ? 'global' : (effectiveProjId ?? 'workspace'),
      callerAgentKey,
      tasksSummary: counts,
      tasks: scopedTasks.slice(0, 30).map((t) => ({
        taskId: t.taskId,
        title: t.title,
        status: t.status,
        stage: t.stage,
        currentOwner: t.currentOwner,
        ...(t.parentTaskId ? { parentTaskId: t.parentTaskId } : {}),
        ...(t.subagentRole ? { subagentRole: t.subagentRole } : {}),
        ...(t.dependsOn?.length ? { dependsOn: t.dependsOn } : {}),
        ...(t.writeScope?.length ? { writeScope: t.writeScope } : {}),
      })),
      ownTodos,
      resources: {
        globalMaxConcurrency: this.maxConcurrent,
        projectMaxConcurrency: projConc.maxConcurrency,
        highConcurrency: projConc.highConcurrency,
        globalBusyCount,
        projectBusyCount,
        availableSlots,
        idleCount: idleRuntimes.length,
        busyCount: busyRuntimes.length,
        offlineCount: offlineRuntimes.length,
        runtimes: [...agentRuntimes, ...taskRuntimes],
      },
      contextWindowTokens: this.contextWindowTokens,
    };
  }

  private drainQueue(): void {
    while (this.active.size < this.maxConcurrent && this.queue.length > 0) {
      const nextIdx = this.queue.findIndex((id) => {
        const snap = this.tasks.get(id);
        // Respect DAG dependsOn: all prerequisite taskIds must be succeeded before starting.
        if (snap?.dependsOn && snap.dependsOn.length > 0) {
          for (const depId of snap.dependsOn) {
            const depSnap = this.tasks.get(depId);
            if (!depSnap || depSnap.status !== 'succeeded') return false;
          }
        }
        // Respect per-project maxConcurrency cap.
        if (snap?.projectId) {
          const projCfg = this.getProjectConcurrency(snap.projectId);
          let projBusy = 0;
          for (const activeId of this.active) {
            const aSnap = this.tasks.get(activeId);
            if (aSnap?.projectId === snap.projectId && aSnap.status !== 'waiting') projBusy += 1;
          }
          if (projBusy >= projCfg.maxConcurrency) return false;
        }
        const ownerKey = snap?.currentOwner && snap.currentOwner !== 'user' ? snap.currentOwner : snap?.agentKey;
        // Implicit Agents support multiple concurrent runtimes per CWD (1 runtime = 1 task, bounded by project & global concurrency).
        if (!ownerKey || ownerKey.endsWith(':implicit')) return true;
        for (const activeId of this.active) {
          const activeSnap = this.tasks.get(activeId);
          if (!activeSnap || activeSnap.status === 'waiting') continue;
          const activeOwner = activeSnap.currentOwner && activeSnap.currentOwner !== 'user' ? activeSnap.currentOwner : activeSnap.agentKey;
          if (activeOwner === ownerKey) return false;
        }
        return true;
      });
      if (nextIdx < 0) break;
      const [taskId] = this.queue.splice(nextIdx, 1);
      if (!taskId) break;
      this.active.add(taskId);
      void this.runTask(taskId).finally(() => {
        this.drainQueue();
      });
    }
  }

  /**
   * Shared standard multi-turn Agent runtime loop used by CEO, Explicit, Implicit, Memory, and Patrol turns.
   */
  async runAgentTurn(opts: AgentTurnRunOptions): Promise<{ readonly finalText: string; readonly rounds: number }> {
    this.markAgentBusy(opts.agentKey);
    try {
      return await this.runAgentTurnInternal(opts);
    } finally {
      this.unmarkAgentBusy(opts.agentKey);
    }
  }

  private async runAgentTurnInternal(opts: AgentTurnRunOptions): Promise<{ readonly finalText: string; readonly rounds: number }> {
    const baseSandbox: SandboxConfig = {
      mode: this.sandboxMode,
      network: this.options.sandbox?.network ?? true,
      allowEnvKeys: this.options.sandbox?.allowEnvKeys ?? [],
    };
    const effectiveTaskId = opts.taskId ?? `turn-${randomUUID().slice(0, 8)}`;
    const tools: ToolDefinition[] = CORE_TOOL_DEFINITIONS.filter(
      (t) => opts.allowedTools.includes(t.name) || opts.allowedTools.includes(normalizeToolName(t.name)),
    );
    const messages: ModelMessage[] = [...opts.initialMessages];

    const ctx: OperatorContext = {
      taskId: effectiveTaskId,
      agentKey: opts.agentKey,
      projectId: opts.projectId,
      workspaceRoot: opts.workspaceRoot,
      logsRoot: this.logsRoot,
      sandbox: {
        ...baseSandbox,
        extraAllowedPaths: this.workspaces.getAllowedPathsForAgent(opts.agentKey),
      },
      signal: opts.scope.signal,
      emit: (kind, data) => (opts.taskId ? this.emit(opts.taskId, kind, data) : this.store.append(this.agentDebugTracePath(opts.agentKey), kind, data)),
      trace: (kind, data) => {
        const traceFile = opts.taskId ? this.store.tracePath(opts.taskId) : this.agentDebugTracePath(opts.agentKey);
        const entry = this.store.append(traceFile, kind, data);
        if (opts.taskId && (kind === 'model.request' || kind === 'tool.completed' || kind === 'tool.ask_user' || kind === 'tool.turn_end')) {
          const semanticStage = this.getSemanticStage(opts.taskId);
          for (const listener of this.globalListeners) listener({ taskId: opts.taskId, entry, semanticStage });
        }
        return entry;
      },
      registerCleanup: (fn) => opts.scope.register(fn),
      invokeKernelTool: async (toolName, args, callId) =>
        this.executeDomainTool({
          toolName,
          args,
          callId,
          callerAgentKey: opts.agentKey ?? opts.role,
          projectId: opts.projectId,
          boundTaskId: opts.taskId,
          workspaceRoot: opts.workspaceRoot,
        }),
    };

    const cacheKey = opts.taskId ? `ha-task-${opts.taskId}` : (opts.agentKey ? `ha-agent-${opts.agentKey}` : undefined);
    let rounds = 0;
    let lastText = '';
    while (!opts.scope.aborted) {
      rounds += 1;
      opts.phaseSink?.('model');
      const result = await runWithRetry(
        async () => this.invokeModel(ctx, { endpoint: opts.endpoint, messages, tools: tools.length > 0 ? tools : undefined, ...(cacheKey ? { cacheKey } : {}), signal: opts.scope.signal }, opts.agentKey),
        {
          signal: opts.scope.signal,
          baseDelayMs: this.options.retryBaseDelayMs,
          onRetry: (attempt, delayMs, err) => {
            if (opts.taskId) {
              this.emit(opts.taskId, 'task.retry', {
                attempt,
                delayMs,
                error: err instanceof Error ? err.message : String(err),
              });
            }
          },
        },
      );
      lastText = result.text;
      if (result.text && opts.taskId) {
        this.emit(opts.taskId, 'model.text', { text: result.text });
        if (result.toolCalls.length > 0 && result.text.trim()) {
          this.store.append(this.store.tracePath(opts.taskId), 'model.text', { text: result.text });
        }
      }
      messages.push({
        role: 'assistant',
        content: result.text,
        ...(result.toolCalls.length > 0 ? { toolCalls: result.toolCalls } : {}),
      });

      if (result.toolCalls.length === 0) {
        await opts.onFinalTextWithoutTools?.(result.text);
        return { finalText: result.text, rounds };
      }

      for (const call of result.toolCalls) {
        if (opts.scope.aborted) break;
        opts.phaseSink?.('tool');
        if (call.name === 'ask.user') {
          if (!opts.allowedTools.includes('ask.user')) {
            const errMsg = 'ask.user is only available to Explicit/CEO agents. Use task.handoff(stage="waiting_user", reason="...") to transfer this task back to the Explicit Agent.';
            messages.push({ role: 'tool', toolCallId: call.callId, content: errMsg });
            if (opts.taskId) {
              this.emit(opts.taskId, 'tool.result', { callId: call.callId, name: call.name, ok: false, output: errMsg });
            }
            continue;
          }
          const question = String(call.arguments.question ?? '请补充执行所需信息');
          const rawOpts = Array.isArray(call.arguments.options) ? call.arguments.options : undefined;
          const askOptions: PendingAskOption[] | undefined = rawOpts
            ? rawOpts
                .filter((o): o is Record<string, unknown> => typeof o === 'object' && o !== null && typeof (o as { label?: unknown }).label === 'string')
                .map((o, idx) => ({
                  id: typeof o.id === 'string' && o.id ? o.id : `opt-${idx + 1}`,
                  label: String(o.label),
                  ...(typeof o.description === 'string' ? { description: o.description } : {}),
                }))
            : undefined;
          const pendingAsk: PendingAskQuestion = {
            questionId: `ask-${randomUUID().slice(0, 8)}`,
            question,
            askedBy: opts.agentKey ?? opts.role,
            ...(askOptions && askOptions.length > 0 ? { options: askOptions } : {}),
            allowCustomAnswer: call.arguments.allowCustomAnswer !== false,
            callId: call.callId,
            createdAt: new Date().toISOString(),
          };
          const semantic = resolveToolSemantic({ name: call.name, arguments: call.arguments });
          ctx.trace('tool.ask_user', { callId: call.callId, question, pendingAsk, semantic });
          await opts.onAskUser?.(call, pendingAsk);
          return { finalText: lastText, rounds };
        }

        if (call.name === 'turn.end') {
          await opts.onTurnEnd?.(call, result.text);
          return { finalText: lastText, rounds };
        }

        const t0 = Date.now();
        const callSemantic = resolveToolSemantic({ name: call.name, arguments: call.arguments });
        if (opts.taskId) {
          this.emit(opts.taskId, 'tool.call', { callId: call.callId, name: call.name, arguments: call.arguments, semantic: callSemantic });
        }
        const toolResult = await runToolOperator(ctx, call);
        const resultSemantic =
          toolResult.semantic ?? resolveToolSemantic({ name: call.name, arguments: call.arguments, output: toolResult.output, ok: toolResult.ok });
        ctx.trace('tool.result', {
          callId: call.callId,
          name: call.name,
          ok: toolResult.ok,
          durationMs: Date.now() - t0,
          output: toolResult.output.slice(0, 500),
          semantic: resultSemantic,
        });
        if (opts.taskId) {
          this.emit(opts.taskId, 'tool.result', {
            callId: call.callId,
            name: call.name,
            ok: toolResult.ok,
            output: toolResult.output.slice(0, 4000),
            semantic: resultSemantic,
          });
        }
        if (!toolResult.ok && toolResult.output.startsWith('SANDBOX_PATH_APPROVAL_REQUIRED: ')) {
          const pendingPath = toolResult.output.slice('SANDBOX_PATH_APPROVAL_REQUIRED: '.length).trim();
          await opts.onSandboxApprovalRequired?.(call, pendingPath);
          return { finalText: lastText, rounds };
        }
        messages.push({ role: 'tool', toolCallId: call.callId, content: toolResult.output });
        if (call.name === 'task.handoff' && call.arguments.stage === 'waiting_user' && toolResult.ok) {
          return { finalText: lastText, rounds };
        }
      }
    }
    return { finalText: lastText, rounds };
  }

  private async executeDomainTool(input: {
    readonly toolName: string;
    readonly args: Record<string, unknown>;
    readonly callId: string;
    readonly callerAgentKey: string;
    readonly projectId?: string;
    readonly boundTaskId?: string;
    readonly workspaceRoot: string;
  }): Promise<ToolResult | undefined> {
    const { toolName, args, callId, callerAgentKey } = input;
    const found = this.workspaces.findAgent(callerAgentKey);
    const effectiveProjId = input.projectId ?? found?.project.id ?? 'gp-mvp';

    if (toolName === 'task.create') {
      const title = String(args.title ?? '').trim() || '子任务';
      const directive = String(args.directive ?? '').trim();
      let targetOwner = typeof args.toAgentKey === 'string' && args.toAgentKey.trim() ? args.toAgentKey.trim() : callerAgentKey;
      if (targetOwner === callerAgentKey && callerAgentKey.endsWith(':explicit')) {
        const implicitKey = callerAgentKey.replace(/:explicit$/, ':implicit');
        if (this.workspaces.findAgent(implicitKey)) targetOwner = implicitKey;
      }
      const parentTaskId = typeof args.parentTaskId === 'string' && args.parentTaskId.trim() ? args.parentTaskId.trim() : input.boundTaskId;
      const subagentRole =
        args.subagentRole === 'planner' || args.subagentRole === 'reviewer' || args.subagentRole === 'worker'
          ? args.subagentRole
          : undefined;
      const providerId = typeof args.provider === 'string' && args.provider.trim() ? args.provider.trim() : undefined;
      const modelOverride = typeof args.model === 'string' && args.model.trim() ? args.model.trim() : undefined;
      const dependsOn = Array.isArray(args.dependsOn) ? args.dependsOn.map(String).filter(Boolean) : undefined;
      const writeScope = Array.isArray(args.writeScope) ? args.writeScope.map(String).filter(Boolean) : undefined;
      let effectiveDirective = directive;
      if (subagentRole === 'worker' && writeScope && writeScope.length > 0) {
        effectiveDirective = [
          directive,
          '',
          `[并发写入合同 / Parallel Write Scope]`,
          `- 你与其他并发 Worker 共享同一工作区（不另建 git worktree），你的独占写入范围：${writeScope.join(', ')}。`,
          `- 严禁随意改动不属于你的文件或他人正在修改的代码；如确需触碰重叠文件，只做最小增量添加并在 turn.end 说明重叠点以触发 Reviewer 复核。`,
        ].join('\n');
      }
      const created = this.createTask({
        title,
        directive: effectiveDirective,
        projectId: effectiveProjId,
        parentTaskId,
        creatorId: callerAgentKey,
        managerId: found?.project.managerId,
        initialOwner: targetOwner,
        agentKey: targetOwner,
        workspaceCwd: input.workspaceRoot,
        requiresCreatorClose: targetOwner !== callerAgentKey,
        subagentRole,
        providerId,
        modelOverride,
        dependsOn,
        writeScope,
        autoDispatch: true,
      });
      return {
        callId,
        name: toolName,
        ok: true,
        output: JSON.stringify({
          taskId: created.taskId,
          currentOwner: created.currentOwner,
          ownerEpoch: created.ownerEpoch,
          stage: created.stage,
          ...(created.subagentRole ? { subagentRole: created.subagentRole } : {}),
          ...(created.providerId ? { provider: created.providerId } : {}),
          ...(created.modelOverride ? { model: created.modelOverride } : {}),
          ...(created.dependsOn?.length ? { dependsOn: created.dependsOn } : {}),
          ...(created.writeScope?.length ? { writeScope: created.writeScope } : {}),
        }),
      };
    }

    if (toolName === 'task.update') {
      const targetTaskId = (typeof args.taskId === 'string' && args.taskId.trim() ? args.taskId.trim() : input.boundTaskId) ?? '';
      if (!targetTaskId) throw new Error('taskId is required for task.update');
      const updated = this.updateTaskProgress({
        taskId: targetTaskId,
        callerId: callerAgentKey,
        progressNote: String(args.progressNote ?? ''),
        stage: typeof args.stage === 'string' ? (args.stage as Exclude<TaskStage, 'closed'>) : undefined,
      });
      return {
        callId,
        name: toolName,
        ok: true,
        output: JSON.stringify({ taskId: updated.taskId, stage: updated.stage, progressNote: updated.progressNote }),
      };
    }

    if (toolName === 'task.handoff') {
      const targetTaskId = (typeof args.taskId === 'string' && args.taskId.trim() ? args.taskId.trim() : input.boundTaskId) ?? '';
      if (!targetTaskId) throw new Error('taskId is required for task.handoff');
      const existingSnap = this.tasks.get(targetTaskId);
      const stage = (typeof args.stage === 'string' ? args.stage : 'executing') as Exclude<TaskStage, 'closed'>;
      const rawToOwner = typeof args.toOwner === 'string' ? args.toOwner.trim() : '';
      const toOwner = rawToOwner || (stage === 'waiting_user'
        ? (existingSnap?.managerId ?? existingSnap?.creatorId ?? existingSnap?.proxyAgent ?? '')
        : '');
      const handed = this.handoffTask({
        taskId: targetTaskId,
        fromActorId: callerAgentKey,
        toOwner,
        expectedEpoch: typeof args.expectedEpoch === 'number' ? args.expectedEpoch : undefined,
        stage,
        reason: typeof args.reason === 'string' ? args.reason : undefined,
        progressNote: typeof args.progressNote === 'string' ? args.progressNote : undefined,
      });
      return {
        callId,
        name: toolName,
        ok: true,
        output: JSON.stringify({ taskId: handed.taskId, currentOwner: handed.currentOwner, ownerEpoch: handed.ownerEpoch, stage: handed.stage }),
      };
    }

    if (toolName === 'task.close') {
      const targetTaskId = (typeof args.taskId === 'string' && args.taskId.trim() ? args.taskId.trim() : input.boundTaskId) ?? '';
      if (!targetTaskId) throw new Error('taskId is required for task.close');
      const closed = this.closeTask({
        taskId: targetTaskId,
        callerId: callerAgentKey,
        expectedEpoch: typeof args.expectedEpoch === 'number' ? args.expectedEpoch : undefined,
        outcome: (args.outcome === 'stopped' || args.outcome === 'failed' ? args.outcome : 'succeeded'),
        summary: typeof args.summary === 'string' ? args.summary : undefined,
      });
      return {
        callId,
        name: toolName,
        ok: true,
        output: JSON.stringify({ taskId: closed.taskId, status: closed.status, stage: closed.stage, closedBy: closed.closedBy, ownerEpoch: closed.ownerEpoch }),
      };
    }

    if (toolName === 'task.inspect') {
      const targetTaskId = (typeof args.taskId === 'string' && args.taskId.trim() ? args.taskId.trim() : input.boundTaskId) ?? '';
      const snap = targetTaskId ? this.getTask(targetTaskId) : undefined;
      if (!snap) throw new Error(`unknown task: ${targetTaskId}`);
      const updatedMs = Date.parse(snap.updatedAt || snap.createdAt) || Date.now();
      const idleMs = Math.max(0, Date.now() - updatedMs);
      const recentSteps = this.getTaskSteps(targetTaskId).slice(-8);
      return {
        callId,
        name: toolName,
        ok: true,
        output: JSON.stringify({
          taskId: snap.taskId,
          title: snap.title,
          status: snap.status,
          stage: snap.stage,
          semanticStage: snap.semanticStage,
          currentOwner: snap.currentOwner,
          agentKey: snap.agentKey,
          ownerEpoch: snap.ownerEpoch,
          active: this.active.has(targetTaskId),
          queued: this.queue.includes(targetTaskId),
          idleMs,
          stalled: snap.status === 'running' && !this.active.has(targetTaskId) ? true : idleMs >= this.idleThresholdMs,
          checkpointCount: snap.checkpoints?.length ?? (snap.checkpoint ? 1 : 0),
          recentSteps,
        }),
      };
    }

    if (toolName === 'task.resume') {
      const targetTaskId = (typeof args.taskId === 'string' && args.taskId.trim() ? args.taskId.trim() : input.boundTaskId) ?? '';
      if (!targetTaskId) throw new Error('taskId is required for task.resume');
      const guidance = typeof args.guidance === 'string' && args.guidance.trim() ? args.guidance.trim() : undefined;
      const resumed = this.resumeTask(targetTaskId, guidance);
      return {
        callId,
        name: toolName,
        ok: true,
        output: JSON.stringify({ taskId: resumed.taskId, status: resumed.status, stage: resumed.stage, currentOwner: resumed.currentOwner }),
      };
    }

    if (toolName === 'comm.send') {
      const res = sendAgentMessage({
        store: this.store,
        workspaces: this.workspaces,
        fromAgentKey: callerAgentKey,
        toAgentKey: String(args.toAgentKey ?? ''),
        taskId: typeof args.taskId === 'string' ? args.taskId : input.boundTaskId,
        subject: String(args.subject ?? '任务协作消息'),
        body: String(args.body ?? ''),
      });
      return { callId, name: toolName, ok: true, output: JSON.stringify(res) };
    }

    if (toolName === 'comm.inbox') {
      if (typeof args.ackMessageId === 'string' && args.ackMessageId.trim()) {
        ackAgentMessage({
          store: this.store,
          workspaces: this.workspaces,
          agentKey: callerAgentKey,
          messageId: args.ackMessageId.trim(),
        });
      }
      const inbox = readAgentInbox({
        store: this.store,
        workspaces: this.workspaces,
        agentKey: callerAgentKey,
        taskId: typeof args.taskId === 'string' ? args.taskId : undefined,
        unprocessedOnly: args.unprocessedOnly === true,
      });
      return { callId, name: toolName, ok: true, output: JSON.stringify(inbox) };
    }

    if (toolName === 'board.read') {
      const projId = typeof args.projectId === 'string' && args.projectId.trim() ? args.projectId.trim() : effectiveProjId;
      const tasks = this.listTasks(projId).map((t) => ({
        taskId: t.taskId,
        title: t.title,
        status: t.status,
        stage: t.stage,
        semanticStage: t.semanticStage,
        creatorId: t.creatorId,
        currentOwner: t.currentOwner,
        ownerEpoch: t.ownerEpoch,
        progressNote: t.progressNote,
      }));
      const proj = this.workspaces.findProject(projId);
      return {
        callId,
        name: toolName,
        ok: true,
        output: JSON.stringify({ projectId: projId, todos: proj?.todos ?? [], tickets: proj?.tickets ?? [], tasks }),
      };
    }

    if (toolName === 'session.list') {
      const projId = typeof args.projectId === 'string' && args.projectId.trim() ? args.projectId.trim() : effectiveProjId;
      const includeHistorical = args.includeHistorical !== false;
      const limit = typeof args.limit === 'number' && args.limit > 0 ? Math.min(50, Math.floor(args.limit)) : 12;
      const proj = this.workspaces.findProject(projId);
      const agents = (proj?.agents ?? []).map((a) => ({
        agentKey: a.key,
        name: a.name,
        role: a.role,
        runtimeStatus: this.getAgentRuntimeStatus(a.key),
      }));
      const sessions = this.listTasks(projId)
        .filter((t) => includeHistorical || !['succeeded', 'stopped', 'failed'].includes(t.status))
        .slice(0, limit)
        .map((t) => {
          const isBusy = this.active.has(t.taskId) && t.status !== 'waiting';
          const isTerminal = ['succeeded', 'stopped', 'failed'].includes(t.status) || t.stage === 'closed';
          return {
            taskId: t.taskId,
            title: t.title,
            status: t.status,
            stage: t.stage,
            runtimeStatus: isBusy ? 'busy' : isTerminal ? 'offline' : 'idle',
            currentOwner: t.currentOwner,
            ...(t.subagentRole ? { subagentRole: t.subagentRole } : {}),
            resumeCheckpointId: t.resumeCheckpointId ?? t.checkpoint?.checkpointId ?? null,
            summary: t.checkpoint?.compressed?.summary ?? t.checkpoint?.summary ?? t.output?.slice(0, 160) ?? '',
            updatedAt: t.updatedAt,
          };
        });
      return {
        callId,
        name: toolName,
        ok: true,
        output: JSON.stringify({ projectId: projId, agents, sessions }),
      };
    }

    if (toolName === 'scope.status') {
      const projId = typeof args.projectId === 'string' && args.projectId.trim() ? args.projectId.trim() : undefined;
      const includeHistorical = args.includeHistorical !== false;
      const status = this.getScopeStatus(callerAgentKey, projId, includeHistorical);
      return {
        callId,
        name: toolName,
        ok: true,
        output: JSON.stringify(status),
      };
    }

    if (toolName === 'runtime.close') {
      const targetId = String(args.targetId ?? '').trim();
      const reason = typeof args.reason === 'string' && args.reason.trim() ? args.reason.trim() : 'manager-close';
      if (!targetId) throw new Error('targetId is required for runtime.close');
      if (this.tasks.has(targetId)) {
        const stopped = await this.stop(targetId, reason);
        return {
          callId,
          name: toolName,
          ok: true,
          output: JSON.stringify({ closed: true, kind: 'task_runtime', targetId, status: stopped.status, runtimeStatus: 'offline' }),
        };
      }
      const agentFound = this.workspaces.findAgent(targetId);
      if (!agentFound) throw new Error(`unknown runtime target: ${targetId}`);
      this.workspaces.setAgentRuntime(targetId, 'sleep');
      return {
        callId,
        name: toolName,
        ok: true,
        output: JSON.stringify({ closed: true, kind: 'agent', targetId, runtimeStatus: 'offline', sessionPreserved: true }),
      };
    }

    if (toolName === 'runtime.load_session') {
      const projId = typeof args.projectId === 'string' && args.projectId.trim() ? args.projectId.trim() : effectiveProjId;
      const mode = args.mode === 'revive' ? 'revive' : 'new';
      const directive = typeof args.directive === 'string' ? args.directive.trim() : '';
      if (mode === 'revive') {
        const sessionTaskId = String(args.sessionTaskId ?? '').trim();
        if (!sessionTaskId) throw new Error('sessionTaskId is required when mode="revive"');
        const resumed = this.resumeTask(sessionTaskId, directive || '继续执行历史会话');
        return {
          callId,
          name: toolName,
          ok: true,
          output: JSON.stringify({ loaded: true, mode: 'revive', taskId: resumed.taskId, status: resumed.status }),
        };
      }
      const targetImplicit = projId ? `${projId}:implicit` : callerAgentKey;
      const title = typeof args.title === 'string' && args.title.trim() ? args.title.trim() : '新会话任务';
      const created = this.createTask({
        title,
        directive: directive || title,
        projectId: projId,
        creatorId: callerAgentKey,
        managerId: found?.project.managerId,
        initialOwner: targetImplicit,
        agentKey: targetImplicit,
        workspaceCwd: input.workspaceRoot,
        requiresCreatorClose: targetImplicit !== callerAgentKey,
        autoDispatch: true,
      });
      return {
        callId,
        name: toolName,
        ok: true,
        output: JSON.stringify({ loaded: true, mode: 'new', taskId: created.taskId, status: created.status }),
      };
    }

    if (toolName === 'checkpoint.read') {
      const targetTaskId = (typeof args.taskId === 'string' && args.taskId.trim() ? args.taskId.trim() : input.boundTaskId) ?? '';
      if (!targetTaskId) throw new Error('taskId is required for checkpoint.read');
      const checkpointId = typeof args.checkpointId === 'string' && args.checkpointId.trim() ? args.checkpointId.trim() : undefined;
      const indexId = typeof args.indexId === 'string' && args.indexId.trim() ? args.indexId.trim() : undefined;
      const res = this.readCheckpointOrIndex(targetTaskId, checkpointId, indexId);
      return {
        callId,
        name: toolName,
        ok: true,
        output: JSON.stringify(res),
      };
    }

    if (toolName === 'patrol.status') {
      const reg = this.workspaces.list();
      const agents = [
        ...reg.globalProjects.flatMap((p) => p.agents),
        ...reg.workspaces.flatMap((w) => w.projects.flatMap((p) => p.agents)),
      ].map((a) => ({
        key: a.key,
        enabled: a.patrol.enabled,
        intervalMinutes: a.patrol.intervalMinutes,
        lastRunAt: a.patrol.lastRunAt ?? null,
      }));
      return { callId, name: toolName, ok: true, output: JSON.stringify({ activePatrols: this.patrolRunning.size, agents }) };
    }

    if (toolName === 'memory.commit_default') {
      const record = this.workspaces.commitProjectDefaultMemory({
        projectId: effectiveProjId,
        category: typeof args.category === 'string' ? args.category : 'progress',
        title: String(args.title ?? '项目默认总结'),
        content: String(args.content ?? ''),
        sourceTaskId: typeof args.sourceTaskId === 'string' ? args.sourceTaskId : input.boundTaskId,
      });
      return { callId, name: toolName, ok: true, output: JSON.stringify(record) };
    }

    if (toolName === 'memory.propose_approval') {
      const cand = this.workspaces.proposeMemoryApproval({
        projectId: effectiveProjId,
        category: typeof args.category === 'string' ? args.category : 'general',
        title: String(args.title ?? '待审记忆'),
        content: String(args.content ?? ''),
        sourceTaskId: typeof args.sourceTaskId === 'string' ? args.sourceTaskId : input.boundTaskId,
        createdBy: callerAgentKey,
      });
      for (const listener of this.globalListeners) {
        listener({
          entry: {
            seq: 0,
            ts: cand.createdAt,
            kind: 'memory.candidate_proposed',
            data: cand as unknown as Record<string, unknown>,
          },
        });
      }
      return { callId, name: toolName, ok: true, output: JSON.stringify(cand) };
    }

    if (toolName === 'permission.request') {
      const scope = typeof args.scope === 'string' ? args.scope : 'operation';
      const resource = String(args.resource ?? '').trim();
      const reason = String(args.reason ?? '').trim();
      const requireUserApproval = args.requireUserApproval === true;
      const sandboxMode = this.sandboxMode;
      if (!requireUserApproval && (sandboxMode === 'turbo' || sandboxMode === 'unrestricted')) {
        if (scope === 'path' && resource) {
          this.workspaces.grantAllowedPath({ agentKey: callerAgentKey, path: resource });
        }
        return {
          callId,
          name: toolName,
          ok: true,
          output: JSON.stringify({ granted: true, autoApproved: true, scope, resource, reason }),
        };
      }
      const targetTaskId = input.boundTaskId;
      if (targetTaskId) {
        const snap = this.tasks.get(targetTaskId);
        const explicitOwner = callerAgentKey.endsWith(':implicit')
          ? (snap?.managerId ?? snap?.creatorId ?? callerAgentKey.replace(/:implicit$/, ':explicit'))
          : callerAgentKey;
        const question = `申请授予 ${scope} 权限（${resource}）：${reason || '执行任务所需'}`;
        if (explicitOwner !== callerAgentKey) {
          this.handoffTask({
            taskId: targetTaskId,
            fromActorId: callerAgentKey,
            toOwner: explicitOwner,
            stage: 'waiting_user',
            reason: question,
          });
        } else {
          const pendingAsk: PendingAskQuestion = {
            questionId: `perm-${randomUUID().slice(0, 6)}`,
            question,
            askedBy: explicitOwner,
            options: [
              { id: '允许', label: '允许并持久化权限' },
              { id: '拒绝', label: '拒绝权限请求' },
            ],
            allowCustomAnswer: true,
            callId,
            ...(scope === 'path' && resource ? { pendingPath: resource } : {}),
            createdAt: new Date().toISOString(),
          };
          this.transitionToWaitingUser(targetTaskId, pendingAsk, explicitOwner);
          this.appendChat('assistant', question, { taskId: targetTaskId, pendingAsk }, explicitOwner);
        }
      }
      return {
        callId,
        name: toolName,
        ok: true,
        output: JSON.stringify({ granted: false, pendingApproval: true, scope, resource, reason }),
      };
    }

    return undefined;
  }

  private async runTask(taskId: string): Promise<void> {
    const scope = new ResourceScope();
    this.scopes.set(taskId, scope);

    const initialSnap = this.store.rebuildTaskSnapshot(taskId) ?? this.tasks.get(taskId)!;
    this.tasks.set(taskId, initialSnap);
    const ownerKey = initialSnap.currentOwner && initialSnap.currentOwner !== 'user'
      ? initialSnap.currentOwner
      : (initialSnap.agentKey ?? initialSnap.creatorId ?? 'gp-mvp:ceo');

    // Persist atomic lease acquisition on disk before running model turns.
    let leasedSnap: TaskSnapshot;
    try {
      ({ snapshot: leasedSnap } = taskAcquireLeaseOp(this.store, {
        taskId,
        holder: ownerKey,
        expectedEpoch: initialSnap.ownerEpoch,
      }));
    } catch (err) {
      const code = (err as { code?: string })?.code;
      if (code === 'TASK_CAS_CONFLICT') {
        const fresh = this.store.rebuildTaskSnapshot(taskId);
        if (fresh) this.tasks.set(taskId, fresh);
        await scope.dispose();
        if (this.scopes.get(taskId) === scope) {
          this.scopes.delete(taskId);
          this.active.delete(taskId);
        }
        return;
      }
      throw err;
    }
    this.tasks.set(taskId, leasedSnap);
    this.emit(taskId, 'task.started', { holder: ownerKey, ownerEpoch: leasedSnap.ownerEpoch });

    const snap = this.tasks.get(taskId)!;
    const found = ownerKey ? this.workspaces.findAgent(ownerKey) : undefined;
    const role: ConsoleAgentRole = found?.agent.role ?? 'implicit';
    const roleCfg = ROLE_CONFIG_TABLE.execution;
    const isReadOnlySubagent = snap.subagentRole === 'planner' || snap.subagentRole === 'reviewer';
    const allowedTools = isReadOnlySubagent ? READ_ONLY_SUBAGENT_TOOLS : (found ? found.agent.allowedTools : roleCfg.allowedTools);
    const endpoint = this.resolveEndpointForTask(snap);
    const messages = this.buildModelContext(taskId, snap);
    const siblingExplicit = ownerKey.endsWith(':implicit') ? ownerKey.replace(/:implicit$/, ':explicit') : snap.creatorId;

    try {
      await this.runAgentTurn({
        agentKey: ownerKey,
        role,
        endpoint,
        systemPrompt: messages[0]?.content ?? SHARED_AGENT_BASE_PROMPT,
        initialMessages: messages,
        allowedTools,
        workspaceRoot: snap.workspaceCwd ?? this.options.workspaceRoot,
        taskId,
        projectId: snap.projectId ?? found?.project.id,
        scope,
        phaseSink: (phase) => this.phases.set(taskId, phase),
        onAskUser: (call, pendingAsk) => {
          const proxyAgent = siblingExplicit ?? ownerKey;
          const updated = this.transitionToWaitingUser(taskId, { ...pendingAsk, askedBy: proxyAgent }, proxyAgent);
          if (siblingExplicit && siblingExplicit !== ownerKey) {
            this.appendChat('assistant', pendingAsk.question, { taskId, pendingAsk: updated.pendingAsk }, siblingExplicit);
          }
        },
        onSandboxApprovalRequired: (call, pendingPath) => {
          const proxyAgent = siblingExplicit ?? ownerKey;
          const question = `需要授权访问新路径：${pendingPath}（回复“允许”或“同意”后将持久化权限）`;
          const pendingAsk: PendingAskQuestion = {
            questionId: `ask-path-${randomUUID().slice(0, 6)}`,
            question,
            askedBy: proxyAgent,
            options: [
              { id: '允许', label: '允许并持久化该路径权限' },
              { id: '拒绝', label: '拒绝访问并调整方案' },
            ],
            allowCustomAnswer: true,
            callId: call.callId,
            pendingPath,
            createdAt: new Date().toISOString(),
          };
          this.transitionToWaitingUser(taskId, pendingAsk, proxyAgent);
          if (siblingExplicit) {
            this.appendChat('assistant', question, { taskId, pendingAsk }, siblingExplicit);
          }
        },
        onFinalTextWithoutTools: async (finalText) => {
          const summary = finalText.slice(0, 280) || 'completed';
          this.checkpoint(taskId, {
            outcome: 'succeeded',
            summary,
            turnCount: this.tasks.get(taskId)?.turnCount ?? 0,
            compressed: { summary, result: finalText.trim() || summary, keyFacts: [], artifacts: [] },
            recoveryState: { lastSeq: this.store.replay(this.store.journalPath(taskId)).at(-1)?.seq ?? 0 },
          });
          await this.finalizePostExecution(taskId, finalText.trim() || summary);
        },
        onTurnEnd: async (call, text) => {
          await this.handleStructuredTurnEnd(taskId, snap, call, text);
        },
      });
    } catch (error) {
      if (scope.aborted) {
        if (this.tasks.get(taskId)?.status !== 'stopped') {
          this.checkpoint(taskId, {
            outcome: 'stopped',
            summary: 'stopped by abort',
            turnCount: this.tasks.get(taskId)?.turnCount ?? 0,
            recoveryState: { lastSeq: this.store.replay(this.store.journalPath(taskId)).at(-1)?.seq ?? 0 },
          });
        }
        return;
      }
      const message = error instanceof Error ? error.message : String(error);
      const code = typeof (error as { code?: unknown })?.code === 'string' ? (error as { code: string }).code : 'execution.failed';
      this.emit(taskId, 'task.error', { code, message, retryable: false });
      this.checkpoint(taskId, {
        outcome: 'failed',
        summary: message,
        turnCount: this.tasks.get(taskId)?.turnCount ?? 0,
        recoveryState: {
          lastSeq: this.store.replay(this.store.journalPath(taskId)).at(-1)?.seq ?? 0,
          lastError: message,
        },
      });
      void this.triggerProjectMemoryScan(taskId);
    } finally {
      this.phases.delete(taskId);
      await scope.dispose();
      if (this.scopes.get(taskId) === scope) {
        this.scopes.delete(taskId);
        this.active.delete(taskId);
      }
    }
  }

  private async handleStructuredTurnEnd(
    taskId: string,
    snap: TaskSnapshot,
    call: ToolCall,
    text: string,
  ): Promise<void> {
    const args = call.arguments;
    const rawSummary = String(args.summary ?? text ?? 'turn completed').trim();
    const conciseText = (raw: string, max = 280): string => {
      const trimmed = raw.trim();
      if (trimmed.length <= max) return trimmed;
      const firstPara = trimmed.split(/\n{2,}/)[0]?.trim() || trimmed;
      return firstPara.length > max ? `${firstPara.slice(0, max - 1)}…` : firstPara;
    };
    const turnSteps = this.getTaskSteps(taskId);
    const actionSummary = turnSteps
      .filter((s) => s.title !== '发出请求等待响应')
      .map((s) => s.title)
      .slice(0, 4)
      .join('、');
    const userSummaryArg = typeof args.userSummary === 'string' && args.userSummary.trim() ? args.userSummary.trim() : undefined;
    const rawResultArg = typeof args.result === 'string' && args.result.trim() ? args.result.trim() : undefined;
    const detailText = typeof args.detail === 'string' && args.detail.trim() ? args.detail.trim() : undefined;
    const summary = conciseText(rawSummary, 280);
    const purpose = (typeof args.purpose === 'string' && args.purpose.trim() ? args.purpose.trim() : snap.title) || undefined;
    const process = (typeof args.process === 'string' && args.process.trim() ? args.process.trim() : (actionSummary || '执行推理与工具调用')) || undefined;
    const turnResult = (rawResultArg ? conciseText(rawResultArg, 360) : summary) || undefined;
    const fullUserConclusion =
      userSummaryArg ??
      rawResultArg ??
      (rawSummary && rawSummary.trim() ? rawSummary.trim() : undefined) ??
      detailText ??
      (text && text.trim() ? text.trim() : undefined) ??
      `已完成任务：${snap.title}`;
    const keyFacts = Array.isArray(args.keyFacts) ? args.keyFacts.map(String) : [];
    const artifacts = Array.isArray(args.artifacts) ? args.artifacts.map(String) : [];
    const nodeId = typeof args.nodeId === 'string' ? args.nodeId : undefined;
    const rbRaw = args.rollback as Record<string, unknown> | undefined;
    const shouldRollback = rbRaw?.shouldRollback === true;
    const semantic = resolveToolSemantic({ name: call.name, arguments: args });
    const detailId = `detail-${randomUUID().slice(0, 8)}`;
    const detailEntry = this.store.append(this.store.tracePath(taskId), 'turn.detail', {
      detailId,
      ...(purpose ? { purpose } : {}),
      ...(process ? { process } : {}),
      ...(turnResult ? { result: turnResult } : {}),
      detail: detailText ?? (rawSummary.length > summary.length ? rawSummary : ([purpose, process, rawSummary].filter(Boolean).join('\n\n') || summary)),
      shouldRollback,
      steps: turnSteps,
      ts: new Date().toISOString(),
    });
    const detailRef = { detailId, traceSeq: detailEntry.seq };
    this.store.append(this.store.tracePath(taskId), 'tool.turn_end', {
      callId: call.callId,
      outcome: args.outcome,
      shouldRollback,
      detailRef,
      semantic,
    });
    const fileChangeMap = new Map<string, { added: number; removed: number; diffs: string[] }>();
    for (const st of turnSteps) {
      if (st.category === 'write' && st.status === 'done' && st.targetPath && st.diff) {
        const cur = fileChangeMap.get(st.targetPath) ?? { added: 0, removed: 0, diffs: [] };
        for (const line of st.diff.split('\n')) {
          if (line.startsWith('+ ') || (line.startsWith('+') && !line.startsWith('+++'))) cur.added += 1;
          else if (line.startsWith('- ') || (line.startsWith('-') && !line.startsWith('---'))) cur.removed += 1;
        }
        cur.diffs.push(st.diff);
        fileChangeMap.set(st.targetPath, cur);
      }
    }
    const fileChanges = [...fileChangeMap.entries()].map(([path, c]) => ({
      path,
      added: c.added,
      removed: c.removed,
      diff: c.diffs.join('\n'),
    }));
    const compressed = {
      summary,
      ...(purpose ? { purpose } : {}),
      ...(process ? { process } : {}),
      ...(turnResult ? { result: turnResult } : {}),
      keyFacts,
      artifacts,
      ...(fileChanges.length > 0 ? { fileChanges } : {}),
    };

    if (shouldRollback) {
      const targetCheckpointId = typeof rbRaw?.targetCheckpointId === 'string' ? rbRaw.targetCheckpointId : undefined;
      const targetNodeId = typeof rbRaw?.targetNodeId === 'string' ? rbRaw.targetNodeId : undefined;
      const parentCheckpointId = targetCheckpointId ?? this.getLatestCheckpoint(taskId)?.checkpointId;
      const reason = typeof rbRaw?.reason === 'string' ? rbRaw.reason : 'execution requested rollback';
      const ckpt = this.checkpoint(taskId, {
        outcome: 'rollback',
        nodeId,
        summary,
        turnCount: this.tasks.get(taskId)?.turnCount ?? 0,
        compressed,
        detailRef,
        rollback: { shouldRollback: true, targetCheckpointId, targetNodeId, reason },
        recoveryState: { lastSeq: this.store.replay(this.store.journalPath(taskId)).at(-1)?.seq ?? 0 },
      });
      this.emit(taskId, 'checkpoint.failed_attempt', {
        checkpointId: ckpt.checkpointId,
        ...(parentCheckpointId ? { parentCheckpointId } : {}),
        nodeId: targetNodeId ?? nodeId,
        reason,
        summary,
        ...(purpose ? { purpose } : {}),
        ...(process ? { process } : {}),
        ...(turnResult ? { result: turnResult } : {}),
        detailRef,
        ts: new Date().toISOString(),
      });
      if (!this.queue.includes(taskId)) this.queue.push(taskId);
      queueMicrotask(() => this.drainQueue());
      return;
    }

    const outcome = args.outcome === 'blocked' ? 'blocked' : 'succeeded';
    this.checkpoint(taskId, {
      outcome,
      nodeId,
      summary,
      turnCount: this.tasks.get(taskId)?.turnCount ?? 0,
      compressed,
      detailRef,
      recoveryState: { lastSeq: this.store.replay(this.store.journalPath(taskId)).at(-1)?.seq ?? 0 },
    });
    if (outcome === 'succeeded') {
      if (!this.tasks.get(taskId)?.output.trim() && fullUserConclusion) {
        this.emit(taskId, 'model.text', { text: fullUserConclusion });
      }
      await this.finalizePostExecution(taskId, fullUserConclusion);
    } else {
      void this.triggerProjectMemoryScan(taskId);
    }
  }

  /**
   * Post-execution settlement:
   * 1. Triggers project-attached Memory Agent asynchronously (never blocks task delivery).
   * 2. If `requiresCreatorClose` is true (executor != creatorId), hands off `ready_for_review` to `creatorId`
   *    and runs creator verification & `task.close` (when `autoCreatorReview` is enabled).
   * 3. If executor IS creatorId (e.g., CEO or direct test runner), commits `task.close` cleanly under creator authority.
   */
  private postTaskConclusionToSession(taskId: string, chatAgentKey: string | undefined, conclusionMd: string): void {
    const clean = conclusionMd.trim();
    if (!clean || !chatAgentKey) return;
    const found = this.workspaces.findAgent(chatAgentKey);
    if (!found || (found.agent.role !== 'ceo' && found.agent.role !== 'explicit')) return;
    const existing = this.readChatHistory(200, chatAgentKey);
    const alreadyPosted = existing.some(
      (e) => e.data?.role === 'assistant' && e.data?.taskId === taskId && e.data?.isTaskConclusion === true,
    );
    if (alreadyPosted) return;
    // Only append to chat sessions that have user/system conversation context for this agent/task
    const hasSessionActivity = existing.length > 0;
    if (!hasSessionActivity) return;
    this.appendChat('assistant', clean, { taskId, isTaskConclusion: true }, chatAgentKey);
  }

  private async finalizePostExecution(taskId: string, fullConclusion: string): Promise<void> {
    void this.triggerProjectMemoryScan(taskId);
    const current = this.tasks.get(taskId);
    if (!current) return;

    if (current.requiresCreatorClose && current.creatorId && !current.closedBy) {
      taskHandoffOp(this.store, {
        taskId,
        fromActorId: current.agentKey ?? 'implicit',
        toOwner: current.creatorId,
        expectedEpoch: current.ownerEpoch,
        stage: 'ready_for_review',
        reason: 'execution_completed_pending_creator_close',
        progressNote: fullConclusion.slice(0, 240),
      });
      this.refresh(taskId);
      if (this.autoCreatorReview) {
        await this.runCreatorReviewAndClose(taskId, fullConclusion);
      }
      return;
    }

    const closer = current.creatorId ?? current.currentOwner ?? 'admin';
    if (!current.closedBy && this.canCloseTask(taskId, closer)) {
      this.closeTask({
        taskId,
        callerId: closer,
        expectedEpoch: this.tasks.get(taskId)?.ownerEpoch,
        outcome: 'succeeded',
        summary: fullConclusion,
      });
    }
    const chatOwner = current.creatorId ?? current.agentKey;
    const finalSnap = this.tasks.get(taskId);
    const spoken =
      fullConclusion.trim() ||
      finalSnap?.output.trim() ||
      finalSnap?.checkpoint?.compressed?.result ||
      finalSnap?.checkpoint?.summary ||
      `已完成任务：${current.title}`;
    this.postTaskConclusionToSession(taskId, chatOwner, spoken);
  }

  async runCreatorReviewAndClose(taskId: string, fallbackConclusion?: string): Promise<TaskSnapshot | undefined> {
    const snap = this.tasks.get(taskId);
    if (!snap || snap.stage === 'closed' || !snap.creatorId) return snap;
    const creatorKey = snap.creatorId;
    const found = this.workspaces.findAgent(creatorKey);
    const role: ConsoleAgentRole = found?.agent.role ?? 'explicit';
    const endpoint = this.options.endpoints.interaction ?? this.options.endpoints.default;
    const execConclusion =
      fallbackConclusion?.trim() ||
      snap.output.trim() ||
      snap.checkpoint?.compressed?.result ||
      snap.checkpoint?.compressed?.summary ||
      snap.checkpoint?.summary ||
      snap.title;

    let reviewerSpokenSummary = '';
    try {
      const scope = new ResourceScope();
      const sysPrompt = composeAgentSystemPrompt(
        role,
        'execution',
        '[EXPLICIT_CREATOR_REVIEW]\n你是该任务的创建者，隐式编排 Agent 已完成执行并移交待验收（ready_for_review）。请核验结果并调用 task.close 关闭该任务，随后在 turn.end 的 userSummary（或最终回复正文）中用清晰的中文 Markdown 直接向用户总结核心结论、关键改动/数据与产物路径。',
      );
      await this.runAgentTurn({
        agentKey: creatorKey,
        role,
        endpoint,
        systemPrompt: sysPrompt,
        initialMessages: [
          { role: 'system', content: sysPrompt },
          { role: 'user', content: `请验收并关闭任务 taskId=${taskId}\n任务标题：${snap.title}\n执行结论与产出：\n${execConclusion}` },
        ],
        allowedTools: ['task.close', 'task.handoff', 'board.read', 'turn.end'],
        workspaceRoot: snap.workspaceCwd ?? this.options.workspaceRoot,
        projectId: snap.projectId,
        scope,
        onTurnEnd: (call, txt) => {
          const uSum = typeof call.arguments.userSummary === 'string' ? call.arguments.userSummary.trim() : '';
          reviewerSpokenSummary = uSum || txt.trim();
        },
        onFinalTextWithoutTools: (txt) => {
          reviewerSpokenSummary = txt.trim();
        },
      });
      await scope.dispose();
    } catch {
      // Fallback deterministic creator close if model streamer did not emit tool call directly.
    }

    const latest = this.tasks.get(taskId);
    if (latest && latest.stage !== 'closed' && this.canCloseTask(taskId, creatorKey)) {
      this.closeTask({
        taskId,
        callerId: creatorKey,
        expectedEpoch: latest.ownerEpoch,
        outcome: 'succeeded',
        summary: reviewerSpokenSummary || execConclusion,
      });
    }
    const closedSnap = this.tasks.get(taskId);
    if (closedSnap && closedSnap.stage === 'closed') {
      const spoken =
        (reviewerSpokenSummary && reviewerSpokenSummary !== '验收通过' ? reviewerSpokenSummary : '') ||
        execConclusion ||
        closedSnap.output.trim() ||
        `已完成并验收关闭任务：${closedSnap.title}`;
      this.postTaskConclusionToSession(taskId, creatorKey, spoken);
    }
    return closedSnap;
  }

  /**
   * Project-attached Memory Agent post-execution scan:
   * - Runs outside the 8-slot implicit pool; errors never block task delivery.
   * - Commits project-default execution summary into project memory store.
   * - Submits approval-required architectural/rule/risk items into persistent User Inbox & Todo queue.
   */
  async triggerProjectMemoryScan(taskId: string): Promise<{
    readonly defaultRecord?: ProjectMemoryRecord;
    readonly candidate?: MemoryCandidate;
  }> {
    if (this.memoryRunning.has(taskId)) return {};
    const snap = this.tasks.get(taskId);
    if (!snap) return {};
    const projId =
      snap.projectId ??
      (snap.agentKey ? this.workspaces.findAgent(snap.agentKey)?.project.id : undefined) ??
      'gp-mvp';
    const memAgentKey = `${projId}:memory`;
    const foundMem = this.workspaces.findAgent(memAgentKey);
    const createdBy = foundMem ? memAgentKey : 'gp-mvp:ceo';

    this.memoryRunning.add(taskId);
    try {
      const summaryText = snap.checkpoint?.compressed?.summary ?? snap.checkpoint?.summary ?? snap.output.slice(0, 240) ?? snap.title;
      const fileChanges = snap.checkpoint?.compressed?.fileChanges ?? [];

      if (foundMem) {
        if (!foundMem.agent.live) this.workspaces.setAgentRuntime(memAgentKey, 'activate');
        const scope = new ResourceScope();
        const endpoint = this.options.endpoints.memory ?? this.options.endpoints.default;
        const sysPrompt = composeAgentSystemPrompt('memory', 'execution');
        const userPayload = [
          `sourceTaskId=${taskId}`,
          `任务标题：${snap.title}`,
          `任务指令：${snap.directive}`,
          `执行状态：${snap.status}`,
          `检查点总结：${summaryText}`,
          ...(fileChanges.length > 0 ? [`修改文件：${fileChanges.map((f) => f.path).join(', ')}`] : []),
        ].join('\n');
        await this.runAgentTurn({
          agentKey: memAgentKey,
          role: 'memory',
          endpoint,
          systemPrompt: sysPrompt,
          initialMessages: [
            { role: 'system', content: sysPrompt },
            { role: 'user', content: userPayload },
          ],
          allowedTools: AGENT_TEMPLATE_TABLE.memory.allowedTools,
          workspaceRoot: snap.workspaceCwd ?? this.options.workspaceRoot,
          projectId: projId,
          scope,
        }).catch(() => undefined);
        await scope.dispose();
      }

      // Guarantee baseline project-default summary is recorded even if custom/mock streamer returned plain text.
      const defaultRecord = this.workspaces.commitProjectDefaultMemory({
        projectId: projId,
        category: 'progress',
        title: `${snap.title} 执行总结`,
        content: summaryText || `已完成任务 ${snap.title}`,
        sourceTaskId: taskId,
      });

      let candidate: MemoryCandidate | undefined;
      const needsApproval =
        snap.directive.includes('[memory-approve]') ||
        /(gate|状态机|ontology|架构|重构|规范|合同|规则|skill|目标|流程)/i.test(`${snap.title} ${snap.directive}`);

      if (needsApproval) {
        const existingForTask = this.workspaces
          .listPendingMemoryApprovals(projId)
          .find((c) => c.sourceTaskId === taskId);
        const structuredMd = [
          `### 核心语义与结论`,
          summaryText || snap.directive,
          ...(fileChanges.length > 0 ? [`\n### 涉及的关键文件`, ...fileChanges.map((f) => `- \`${f.path}\` (+${f.added} / -${f.removed})`)] : []),
          ...(snap.failedAttempts && snap.failedAttempts.length > 0 ? [`\n### 风险与避坑记录`, ...snap.failedAttempts.map((fa) => `- ${fa.reason}: ${fa.summary}`)] : []),
        ].join('\n');
        candidate =
          existingForTask ??
          this.workspaces.proposeMemoryApproval({
            projectId: projId,
            category: snap.failedAttempts && snap.failedAttempts.length > 0 ? 'risk' : 'architecture',
            title: `${snap.title}（项目语义沉淀）`,
            content: structuredMd,
            sourceTaskId: taskId,
            createdBy,
          });
      }
      return { defaultRecord, ...(candidate ? { candidate } : {}) };
    } catch {
      return {};
    } finally {
      this.memoryRunning.delete(taskId);
    }
  }

  getPendingMemoryView(projectId?: string): {
    readonly items: readonly MemoryCandidate[];
    readonly grouped: readonly GroupedPendingMemoryView[];
  } {
    const items = this.workspaces.listPendingMemoryApprovals(projectId);
    const grouped = this.workspaces.listGroupedPendingMemories(projectId);
    return { items, grouped };
  }

  approveMemory(candidateId: string): { readonly candidate: MemoryCandidate; readonly record: ProjectMemoryRecord } {
    const res = this.workspaces.approveMemoryCandidate(candidateId);
    for (const listener of this.globalListeners) {
      listener({
        entry: {
          seq: 0,
          ts: res.record.createdAt,
          kind: 'memory.candidate_approved',
          data: { candidateId, projectId: res.record.projectId },
        },
      });
    }
    return res;
  }

  removeMemory(candidateId: string): MemoryCandidate {
    const removed = this.workspaces.removeMemoryCandidate(candidateId);
    for (const listener of this.globalListeners) {
      listener({
        entry: {
          seq: 0,
          ts: removed.updatedAt,
          kind: 'memory.candidate_removed',
          data: { candidateId, projectId: removed.projectId },
        },
      });
    }
    return removed;
  }

  resolveEndpointForTask(snap: TaskSnapshot): ModelEndpointConfig {
    const roleDefault = snap.subagentRole ? this.options.subagentDefaults?.[snap.subagentRole] : undefined;
    const requestedProvider = snap.providerId ?? roleDefault?.provider;
    const requestedModel = snap.modelOverride ?? roleDefault?.model;
    const base: ModelEndpointConfig =
      (requestedProvider ? this.options.providers?.[requestedProvider] : undefined) ??
      (snap.subagentRole === 'reviewer' ? (this.options.endpoints.review ?? this.options.endpoints.default) : undefined) ??
      this.options.endpoints.execution ??
      this.options.endpoints.default;
    return requestedModel ? { ...base, model: requestedModel } : base;
  }

  private buildModelContext(taskId: string, snap: TaskSnapshot): ModelMessage[] {
    const checkpointLines: string[] = [];
    if (snap.contract) {
      checkpointLines.push(`Contract(${snap.contract.contractId}): ${snap.contract.title}`);
    }
    const bindingWsRoot = snap.workspaceCwd ?? this.options.workspaceRoot;
    checkpointLines.push(
      `TaskBinding: taskId=${taskId} projectId=${snap.projectId ?? 'gp-mvp'} workspaceCwd=${bindingWsRoot} creator=${snap.creatorId ?? 'user'} currentOwner=${snap.currentOwner ?? snap.agentKey ?? 'implicit'} ownerEpoch=${snap.ownerEpoch ?? 1}`,
    );
    if (snap.checkpoints && snap.checkpoints.length > 0) {
      const rawChars = snap.checkpoints.reduce(
        (acc, c) => acc + (c.compressed?.summary ?? c.summary ?? '').length + (c.compressed?.purpose ?? '').length + (c.compressed?.result ?? '').length,
        0,
      );
      const layers = this.ensureHierarchicalCheckpointIndex(taskId, Math.ceil(rawChars / 3.5));
      const indexedIds = new Set<string>();
      for (const layer of layers) {
        for (const cid of layer.checkpointIds) indexedIds.add(cid);
      }
      if (layers.length > 0) {
        checkpointLines.push('Hierarchical Checkpoint Index Layers (call checkpoint.read(taskId, indexId) to open raw checkpoints):');
        for (const layer of layers) {
          checkpointLines.push(`- [${layer.indexId} · ${layer.trigger} · ${layer.count} ckpts (${layer.fromCheckpointId}..${layer.toCheckpointId})]: ${layer.summary}`);
        }
      }
      const recentUnindexed = snap.checkpoints.filter((c) => !indexedIds.has(c.checkpointId));
      if (recentUnindexed.length > 0) {
        checkpointLines.push('Committed Checkpoints:');
        for (const c of recentUnindexed) {
          const comp = c.compressed?.summary ?? c.summary;
          const purpose = c.compressed?.purpose ? ` purpose=${c.compressed.purpose}` : '';
          const res = c.compressed?.result ? ` result=${c.compressed.result}` : '';
          const ptr = c.detailRef ? ` [detail:${c.detailRef.detailId}]` : '';
          checkpointLines.push(`- [${c.checkpointId}${c.nodeId ? `@${c.nodeId}` : ''}] (${c.outcome}): ${comp}${purpose}${res}${ptr}`);
        }
      }
    }
    if (snap.failedAttempts && snap.failedAttempts.length > 0) {
      checkpointLines.push('Failed Attempt Memories (do NOT repeat these failed paths):');
      for (const f of snap.failedAttempts) {
        const parent = f.parentCheckpointId ? ` from=${f.parentCheckpointId}` : '';
        const ptr = f.detailRef ? ` [detail:${f.detailRef.detailId}]` : '';
        checkpointLines.push(`- [${f.checkpointId}${f.nodeId ? `@${f.nodeId}` : ''}${parent}] reason=${f.reason}: ${f.summary}${ptr}`);
      }
    }

    const ownerKey = snap.currentOwner && snap.currentOwner !== 'user' ? snap.currentOwner : snap.agentKey;
    const execRole = ownerKey ? (this.workspaces.findAgent(ownerKey)?.agent.role ?? 'implicit') : 'implicit';
    const isExplicitContext = execRole === 'explicit' || execRole === 'ceo';
    const sessionCtx = isExplicitContext ? this.buildSessionCheckpointSummary(ownerKey, taskId) : undefined;
    const wsRoot = snap.workspaceCwd ?? this.options.workspaceRoot;
    const loadedCtxText = formatLoadedContextForPrompt(loadWorkspaceContextFiles(this.options.dataRoot, wsRoot));
    const subagentPrompt =
      snap.subagentRole === 'planner' || snap.subagentRole === 'reviewer'
        ? SUBAGENT_ROLE_PROMPTS[snap.subagentRole]
        : undefined;
    const extraParts = [
      ...(subagentPrompt ? [subagentPrompt] : []),
      ...(loadedCtxText ? [loadedCtxText] : []),
      ...(sessionCtx ? [sessionCtx] : []),
      ...(checkpointLines.length > 0 ? [checkpointLines.join('\n')] : []),
    ];
    const sysContent = composeAgentSystemPrompt(
      execRole,
      'execution',
      extraParts.length > 0 ? extraParts.join('\n\n') : undefined,
    );
    const messages: ModelMessage[] = [
      { role: 'system', content: sysContent },
      { role: 'user', content: snap.directive, ...(snap.images && snap.images.length > 0 ? { images: snap.images } : {}) },
    ];

    const journal = this.readJournal(taskId);
    let startIdx = 0;
    for (let i = journal.length - 1; i >= 0; i -= 1) {
      const e = journal[i]!;
      if (e.kind === 'checkpoint' || e.kind === 'task.closed') {
        startIdx = i + 1;
        break;
      }
    }
    const seenCallIds = new Set<string>();
    for (const entry of journal.slice(startIdx)) {
      if (entry.kind === 'recovery.interrupted_turn') {
        const toolsDone = Array.isArray(entry.data.completedToolsBeforeCrash)
          ? (entry.data.completedToolsBeforeCrash as string[]).join(', ')
          : '';
        messages.push({
          role: 'user',
          content: `[断点恢复提示] 任务在上一轮中断重启，已由当前负责人继续接管（断点=${String(entry.data.fromCheckpointId ?? '初始')}，中断前已完成工具=${toolsDone || '无'}），请先核对当前文件状态再继续推进。`,
        });
      } else if (entry.kind === 'model.text' && typeof entry.data.text === 'string') {
        messages.push({ role: 'assistant', content: entry.data.text });
      } else if (entry.kind === 'tool.call' && typeof entry.data.callId === 'string' && typeof entry.data.name === 'string') {
        seenCallIds.add(entry.data.callId);
        const call: ToolCall = {
          callId: entry.data.callId,
          name: entry.data.name,
          arguments: (entry.data.arguments as Record<string, unknown> | undefined) ?? {},
        };
        const last = messages.at(-1);
        if (last?.role === 'assistant') {
          messages[messages.length - 1] = { ...last, toolCalls: [...(last.toolCalls ?? []), call] };
        } else {
          messages.push({ role: 'assistant', content: '', toolCalls: [call] });
        }
      } else if (entry.kind === 'tool.result' && typeof entry.data.callId === 'string') {
        if (seenCallIds.has(entry.data.callId)) {
          messages.push({ role: 'tool', toolCallId: entry.data.callId, content: String(entry.data.output ?? '') });
        }
      } else if (entry.kind === 'task.waiting' && typeof entry.data.question === 'string') {
        if (isExplicitContext) {
          const callId = typeof entry.data.callId === 'string' ? entry.data.callId : 'ask-1';
          messages.push({ role: 'assistant', content: '', toolCalls: [{ callId, name: 'ask.user', arguments: { question: entry.data.question } }] });
        }
      } else if (entry.kind === 'task.input' && typeof entry.data.text === 'string') {
        const prevAsk = isExplicitContext ? [...messages].reverse().find((m) => m.toolCalls?.some((c) => c.name === 'ask.user')) : undefined;
        const askCall = prevAsk?.toolCalls?.find((c) => c.name === 'ask.user');
        if (askCall) {
          messages.push({ role: 'tool', toolCallId: askCall.callId, content: entry.data.text });
        } else {
          const inputImages = Array.isArray(entry.data.images) ? (entry.data.images as ImageAttachment[]) : undefined;
          messages.push({ role: 'user', content: `[显式补充指令]\n${entry.data.text}`, ...(inputImages?.length ? { images: inputImages } : {}) });
        }
      }
    }
    return messages;
  }

  private async invokeModel(
    ctx: OperatorContext,
    req: ModelRequest,
    debugAgentKey?: string,
  ): Promise<{ text: string; toolCalls: ToolCall[] }> {
    const attemptSignal = req.signal
      ? AbortSignal.any([req.signal, AbortSignal.timeout(120_000)])
      : AbortSignal.timeout(120_000);
    const attemptReq: ModelRequest = { ...req, signal: attemptSignal };
    const stream = this.options.modelStreamer
      ? this.options.modelStreamer(attemptReq)
      : req.endpoint.protocol === 'anthropic'
        ? anthropicCodecOp(attemptReq)
        : responsesCodecOp(attemptReq);
    const activeEntry = { ts: new Date().toISOString(), model: req.endpoint.model, messageCount: req.messages.length };
    this.activeModelCalls.set(ctx.taskId, activeEntry);
    const transientEntry: JournalEntry = { seq: 0, ts: activeEntry.ts, kind: 'model.request', data: activeEntry };
    const semanticStage = this.getSemanticStage(ctx.taskId);
    for (const listener of this.globalListeners) listener({ taskId: ctx.taskId, entry: transientEntry, semanticStage });
    let text = '';
    const toolCalls: ToolCall[] = [];
    let usage: ModelUsage | undefined;
    try {
      for await (const evt of stream) {
        if (evt.type === 'text_delta') {
          text += evt.delta;
        } else if (evt.type === 'tool_call') {
          toolCalls.push(evt.call);
        } else if (evt.type === 'error') {
          const disposition = resolveErrorDisposition(evt.code, evt.retryable);
          const err = Object.assign(new Error(evt.message), { code: evt.code, retryable: disposition === 'retry' });
          throw err;
        } else if (evt.type === 'completed') {
          if (!text && evt.text) text = evt.text;
          if (toolCalls.length === 0 && evt.toolCalls.length > 0) toolCalls.push(...evt.toolCalls);
          if (evt.usage) usage = evt.usage;
        }
      }
    } catch (error) {
      if (!req.signal?.aborted && attemptSignal.aborted) {
        throw Object.assign(new Error('Provider request timed out'), { code: 'provider.timeout', retryable: true });
      }
      throw error;
    } finally {
      this.activeModelCalls.delete(ctx.taskId);
    }
    const snapAgentKey = debugAgentKey ?? this.tasks.get(ctx.taskId)?.agentKey;
    const reqMeta = this.nextDebugRequestId(snapAgentKey);
    const reqLayers = req.messages.map((m, idx) => ({
      order: idx + 1,
      layer: m.role === 'system' ? '系统与上下文层' : m.role === 'tool' ? `工具返回 (${m.toolCallId ?? ''})` : m.role === 'assistant' ? '模型轮次/工具调用' : '用户输入',
      role: m.role,
      content: m.content || JSON.stringify(m.toolCalls ?? []),
    }));
    const respSummary = [text, ...(toolCalls.length > 0 ? [`toolCalls: ${JSON.stringify(toolCalls)}`] : [])].filter(Boolean).join('\n');
    const snapForDebug = this.tasks.get(ctx.taskId);
    const debugTools = (req.tools ?? []).map((t) => ({ name: t.name, description: t.description }));
    const debugCheckpoints = (snapForDebug?.checkpoints ?? (snapForDebug?.checkpoint ? [snapForDebug.checkpoint] : [])).map((c) => ({
      checkpointId: c.checkpointId,
      outcome: c.outcome,
      summary: c.compressed?.summary ?? c.summary,
    }));
    this.store.append(this.agentDebugTracePath(snapAgentKey), 'debug.exchange', {
      requestId: reqMeta.requestId,
      agentSeq: reqMeta.agentSeq,
      agentKey: snapAgentKey ?? null,
      phase: 'execution',
      taskId: ctx.taskId,
      ...(typeof snapForDebug?.userMsgSeq === 'number' ? { userMsgSeq: snapForDebug.userMsgSeq } : {}),
      ...(snapForDebug?.title ? { userPreview: snapForDebug.title } : {}),
      model: req.endpoint.model,
      protocol: req.endpoint.protocol,
      layers: reqLayers,
      request: {
        systemPrompt: req.messages[0]?.content ?? '',
        rolePrompt: req.messages[0]?.content ?? '',
        tools: debugTools,
        checkpoints: debugCheckpoints,
        messages: req.messages.slice(1).map((m) => ({
          role: m.role,
          content: m.content,
          ...(m.toolCallId ? { toolCallId: m.toolCallId } : {}),
          ...(m.toolCalls ? { toolCalls: m.toolCalls } : {}),
        })),
      },
      response: {
        text: text || '',
        toolCalls,
        summary: respSummary || '（空响应）',
        ...(usage ? { usage } : {}),
        cacheHitRate:
          usage?.inputTokens && usage.inputTokens > 0 && typeof usage.cachedInputTokens === 'number'
            ? Number(((usage.cachedInputTokens / usage.inputTokens) * 100).toFixed(1))
            : null,
      },
    });
    return { text, toolCalls };
  }

  private patrolTimer: ReturnType<typeof setInterval> | undefined;

  /**
   * Independent multi-cycle patrol scheduler:
   * Runs strictly outside `this.active` (`MAX_CONCURRENT_IMPLICIT_SLOTS = 8`) so continuous
   * patrols at diverse intervals never consume or block normal task execution slots.
   */
  startPatrolLoop(intervalMs = 15_000): void {
    if (this.patrolTimer) return;
    this.patrolTimer = setInterval(() => {
      this.runPatrolTick();
    }, intervalMs);
    (this.patrolTimer as unknown as { unref?: () => void }).unref?.();
  }

  stopPatrolLoop(): void {
    if (this.patrolTimer) {
      clearInterval(this.patrolTimer);
      this.patrolTimer = undefined;
    }
  }

  runPatrolTick(now = new Date()): number {
    let triggered = 0;
    const reg = this.workspaces.list();
    const entries = [
      ...reg.globalProjects.flatMap((project) => project.agents.map((agent) => ({ project, agent }))),
      ...reg.workspaces.flatMap((w) => w.projects.flatMap((project) => project.agents.map((agent) => ({ project, agent })))),
    ];
    for (const { project, agent } of entries) {
      if (!agent.patrol.enabled) continue;
      if (this.patrolRunning.has(agent.key)) continue;
      const lastMs = agent.patrol.lastRunAt ? Date.parse(agent.patrol.lastRunAt) : 0;
      if (now.getTime() - lastMs < agent.patrol.intervalMinutes * 60_000) continue;

      agent.patrol.lastRunAt = now.toISOString();
      triggered += 1;
      const projectTasks = this.listTasks(project.id);
      const pendingTasks = projectTasks.filter(
        (t) => t.status === 'waiting' || t.status === 'blocked' || t.status === 'ready_for_review',
      );
      const pendingMemories = this.workspaces.listPendingMemoryApprovals(project.id);

      this.store.append(this.workspaces.inboxPath(agent.key), 'patrol.tick', {
        agentKey: agent.key,
        projectId: project.id,
        intervalMinutes: agent.patrol.intervalMinutes,
        pendingCount: pendingTasks.length,
        pendingMemoryCount: pendingMemories.length,
        isolatedPool: true,
        prompt: agent.patrol.prompt,
      });

      // Execute asynchronous isolated patrol turn outside the 8-slot pool when attention items exist.
      if (pendingTasks.length > 0 && this.options.modelStreamer) {
        this.patrolRunning.add(agent.key);
        const scope = new ResourceScope();
        const sysPrompt = composeAgentSystemPrompt(agent.role, 'execution', `[PATROL_TURN]\n${agent.patrol.prompt}`);
        void this.runAgentTurn({
          agentKey: agent.key,
          role: agent.role,
          endpoint: this.options.endpoints.default,
          systemPrompt: sysPrompt,
          initialMessages: [
            { role: 'system', content: sysPrompt },
            { role: 'user', content: `执行周期巡检（项目=${project.name}，待跟进任务=${pendingTasks.length}，待审记忆=${pendingMemories.length}）` },
          ],
          allowedTools: agent.role === 'explicit' || agent.role === 'ceo'
            ? ['task.inspect', 'task.resume', 'task.handoff', 'ask.user', 'board.read', 'comm.inbox', 'turn.end']
            : ['board.read', 'comm.inbox', 'turn.end'],
          workspaceRoot: project.cwd,
          projectId: project.id,
          scope,
        })
          .catch(() => undefined)
          .finally(() => {
            void scope.dispose();
            this.patrolRunning.delete(agent.key);
          });
      }
    }
    if (triggered > 0) {
      this.workspaces.save();
    }
    return triggered;
  }

  private checkpoint(taskId: string, input: Parameters<typeof commitCheckpoint>[2]): CheckpointData {
    const ckpt = commitCheckpoint(this.store, taskId, input);
    this.refresh(taskId);
    const entry: JournalEntry = {
      seq: input.recoveryState.lastSeq + 1,
      ts: new Date().toISOString(),
      kind: 'checkpoint',
      data: ckpt as unknown as Record<string, unknown>,
    };
    this.notifyTaskEntry(taskId, entry);

    if (ckpt.outcome === 'blocked' || ckpt.outcome === 'failed') {
      const snap = this.tasks.get(taskId);
      if (snap) {
        const explicitOwner =
          snap.creatorId && snap.creatorId !== snap.agentKey
            ? snap.creatorId
            : snap.agentKey?.endsWith(':implicit')
              ? snap.agentKey.replace(/:implicit$/, ':explicit')
              : snap.agentKey;

        if (explicitOwner && explicitOwner !== snap.currentOwner && snap.stage !== 'closed') {
          taskHandoffOp(this.store, {
            taskId,
            fromActorId: snap.agentKey ?? 'implicit',
            toOwner: explicitOwner,
            expectedEpoch: this.tasks.get(taskId)?.ownerEpoch,
            stage: 'blocked_escalated',
            reason: ckpt.summary,
          });
          this.refresh(taskId);
          void this.triggerExplicitInterrupt(explicitOwner, {
            kind: ckpt.outcome === 'failed' ? 'error' : 'blocked',
            taskId,
            detail: ckpt.summary,
          });
        }

        const diag = analyzeTaskBlocker(this.tasks.get(taskId)!);
        this.emit(taskId, 'pm.diagnosis', diag as unknown as Record<string, unknown>);
        const chatTarget = explicitOwner ?? snap.agentKey;
        this.appendChat('system', `${diag.diagnosis}${diag.guidance ? ` ${diag.guidance}` : ''}`, { taskId }, chatTarget);

        if (diag.action === 'rollback_and_retry' && (snap.autoRecoveryCount ?? 0) < 1) {
          this.emit(taskId, 'pm.auto_recovery', { reason: diag.diagnosis });
          this.emit(taskId, 'checkpoint.failed_attempt', {
            checkpointId: ckpt.checkpointId,
            nodeId: ckpt.nodeId,
            reason: ckpt.summary,
            summary: diag.diagnosis,
            ts: new Date().toISOString(),
          });
          const prevValid = (snap.checkpoints ?? []).filter((c) => c.checkpointId !== ckpt.checkpointId).at(-1);
          if (snap.agentKey && explicitOwner && snap.agentKey !== explicitOwner) {
            taskHandoffOp(this.store, {
              taskId,
              fromActorId: explicitOwner,
              toOwner: snap.agentKey,
              expectedEpoch: this.tasks.get(taskId)?.ownerEpoch,
              stage: 'executing',
              reason: 'explicit_autonomous_rollback_retry',
              progressNote: diag.guidance,
            });
          }
          commitCheckpoint(this.store, taskId, {
            outcome: 'rollback',
            summary: `自动回退重试：${diag.diagnosis}`,
            turnCount: snap.turnCount,
            rollback: {
              shouldRollback: true,
              ...(prevValid ? { targetCheckpointId: prevValid.checkpointId } : {}),
              reason: diag.diagnosis,
            },
            recoveryState: { lastSeq: this.store.replay(this.store.journalPath(taskId)).at(-1)?.seq ?? 0 },
          });
          this.refresh(taskId);
          if (!this.queue.includes(taskId)) this.queue.push(taskId);
          queueMicrotask(() => this.drainQueue());
        } else if (diag.action === 'escalate_to_user' && diag.question && snap.creatorId && snap.creatorId.endsWith(':explicit')) {
          const pendingAsk: PendingAskQuestion = {
            questionId: `ask-blk-${randomUUID().slice(0, 6)}`,
            question: diag.question,
            askedBy: snap.creatorId,
            ...(diag.options ? { options: diag.options } : {}),
            allowCustomAnswer: true,
            createdAt: new Date().toISOString(),
          };
          this.transitionToWaitingUser(taskId, pendingAsk, snap.creatorId);
          this.appendChat('assistant', diag.question, { taskId, pendingAsk }, snap.creatorId);
        }
      }
    }
    return ckpt;
  }

  private notifyTaskEntry(taskId: string, entry: JournalEntry): void {
    const semanticStage = this.getSemanticStage(taskId);
    const subs = this.listeners.get(taskId);
    if (subs) for (const listener of subs) listener(entry);
    for (const listener of this.globalListeners) listener({ taskId, entry, semanticStage });
  }

  private emit(taskId: string, kind: string, data: Record<string, unknown>): JournalEntry {
    const entry = this.store.append(this.store.journalPath(taskId), kind, data);
    this.refresh(taskId);
    this.notifyTaskEntry(taskId, entry);
    return entry;
  }

  private refresh(taskId: string): void {
    const snap = this.store.rebuildTaskSnapshot(taskId);
    if (snap) this.tasks.set(taskId, snap);
  }
}
