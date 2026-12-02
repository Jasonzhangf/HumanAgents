import { randomUUID } from 'node:crypto';
import { dirname, join } from 'node:path';
import { composeAgentSystemPrompt, MAX_CONCURRENT_IMPLICIT_SLOTS, ROLE_CONFIG_TABLE, resolveErrorDisposition, SHARED_AGENT_BASE_PROMPT } from './config-table.js';
import { JsonlStore } from './jsonl-store.js';
import { intakeOp, type ExplicitIntakeDecision } from './operators/intake-op.js';
import { anthropicCodecOp } from './operators/anthropic-codec.js';
import { commitCheckpoint } from './operators/checkpoint-op.js';
import { analyzeTaskBlocker, buildTaskContract } from './operators/pm-op.js';
import { responsesCodecOp } from './operators/responses-codec.js';
import { runWithRetry } from './operators/retry-op.js';
import { CORE_TOOL_DEFINITIONS, normalizeToolName, runToolOperator } from './operators/tool-ops.js';
import { resolveToolSemantic } from './operators/tool-semantics.js';
import { ResourceScope } from './resource-scope.js';
import { WorkspaceStore } from './workspace-store.js';
import type {
  BrainRole,
  CheckpointData,
  FailedAttemptMemory,
  JournalEntry,
  ModelEndpointConfig,
  ModelEvent,
  ModelMessage,
  ModelRequest,
  OperatorContext,
  SandboxConfig,
  TaskSnapshot,
  TaskStatus,
  ToolCall,
  ToolCategory,
  ToolSemantic,
} from './types.js';

export type ModelStreamer = (req: ModelRequest) => AsyncGenerator<ModelEvent>;

export interface TaskRunnerOptions {
  readonly dataRoot: string;
  readonly workspaceRoot: string;
  readonly endpoints: Readonly<Partial<Record<BrainRole, ModelEndpointConfig>>> & { readonly default: ModelEndpointConfig };
  readonly maxConcurrent?: number;
  readonly retryBaseDelayMs?: number;
  readonly sandbox?: SandboxConfig;
  readonly modelStreamer?: ModelStreamer;
}

export type TaskListener = (entry: JournalEntry) => void;
export type GlobalEventListener = (evt: { readonly taskId?: string; readonly entry: JournalEntry; readonly semanticStage?: string }) => void;

export function toSemanticStage(status: TaskStatus, phase?: 'model' | 'tool'): string {
  if (status === 'created' || status === 'queued') return '已入队等待执行';
  if (status === 'running') return phase === 'tool' ? '执行工具等待结果' : '发出请求等待响应';
  if (status === 'waiting') return '等待补充信息';
  if (status === 'stopped') return '已收拢停止';
  if (status === 'succeeded') return '已完成';
  return '执行受阻';
}

export class TaskRunner {
  readonly store: JsonlStore;
  readonly workspaces: WorkspaceStore;
  private readonly tasks = new Map<string, TaskSnapshot>();
  private readonly scopes = new Map<string, ResourceScope>();
  private readonly phases = new Map<string, 'model' | 'tool'>();
  private readonly listeners = new Map<string, Set<TaskListener>>();
  private readonly globalListeners = new Set<GlobalEventListener>();
  private readonly queue: string[] = [];
  private readonly active = new Set<string>();
  private readonly maxConcurrent: number;
  private readonly startedAt = Date.now();
  private readonly chatFilePath: string;

  constructor(private readonly options: TaskRunnerOptions) {
    this.store = new JsonlStore(options.dataRoot);
    this.workspaces = new WorkspaceStore(options.dataRoot, options.workspaceRoot, this.store);
    this.chatFilePath = join(options.dataRoot, 'main-chat.jsonl');
    this.maxConcurrent = options.maxConcurrent ?? MAX_CONCURRENT_IMPLICIT_SLOTS;
    for (const taskId of this.store.listTaskIds()) {
      const snap = this.store.rebuildTaskSnapshot(taskId);
      if (snap) {
        this.tasks.set(taskId, snap);
        if (snap.status === 'queued' || snap.status === 'running') {
          this.queue.push(taskId);
        }
      }
    }
    if (this.queue.length > 0) {
      queueMicrotask(() => this.drainQueue());
    }
  }

  getSemanticStage(taskId: string): string {
    const snap = this.tasks.get(taskId);
    return snap ? toSemanticStage(snap.status, this.phases.get(taskId)) : '未知状态';
  }

  listTasks(): Array<TaskSnapshot & { readonly semanticStage: string }> {
    return [...this.tasks.values()]
      .sort((a, b) => b.updatedAt.localeCompare(a.updatedAt))
      .map((t) => ({ ...t, semanticStage: toSemanticStage(t.status, this.phases.get(t.taskId)) }));
  }

  getTask(taskId: string): (TaskSnapshot & { readonly semanticStage: string }) | undefined {
    const t = this.tasks.get(taskId);
    return t ? { ...t, semanticStage: toSemanticStage(t.status, this.phases.get(t.taskId)) } : undefined;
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
    readonly content: string;
  }> {
    const snap = this.tasks.get(taskId);
    if (!snap) return [];
    const msgs = this.buildModelContext(taskId, snap);
    const sysContent = msgs[0]?.content ?? '';
    const ckptSummary = (snap.checkpoints ?? []).map((c) => `[${c.checkpointId}] (${c.outcome}): ${c.compressed?.summary ?? c.summary}`).join('\n');
    const failSummary = (snap.failedAttempts ?? []).map((f) => `[${f.checkpointId}] ${f.reason}: ${f.summary}`).join('\n');
    const liveMsgs = msgs.slice(2);
    const liveContent = liveMsgs.map((m) => `${m.role}: ${m.content || JSON.stringify(m.toolCalls ?? [])}`).join('\n');
    const layers = [
      {
        order: 1,
        layer: '系统与任务合同层',
        role: 'system',
        summary: snap.contract ? `合同 ${snap.contract.contractId} · ${snap.contract.title}` : `任务指令 · ${snap.title}`,
        content: sysContent,
      },
      {
        order: 2,
        layer: '已提交 Checkpoints 压缩层',
        role: 'checkpoint',
        summary: `${snap.checkpoints?.length ?? 0} 个检查点`,
        content: ckptSummary || '（暂无已提交检查点）',
      },
      {
        order: 3,
        layer: '失败尝试记忆层',
        role: 'failed_attempt',
        summary: `${snap.failedAttempts?.length ?? 0} 条失败尝试记忆`,
        content: failSummary || '（暂无失败回退记忆）',
      },
      {
        order: 4,
        layer: 'Live Turn 全工具历史层',
        role: 'live_turn',
        summary: `${liveMsgs.length} 条活动消息/工具调用`,
        content: liveContent || '（当前轮次尚未产生工具调用）',
      },
      {
        order: 5,
        layer: '当前会话请求层',
        role: 'request',
        summary: `当前指令：${snap.directive.slice(0, 60)}`,
        content: snap.directive,
      },
    ];
    return layers.map((l) => ({ ...l, bytes: Buffer.from(l.content, 'utf8').length }));
  }

  getDebugContextView(agentKey: string, taskId?: string): {
    readonly staticSections: {
      readonly systemPrompt: string;
      readonly rolePrompt: string;
      readonly tools: readonly { readonly name: string; readonly description: string }[];
    };
    readonly checkpoints: readonly CheckpointData[];
    readonly failedAttempts: readonly FailedAttemptMemory[];
    readonly liveTurn: readonly { readonly role: string; readonly content: string }[];
  } {
    const boundAgent = this.workspaces.findAgent(agentKey)?.agent;
    const role = boundAgent?.role ?? 'implicit';
    const roleCfg = ROLE_CONFIG_TABLE.execution;
    const allowedTools = boundAgent ? boundAgent.allowedTools : roleCfg.allowedTools;
    const tools = CORE_TOOL_DEFINITIONS
      .filter((t) => allowedTools.includes(t.name) || allowedTools.includes(normalizeToolName(t.name)))
      .map((t) => ({ name: t.name, description: t.description }));
    const rolePrompt = composeAgentSystemPrompt(role, 'execution');
    const snap = taskId ? this.tasks.get(taskId) : undefined;
    const liveMsgs = snap ? this.buildModelContext(snap.taskId, snap).slice(2).map((m) => ({
      role: m.role,
      content: m.content || JSON.stringify(m.toolCalls ?? []),
    })) : [];
    return {
      staticSections: {
        systemPrompt: SHARED_AGENT_BASE_PROMPT,
        rolePrompt,
        tools,
      },
      checkpoints: snap?.checkpoints ?? (snap?.checkpoint ? [snap.checkpoint] : []),
      failedAttempts: snap?.failedAttempts ?? [],
      liveTurn: liveMsgs,
    };
  }

  async releaseTaskResources(taskId: string): Promise<void> {
    const scope = this.scopes.get(taskId);
    if (scope) {
      await scope.abortAndDispose('pm-release');
      this.scopes.delete(taskId);
    }
    this.emit(taskId, 'pm.resource_released', { ts: new Date().toISOString() });
  }

  status(): {
    readonly ok: true;
    readonly activeCount: number;
    readonly queuedCount: number;
    readonly maxConcurrent: number;
    readonly uptimeMs: number;
    readonly tasks: readonly (TaskSnapshot & { readonly semanticStage: string })[];
  } {
    return {
      ok: true,
      activeCount: this.active.size,
      queuedCount: this.queue.length,
      maxConcurrent: this.maxConcurrent,
      uptimeMs: Date.now() - this.startedAt,
      tasks: this.listTasks(),
    };
  }

  private sessionFilePath(agentKey?: string): string {
    if (!agentKey) return this.chatFilePath;
    return this.workspaces.sessionPath(agentKey);
  }

  private agentDebugTracePath(agentKey?: string): string {
    return join(dirname(this.sessionFilePath(agentKey)), 'debug-requests.jsonl');
  }

  removeSessionMessage(agentKey: string | undefined, seq: number): JournalEntry[] {
    const path = this.sessionFilePath(agentKey);
    const next = this.store.replay(path).filter((e) => e.seq !== seq);
    this.store.replace(path, next);
    return next;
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
    const path = this.sessionFilePath(agentKey);
    const all = this.store.replay(path);
    const target = all.find((e) => e.seq === seq && e.data?.role === 'user');
    if (!target || typeof target.data?.content !== 'string') {
      throw new Error(`user message seq=${seq} not found`);
    }
    const nextText = overrideText && overrideText.trim() ? overrideText.trim() : target.data.content;
    const kept = all.filter((e) => e.seq < seq);
    this.store.replace(path, kept);
    return this.receiveExplicitInput(nextText, { agentKey });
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
    const entry = this.store.append(this.sessionFilePath(agentKey), 'chat.message', { role, content, ...extra });
    for (const listener of this.globalListeners) listener({ entry });
    return entry;
  }

  async receiveExplicitInput(
    text: string,
    options?: { readonly taskId?: string; readonly agentKey?: string; readonly mode?: 'auto' | 'steer' | 'queue' },
  ): Promise<{
    readonly interactionId: string;
    readonly decision: ExplicitIntakeDecision | { readonly kind: 'resumed' | 'steered'; readonly taskId: string };
    readonly task?: TaskSnapshot & { readonly semanticStage: string };
  }> {
    const interactionId = `interaction-${randomUUID().slice(0, 8)}`;
    const agentKey = options?.agentKey;
    let workspaceCwd: string | undefined;
    if (agentKey) {
      const found = this.workspaces.findAgent(agentKey);
      if (found) {
        if (!found.agent.live) this.workspaces.setAgentRuntime(agentKey, 'activate');
        workspaceCwd = found.project.cwd;
      }
    }
    const priorHistory = this.readChatHistory(12, agentKey);
    this.appendChat('user', text, options?.taskId ? { taskId: options.taskId } : undefined, agentKey);

    if (options?.taskId && this.tasks.get(options.taskId)?.status === 'waiting') {
      const task = this.appendInput(options.taskId, text);
      this.appendChat('system', `已将补充信息回传任务 ${options.taskId} 继续执行`, { taskId: options.taskId }, agentKey);
      return {
        interactionId,
        decision: { kind: 'resumed', taskId: options.taskId },
        task: { ...task, semanticStage: this.getSemanticStage(task.taskId) },
      };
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
    const sessionCkpts = this.buildSessionCheckpointSummary(agentKey);
    const intakePrompt = composeAgentSystemPrompt(agentRole, 'intake', sessionCkpts);
    const historyMessages = priorHistory
      .flatMap((e) => {
        if ((e.data?.role === 'user' || e.data?.role === 'assistant') && typeof e.data?.content === 'string') {
          return [{ role: e.data.role as 'user' | 'assistant', content: String(e.data.content) }];
        }
        if (e.data?.role === 'system' && typeof e.data?.inheritedContext === 'string' && e.data.inheritedContext.trim()) {
          return [{ role: 'assistant' as const, content: `[分叉继承上下文]\n${e.data.inheritedContext}` }];
        }
        return [];
      });
    const decision = await runWithRetry(
      async () => {
        try {
          const decision = await intakeOp({
            text,
            endpoint,
            systemPrompt: intakePrompt,
            historyMessages,
            signal: AbortSignal.timeout(120_000),
            modelStreamer: this.options.modelStreamer,
          });
          this.store.append(this.agentDebugTracePath(agentKey), 'debug.exchange', {
            phase: 'intake',
            model: endpoint.model,
            protocol: endpoint.protocol,
            layers: [
              { order: 1, layer: '系统与会话检查点提示词', role: 'system', content: intakePrompt },
              { order: 2, layer: '近期会话历史', role: 'history', content: historyMessages.map((m) => `${m.role}: ${m.content}`).join('\n') || '（无历史）' },
              { order: 3, layer: '当前用户输入', role: 'user', content: text },
            ],
            response: JSON.stringify(decision, null, 2),
          });
          return decision;
        } catch (err) {
          if (err instanceof Error && (err.name === 'TimeoutError' || err.name === 'AbortError')) {
            throw Object.assign(err, { retryable: true });
          }
          throw err;
        }
      },
      { maxRetries: 3, baseDelayMs: 500, signal: new AbortController().signal },
    );
    if (decision.kind === 'dispatch') {
      const contract = buildTaskContract({ title: decision.title, directive: decision.directive });
      let execAgentKey = agentKey;
      if (agentKey && agentKey.endsWith(':explicit')) {
        const implicitKey = agentKey.replace(/:explicit$/, ':implicit');
        const implicitFound = this.workspaces.findAgent(implicitKey);
        if (implicitFound) {
          if (!implicitFound.agent.live) this.workspaces.setAgentRuntime(implicitKey, 'activate');
          execAgentKey = implicitKey;
          this.store.append(this.workspaces.inboxPath(implicitKey), 'comm.message', {
            fromAgentKey: agentKey,
            fromRole: 'explicit',
            toAgentKey: implicitKey,
            subject: `派发任务合同 ${contract.contractId}`,
            body: decision.directive,
          });
        }
      }
      const created = this.createTask({ title: decision.title, directive: decision.directive, agentKey: execAgentKey, workspaceCwd, autoDispatch: false });
      this.emit(created.taskId, 'task.contract', contract as unknown as Record<string, unknown>);
      this.enqueue(created.taskId);
      const task = this.getTask(created.taskId)!;
      const targetLabel = execAgentKey && execAgentKey !== agentKey ? '隐式 Agent' : '当前 Agent';
      const queuedNote = activeTask ? '（当前有任务运行，已进入队列等待）' : '';
      this.appendChat('system', `已建档任务合同 ${contract.contractId} 并派发至${targetLabel}执行：${task.title}${queuedNote}`, { taskId: task.taskId, contractId: contract.contractId }, agentKey);
      return { interactionId, decision, task };
    }
    if (decision.kind === 'relay') {
      const created = this.createTask({ title: text.slice(0, 60), directive: text, agentKey, workspaceCwd, autoDispatch: false });
      this.emit(created.taskId, 'task.waiting', { question: decision.question });
      const task = this.getTask(created.taskId)!;
      this.appendChat('assistant', decision.question, { taskId: task.taskId }, agentKey);
      return { interactionId, decision, task };
    }
    this.appendChat('assistant', decision.answer, undefined, agentKey);
    return { interactionId, decision };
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
    const found = entries.find(
      (e) => e.kind === 'turn.detail' && (e.data as { detailId?: string }).detailId === detailId,
    );
    return found ? (found.data as Record<string, unknown>) : undefined;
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
    const allEntries = this.readTrace(taskId, 120);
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
      if (e.kind === 'model.request') {
        const prev = steps.at(-1);
        if (prev && prev.status === 'running' && prev.title === '发出请求等待响应') {
          prev.status = 'done';
        }
        steps.push({
          seq: e.seq,
          ts: e.ts,
          status: snap?.status === 'running' ? 'running' : 'done',
          title: '发出请求等待响应',
          action: `调用 ${String(d.model ?? '模型')}（${Number(d.messageCount ?? 0)} 条上下文）`,
        });
      } else if (e.kind === 'tool.completed' || e.kind === 'tool.result') {
        const prevModel = [...steps].reverse().find((s) => s.title === '发出请求等待响应' && s.status === 'running');
        if (prevModel) prevModel.status = 'done';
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

    // If a tool.call in journal has no tool.completed yet, show it as actively running.
    if (snap?.status === 'running') {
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
    return steps.slice(-12);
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
    readonly agentKey?: string;
    readonly workspaceCwd?: string;
    readonly autoDispatch?: boolean;
  }): TaskSnapshot {
    const taskId = input.taskId ?? `task-${randomUUID().slice(0, 8)}`;
    this.emit(taskId, 'task.created', {
      title: input.title,
      directive: input.directive,
      ...(input.agentKey ? { agentKey: input.agentKey } : {}),
      ...(input.workspaceCwd ? { workspaceCwd: input.workspaceCwd } : {}),
    });
    if (input.autoDispatch !== false) {
      this.enqueue(taskId);
    }
    return this.tasks.get(taskId)!;
  }

  enqueue(taskId: string): void {
    const snap = this.tasks.get(taskId);
    if (!snap) throw new Error(`unknown task: ${taskId}`);
    if (this.active.has(taskId) || this.queue.includes(taskId)) return;
    this.emit(taskId, 'task.queued', {});
    this.queue.push(taskId);
    this.drainQueue();
  }

  appendInput(taskId: string, text: string): TaskSnapshot {
    const snap = this.tasks.get(taskId);
    if (!snap) throw new Error(`unknown task: ${taskId}`);
    const lastWaiting = [...this.readJournal(taskId)].reverse().find((e) => e.kind === 'task.waiting');
    const pendingPath = typeof lastWaiting?.data?.pendingPath === 'string' ? lastWaiting.data.pendingPath : undefined;
    if (pendingPath && snap.agentKey && /^(允许|同意|yes|ok|y|approve|确认)/i.test(text.trim())) {
      this.workspaces.grantAllowedPath({ agentKey: snap.agentKey, path: pendingPath });
    }
    this.emit(taskId, 'task.input', { text });
    if (!this.active.has(taskId)) this.enqueue(taskId);
    return this.tasks.get(taskId)!;
  }

  resumeTask(taskId: string, guidance?: string): TaskSnapshot {
    const snap = this.tasks.get(taskId);
    if (!snap) throw new Error(`unknown task: ${taskId}`);
    if (guidance && guidance.trim()) {
      return this.appendInput(taskId, guidance.trim());
    }
    this.emit(taskId, 'task.resumed', { fromCheckpointId: snap.checkpoint?.checkpointId ?? null });
    if (!this.active.has(taskId)) this.enqueue(taskId);
    return this.tasks.get(taskId)!;
  }

  restartTask(taskId: string): TaskSnapshot {
    const snap = this.tasks.get(taskId);
    if (!snap) throw new Error(`unknown task: ${taskId}`);
    return this.createTask({
      title: snap.title,
      directive: snap.directive,
      agentKey: snap.agentKey,
      workspaceCwd: snap.workspaceCwd,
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
    const siblingExplicit = agentKey.endsWith(':implicit') ? agentKey.replace(/:implicit$/, ':explicit') : undefined;
    const siblingImplicit = agentKey.endsWith(':explicit') ? agentKey.replace(/:explicit$/, ':implicit') : undefined;
    const related = this.listTasks()
      .filter((t) => t.taskId !== excludeTaskId && (t.agentKey === agentKey || (siblingExplicit && t.agentKey === siblingExplicit) || (siblingImplicit && t.agentKey === siblingImplicit)))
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

  private drainQueue(): void {
    while (this.active.size < this.maxConcurrent && this.queue.length > 0) {
      const nextIdx = this.queue.findIndex((id) => {
        const agentKey = this.tasks.get(id)?.agentKey;
        if (!agentKey) return true;
        for (const activeId of this.active) {
          if (this.tasks.get(activeId)?.agentKey === agentKey) return false;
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

  private async runTask(taskId: string): Promise<void> {
    const scope = new ResourceScope();
    this.scopes.set(taskId, scope);
    this.emit(taskId, 'task.started', {});

    const snap = this.tasks.get(taskId)!;
    const baseSandbox = this.options.sandbox ?? { mode: 'workspace-write', network: false, allowEnvKeys: [] };
    const ctx: OperatorContext = {
      taskId,
      workspaceRoot: snap.workspaceCwd ?? this.options.workspaceRoot,
      sandbox: {
        ...baseSandbox,
        extraAllowedPaths: this.workspaces.getAllowedPathsForAgent(snap.agentKey),
      },
      signal: scope.signal,
      emit: (kind, data) => this.emit(taskId, kind, data),
      trace: (kind, data) => {
        const entry = this.store.append(this.store.tracePath(taskId), kind, data);
        if (kind === 'model.request' || kind === 'tool.completed' || kind === 'tool.ask_user' || kind === 'tool.turn_end') {
          const semanticStage = this.getSemanticStage(taskId);
          for (const listener of this.globalListeners) listener({ taskId, entry, semanticStage });
        }
        return entry;
      },
      registerCleanup: (fn) => scope.register(fn),
    };

    const roleCfg = ROLE_CONFIG_TABLE.execution;
    const boundAgent = snap.agentKey ? this.workspaces.findAgent(snap.agentKey)?.agent : undefined;
    const allowedTools = boundAgent ? boundAgent.allowedTools : roleCfg.allowedTools;
    const endpoint = this.options.endpoints.execution ?? this.options.endpoints.default;
    const tools = CORE_TOOL_DEFINITIONS.filter((t) => allowedTools.includes(t.name) || allowedTools.includes(normalizeToolName(t.name)));
    const messages: ModelMessage[] = this.buildModelContext(taskId, snap);

    try {
      while (!scope.aborted) {
        this.phases.set(taskId, 'model');
        const result = await runWithRetry(
          async () => this.invokeModel(ctx, { endpoint, messages, tools, signal: scope.signal }),
          {
            signal: scope.signal,
            baseDelayMs: this.options.retryBaseDelayMs,
            onRetry: (attempt, delayMs, err) => {
              this.emit(taskId, 'task.retry', {
                attempt,
                delayMs,
                reason: err instanceof Error ? err.message : String(err),
              });
            },
          },
        );
        if (result.text) {
          this.emit(taskId, 'model.text', { text: result.text });
        }
        messages.push({ role: 'assistant', content: result.text, ...(result.toolCalls.length > 0 ? { toolCalls: result.toolCalls } : {}) });
        if (result.toolCalls.length === 0) {
          const summary = result.text.slice(0, 240) || 'completed';
          this.checkpoint(taskId, {
            outcome: 'succeeded',
            summary,
            turnCount: this.tasks.get(taskId)?.turnCount ?? 0,
            compressed: { summary, keyFacts: [], artifacts: [] },
            recoveryState: { lastSeq: this.store.replay(this.store.journalPath(taskId)).at(-1)?.seq ?? 0 },
          });
          return;
        }
        for (const call of result.toolCalls) {
          if (scope.aborted) break;
          this.phases.set(taskId, 'tool');
          if (call.name === 'ask.user') {
            const question = String(call.arguments.question ?? '请补充执行所需信息');
            const semantic = resolveToolSemantic({ name: call.name, arguments: call.arguments });
            ctx.trace('tool.ask_user', { callId: call.callId, question, semantic });
            this.emit(taskId, 'task.waiting', { question, callId: call.callId, semantic });
            return;
          }
          if (call.name === 'turn.end') {
            const args = call.arguments;
            const rawSummary = String(args.summary ?? result.text ?? 'turn completed').trim();
            const conciseText = (text: string, max = 220): string => {
              const firstPara = text.split(/\n{2,}/)[0]?.trim() || text.trim();
              return firstPara.length > max ? `${firstPara.slice(0, max - 1)}…` : firstPara;
            };
            const turnSteps = this.getTaskSteps(taskId);
            const actionSummary = turnSteps
              .filter((s) => s.title !== '发出请求等待响应')
              .map((s) => s.title)
              .slice(0, 4)
              .join('、');
            const summary = conciseText(rawSummary, 220);
            const purpose = (typeof args.purpose === 'string' && args.purpose.trim() ? args.purpose.trim() : snap.title) || undefined;
            const process = (typeof args.process === 'string' && args.process.trim() ? args.process.trim() : (actionSummary || '执行推理与工具调用')) || undefined;
            const turnResult = (typeof args.result === 'string' && args.result.trim() ? conciseText(args.result.trim(), 220) : summary) || undefined;
            const detailText = typeof args.detail === 'string' && args.detail.trim() ? args.detail.trim() : undefined;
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
            ctx.trace('tool.turn_end', { callId: call.callId, outcome: args.outcome, shouldRollback, detailRef, semantic });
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
            return;
          }
          const t0 = Date.now();
          const callSemantic = resolveToolSemantic({ name: call.name, arguments: call.arguments });
          this.emit(taskId, 'tool.call', { callId: call.callId, name: call.name, arguments: call.arguments, semantic: callSemantic });
          const toolResult = await runToolOperator(ctx, call);
          const resultSemantic = toolResult.semantic ?? resolveToolSemantic({ name: call.name, arguments: call.arguments, output: toolResult.output, ok: toolResult.ok });
          ctx.trace('tool.result', { callId: call.callId, name: call.name, ok: toolResult.ok, durationMs: Date.now() - t0, output: toolResult.output.slice(0, 500), semantic: resultSemantic });
          this.emit(taskId, 'tool.result', { callId: call.callId, name: call.name, ok: toolResult.ok, output: toolResult.output.slice(0, 4000), semantic: resultSemantic });
          if (!toolResult.ok && toolResult.output.startsWith('SANDBOX_PATH_APPROVAL_REQUIRED: ') && snap.agentKey) {
            const pendingPath = toolResult.output.slice('SANDBOX_PATH_APPROVAL_REQUIRED: '.length).trim();
            const question = `需要授权访问新路径：${pendingPath}（回复“允许”或“同意”后将持久化权限）`;
            this.emit(taskId, 'task.waiting', { question, callId: call.callId, pendingPath });
            return;
          }
          messages.push({ role: 'tool', toolCallId: call.callId, content: toolResult.output });
        }
      }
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
    } finally {
      this.phases.delete(taskId);
      await scope.dispose();
      if (this.scopes.get(taskId) === scope) {
        this.scopes.delete(taskId);
        this.active.delete(taskId);
      }
    }
  }

  private buildModelContext(taskId: string, snap: TaskSnapshot): ModelMessage[] {
    const checkpointLines: string[] = [];
    if (snap.contract) {
      checkpointLines.push(`Contract(${snap.contract.contractId}): ${snap.contract.title}`);
    }
    if (snap.checkpoints && snap.checkpoints.length > 0) {
      checkpointLines.push('Committed Checkpoints:');
      for (const c of snap.checkpoints) {
        const comp = c.compressed?.summary ?? c.summary;
        const purpose = c.compressed?.purpose ? ` purpose=${c.compressed.purpose}` : '';
        const res = c.compressed?.result ? ` result=${c.compressed.result}` : '';
        const ptr = c.detailRef ? ` [detail:${c.detailRef.detailId}]` : '';
        checkpointLines.push(`- [${c.checkpointId}${c.nodeId ? `@${c.nodeId}` : ''}] (${c.outcome}): ${comp}${purpose}${res}${ptr}`);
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

    const execRole = snap.agentKey ? (this.workspaces.findAgent(snap.agentKey)?.agent.role ?? 'implicit') : 'implicit';
    const sessionCtx = this.buildSessionCheckpointSummary(snap.agentKey, taskId);
    const extraParts = [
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
      { role: 'user', content: snap.directive },
    ];

    // Live turn full tool history: only replay entries after the last rollback checkpoint.
    const journal = this.readJournal(taskId);
    let startIdx = 0;
    for (let i = journal.length - 1; i >= 0; i--) {
      const e = journal[i]!;
      if (e.kind === 'checkpoint' && (e.data as { outcome?: string }).outcome === 'rollback') {
        startIdx = i + 1;
        break;
      }
    }
    for (const entry of journal.slice(startIdx)) {
      if (entry.kind === 'model.text' && typeof entry.data.text === 'string') {
        messages.push({ role: 'assistant', content: entry.data.text });
      } else if (entry.kind === 'tool.call' && typeof entry.data.callId === 'string' && typeof entry.data.name === 'string') {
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
        messages.push({ role: 'tool', toolCallId: entry.data.callId, content: String(entry.data.output ?? '') });
      } else if (entry.kind === 'task.waiting' && typeof entry.data.question === 'string') {
        const callId = typeof entry.data.callId === 'string' ? entry.data.callId : 'ask-1';
        messages.push({ role: 'assistant', content: '', toolCalls: [{ callId, name: 'ask.user', arguments: { question: entry.data.question } }] });
      } else if (entry.kind === 'task.input' && typeof entry.data.text === 'string') {
        const prevAsk = [...messages].reverse().find((m) => m.toolCalls?.some((c) => c.name === 'ask.user'));
        const askCall = prevAsk?.toolCalls?.find((c) => c.name === 'ask.user');
        if (askCall) {
          messages.push({ role: 'tool', toolCallId: askCall.callId, content: entry.data.text });
        } else {
          messages.push({ role: 'user', content: entry.data.text });
        }
      }
    }
    return messages;
  }

  private async invokeModel(ctx: OperatorContext, req: ModelRequest): Promise<{ text: string; toolCalls: ToolCall[] }> {
    const attemptSignal = req.signal
      ? AbortSignal.any([req.signal, AbortSignal.timeout(120_000)])
      : AbortSignal.timeout(120_000);
    const attemptReq: ModelRequest = { ...req, signal: attemptSignal };
    const stream = this.options.modelStreamer
      ? this.options.modelStreamer(attemptReq)
      : req.endpoint.protocol === 'anthropic'
        ? anthropicCodecOp(attemptReq)
        : responsesCodecOp(attemptReq);
    ctx.trace('model.request', { protocol: req.endpoint.protocol, model: req.endpoint.model, messageCount: req.messages.length });
    let text = '';
    const toolCalls: ToolCall[] = [];
    try {
      for await (const evt of stream) {
        if (evt.type === 'text_delta') {
          text += evt.delta;
          ctx.trace('model.delta', { bytes: evt.delta.length });
        } else if (evt.type === 'tool_call') {
          toolCalls.push(evt.call);
        } else if (evt.type === 'error') {
          const disposition = resolveErrorDisposition(evt.code, evt.retryable);
          const err = Object.assign(new Error(evt.message), { code: evt.code, retryable: disposition === 'retry' });
          throw err;
        } else if (evt.type === 'completed') {
          if (!text && evt.text) text = evt.text;
          if (toolCalls.length === 0 && evt.toolCalls.length > 0) toolCalls.push(...evt.toolCalls);
        }
      }
    } catch (error) {
      if (!req.signal?.aborted && attemptSignal.aborted) {
        throw Object.assign(new Error('Provider request timed out'), { code: 'provider.timeout', retryable: true });
      }
      throw error;
    }
    const snapAgentKey = this.tasks.get(ctx.taskId)?.agentKey;
    const reqLayers = req.messages.map((m, idx) => ({
      order: idx + 1,
      layer: m.role === 'system' ? '系统与上下文层' : m.role === 'tool' ? `工具返回 (${m.toolCallId ?? ''})` : m.role === 'assistant' ? '模型轮次/工具调用' : '用户输入',
      role: m.role,
      content: m.content || JSON.stringify(m.toolCalls ?? []),
    }));
    const respSummary = [text, ...(toolCalls.length > 0 ? [`toolCalls: ${JSON.stringify(toolCalls)}`] : [])].filter(Boolean).join('\n');
    this.store.append(this.agentDebugTracePath(snapAgentKey), 'debug.exchange', {
      phase: 'execution',
      taskId: ctx.taskId,
      model: req.endpoint.model,
      protocol: req.endpoint.protocol,
      layers: reqLayers,
      response: respSummary || '（空响应）',
    });
    return { text, toolCalls };
  }

  private patrolTimer: ReturnType<typeof setInterval> | undefined;

  startPatrolLoop(intervalMs = 60_000): void {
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
    const pendingTasks = this.listTasks().filter((t) => t.status === 'waiting' || t.status === 'blocked');
    const reg = this.workspaces.list();
    const allAgents = [
      ...reg.globalProjects.flatMap((p) => p.agents),
      ...reg.workspaces.flatMap((w) => w.projects.flatMap((p) => p.agents)),
    ];
    for (const agent of allAgents) {
      if (!agent.patrol.enabled) continue;
      const lastMs = agent.patrol.lastRunAt ? Date.parse(agent.patrol.lastRunAt) : 0;
      if (now.getTime() - lastMs < agent.patrol.intervalMinutes * 60_000) continue;
      agent.patrol.lastRunAt = now.toISOString();
      triggered += 1;
      if (pendingTasks.length > 0) {
        this.store.append(this.workspaces.inboxPath(agent.key), 'patrol.tick', {
          agentKey: agent.key,
          pendingCount: pendingTasks.length,
          prompt: agent.patrol.prompt,
        });
      }
    }
    return triggered;
  }

  private checkpoint(taskId: string, input: Parameters<typeof commitCheckpoint>[2]): CheckpointData {
    const ckpt = commitCheckpoint(this.store, taskId, input);
    this.refresh(taskId);
    const entry: JournalEntry = { seq: input.recoveryState.lastSeq + 1, ts: new Date().toISOString(), kind: 'checkpoint', data: ckpt as unknown as Record<string, unknown> };
    const semanticStage = this.getSemanticStage(taskId);
    const subs = this.listeners.get(taskId);
    if (subs) for (const listener of subs) listener(entry);
    for (const listener of this.globalListeners) listener({ taskId, entry, semanticStage });
    if (ckpt.outcome === 'blocked' || ckpt.outcome === 'failed') {
      const snap = this.tasks.get(taskId);
      if (snap) {
        const diag = analyzeTaskBlocker(snap);
        this.emit(taskId, 'pm.diagnosis', diag as unknown as Record<string, unknown>);
        this.appendChat('system', `${diag.diagnosis}${diag.guidance ? ` ${diag.guidance}` : ''}`, { taskId }, snap.agentKey);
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
          commitCheckpoint(this.store, taskId, {
            outcome: 'rollback',
            summary: `自动回退重试：${diag.diagnosis}`,
            turnCount: snap.turnCount,
            rollback: {
              shouldRollback: true,
              targetCheckpointId: prevValid?.checkpointId,
              targetNodeId: prevValid?.nodeId ?? 'node-root',
              reason: ckpt.summary,
            },
            recoveryState: { lastSeq: this.store.replay(this.store.journalPath(taskId)).at(-1)?.seq ?? 0 },
          });
          this.refresh(taskId);
          if (!this.queue.includes(taskId)) this.queue.push(taskId);
          queueMicrotask(() => this.drainQueue());
        }
      }
    }
    return ckpt;
  }

  private emit(taskId: string, kind: string, data: Record<string, unknown>): JournalEntry {
    const entry = this.store.append(this.store.journalPath(taskId), kind, data);
    this.refresh(taskId);
    const semanticStage = this.getSemanticStage(taskId);
    const subs = this.listeners.get(taskId);
    if (subs) {
      for (const listener of subs) listener(entry);
    }
    for (const listener of this.globalListeners) listener({ taskId, entry, semanticStage });
    return entry;
  }

  private refresh(taskId: string): void {
    const rebuilt = this.store.rebuildTaskSnapshot(taskId);
    if (rebuilt) this.tasks.set(taskId, rebuilt);
  }
}
