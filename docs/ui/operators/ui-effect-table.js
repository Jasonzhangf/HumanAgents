/**
 * Single Authoritative Table-Driven UI Side-Effect Engine (declarative UI effect table).
 *
 * Every user-triggered backend/IO side effect in `docs/ui/events/` routes through
 * `runUiEffect(effectId, payload, ctx)` so there are no scattered ad-hoc
 * `apiClient.* + refreshAll()` chains or silent catches.
 */

import { apiClient } from '../api/client.js';

export const POST_EFFECT_HANDLERS = Object.freeze({
  none: async () => {},
  refresh_all: async (ctx) => {
    if (typeof ctx?.refreshAll === 'function') await ctx.refreshAll();
  },
  refresh_project_paths: async (ctx) => {
    if (typeof ctx?.refreshProjectPaths === 'function') await ctx.refreshProjectPaths(true);
  },
  render_view: async (ctx) => {
    if (typeof ctx?.renderView === 'function') await ctx.renderView();
  },
});

/**
 * @table:ui object=UiEffect kind=ui_effects module=ui_effect_table
 * Declarative table mapping every UI side-effect ID to its exact IO executor and post-effect sync.
 */
export const UI_EFFECT_TABLE = Object.freeze({
  // --- Composer / Queue / Session ---
  'chat.send': Object.freeze({
    post: 'refresh_all',
    swallowError: false,
    run: async (p) => {
      const res = await apiClient.sendChat(p);
      if (res?.decision?.kind === 'slash_command') {
        apiClient.invalidateChatCache?.(p.agentKey);
      }
      return res;
    },
  }),
  'chat.queue_delete': Object.freeze({
    post: 'refresh_all',
    swallowError: false,
    run: (p) => apiClient.deleteChatQueueItem(p.id),
  }),
  'chat.queue_steer': Object.freeze({
    post: 'refresh_all',
    swallowError: false,
    run: (p) => apiClient.steerChatQueueItem(p.id),
  }),
  'chat.queue_merge': Object.freeze({
    post: 'refresh_all',
    swallowError: false,
    run: (p) => apiClient.mergeChatQueueItems(p.agentKey, p.ids || []),
  }),
  'chat.queue_edit': Object.freeze({
    post: 'refresh_all',
    swallowError: false,
    run: (p) => apiClient.editChatQueueItem(p.id, p.text),
  }),
  'session.rerun': Object.freeze({
    post: 'refresh_all',
    swallowError: false,
    run: async (p) => {
      const res = await apiClient.rerunSession(p.agentKey, p.seq, p.input, p.providerId || '', p.images || []);
      apiClient.invalidateChatCache(p.agentKey);
      return res;
    },
  }),
  'session.remove_seq': Object.freeze({
    post: 'refresh_all',
    swallowError: false,
    run: async (p) => {
      apiClient.invalidateChatCache(p.agentKey);
      const res = await apiClient.removeSessionSeq(p.agentKey, p.seq);
      apiClient.invalidateChatCache(p.agentKey);
      return res;
    },
  }),
  'session.fork_seq': Object.freeze({
    post: 'refresh_all',
    swallowError: false,
    run: async (p) => {
      apiClient.invalidateChatCache(p.agentKey);
      const res = await apiClient.forkSessionSeq(p.agentKey, p.seq);
      apiClient.invalidateChatCache(p.agentKey);
      return res;
    },
  }),
  'runtime.set_mode': Object.freeze({
    post: 'refresh_all',
    swallowError: false,
    run: (p) => apiClient.setRuntimeMode(p.mode),
  }),
  'runtime.set_busy_input_mode': Object.freeze({
    post: 'refresh_all',
    swallowError: false,
    run: (p) => apiClient.setBusyInputMode(p.mode),
  }),
  'runtime.set_memory_audit_trigger_mode': Object.freeze({
    post: 'refresh_all',
    swallowError: false,
    run: (p) => apiClient.setMemoryAuditTriggerMode(p.mode),
  }),

  // --- Project Paths ---
  'agent.add_path': Object.freeze({
    post: 'refresh_project_paths',
    swallowError: false,
    run: (p) => apiClient.addAgentPath(p.agentKey, p.path),
  }),
  'agent.remove_path': Object.freeze({
    post: 'refresh_project_paths',
    swallowError: false,
    run: (p) => apiClient.removeAgentPath(p.agentKey, p.path),
  }),

  // --- Task / Checkpoint / File ---
  'task.inspect_stall': Object.freeze({
    post: 'refresh_all',
    swallowError: false,
    run: (p) => apiClient.inspectStalledTask(p.taskId, p.mode),
  }),
  'task.remove_checkpoint': Object.freeze({
    post: 'refresh_all',
    swallowError: false,
    run: (p) => apiClient.removeCheckpoint(p.taskId, p.checkpointId),
  }),
  'task.switch_model': Object.freeze({
    post: 'refresh_all',
    swallowError: false,
    run: (p) => apiClient.switchTaskModel(p.taskId, {
      ...(p.providerId ? { providerId: p.providerId } : {}),
      ...(p.model ? { model: p.model } : {}),
      ...(p.reason ? { reason: p.reason } : {}),
      ...(p.resume !== undefined ? { resume: Boolean(p.resume) } : {}),
    }),
  }),
  'project.swarm_post': Object.freeze({
    post: 'refresh_all',
    swallowError: false,
    run: (p) => apiClient.postProjectSwarmBoard(p.projectId, {
      ...(p.rootTaskId ? { rootTaskId: p.rootTaskId } : {}),
      text: p.text,
      ...(Array.isArray(p.mentions) && p.mentions.length > 0 ? { mentions: p.mentions } : {}),
    }),
  }),
  'project.audit_dead_upstream': Object.freeze({
    post: 'refresh_all',
    swallowError: false,
    run: (p) => apiClient.auditProjectDeadUpstream(p.projectId, {
      ...(Array.isArray(p.taskIds) && p.taskIds.length > 0 ? { taskIds: p.taskIds } : {}),
      ...(p.focus ? { focus: p.focus } : {}),
    }),
  }),
  'system.open_file': Object.freeze({
    post: 'none',
    swallowError: true,
    run: (p) => apiClient.openFileInSystem(p.path, p.cwd),
  }),

  // --- Approval Inbox ---
  'approval.audit': Object.freeze({
    post: 'refresh_all',
    swallowError: false,
    run: (p) => apiClient.auditApprovalTask(p.taskId),
  }),

  // --- Memory / Reconcile ---
  'memory.reconcile': Object.freeze({
    post: 'refresh_all',
    swallowError: false,
    run: (p) => apiClient.runMemoryReconcile(p?.projectId ?? null),
  }),
  'memory.resolve_conflict': Object.freeze({
    post: 'refresh_all',
    swallowError: false,
    run: (p) => apiClient.resolveMemoryReconcileConflict(p.conflictId, p.action, p.note),
  }),
  'memory.review': Object.freeze({
    post: 'refresh_all',
    swallowError: false,
    run: (p) => apiClient.reviewMemory(p.candidateId, p.decision),
  }),
  'memory.approve': Object.freeze({
    post: 'refresh_all',
    swallowError: false,
    run: (p) => apiClient.approveMemory(p.candidateId),
  }),
  'memory.remove': Object.freeze({
    post: 'refresh_all',
    swallowError: false,
    run: (p) => apiClient.removeMemory(p.candidateId),
  }),
  'memory.batch_review': Object.freeze({
    post: 'refresh_all',
    swallowError: false,
    run: (p) => Promise.allSettled((p.ids || []).map((cid) => apiClient.reviewMemory(cid, p.decision))),
  }),
});

/**
 * Single-Entry / Single-Exit UI effect runner.
 * Fails closed if `effectId` is not declared in `UI_EFFECT_TABLE`.
 */
export async function runUiEffect(effectId, payload = {}, ctx = {}) {
  const rule = UI_EFFECT_TABLE[effectId];
  if (!rule) {
    throw new Error(`[UI_EFFECT_TABLE] Unknown UI effect: ${String(effectId)}`);
  }
  let result = null;
  try {
    result = await rule.run(payload, ctx);
  } catch (err) {
    if (!rule.swallowError) throw err;
  }
  const postFn = POST_EFFECT_HANDLERS[rule.post || 'none'] || POST_EFFECT_HANDLERS.none;
  await postFn(ctx, result, payload);
  return result;
}
