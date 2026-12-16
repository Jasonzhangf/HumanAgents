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

export function ensureProjectCenterViewStyles() {}

export function cleanTaskDisplayTitle(raw) {
  const original = String(raw || '').trim();
  if (!original) return '';
  let s = original;
  while (true) {
    const trimmed = s.trimStart();
    if (trimmed.startsWith('收到消息唤醒：') || trimmed.startsWith('收到消息唤醒:')) {
      s = trimmed.slice('收到消息唤醒：'.length).trimStart();
    } else if (trimmed.startsWith('[派发协助]') || trimmed.startsWith('【派发协助】')) {
      s = trimmed.slice('[派发协助]'.length).trimStart();
    } else {
      s = trimmed;
      break;
    }
  }
  s = s.trim().replace(/[（(]HA-ERR-[^）)]+[）)]\s*$/, '').trim();
  return s || original;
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

export function formatAttributedOwnerLabel(item, fallbackOwner = '') {
  if (item && typeof item === 'object') {
    if (item.sourceActorLabel) return String(item.sourceActorLabel);
    const roleOrOwner = item.ownerDisplayName || formatOwnerLabel(item.owner || item.initiator || fallbackOwner);
    if (item.sourceProjectName) return `${item.sourceProjectName} · ${roleOrOwner}`;
    return roleOrOwner;
  }
  return formatOwnerLabel(fallbackOwner || '');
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
