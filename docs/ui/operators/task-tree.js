/**
 * Operator layer: sole owner of escaping, hierarchy, ownership, status, and task formatting helpers.
 * Exports the shared pure task projection primitives consumed by components and views.
 */

export function esc(s) {
  return String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
}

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
};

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
  return ['created', 'queued', 'running', 'waiting', 'blocked', 'ready_for_review'].includes(s);
}

export function isTerminalTaskStatus(statusOrTask) {
  if (statusOrTask && typeof statusOrTask === 'object' && typeof statusOrTask.isTerminal === 'boolean') {
    return statusOrTask.isTerminal;
  }
  const s = typeof statusOrTask === 'object' ? statusOrTask?.status : statusOrTask;
  return ['succeeded', 'failed', 'stopped'].includes(s);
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
  const succeeded = list.filter((t) => t.status === 'succeeded').length;
  const blocked = list.filter((t) => t.status === 'blocked' || t.status === 'waiting').length;
  const failed = list.filter((t) => t.status === 'failed').length;
  const activeAgents = list.filter((t) => ['running', 'queued', 'created'].includes(t.status)).length;
  return {
    total: total > 0 ? total : (serverStats.total || 0),
    succeeded: total > 0 ? succeeded : (serverStats.succeeded || 0),
    blocked: blocked > 0 ? blocked : (serverStats.blocked || 0),
    failed: total > 0 ? failed : (serverStats.failed || 0),
    activeAgents: activeAgents > 0 ? activeAgents : (serverStats.activeAgents || 0),
  };
}

export function formatTimelineTime(iso) {
  if (!iso) return '';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return String(iso).slice(0, 16);
  const pad = (n) => String(n).padStart(2, '0');
  const now = new Date();
  const sameDay = d.getFullYear() === now.getFullYear()
    && d.getMonth() === now.getMonth()
    && d.getDate() === now.getDate();
  if (sameDay) {
    return `今日 ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
  }
  return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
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
