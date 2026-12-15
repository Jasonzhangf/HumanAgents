/**
 * Operator layer: sole owner of escaping, hierarchy, ownership, status, and task formatting helpers.
 * Exports the shared pure task projection primitives consumed by components and views.
 */
import {
  esc,
  formatTimelineTimestamp,
  isTaskActiveRun,
  isTaskFailed,
  isTaskLiveOrReview,
  isTaskSucceeded,
  isTaskTerminal,
  isTaskWaitingOrBlocked,
} from './op-table.js';

export { esc };

export function normalizeText(raw) {
  const text = String(raw || '').trim();
  if (!text) return '';
  if (text.includes('401') || text.includes('invalid x-api-key') || text.includes('Unauthorized')) return '模型鉴权未通过，请检查 RCC 路由与 Key 配置';
  if (text.includes('ECONNREFUSED') || text.includes('fetch failed') || text.includes('Connection refused')) return '无法连接到本地执行网关（RCC 4444），请确认服务是否启动';
  if (text.includes('timed out') || text.includes('timeout')) return '请求超时，系统将自动退避重试';
  return text;
}

const ROLE_SUFFIX_LABELS = {
  explicit: '显式 Agent',
  implicit: '隐式编排 Agent',
  memory: '记忆 Agent',
  reviewer: '独立 Reviewer',
  auditor: '深度审计 Auditor',
  ceo: 'CEO',
  worker: '执行 Worker',
  patrol: '巡检 Patrol',
};

// @table:ui object=MemberRole kind=member_role_meta module=ui
export const MEMBER_ROLE_META = Object.freeze({
  ceo:      Object.freeze({ label: 'CEO 总控',          shortLabel: 'CEO',      tagLabel: 'ceo',      group: 'management', badgeCls: 'pc-role-mgmt',   chipCls: 'role-chip-ceo' }),
  explicit: Object.freeze({ label: '项目经理 (Explicit)', shortLabel: 'Explicit', tagLabel: 'explicit', group: 'management', badgeCls: 'pc-role-mgmt',   chipCls: 'role-chip-explicit' }),
  lead:     { label: '执行负责人 (Lead)',  shortLabel: 'Lead',     tagLabel: 'lead',     group: 'management', badgeCls: 'pc-role-leader', chipCls: 'role-chip-lead' },
  implicit: Object.freeze({ label: '执行负责人 (Leader)', shortLabel: 'Leader',   tagLabel: 'lead',     group: 'management', badgeCls: 'pc-role-leader', chipCls: 'role-chip-lead' }),
  worker:   Object.freeze({ label: '执行成员 (Worker)',   shortLabel: 'Worker',   tagLabel: 'worker',   group: 'execution',  badgeCls: 'pc-role-exec',   chipCls: 'role-chip-worker' }),
  reviewer: Object.freeze({ label: '独立审查 (Reviewer)', shortLabel: 'Reviewer', tagLabel: 'reviewer', group: 'execution',  badgeCls: 'pc-role-review', chipCls: 'role-chip-reviewer' }),
  patrol:   Object.freeze({ label: '巡检成员 (Patrol)',   shortLabel: 'Patrol',   tagLabel: 'patrol',   group: 'execution',  badgeCls: 'pc-role-exec',   chipCls: 'role-chip-patrol' }),
  auditor:  Object.freeze({ label: '深度审计 (Auditor)',  shortLabel: 'Auditor',  tagLabel: 'auditor',  group: 'execution',  badgeCls: 'pc-role-review', chipCls: 'role-chip-auditor' }),
  memory:   Object.freeze({ label: '记忆整理 (Memory)',   shortLabel: 'Memory',   tagLabel: 'memory',   group: 'execution',  badgeCls: 'pc-role-exec',   chipCls: 'role-chip-memory' }),
});

// @table:ui object=MemberBusinessStatus kind=member_business_status_meta module=ui
export const MEMBER_BUSINESS_STATUS_META = Object.freeze({
  executing:          Object.freeze({ label: '执行中',   badgeCls: 'pc-biz-executing',  healthyWhenReleased: false, isBlocked: false, isDone: false, isError: false }),
  waiting_dependency: Object.freeze({ label: '等待依赖', badgeCls: 'pc-biz-waiting',    healthyWhenReleased: true,  isBlocked: true,  isDone: false, isError: false }),
  submitted:          Object.freeze({ label: '已提交',   badgeCls: 'pc-biz-submitted',  healthyWhenReleased: true,  isBlocked: false, isDone: false, isError: false }),
  pending_review:     Object.freeze({ label: '待审查',   badgeCls: 'pc-biz-review',     healthyWhenReleased: true,  isBlocked: false, isDone: false, isError: false }),
  completed:          Object.freeze({ label: '已完成',   badgeCls: 'pc-biz-completed',  healthyWhenReleased: true,  isBlocked: false, isDone: true,  isError: false }),
  idle:               Object.freeze({ label: '空闲',     badgeCls: 'pc-biz-idle',       healthyWhenReleased: true,  isBlocked: false, isDone: false, isError: false }),
  failed:             Object.freeze({ label: '异常',     badgeCls: 'pc-biz-failed',     healthyWhenReleased: false, isBlocked: true,  isDone: false, isError: true  }),
});

// @table:ui object=MemberRuntimeStatus kind=member_runtime_status_meta module=ui
export const MEMBER_RUNTIME_STATUS_META = Object.freeze({
  running:     Object.freeze({ label: '运行中', badgeCls: 'pc-rt-running',     isAlive: true,  isOnDemandRest: false, isOffline: false }),
  not_started: Object.freeze({ label: '未启动', badgeCls: 'pc-rt-not-started', isAlive: false, isOnDemandRest: true,  isOffline: false }),
  released:    Object.freeze({ label: '已释放', badgeCls: 'pc-rt-released',    isAlive: false, isOnDemandRest: true,  isOffline: false }),
  offline:     Object.freeze({ label: '失联',   badgeCls: 'pc-rt-offline',     isAlive: false, isOnDemandRest: false, isOffline: true  }),
});

// @table:ui object=DeliveryOutcome kind=delivery_outcome_meta module=ui
export const DELIVERY_OUTCOME_META = Object.freeze({
  verified_delivered:      Object.freeze({ label: '已验收交付', badgeCls: 'pc-deliv-verified' }),
  executed_pending_review: Object.freeze({ label: '已执行待审查', badgeCls: 'pc-deliv-review' }),
  plan_proposed:           Object.freeze({ label: '已提交方案', badgeCls: 'pc-deliv-info' }),
  investigated_only:       Object.freeze({ label: '已完成调研', badgeCls: 'pc-deliv-info' }),
  handed_off:              Object.freeze({ label: '已移交',     badgeCls: 'pc-deliv-info' }),
  rejected:                Object.freeze({ label: '审查打回',   badgeCls: 'pc-deliv-rejected' }),
});

// @table:ui object=ActivityKind kind=activity_kind_label_meta module=ui
export const ACTIVITY_KIND_LABEL_META = Object.freeze({
  'task.created':     '创建任务',
  'task.queued':      '进入执行队列',
  'task.started':     '开始执行',
  'task.progress':    '更新进展',
  'task.checkpoint':  '提交检查点',
  'task.waiting':     '等待确认或依赖',
  'task.blocked':     '任务受阻',
  'task.handoff':     '交接协作',
  'task.review':      '独立审查',
  'task.completed':   '完成交付',
  'task.succeeded':   '验收完成',
  'task.failed':      '执行失败',
  'task.stopped':     '任务已停止',
  'review.report':    '提交审查报告',
  'peer.handoff':     '成员直接交接',
});

export function formatRoleLabel(role, short = false) {
  const key = String(role || '').trim().toLowerCase();
  const row = MEMBER_ROLE_META[key];
  if (row) return short ? row.shortLabel : row.label;
  return key ? key : '成员';
}

export function resolveTaskRoleKey(roleOrTask, fallbackRole = '') {
  if (roleOrTask && typeof roleOrTask === 'object') {
    const ownerRaw = String(roleOrTask.currentOwner || roleOrTask.agentKey || '').trim();
    const ownerSuffix = ownerRaw.includes(':') ? ownerRaw.split(':').pop().trim().toLowerCase() : '';
    const fallback = String(fallbackRole || (MEMBER_ROLE_META[ownerSuffix] ? ownerSuffix : '')).trim().toLowerCase();
    const raw = String(roleOrTask.subagentRole || roleOrTask.role || fallback || '').trim().toLowerCase();
    return raw === 'implicit' ? 'lead' : raw;
  }
  const raw = String(roleOrTask || fallbackRole || '').trim().toLowerCase();
  return raw === 'implicit' ? 'lead' : raw;
}

export function renderRoleChipHtml(roleOrTask, opts = {}) {
  const roleKey = resolveTaskRoleKey(roleOrTask, opts.fallbackRole || '');
  const meta = MEMBER_ROLE_META[roleKey] || null;
  const mode = opts.labelMode || 'tag';
  const text = mode === 'full'
    ? (meta?.label || roleKey || '成员')
    : (mode === 'short'
      ? (meta?.shortLabel || meta?.tagLabel || roleKey || '成员')
      : (meta?.tagLabel || meta?.shortLabel || roleKey || 'member'));
  const chipCls = meta?.chipCls || 'role-chip-default';
  const extra = opts.extraCls ? ` ${opts.extraCls}` : '';
  return `<span class="role-chip ${esc(chipCls)}${esc(extra)}" data-role-chip="${esc(roleKey || 'member')}">${esc(text)}</span>`;
}

export function resolveMemberBusinessStatusMeta(status, schemaOverride = null) {
  const key = String(status || '').trim().toLowerCase();
  const override = schemaOverride && typeof schemaOverride === 'object' ? schemaOverride[key] : null;
  const base = MEMBER_BUSINESS_STATUS_META[key];
  if (base || override) {
    return {
      label: override?.label || base?.label || key,
      badgeCls: override?.badgeCls || base?.badgeCls || 'pc-biz-idle',
      healthyWhenReleased: Boolean(base?.healthyWhenReleased),
      isBlocked: Boolean(base?.isBlocked),
      isDone: Boolean(base?.isDone),
      isError: Boolean(base?.isError),
      key,
    };
  }
  return {
    label: key ? `未知 (${key})` : '空闲',
    badgeCls: 'pc-biz-idle',
    healthyWhenReleased: true,
    isBlocked: false,
    isDone: false,
    isError: false,
    key: key || 'idle',
  };
}

export function resolveMemberRuntimeStatusMeta(status, schemaOverride = null) {
  const key = String(status || '').trim().toLowerCase();
  const override = schemaOverride && typeof schemaOverride === 'object' ? schemaOverride[key] : null;
  const base = MEMBER_RUNTIME_STATUS_META[key];
  if (base || override) {
    return {
      label: override?.label || base?.label || key,
      badgeCls: override?.badgeCls || base?.badgeCls || 'pc-rt-not-started',
      isAlive: Boolean(base?.isAlive),
      isOnDemandRest: Boolean(base?.isOnDemandRest),
      isOffline: Boolean(base?.isOffline),
      key,
    };
  }
  return {
    label: key ? `未知 (${key})` : '未启动',
    badgeCls: 'pc-rt-not-started',
    isAlive: false,
    isOnDemandRest: true,
    isOffline: false,
    key: key || 'not_started',
  };
}

export function resolveDeliveryOutcomeMeta(outcome) {
  const key = String(outcome || '').trim().toLowerCase();
  if (!key) return null;
  const row = DELIVERY_OUTCOME_META[key];
  if (row) return { ...row, key };
  return { label: key, badgeCls: 'pc-deliv-info', key };
}

export function formatActivityKindLabel(entry) {
  if (!entry || typeof entry !== 'object') return '动态更新';
  const explicitLabel = String(entry.label || '').trim();
  if (explicitLabel) return explicitLabel;
  const kind = String(entry.kind || '').trim().toLowerCase();
  return ACTIVITY_KIND_LABEL_META[kind] || '进展更新';
}

export function isHealthyOnDemandRuntime(businessStatus, runtimeStatus) {
  const biz = resolveMemberBusinessStatusMeta(businessStatus);
  const rt = resolveMemberRuntimeStatusMeta(runtimeStatus);
  return Boolean(biz.healthyWhenReleased && rt.isOnDemandRest && !rt.isOffline && !biz.isError);
}

export function renderDualStatusBadgesHtml(businessStatus, runtimeStatus, opts = {}) {
  const biz = resolveMemberBusinessStatusMeta(businessStatus, opts.businessSchema);
  const rt = resolveMemberRuntimeStatusMeta(runtimeStatus, opts.runtimeSchema);
  const healthyRest = isHealthyOnDemandRuntime(businessStatus, runtimeStatus);
  const compact = Boolean(opts.compact);
  const bizBadge = `<span class="pc-status-badge pc-biz-badge ${esc(biz.badgeCls)}" data-business-status="${esc(biz.key)}" title="业务状态：${esc(biz.label)}">${compact ? '' : '<span class="pc-badge-prefix">业务</span>'}${esc(biz.label)}</span>`;
  const rtBadge = `<span class="pc-status-badge pc-rt-badge ${esc(rt.badgeCls)}" data-runtime-status="${esc(rt.key)}" title="运行态：${esc(rt.label)}${healthyRest ? '（按需释放，状态正常）' : ''}">${compact ? '' : '<span class="pc-badge-prefix">运行</span>'}${esc(rt.label)}</span>`;
  const healthHint = (!compact && opts.showHealthHint && healthyRest)
    ? '<span class="pc-status-badge pc-health-ok-badge" data-runtime-health="healthy_on_demand" title="等待依赖/已提交/已完成时释放运行实例属于正常节能状态">按需正常</span>'
    : '';
  return `<span class="pc-dual-status-group">${bizBadge}${rtBadge}${healthHint}</span>`;
}

export function ensureProjectCenterViewStyles() {
  if (typeof document === 'undefined' || !document.head) return;
  if (document.getElementById('ha-project-center-views-style')) return;
  const style = document.createElement('style');
  style.id = 'ha-project-center-views-style';
  style.textContent = `
.pc-view-shell{display:flex;flex-direction:column;gap:12px;padding:2px 0 18px;}
.pc-view-shell[data-pc-board-shell="1"]{flex:1 1 0;min-height:0;height:100%;padding:0;gap:8px;overflow:hidden;}
.pc-board-leader-select{max-width:190px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;}
.pc-scope-banner{display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;padding:6px 10px;border-radius:9px;background:var(--surface-2,#1c1c1f);border:1px solid var(--divider,rgba(255,255,255,0.08));}
.pc-scope-title-group{display:flex;align-items:center;gap:8px;flex-wrap:wrap;min-width:0;}
.pc-scope-title{font-size:13.5px;font-weight:600;color:var(--text,#f2f2f3);}
.pc-toolbar{display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;padding:6px 0;}
.pc-filter-pills{display:flex;align-items:center;gap:6px;flex-wrap:wrap;}
.pc-pill-btn{display:inline-flex;align-items:center;gap:5px;padding:4px 9px;border-radius:999px;border:1px solid var(--divider,rgba(255,255,255,0.12));background:var(--surface,#141416);color:var(--muted,#8e8e93);font-size:12px;cursor:pointer;}
.pc-pill-btn:hover{color:var(--text,#f2f2f3);border-color:rgba(255,255,255,0.24);}
.pc-pill-btn.active{background:rgba(255,255,255,0.12);color:var(--text,#f2f2f3);border-color:rgba(255,255,255,0.3);font-weight:600;}
.pc-pill-count{font-size:11px;padding:1px 6px;border-radius:999px;background:rgba(255,255,255,0.08);color:inherit;}
.pc-mode-switch{display:inline-flex;align-items:center;border:1px solid var(--divider,rgba(255,255,255,0.12));border-radius:8px;overflow:hidden;background:var(--surface,#141416);flex-shrink:0;}
.pc-mode-btn{padding:4px 10px;border:0;background:transparent;color:var(--muted,#8e8e93);font-size:12px;cursor:pointer;white-space:nowrap;}
.pc-mode-btn.active{background:rgba(255,255,255,0.12);color:var(--text,#f2f2f3);font-weight:600;}
.pc-kanban-grid{flex:1 1 0;min-height:0;display:grid;grid-template-columns:repeat(4,minmax(220px,1fr));gap:10px;align-items:stretch;overflow-x:auto;overflow-y:hidden;padding-bottom:4px;}
.pc-kanban-col{display:flex;flex-direction:column;gap:8px;min-height:0;height:100%;max-height:100%;padding:9px 10px;border-radius:10px;background:var(--surface,#141416);border:1px solid var(--divider,rgba(255,255,255,0.08));overflow:hidden;}
.pc-kanban-col-head{display:flex;align-items:center;justify-content:space-between;gap:8px;padding-bottom:6px;border-bottom:1px solid var(--divider,rgba(255,255,255,0.08));font-size:12.5px;font-weight:600;flex-shrink:0;}
.pc-kanban-col-body{flex:1 1 0;min-height:0;overflow-y:auto;display:flex;flex-direction:column;gap:8px;padding-right:2px;}
.pc-view-shell[data-pc-board-shell="1"] .pc-table-wrap,
.pc-view-shell[data-pc-board-shell="1"] .swarm-board-panel{flex:1 1 0;min-height:0;overflow:auto;}
@media (max-width:680px){
  .pc-view-shell[data-pc-board-shell="1"]{height:auto;overflow:visible;}
  .pc-kanban-grid{grid-template-columns:1fr;overflow:visible;flex:0 0 auto;}
  .pc-kanban-col{height:auto;max-height:none;min-height:110px;}
  .pc-kanban-col-body{flex:0 0 auto;overflow-y:visible;}
}
.pc-kanban-card{display:flex;flex-direction:column;gap:6px;padding:10px;border-radius:8px;background:var(--surface-2,#1c1c1f);border:1px solid var(--divider,rgba(255,255,255,0.09));cursor:pointer;transition:border-color 120ms ease;}
.pc-kanban-card:hover{border-color:rgba(255,255,255,0.28);}
.pc-kanban-card.is-dead-producer{border-color:rgba(239,68,68,0.55);}
.pc-kanban-card-title{font-size:12.5px;font-weight:600;color:var(--text,#f2f2f3);line-height:1.35;word-break:break-word;}
.pc-kanban-card-meta{display:flex;align-items:center;gap:5px;flex-wrap:wrap;font-size:11px;color:var(--muted,#8e8e93);}
.pc-kanban-card-progress{font-size:11.5px;color:#d4d4d8;line-height:1.45;display:-webkit-box;-webkit-line-clamp:2;-webkit-box-orient:vertical;overflow:hidden;}
.pc-kanban-card-actions{display:flex;align-items:center;gap:6px;flex-wrap:wrap;padding-top:4px;border-top:1px solid rgba(255,255,255,0.05);}
.pc-table-wrap{overflow-x:auto;border-radius:10px;border:1px solid var(--divider,rgba(255,255,255,0.08));background:var(--surface,#141416);}
.pc-list-table{width:100%;border-collapse:collapse;font-size:12px;}
.pc-list-table th{text-align:left;padding:9px 10px;font-size:11.5px;font-weight:600;color:var(--muted,#8e8e93);border-bottom:1px solid var(--divider,rgba(255,255,255,0.1));white-space:nowrap;}
.pc-list-table td{padding:9px 10px;border-bottom:1px solid rgba(255,255,255,0.05);vertical-align:top;color:var(--text,#f2f2f3);}
.pc-list-row{cursor:pointer;}
.pc-list-row:hover td{background:rgba(255,255,255,0.04);}
.pc-dual-status-group{display:inline-flex;align-items:center;gap:4px;flex-wrap:wrap;}
.pc-status-badge{display:inline-flex;align-items:center;gap:4px;padding:2px 7px;border-radius:999px;font-size:11px;line-height:1.35;border:1px solid transparent;white-space:nowrap;}
.pc-badge-prefix{opacity:0.72;font-size:10px;}
.pc-biz-executing{background:rgba(34,197,94,0.15);color:#86efac;border-color:rgba(34,197,94,0.38);}
.pc-biz-waiting{background:rgba(245,158,11,0.14);color:#fcd34d;border-color:rgba(245,158,11,0.38);}
.pc-biz-submitted,.pc-biz-review{background:rgba(168,85,247,0.15);color:#d8b4fe;border-color:rgba(168,85,247,0.38);}
.pc-biz-completed{background:rgba(16,185,129,0.14);color:#6ee7b7;border-color:rgba(16,185,129,0.35);}
.pc-biz-idle{background:rgba(148,163,184,0.12);color:#cbd5e1;border-color:rgba(148,163,184,0.28);}
.pc-biz-failed{background:rgba(239,68,68,0.16);color:#fca5a5;border-color:rgba(239,68,68,0.45);}
.pc-rt-running{background:rgba(34,197,94,0.12);color:#4ade80;border-color:rgba(34,197,94,0.32);}
.pc-rt-not-started,.pc-rt-released{background:rgba(148,163,184,0.1);color:#a1a1aa;border-color:rgba(148,163,184,0.26);}
.pc-rt-offline{background:rgba(239,68,68,0.16);color:#f87171;border-color:rgba(239,68,68,0.45);}
.pc-health-ok-badge{background:rgba(16,185,129,0.1);color:#6ee7b7;border-color:rgba(16,185,129,0.28);}
.pc-deliv-verified{background:rgba(34,197,94,0.14);color:#86efac;border-color:rgba(34,197,94,0.35);}
.pc-deliv-review{background:rgba(168,85,247,0.15);color:#d8b4fe;border-color:rgba(168,85,247,0.38);}
.pc-deliv-info{background:rgba(148,163,184,0.12);color:#cbd5e1;border-color:rgba(148,163,184,0.28);}
.pc-deliv-rejected{background:rgba(239,68,68,0.16);color:#fca5a5;border-color:rgba(239,68,68,0.45);}
.pc-members-grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(280px,1fr));gap:10px;}
.pc-member-card{display:flex;flex-direction:column;gap:8px;padding:12px;border-radius:10px;background:var(--surface,#141416);border:1px solid var(--divider,rgba(255,255,255,0.09));}
.pc-member-card.is-offline,.pc-member-card.is-failed{border-color:rgba(239,68,68,0.45);}
.pc-member-head{display:flex;align-items:flex-start;justify-content:space-between;gap:8px;}
.pc-member-metrics{display:flex;align-items:center;gap:8px;flex-wrap:wrap;font-size:11.5px;color:var(--muted,#8e8e93);}
.pc-member-metric{padding:3px 8px;border-radius:6px;background:var(--surface-2,#1c1c1f);color:var(--text,#f2f2f3);}
.pc-scope-chips{display:flex;align-items:center;gap:4px;flex-wrap:wrap;}
.pc-scope-chip{font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:10.5px;padding:1px 6px;border-radius:5px;background:rgba(255,255,255,0.06);color:#d4d4d8;border:1px solid rgba(255,255,255,0.09);}
.pc-graph-toolbar{display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;padding:8px 10px;border-radius:10px;background:var(--surface,#141416);border:1px solid var(--divider,rgba(255,255,255,0.08));}
.pc-graph-global-bar{display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;padding:9px 12px;border-radius:10px;background:var(--surface-2,#1a1a1e);border:1px solid var(--divider,rgba(255,255,255,0.1));font-size:12px;}
.pc-graph-global-metrics{display:flex;align-items:center;gap:10px;flex-wrap:wrap;}
.pc-graph-legend{display:flex;align-items:center;gap:12px;flex-wrap:wrap;font-size:11.5px;color:var(--muted,#8e8e93);}
.pc-legend-item{display:inline-flex;align-items:center;gap:6px;}
.pc-legend-line{display:inline-block;width:22px;height:0;border-top:2px solid #94a3b8;}
.pc-legend-line.is-decomp{border-top-style:dashed;border-top-width:1.5px;border-top-color:#71717a;}
.pc-legend-line.is-dep-ok{border-top-color:#22c55e;}
.pc-legend-line.is-dep-wait{border-top-color:#f59e0b;}
.pc-legend-line.is-dep-dead{border-top-color:#ef4444;}
.pc-legend-line.is-critical{border-top-width:3px;border-top-color:#f97316;}
.pc-legend-socket{display:inline-block;width:9px;height:9px;border-radius:999px;border:2px solid #f97316;background:#0b0b0c;}
.pc-graph-trees{display:flex;flex-direction:column;gap:12px;}
.pc-graph-tree-card{border-radius:10px;background:var(--surface,#141416);border:1px solid var(--divider,rgba(255,255,255,0.1));overflow:hidden;}
.pc-graph-tree-card.is-critical-blocked{border-color:rgba(239,68,68,0.45);}
.pc-graph-tree-card.is-waiting{border-color:rgba(245,158,11,0.4);}
.pc-graph-tree-header{display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;padding:10px 12px;cursor:pointer;list-style:none;background:rgba(255,255,255,0.02);}
.pc-graph-tree-header::-webkit-details-marker{display:none;}
.pc-graph-tree-title-row{display:flex;align-items:center;gap:8px;flex-wrap:wrap;min-width:0;flex:1 1 280px;}
.pc-graph-tree-meta-row{display:flex;align-items:center;gap:8px;flex-wrap:wrap;font-size:11.5px;color:var(--muted,#a1a1aa);}
.pc-graph-tree-body{padding:10px 12px 12px;border-top:1px solid var(--divider,rgba(255,255,255,0.08));display:flex;flex-direction:column;gap:8px;}
.pc-graph-viewport{position:relative;overflow:auto;min-height:260px;max-height:66vh;border-radius:10px;background:var(--bg,#0b0b0c);border:1px solid var(--divider,rgba(255,255,255,0.1));padding:14px;}
.pc-graph-canvas{position:relative;min-width:100%;}
.pc-graph-svg{position:absolute;top:0;left:0;pointer-events:none;overflow:visible;}
.pc-graph-nodes-layer{position:relative;z-index:2;}
.pc-graph-node{position:absolute;display:flex;flex-direction:column;gap:5px;padding:10px 12px;border-radius:10px;background:var(--surface,#141416);border:1px solid var(--divider,rgba(255,255,255,0.14));cursor:pointer;text-align:left;color:var(--text,#f2f2f3);box-shadow:0 2px 10px rgba(0,0,0,0.3);}
.pc-graph-node:hover{border-color:rgba(255,255,255,0.38);}
.pc-graph-node.is-waiting{border-color:rgba(245,158,11,0.55);background:rgba(245,158,11,0.06);}
.pc-graph-node.is-dead-producer{border:1.5px dashed rgba(239,68,68,0.85);background:rgba(239,68,68,0.09);box-shadow:0 0 0 2px rgba(239,68,68,0.18);}
.pc-graph-node.is-done{border-color:rgba(34,197,94,0.42);}
.pc-graph-node.is-critical{border-color:rgba(249,115,22,0.8);box-shadow:0 0 0 2px rgba(249,115,22,0.2);}
.pc-graph-node.is-bottleneck{border-color:rgba(239,68,68,0.9);box-shadow:0 0 0 2px rgba(239,68,68,0.28);}
.pc-graph-socket{position:absolute;top:50%;width:10px;height:10px;border-radius:999px;transform:translateY(-50%);background:var(--bg,#0b0b0c);border:2px solid #52525b;z-index:4;pointer-events:none;}
.pc-graph-socket.is-in{left:-6px;}
.pc-graph-socket.is-out{right:-6px;}
.pc-graph-socket.is-none{opacity:0.28;}
.pc-graph-socket.is-critical{width:12px;height:12px;box-shadow:0 0 0 3px rgba(249,115,22,0.24);}
.pc-graph-socket.is-critical.is-in{left:-7px;}
.pc-graph-socket.is-critical.is-out{right:-7px;}
.pc-graph-summary-line{font-size:11px;line-height:1.35;color:var(--muted,#a1a1aa);display:-webkit-box;-webkit-line-clamp:2;-webkit-box-orient:vertical;overflow:hidden;}
.pc-graph-local-dep{display:inline-flex;align-items:center;gap:4px;font-size:10.5px;padding:1px 6px;border-radius:5px;border:1px solid rgba(255,255,255,0.1);}
.pc-graph-local-dep.pc-dep-none{color:#a1a1aa;background:rgba(255,255,255,0.04);}
.pc-graph-local-dep.pc-dep-ok{color:#86efac;background:rgba(34,197,94,0.12);border-color:rgba(34,197,94,0.3);}
.pc-graph-local-dep.pc-dep-wait{color:#fcd34d;background:rgba(245,158,11,0.12);border-color:rgba(245,158,11,0.35);}
.pc-graph-local-dep.pc-dep-dead{color:#fca5a5;background:rgba(239,68,68,0.14);border-color:rgba(239,68,68,0.4);}
.pc-graph-critical-chip{font-size:10.5px;font-weight:600;padding:1px 6px;border-radius:5px;background:rgba(249,115,22,0.16);color:#fdba74;border:1px solid rgba(249,115,22,0.45);}
.pc-graph-wait-box{font-size:11px;line-height:1.35;padding:4px 6px;border-radius:6px;background:rgba(245,158,11,0.12);color:#fcd34d;border:1px solid rgba(245,158,11,0.3);}
.pc-graph-dead-box{font-size:11px;line-height:1.35;padding:5px 7px;border-radius:6px;background:rgba(239,68,68,0.16);color:#fca5a5;border:1px solid rgba(239,68,68,0.45);font-weight:600;}
.pc-dead-alert-banner{display:flex;flex-direction:column;gap:10px;padding:12px 14px;border-radius:10px;background:rgba(127,29,29,0.28);border:1.5px solid rgba(239,68,68,0.68);box-shadow:0 4px 18px rgba(0,0,0,0.32);}
.pc-dead-alert-banner.is-resolved{background:rgba(16,185,129,0.1);border-color:rgba(16,185,129,0.4);}
.pc-dead-alert-head{display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;}
.pc-dead-alert-title-col{display:flex;flex-direction:column;gap:3px;min-width:0;flex:1 1 280px;}
.pc-dead-alert-title{font-size:13px;font-weight:700;color:#fecaca;}
.pc-dead-alert-banner.is-resolved .pc-dead-alert-title{color:#a7f3d0;}
.pc-dead-alert-sub{font-size:11.5px;color:#e4e4e7;font-weight:400;line-height:1.4;}
.pc-dead-alert-cta-group{display:flex;align-items:center;gap:8px;flex-wrap:wrap;}
.pc-dead-audit-cta{display:inline-flex;align-items:center;gap:7px;padding:7px 14px;border-radius:8px;background:#dc2626;color:#ffffff;border:1px solid #f87171;font-size:12.5px;font-weight:700;cursor:pointer;box-shadow:0 0 0 2px rgba(239,68,68,0.28),0 4px 12px rgba(220,38,38,0.35);transition:background-color 140ms cubic-bezier(0.2,0,0,1),transform 120ms cubic-bezier(0.2,0,0,1);}
.pc-dead-audit-cta:hover{background:#ef4444;}
.pc-dead-audit-cta:disabled{opacity:0.65;cursor:wait;}
.pc-dead-audit-cta.is-live{background:rgba(245,158,11,0.22);color:#fef08a;border-color:rgba(245,158,11,0.75);box-shadow:0 0 0 2px rgba(245,158,11,0.2);}
.pc-dead-audit-cta.is-live:hover{background:rgba(245,158,11,0.32);}
.pc-live-pulse-dot{display:inline-block;width:8px;height:8px;border-radius:999px;background:#fbbf24;box-shadow:0 0 0 3px rgba(251,191,36,0.28);animation:pcLivePulse 1.6s ease-in-out infinite;flex-shrink:0;}
@keyframes pcLivePulse{0%,100%{opacity:1;transform:scale(1);}50%{opacity:0.55;transform:scale(0.88);}}
@media (prefers-reduced-motion:reduce){.pc-live-pulse-dot{animation:none;}}
.pc-dead-audit-status-bar{display:flex;flex-direction:column;gap:7px;padding:9px 11px;border-radius:8px;background:rgba(15,23,42,0.58);border:1px solid rgba(255,255,255,0.16);font-size:12px;}
.pc-dead-audit-status-top{display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;}
.pc-dead-audit-status-meta{display:flex;align-items:center;gap:7px;flex-wrap:wrap;}
.pc-dead-audit-steps{display:flex;align-items:center;gap:6px;flex-wrap:wrap;font-size:11.5px;color:#d4d4d8;}
.pc-dead-audit-step{padding:2px 7px;border-radius:5px;background:rgba(255,255,255,0.06);border:1px solid rgba(255,255,255,0.1);}
.pc-dead-audit-step.is-active{color:#fef08a;background:rgba(245,158,11,0.18);border-color:rgba(245,158,11,0.5);font-weight:600;}
.pc-dead-audit-step.is-done{color:#86efac;background:rgba(34,197,94,0.14);border-color:rgba(34,197,94,0.4);}
.pc-dead-audit-step.is-failed{color:#fca5a5;background:rgba(239,68,68,0.18);border-color:rgba(239,68,68,0.5);}
.pc-dead-audit-summary{font-size:11.5px;line-height:1.45;color:#e4e4e7;display:-webkit-box;-webkit-line-clamp:2;-webkit-box-orient:vertical;overflow:hidden;}
.pc-dead-node-list{display:flex;flex-direction:column;gap:6px;font-weight:400;}
.pc-dead-node-row{display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;padding:6px 8px;border-radius:7px;background:rgba(10,10,12,0.42);border:1px solid rgba(239,68,68,0.28);}
.pc-dead-node-info{display:flex;align-items:center;gap:8px;flex-wrap:wrap;min-width:0;flex:1 1 320px;font-size:11.5px;color:#fca5a5;}
.pc-dead-node-actions{display:flex;align-items:center;gap:6px;flex-shrink:0;}
.pc-dead-node-audit-btn{display:inline-flex;align-items:center;gap:5px;padding:4px 10px;border-radius:6px;background:rgba(245,158,11,0.18);color:#fde68a;border:1px solid rgba(245,158,11,0.6);font-size:11.5px;font-weight:600;cursor:pointer;white-space:nowrap;}
.pc-dead-node-audit-btn:hover{background:rgba(245,158,11,0.3);}
.pc-dead-node-audit-btn:disabled{opacity:0.65;cursor:wait;}
.pc-dead-node-audit-btn.is-live{background:rgba(34,197,94,0.16);color:#86efac;border-color:rgba(34,197,94,0.5);}
.pc-dead-node-audit-btn.is-live:hover{background:rgba(34,197,94,0.26);}
.pc-drawer-backdrop{position:fixed;inset:0;z-index:1200;background:rgba(0,0,0,0.56);display:flex;justify-content:flex-end;}
.pc-drawer-panel{width:min(560px,94vw);height:100%;background:var(--surface,#141416);border-left:1px solid var(--divider,rgba(255,255,255,0.12));display:flex;flex-direction:column;overflow:hidden;box-shadow:-12px 0 36px rgba(0,0,0,0.45);}
.pc-drawer-header{display:flex;align-items:flex-start;justify-content:space-between;gap:10px;padding:14px 16px;border-bottom:1px solid var(--divider,rgba(255,255,255,0.1));}
.pc-drawer-tabs{display:flex;align-items:center;gap:4px;padding:8px 16px;border-bottom:1px solid var(--divider,rgba(255,255,255,0.08));overflow-x:auto;}
.pc-drawer-body{flex:1;overflow-y:auto;padding:14px 16px;display:flex;flex-direction:column;gap:12px;}
.pc-drawer-section{display:flex;flex-direction:column;gap:6px;padding:10px 12px;border-radius:8px;background:var(--surface-2,#1c1c1f);border:1px solid var(--divider,rgba(255,255,255,0.07));}
.pc-drawer-section-title{font-size:12px;font-weight:600;color:var(--muted,#8e8e93);}
.pc-kv-grid{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:8px;font-size:12px;}
.pc-dep-btn{display:inline-flex;align-items:center;gap:6px;padding:4px 8px;border-radius:6px;border:1px solid var(--divider,rgba(255,255,255,0.12));background:var(--surface,#141416);color:var(--text,#f2f2f3);font-size:11.5px;cursor:pointer;text-align:left;}
.pc-dep-btn:hover{border-color:rgba(255,255,255,0.3);}
.pc-activity-list{display:flex;flex-direction:column;gap:8px;margin:0;padding:0;list-style:none;}
.pc-activity-item{padding:8px 10px;border-radius:7px;background:var(--surface,#141416);border:1px solid rgba(255,255,255,0.06);font-size:12px;}
.pc-deliverable-full{max-height:48vh;overflow:auto;padding:10px 12px;border-radius:8px;background:var(--bg,#0b0b0c);border:1px solid var(--divider,rgba(255,255,255,0.08));font-size:12.5px;line-height:1.55;}
`;
  document.head.appendChild(style);
}

export function formatOwnerLabel(owner, explicitDisplayName = null) {
  if (explicitDisplayName) return explicitDisplayName;
  if (!owner) return '默认执行器';
  if (owner === 'user') return '用户（待回复）';
  const colonIdx = owner.lastIndexOf(':');
  if (colonIdx > 0) {
    const suffix = owner.slice(colonIdx + 1);
    if (ROLE_SUFFIX_LABELS[suffix]) return ROLE_SUFFIX_LABELS[suffix];
  }
  return owner;
}

export function isLiveTaskStatus(statusOrTask) {
  if (statusOrTask && typeof statusOrTask === 'object' && typeof statusOrTask.isLive === 'boolean') {
    return statusOrTask.isLive;
  }
  const s = typeof statusOrTask === 'object' ? statusOrTask?.status : statusOrTask;
  return isTaskLiveOrReview(s);
}

export function isTerminalTaskStatus(statusOrTask) {
  if (statusOrTask && typeof statusOrTask === 'object' && typeof statusOrTask.isTerminal === 'boolean') {
    return statusOrTask.isTerminal;
  }
  return isTaskTerminal(statusOrTask);
}

export function resolveRootTaskId(task, taskMap) {
  let curr = task;
  const visited = new Set();
  while (curr?.parentTaskId && taskMap.has(curr.parentTaskId) && !visited.has(curr.taskId)) {
    visited.add(curr.taskId);
    curr = taskMap.get(curr.parentTaskId);
  }
  return curr?.taskId || task.taskId;
}

export function buildTaskHierarchy(tasks) {
  const list = Array.isArray(tasks) ? tasks : [];
  const idSet = new Set(list.map((t) => t.taskId));
  const childrenByParent = new Map();
  for (const t of list) {
    if (t.parentTaskId && idSet.has(t.parentTaskId)) {
      const arr = childrenByParent.get(t.parentTaskId) || [];
      arr.push(t);
      childrenByParent.set(t.parentTaskId, arr);
    }
  }
  const roots = list.filter((t) => !t.parentTaskId || !idSet.has(t.parentTaskId));
  return { roots, childrenByParent, idSet };
}

export function computeProjectStats(tasks, serverStats = {}) {
  const list = Array.isArray(tasks) ? tasks : [];
  const total = list.length;
  const succeeded = list.filter((t) => isTaskSucceeded(t)).length;
  const blocked = list.filter((t) => isTaskWaitingOrBlocked(t)).length;
  const failed = list.filter((t) => isTaskFailed(t)).length;
  const activeAgents = list.filter((t) => isTaskActiveRun(t)).length;
  return {
    total: total > 0 ? total : (serverStats.total || 0),
    succeeded: total > 0 ? succeeded : (serverStats.succeeded || 0),
    blocked: blocked > 0 ? blocked : (serverStats.blocked || 0),
    failed: total > 0 ? failed : (serverStats.failed || 0),
    activeAgents: activeAgents > 0 ? activeAgents : (serverStats.activeAgents || 0),
  };
}

export function formatTimelineTime(iso) {
  return formatTimelineTimestamp(iso, 'smartToday');
}

export function sortNewestFirst(list, getTs = (x) => x?.updatedAt || x?.createdAt || x?.ts, getSeq = (x) => x?.seq || 0) {
  return [...(Array.isArray(list) ? list : [])].sort((a, b) => {
    const ta = Date.parse(getTs(a) || '') || 0;
    const tb = Date.parse(getTs(b) || '') || 0;
    if (tb !== ta) return tb - ta;
    return (Number(getSeq(b)) || 0) - (Number(getSeq(a)) || 0);
  });
}

export function resolveMachineName(stateObj) {
  const cs = stateObj?.clusterStatus || {};
  const zt = stateObj?.ztermAuth || {};
  const raw = cs.nodeName || cs.selfNodeName || zt?.user?.username || cs.selfNodeId || 'local';
  return String(raw).trim().replace(/\s+/g, '-') || 'local';
}

export function formatAgentAddress({ machine, projectName, agentName }) {
  const m = String(machine || 'local').trim() || 'local';
  const p = String(projectName || '全局').trim() || '全局';
  const a = String(agentName || 'Agent').trim() || 'Agent';
  return `${m}.${p}.${a}`;
}

export function resolveAgentAddress(agentKey, stateObj) {
  const machine = resolveMachineName(stateObj);
  const key = String(agentKey || '').trim();
  const globals = Array.isArray(stateObj?.globalProjects) ? stateObj.globalProjects : [];
  const workspaces = Array.isArray(stateObj?.workspaces) ? stateObj.workspaces : [];
  for (const p of globals) {
    const a = (p.agents || []).find((x) => x.key === key);
    if (a) return formatAgentAddress({ machine, projectName: p.name || p.id, agentName: a.name || formatOwnerLabel(key) });
  }
  for (const w of workspaces) {
    for (const p of (w.projects || [])) {
      const a = (p.agents || []).find((x) => x.key === key);
      if (a) return formatAgentAddress({ machine, projectName: p.name || w.name || p.id, agentName: a.name || formatOwnerLabel(key) });
    }
  }
  const fallbackName = formatOwnerLabel(key);
  return formatAgentAddress({ machine, projectName: '全局', agentName: fallbackName });
}

export function formatInboxBodyMarkdown(raw) {
  let text = String(raw || '').trim();
  if (!text) return '';
  // Split compact inline bullet lists (`： - `, `。 - `, or ` - task-...`) onto separate Markdown lines (no lookbehind for full WebKit compatibility)
  text = text
    .replace(/([:：;；。.)）])\s*-\s+(?=[^\s-])/g, '$1\n- ')
    .replace(/\s+-\s+(?=task-[a-z0-9]|\[)/gi, '\n- ');
  // Pretty-print trailing JSON payload if present
  const jsonIdx = text.lastIndexOf('{');
  if (jsonIdx >= 0 && text.endsWith('}')) {
    const candidate = text.slice(jsonIdx);
    try {
      const parsed = JSON.parse(candidate);
      const prefix = text.slice(0, jsonIdx).trim();
      const pretty = JSON.stringify(parsed, null, 2);
      return prefix ? `${prefix}\n\n\`\`\`json\n${pretty}\n\`\`\`` : `\`\`\`json\n${pretty}\n\`\`\``;
    } catch {
      // Not standalone JSON; keep original text
    }
  }
  return text;
}
