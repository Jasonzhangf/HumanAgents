async function requestJson(url, options = {}) {
  const res = await fetch(url, options);
  const data = await res.json().catch(() => ({}));
  if (!res.ok) {
    const err = new Error(data.error || `HTTP ${res.status}`);
    err.status = res.status;
    err.data = data;
    throw err;
  }
  return data;
}

export const apiClient = {
  getWorkspaces: () => requestJson('/api/workspaces'),
  createWorkspace: (name, cwd) => requestJson('/api/workspaces', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ name, cwd }),
  }),
  createProject: (wsId, name) => requestJson(`/api/workspaces/${encodeURIComponent(wsId)}/projects`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ name }),
  }),
  getProjectOverview: (projId) => requestJson(`/api/projects/${encodeURIComponent(projId)}/overview`),
  getChatHistory: (agentKey) => requestJson(
    agentKey ? `/api/chat/history?agentKey=${encodeURIComponent(agentKey)}` : '/api/chat/history',
  ),
  getLiveness: () => requestJson('/api/liveness'),
  getTasks: () => requestJson('/api/tasks').catch(() => ({ tasks: [] })),
  getApprovals: (agentKey) => requestJson(
    agentKey ? `/api/approvals?agentKey=${encodeURIComponent(agentKey)}` : '/api/approvals',
  ).catch(() => ({ approvals: [] })),
  getAgentState: (agentKey) => requestJson(`/api/agents/${encodeURIComponent(agentKey)}/state`),
  getAgentDebugContext: (agentKey, taskId) => {
    const qs = taskId ? `?taskId=${encodeURIComponent(taskId)}` : '';
    return requestJson(`/api/agents/${encodeURIComponent(agentKey)}/debug-context${qs}`);
  },
  getTaskTrace: (taskId) => requestJson(`/api/tasks/${encodeURIComponent(taskId)}/trace`),
  getMemoryPending: (projectId) => requestJson(
    projectId ? `/api/memory/pending?projectId=${encodeURIComponent(projectId)}` : '/api/memory/pending',
  ).catch(() => ({ items: [], grouped: [] })),
  approveMemory: (id) => requestJson(`/api/memory/${encodeURIComponent(id)}/approve`, { method: 'POST' }),
  removeMemory: (id) => requestJson(`/api/memory/${encodeURIComponent(id)}/remove`, { method: 'POST' }),
  searchCheckpoints: (params) => {
    const qs = new URLSearchParams(params);
    return requestJson(`/api/checkpoints/search?${qs.toString()}`).catch(() => ({ checkpoints: [] }));
  },
  editCheckpoint: (taskId, ckptId, payload) => requestJson(
    `/api/tasks/${encodeURIComponent(taskId)}/checkpoints/${encodeURIComponent(ckptId)}/edit`,
    { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(payload) },
  ),
  removeCheckpoint: (taskId, ckptId) => requestJson(
    `/api/tasks/${encodeURIComponent(taskId)}/checkpoints/${encodeURIComponent(ckptId)}/remove`,
    { method: 'POST' },
  ),
  archiveTask: (taskId) => requestJson(`/api/tasks/${encodeURIComponent(taskId)}/archive`, { method: 'POST' }),
  unarchiveTask: (taskId) => requestJson(`/api/tasks/${encodeURIComponent(taskId)}/unarchive`, { method: 'POST' }),
  removeTask: (taskId) => requestJson(`/api/tasks/${encodeURIComponent(taskId)}/remove`, { method: 'POST' }),
  searchArchivedTasks: (q) => requestJson(`/api/tasks/archived?q=${encodeURIComponent(q || '')}`).catch(() => ({ tasks: [] })),
  approveTask: (taskId, decision, note) => requestJson(`/api/tasks/${encodeURIComponent(taskId)}/approval`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ decision, note }),
  }),
  addBoardTodo: (agentKey, item) => requestJson(`/api/agents/${encodeURIComponent(agentKey)}/board`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ item }),
  }),
  addTicket: (agentKey, ticket) => requestJson(`/api/agents/${encodeURIComponent(agentKey)}/tickets`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ ticket }),
  }),
  sendComm: (agentKey, toAgentKey, subject, body) => requestJson(`/api/agents/${encodeURIComponent(agentKey)}/comm`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ toAgentKey, subject, body }),
  }),
  addAllowedPath: (agentKey, path) => requestJson(`/api/agents/${encodeURIComponent(agentKey)}/paths`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ path }),
  }),
  setRuntimeMode: (mode) => requestJson('/api/runtime/mode', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ mode }),
  }),
  sendChat: (payload) => requestJson('/api/chat', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  }),
};
