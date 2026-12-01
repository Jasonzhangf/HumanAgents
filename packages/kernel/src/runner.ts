import { randomUUID } from 'node:crypto';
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

export class TaskRunner {
  readonly store: JsonlStore;
  private readonly tasks = new Map<string, TaskSnapshot>();
  private readonly scopes = new Map<string, ResourceScope>();
  private readonly listeners = new Map<string, Set<TaskListener>>();
  private readonly queue: string[] = [];
  private readonly active = new Set<string>();
  private readonly maxConcurrent: number;

  constructor(private readonly options: TaskRunnerOptions) {
    this.store = new JsonlStore(options.dataRoot);
    this.maxConcurrent = options.maxConcurrent ?? MAX_CONCURRENT_IMPLICIT_SLOTS;
    for (const taskId of this.store.listTaskIds()) {
      const snap = this.store.rebuildTaskSnapshot(taskId);
      if (snap) this.tasks.set(taskId, snap);
    }
  }

  listTasks(): TaskSnapshot[] {
    return [...this.tasks.values()].sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));
  }

  getTask(taskId: string): TaskSnapshot | undefined {
    return this.tasks.get(taskId);
  }

  status(): {
    readonly ok: true;
    readonly activeCount: number;
    readonly queuedCount: number;
    readonly maxConcurrent: number;
    readonly tasks: readonly TaskSnapshot[];
  } {
    return {
      ok: true,
      activeCount: this.active.size,
      queuedCount: this.queue.length,
      maxConcurrent: this.maxConcurrent,
      tasks: this.listTasks(),
    };
  }

  async receiveExplicitInput(text: string): Promise<{
    readonly interactionId: string;
    readonly decision: ExplicitIntakeDecision;
    readonly task?: TaskSnapshot;
  }> {
    const interactionId = `interaction-${randomUUID().slice(0, 8)}`;
    const endpoint = this.options.endpoints.interaction ?? this.options.endpoints.default;
    const decision = await intakeOp({
      text,
      endpoint,
      modelStreamer: this.options.modelStreamer,
    });
    if (decision.kind === 'dispatch') {
      const task = this.createTask({ title: decision.title, directive: decision.directive, autoDispatch: true });
      return { interactionId, decision, task };
    }
    if (decision.kind === 'relay') {
      const task = this.createTask({ title: text.slice(0, 60), directive: text, autoDispatch: false });
      this.emit(task.taskId, 'task.waiting', { question: decision.question });
      return { interactionId, decision, task: this.tasks.get(task.taskId)! };
    }
    return { interactionId, decision };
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

    try {
      for (let round = 0; round < 20; round++) {
        if (scope.aborted) break;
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
          commitCheckpoint(this.store, taskId, {
            outcome: 'succeeded',
            summary: result.text.slice(0, 240) || 'completed',
            turnCount: this.tasks.get(taskId)?.turnCount ?? 0,
            recoveryState: { lastSeq: this.store.replay(this.store.journalPath(taskId)).at(-1)?.seq ?? 0 },
          });
          this.refresh(taskId);
          return;
        }
        for (const call of result.toolCalls) {
          if (scope.aborted) break;
          const toolResult = await runToolOperator(ctx, call);
          this.emit(taskId, 'tool.result', { callId: call.callId, name: call.name, ok: toolResult.ok });
          messages.push({ role: 'tool', toolCallId: call.callId, content: toolResult.output });
        }
      }
      if (!scope.aborted) {
        commitCheckpoint(this.store, taskId, {
          outcome: 'blocked',
          summary: 'max tool rounds reached',
          turnCount: this.tasks.get(taskId)?.turnCount ?? 0,
          recoveryState: { lastSeq: this.store.replay(this.store.journalPath(taskId)).at(-1)?.seq ?? 0 },
        });
        this.refresh(taskId);
      }
    } catch (error) {
      if (scope.aborted) {
        if (this.tasks.get(taskId)?.status !== 'stopped') {
          commitCheckpoint(this.store, taskId, {
            outcome: 'stopped',
            summary: 'stopped by abort',
            turnCount: this.tasks.get(taskId)?.turnCount ?? 0,
            recoveryState: { lastSeq: this.store.replay(this.store.journalPath(taskId)).at(-1)?.seq ?? 0 },
          });
          this.refresh(taskId);
        }
        return;
      }
      const message = error instanceof Error ? error.message : String(error);
      const code = typeof (error as { code?: unknown })?.code === 'string' ? (error as { code: string }).code : 'execution.failed';
      this.emit(taskId, 'task.error', { code, message, retryable: false });
      commitCheckpoint(this.store, taskId, {
        outcome: 'failed',
        summary: message,
        turnCount: this.tasks.get(taskId)?.turnCount ?? 0,
        recoveryState: {
          lastSeq: this.store.replay(this.store.journalPath(taskId)).at(-1)?.seq ?? 0,
          lastError: message,
        },
      });
      this.refresh(taskId);
    } finally {
      await scope.dispose();
      if (this.scopes.get(taskId) === scope) this.scopes.delete(taskId);
    }
  }

  private async invokeModel(ctx: OperatorContext, req: ModelRequest): Promise<{ text: string; toolCalls: ToolCall[] }> {
    const stream = this.options.modelStreamer
      ? this.options.modelStreamer(req)
      : req.endpoint.protocol === 'anthropic'
        ? anthropicCodecOp(req)
        : responsesCodecOp(req);
    ctx.trace('model.request', { protocol: req.endpoint.protocol, model: req.endpoint.model, messageCount: req.messages.length });
    let text = '';
    const toolCalls: ToolCall[] = [];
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
    return { text, toolCalls };
  }

  private emit(taskId: string, kind: string, data: Record<string, unknown>): JournalEntry {
    const entry = this.store.append(this.store.journalPath(taskId), kind, data);
    this.refresh(taskId);
    const subs = this.listeners.get(taskId);
    if (subs) {
      for (const listener of subs) listener(entry);
    }
    return entry;
  }

  private refresh(taskId: string): void {
    const rebuilt = this.store.rebuildTaskSnapshot(taskId);
    if (rebuilt) this.tasks.set(taskId, rebuilt);
  }
}
