import { randomUUID } from 'node:crypto';
import { join } from 'node:path';
import { MAX_CONCURRENT_IMPLICIT_SLOTS, ROLE_CONFIG_TABLE, resolveErrorDisposition } from './config-table.js';
import { JsonlStore } from './jsonl-store.js';
import { intakeOp, type ExplicitIntakeDecision } from './operators/intake-op.js';
import { anthropicCodecOp } from './operators/anthropic-codec.js';
import { commitCheckpoint } from './operators/checkpoint-op.js';
import { responsesCodecOp } from './operators/responses-codec.js';
import { runWithRetry } from './operators/retry-op.js';
import { CORE_TOOL_DEFINITIONS, runToolOperator } from './operators/tool-ops.js';
import { ResourceScope } from './resource-scope.js';
import type {
  BrainRole,
  JournalEntry,
  ModelEndpointConfig,
  ModelEvent,
  ModelMessage,
  ModelRequest,
  OperatorContext,
  TaskSnapshot,
  TaskStatus,
  ToolCall,
} from './types.js';

export type ModelStreamer = (req: ModelRequest) => AsyncGenerator<ModelEvent>;

export interface TaskRunnerOptions {
  readonly dataRoot: string;
  readonly workspaceRoot: string;
  readonly endpoints: Readonly<Partial<Record<BrainRole, ModelEndpointConfig>>> & { readonly default: ModelEndpointConfig };
  readonly maxConcurrent?: number;
  readonly retryBaseDelayMs?: number;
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

  readChatHistory(limit = 200): JournalEntry[] {
    return this.store.tail(this.chatFilePath, limit);
  }

  private appendChat(role: 'user' | 'assistant' | 'system', content: string, extra?: Record<string, unknown>): JournalEntry {
    const entry = this.store.append(this.chatFilePath, 'chat.message', { role, content, ...extra });
    for (const listener of this.globalListeners) listener({ entry });
    return entry;
  }

  async receiveExplicitInput(
    text: string,
    options?: { readonly taskId?: string },
  ): Promise<{
    readonly interactionId: string;
    readonly decision: ExplicitIntakeDecision | { readonly kind: 'resumed'; readonly taskId: string };
    readonly task?: TaskSnapshot & { readonly semanticStage: string };
  }> {
    const interactionId = `interaction-${randomUUID().slice(0, 8)}`;
    this.appendChat('user', text, options?.taskId ? { taskId: options.taskId } : undefined);

    if (options?.taskId && this.tasks.get(options.taskId)?.status === 'waiting') {
      const task = this.appendInput(options.taskId, text);
      this.appendChat('system', `已将补充信息回传任务 ${options.taskId} 继续执行`, { taskId: options.taskId });
      return {
        interactionId,
        decision: { kind: 'resumed', taskId: options.taskId },
        task: { ...task, semanticStage: this.getSemanticStage(task.taskId) },
      };
    }

    const endpoint = this.options.endpoints.interaction ?? this.options.endpoints.default;
    const decision = await runWithRetry(
      async () => {
        try {
          return await intakeOp({
            text,
            endpoint,
            signal: AbortSignal.timeout(120_000),
            modelStreamer: this.options.modelStreamer,
          });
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
      const created = this.createTask({ title: decision.title, directive: decision.directive, autoDispatch: true });
      const task = this.getTask(created.taskId)!;
      this.appendChat('system', `已创建并入队任务：${task.title}`, { taskId: task.taskId });
      return { interactionId, decision, task };
    }
    if (decision.kind === 'relay') {
      const created = this.createTask({ title: text.slice(0, 60), directive: text, autoDispatch: false });
      this.emit(created.taskId, 'task.waiting', { question: decision.question });
      const task = this.getTask(created.taskId)!;
      this.appendChat('assistant', decision.question, { taskId: task.taskId });
      return { interactionId, decision, task };
    }
    this.appendChat('assistant', decision.answer);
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

  createTask(input: { readonly taskId?: string; readonly title: string; readonly directive: string; readonly autoDispatch?: boolean }): TaskSnapshot {
    const taskId = input.taskId ?? `task-${randomUUID().slice(0, 8)}`;
    this.emit(taskId, 'task.created', { title: input.title, directive: input.directive });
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
    this.emit(taskId, 'task.input', { text });
    if (!this.active.has(taskId)) this.enqueue(taskId);
    return this.tasks.get(taskId)!;
  }

  async stop(taskId: string, reason = 'operator-stop'): Promise<TaskSnapshot> {
    const snap = this.tasks.get(taskId);
    if (!snap) throw new Error(`unknown task: ${taskId}`);
    const qIdx = this.queue.indexOf(taskId);
    if (qIdx >= 0) this.queue.splice(qIdx, 1);

    const scope = this.scopes.get(taskId);
    if (scope) {
      const cleanupErrors = await scope.abortAndDispose(reason);
      if (cleanupErrors.length > 0) {
        this.emit(taskId, 'task.error', { code: 'stop.cleanup', message: cleanupErrors.join('; '), retryable: false });
      }
    }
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
      const taskId = this.queue.shift()!;
      this.active.add(taskId);
      void this.runTask(taskId).finally(() => {
        this.active.delete(taskId);
        this.drainQueue();
      });
    }
  }

  private async runTask(taskId: string): Promise<void> {
    const scope = new ResourceScope();
    this.scopes.set(taskId, scope);
    this.emit(taskId, 'task.started', {});

    const ctx: OperatorContext = {
      taskId,
      workspaceRoot: this.options.workspaceRoot,
      signal: scope.signal,
      emit: (kind, data) => this.emit(taskId, kind, data),
      trace: (kind, data) => this.store.append(this.store.tracePath(taskId), kind, data),
      registerCleanup: (fn) => scope.register(fn),
    };

    const snap = this.tasks.get(taskId)!;
    const roleCfg = ROLE_CONFIG_TABLE.execution;
    const endpoint = this.options.endpoints.execution ?? this.options.endpoints.default;
    const tools = CORE_TOOL_DEFINITIONS.filter((t) => roleCfg.allowedTools.includes(t.name));
    const messages: ModelMessage[] = [
      { role: 'system', content: 'You are HumanAgent execution worker. Complete the task concisely using tools when needed.' },
      { role: 'user', content: snap.directive },
    ];
    for (const entry of this.readJournal(taskId)) {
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

    try {
      for (let round = 0; round < 20; round++) {
        if (scope.aborted) break;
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
          this.checkpoint(taskId, {
            outcome: 'succeeded',
            summary: result.text.slice(0, 240) || 'completed',
            turnCount: this.tasks.get(taskId)?.turnCount ?? 0,
            recoveryState: { lastSeq: this.store.replay(this.store.journalPath(taskId)).at(-1)?.seq ?? 0 },
          });
          return;
        }
        for (const call of result.toolCalls) {
          if (scope.aborted) break;
          this.phases.set(taskId, 'tool');
          if (call.name === 'ask.user') {
            const question = String(call.arguments.question ?? '请补充执行所需信息');
            ctx.trace('tool.ask_user', { callId: call.callId, question });
            this.emit(taskId, 'task.waiting', { question, callId: call.callId });
            return;
          }
          const t0 = Date.now();
          this.emit(taskId, 'tool.call', { callId: call.callId, name: call.name, arguments: call.arguments });
          const toolResult = await runToolOperator(ctx, call);
          ctx.trace('tool.result', { callId: call.callId, name: call.name, ok: toolResult.ok, durationMs: Date.now() - t0, output: toolResult.output.slice(0, 500) });
          this.emit(taskId, 'tool.result', { callId: call.callId, name: call.name, ok: toolResult.ok, output: toolResult.output.slice(0, 4000) });
          messages.push({ role: 'tool', toolCallId: call.callId, content: toolResult.output });
        }
      }
      if (!scope.aborted) {
        this.checkpoint(taskId, {
          outcome: 'blocked',
          summary: 'max tool rounds reached',
          turnCount: this.tasks.get(taskId)?.turnCount ?? 0,
          recoveryState: { lastSeq: this.store.replay(this.store.journalPath(taskId)).at(-1)?.seq ?? 0 },
        });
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
      if (this.scopes.get(taskId) === scope) this.scopes.delete(taskId);
    }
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
    return { text, toolCalls };
  }

  private checkpoint(taskId: string, input: Parameters<typeof commitCheckpoint>[2]): void {
    const ckpt = commitCheckpoint(this.store, taskId, input);
    this.refresh(taskId);
    const entry: JournalEntry = { seq: input.recoveryState.lastSeq + 1, ts: new Date().toISOString(), kind: 'checkpoint', data: ckpt as unknown as Record<string, unknown> };
    const semanticStage = this.getSemanticStage(taskId);
    const subs = this.listeners.get(taskId);
    if (subs) for (const listener of subs) listener(entry);
    for (const listener of this.globalListeners) listener({ taskId, entry, semanticStage });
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
