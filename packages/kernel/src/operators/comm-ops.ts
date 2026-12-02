import { randomUUID } from 'node:crypto';
import type { JsonlStore } from '../jsonl-store.js';
import type { ConsoleAgentRole, WorkspaceStore } from '../workspace-store.js';

const ALLOWED_COMM_TARGETS: Readonly<Record<ConsoleAgentRole, readonly ConsoleAgentRole[]>> = {
  ceo: ['ceo', 'explicit', 'implicit', 'memory'],
  explicit: ['ceo', 'explicit', 'implicit', 'memory'],
  implicit: ['explicit', 'implicit', 'memory'],
  memory: ['ceo', 'explicit', 'memory'],
};

export type AgentMessageKind =
  | 'directive'
  | 'escalation'
  | 'review_request'
  | 'answer_relay'
  | 'memory_notice'
  | 'general';

export interface AgentInboxItem {
  readonly seq: number;
  readonly ts: string;
  readonly messageId: string;
  readonly fromAgentKey: string;
  readonly fromRole: ConsoleAgentRole;
  readonly toAgentKey: string;
  readonly taskId?: string;
  readonly kind: AgentMessageKind;
  readonly subject: string;
  readonly body: string;
  readonly receiptStatus: 'delivered' | 'processed';
}

export function sendAgentMessage(input: {
  readonly store: JsonlStore;
  readonly workspaces: WorkspaceStore;
  readonly fromAgentKey: string;
  readonly toAgentKey: string;
  readonly subject: string;
  readonly body: string;
  readonly messageId?: string;
  readonly taskId?: string;
  readonly kind?: AgentMessageKind;
  readonly onWakeTarget?: (toAgentKey: string, taskId?: string, messageId?: string) => void;
}): { readonly ok: true; readonly seq: number; readonly messageId: string; readonly deduplicated?: boolean } {
  const from = input.workspaces.findAgent(input.fromAgentKey);
  const to = input.workspaces.findAgent(input.toAgentKey);
  if (!from) throw new Error(`unknown sender agent: ${input.fromAgentKey}`);
  if (!to) throw new Error(`unknown recipient agent: ${input.toAgentKey}`);
  const allowed = ALLOWED_COMM_TARGETS[from.agent.role];
  if (!allowed.includes(to.agent.role)) {
    throw new Error(`comm permission denied: ${from.agent.role} cannot message ${to.agent.role}`);
  }
  if (from.agent.role !== 'ceo' && to.agent.role !== 'ceo' && from.project.id !== to.project.id) {
    throw new Error(`comm permission denied: cross-project messaging requires CEO routing`);
  }

  const inboxFile = input.workspaces.inboxPath(input.toAgentKey);
  const messageId = input.messageId ?? `msg-${randomUUID().slice(0, 10)}`;
  if (input.messageId) {
    const existing = input.store
      .replay<Record<string, unknown>>(inboxFile)
      .find((e) => e.kind === 'comm.message' && e.data.messageId === input.messageId);
    if (existing) {
      return { ok: true, seq: existing.seq, messageId, deduplicated: true };
    }
  }

  const entry = input.store.append(inboxFile, 'comm.message', {
    messageId,
    fromAgentKey: input.fromAgentKey,
    fromRole: from.agent.role,
    toAgentKey: input.toAgentKey,
    ...(input.taskId ? { taskId: input.taskId } : {}),
    msgKind: input.kind ?? 'general',
    subject: input.subject,
    body: input.body,
    receiptStatus: 'delivered',
  });
  input.onWakeTarget?.(input.toAgentKey, input.taskId, messageId);
  return { ok: true, seq: entry.seq, messageId };
}

export function ackAgentMessage(input: {
  readonly store: JsonlStore;
  readonly workspaces: WorkspaceStore;
  readonly agentKey: string;
  readonly messageId: string;
}): { readonly ok: true; readonly seq: number } {
  const inboxFile = input.workspaces.inboxPath(input.agentKey);
  const entry = input.store.append(inboxFile, 'comm.receipt', {
    messageId: input.messageId,
    agentKey: input.agentKey,
    receiptStatus: 'processed',
  });
  return { ok: true, seq: entry.seq };
}

export function readAgentInbox(input: {
  readonly store: JsonlStore;
  readonly workspaces: WorkspaceStore;
  readonly agentKey: string;
  readonly taskId?: string;
  readonly unprocessedOnly?: boolean;
  readonly limit?: number;
}): AgentInboxItem[] {
  const entries = input.store.replay<Record<string, unknown>>(input.workspaces.inboxPath(input.agentKey));
  const processedIds = new Set<string>();
  for (const e of entries) {
    if (e.kind === 'comm.receipt' && typeof e.data.messageId === 'string') {
      processedIds.add(e.data.messageId);
    }
  }
  const items: AgentInboxItem[] = [];
  for (const e of entries) {
    if (e.kind !== 'comm.message') continue;
    const msgId = typeof e.data.messageId === 'string' ? e.data.messageId : `legacy-${e.seq}`;
    const isProcessed = processedIds.has(msgId);
    if (input.unprocessedOnly && isProcessed) continue;
    const msgTaskId = typeof e.data.taskId === 'string' ? e.data.taskId : undefined;
    if (input.taskId && msgTaskId !== input.taskId) continue;
    items.push({
      seq: e.seq,
      ts: e.ts,
      messageId: msgId,
      fromAgentKey: String(e.data.fromAgentKey ?? ''),
      fromRole: (e.data.fromRole as ConsoleAgentRole | undefined) ?? 'explicit',
      toAgentKey: String(e.data.toAgentKey ?? input.agentKey),
      ...(msgTaskId ? { taskId: msgTaskId } : {}),
      kind: (e.data.msgKind as AgentMessageKind | undefined) ?? 'general',
      subject: String(e.data.subject ?? ''),
      body: String(e.data.body ?? ''),
      receiptStatus: isProcessed ? 'processed' : 'delivered',
    });
  }
  const limit = input.limit ?? 50;
  return limit > 0 && items.length > limit ? items.slice(-limit) : items;
}
