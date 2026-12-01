import type { JsonlStore } from '../jsonl-store.js';
import type { ConsoleAgentRole, WorkspaceStore } from '../workspace-store.js';

const ALLOWED_COMM_TARGETS: Readonly<Record<ConsoleAgentRole, readonly ConsoleAgentRole[]>> = {
  ceo: ['ceo', 'explicit', 'implicit', 'memory'],
  explicit: ['ceo', 'explicit', 'implicit', 'memory'],
  implicit: ['explicit', 'implicit'],
  memory: ['ceo', 'explicit', 'memory'],
};

export function sendAgentMessage(input: {
  readonly store: JsonlStore;
  readonly workspaces: WorkspaceStore;
  readonly fromAgentKey: string;
  readonly toAgentKey: string;
  readonly subject: string;
  readonly body: string;
}): { readonly ok: true; readonly seq: number } {
  const from = input.workspaces.findAgent(input.fromAgentKey);
  const to = input.workspaces.findAgent(input.toAgentKey);
  if (!from) throw new Error(`unknown sender agent: ${input.fromAgentKey}`);
  if (!to) throw new Error(`unknown recipient agent: ${input.toAgentKey}`);

  const allowed = ALLOWED_COMM_TARGETS[from.agent.role];
  if (!allowed.includes(to.agent.role)) {
    throw new Error(`permission denied: ${from.agent.role} cannot send directly to ${to.agent.role}`);
  }

  const entry = input.store.append(input.workspaces.inboxPath(input.toAgentKey), 'comm.message', {
    fromAgentKey: input.fromAgentKey,
    fromRole: from.agent.role,
    toAgentKey: input.toAgentKey,
    subject: input.subject,
    body: input.body,
  });
  return { ok: true, seq: entry.seq };
}
