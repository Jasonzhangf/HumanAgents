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
