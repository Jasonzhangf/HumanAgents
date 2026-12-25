import { apiGet, apiPost, apiPut } from './client';
import type {
  ApprovalInboxResponse,
  ChatHistoryResponse,
  ChatPostResponse,
  MetaResponse,
  RuntimeStatus,
  SnapshotResponse,
  TaskDetailResponse,
  UiModeResponse,
  UiVariant,
  WorkspaceRegistry,
} from './types';

export const uiApi = {
  meta: () => apiGet<MetaResponse>('/api/meta'),
  uiMode: () => apiGet<UiModeResponse>('/api/ui/mode'),
  setUiMode: (mode: UiVariant) => apiPut<UiModeResponse>('/api/ui/mode', { mode }),
  workspaces: () => apiGet<WorkspaceRegistry>('/api/workspaces'),
  snapshot: (activeLimit = 150) => apiGet<SnapshotResponse>('/api/state/snapshot', { activeLimit }),
  runtimeStatus: () => apiGet<RuntimeStatus>('/api/runtime/status', { includeTasks: false }),
  chatHistory: (agentKey: string, sessionId: string, opts?: { limit?: number; beforeSeq?: number }) =>
    apiGet<ChatHistoryResponse>('/api/chat/history', {
      agentKey,
      sessionId,
      limit: opts?.limit ?? 60,
      beforeSeq: opts?.beforeSeq,
    }),
  postChat: (agentKey: string, sessionId: string, input: string) =>
    apiPost<ChatPostResponse>('/api/chat', { agentKey, sessionId, input }),
  taskDetail: (taskId: string) => apiGet<TaskDetailResponse>(`/api/tasks/${encodeURIComponent(taskId)}`),
  approvalsInbox: () => apiGet<ApprovalInboxResponse>('/api/approvals/inbox'),
  resolveApproval: (items: Array<{ taskId: string; decision: string; note?: string }>) =>
    apiPost<{ ok?: boolean; error?: string }>('/api/op/approval_inbox/resolve', { op: 'resolve', items }),
};
