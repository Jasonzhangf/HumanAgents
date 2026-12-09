/**
 * API layer: sole owner of the daemon endpoint, token, and shared HTTP client configuration.
 * Exports apiClient plus base URL and node client helpers for all UI request paths.
 */

const DAEMON_URL_STORAGE_KEY = 'ha.daemonBaseUrl';
const DAEMON_TOKEN_STORAGE_KEY = 'ha.daemonToken';
const CHAT_CACHE_STORAGE_PREFIX = 'ha.chatCache.v1.';
let activeRouteBaseUrl = '';

const chatHistoryCache = new Map();
const tasksEtagCache = new Map();

function loadPersistedChatCache(cacheKey) {
  if (chatHistoryCache.has(cacheKey)) return chatHistoryCache.get(cacheKey);
  if (typeof window === 'undefined' || !window.sessionStorage) return null;
  try {
    const raw = window.sessionStorage.getItem(`${CHAT_CACHE_STORAGE_PREFIX}${cacheKey}`);
    if (!raw) return null;
    const parsed = JSON.parse(raw);
    if (!parsed || !Array.isArray(parsed.messages)) return null;
    const msgMap = new Map();
    for (const m of parsed.messages) {
      if (m && Number.isFinite(Number(m.seq))) msgMap.set(Number(m.seq), m);
    }
    const entry = {
      etag: parsed.etag || '',
      latestSeq: Number(parsed.latestSeq || 0),
      msgMap,
      tasks: Array.isArray(parsed.tasks) ? parsed.tasks : [],
    };
    chatHistoryCache.set(cacheKey, entry);
    return entry;
  } catch {
    return null;
  }
}

function savePersistedChatCache(cacheKey, entry) {
  chatHistoryCache.set(cacheKey, entry);
  if (typeof window === 'undefined' || !window.sessionStorage) return;
  try {
    const ordered = Array.from(entry.msgMap.values())
      .sort((a, b) => Number(a.seq || 0) - Number(b.seq || 0))
      .slice(-80);
    window.sessionStorage.setItem(
      `${CHAT_CACHE_STORAGE_PREFIX}${cacheKey}`,
      JSON.stringify({
        etag: entry.etag || '',
        latestSeq: entry.latestSeq || 0,
        messages: ordered,
        tasks: entry.tasks || [],
      }),
    );
  } catch {
    // Ignore sessionStorage quota errors
  }
}

async function fetchWithEtag(path, etag = '') {
  const resolvedUrl = buildDaemonUrl(path);
  const tok = getDaemonToken();
  const headers = {};
  if (tok) headers.Authorization = `Bearer ${tok}`;
  if (etag) headers['If-None-Match'] = etag;
  const res = await fetch(resolvedUrl, { headers });
  if (res.status === 304) {
    return { notModified: true, etag: res.headers.get('etag') || etag, data: null };
  }
  const data = await res.json().catch(() => ({}));
  if (!res.ok) {
    const err = new Error(data.error || `HTTP ${res.status}`);
    err.status = res.status;
    err.data = data;
    throw err;
  }
  return { notModified: false, etag: res.headers.get('etag') || '', data };
}

function normalizeBaseUrl(raw) {
  return String(raw || '').trim().replace(/\/+$/, '');
}

export function getActiveRouteBaseUrl() {
  return activeRouteBaseUrl;
}

export function setActiveRouteBaseUrl(url) {
  activeRouteBaseUrl = normalizeBaseUrl(url);
  return activeRouteBaseUrl;
}

export function getDaemonBaseUrl() {
  if (typeof window !== 'undefined') {
    try {
      const params = new URLSearchParams(window.location.search || '');
      if (params.has('daemon')) {
        const q = normalizeBaseUrl(params.get('daemon'));
        if (!q || q === 'local') {
          window.localStorage?.removeItem(DAEMON_URL_STORAGE_KEY);
          return '';
        }
        window.localStorage?.setItem(DAEMON_URL_STORAGE_KEY, q);
        return q;
      }
      const saved = normalizeBaseUrl(window.localStorage?.getItem(DAEMON_URL_STORAGE_KEY));
      if (saved) return saved;
      const bootEp = normalizeBaseUrl(window.__HA_CLIENT_BOOTSTRAP__?.activeEndpoint);
      if (bootEp && window.location.origin !== bootEp) return bootEp;
    } catch {
      // Ignore storage/URL access errors in non-browser runtimes
    }
  }
  return '';
}

export function setDaemonBaseUrl(url) {
  const clean = normalizeBaseUrl(url);
  if (typeof window !== 'undefined') {
    try {
      if (!clean || clean === 'local') window.localStorage?.removeItem(DAEMON_URL_STORAGE_KEY);
      else window.localStorage?.setItem(DAEMON_URL_STORAGE_KEY, clean);
    } catch {
      // Ignore storage errors
    }
  }
  return clean;
}

export function getDaemonToken() {
  if (typeof window !== 'undefined') {
    try {
      return String(window.localStorage?.getItem(DAEMON_TOKEN_STORAGE_KEY) || '').trim();
    } catch {
      return '';
    }
  }
  return '';
}

export function buildDaemonUrl(path, explicitBaseUrl = null) {
  const base = explicitBaseUrl !== null
    ? normalizeBaseUrl(explicitBaseUrl)
    : (activeRouteBaseUrl || getDaemonBaseUrl());
  if (!base || /^https?:\/\//i.test(path)) return path;
  const suffix = path.startsWith('/') ? path : `/${path}`;
  return `${base}${suffix}`;
}

export function createNodeClient(baseUrl = null, token = null) {
  const req = async (url, options = {}) => {
    const resolvedUrl = buildDaemonUrl(url, baseUrl);
    const tok = token !== null ? String(token || '').trim() : getDaemonToken();
    const headers = { ...(options.headers || {}) };
    if (typeof options.body === 'string' && !headers['content-type'] && !headers['Content-Type']) {
      headers['content-type'] = 'application/json';
    }
    if (tok && !headers.Authorization && !headers.authorization) {
      headers.Authorization = `Bearer ${tok}`;
    }
    const res = await fetch(resolvedUrl, { ...options, headers });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      const err = new Error(data.error || `HTTP ${res.status}`);
      err.status = res.status;
      err.data = data;
      throw err;
    }
    return data;
  };
  return {
    requestJson: req,
    getDaemonMeta: () => req('/api/meta').catch(() => null),
    acpCall: (method, params = {}) => req('/acp', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ jsonrpc: '2.0', id: Date.now(), method, params }),
    }),
  };
}

const defaultNode = createNodeClient(null, null);

async function requestJson(url, options = {}) {
  return defaultNode.requestJson(url, options);
}

async function anchorRequestJson(url, options = {}) {
  const anchorClient = createNodeClient(getDaemonBaseUrl(), null);
  return anchorClient.requestJson(url, options);
}

export const apiClient = {
  getDaemonMeta: () => requestJson('/api/meta').catch(() => null),
  getNodes: () => anchorRequestJson('/api/nodes').catch(() => null),
  updateNodeNickname: (nodeId, nickname) => anchorRequestJson(`/api/nodes/${encodeURIComponent(nodeId)}`, {
    method: 'PATCH',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ nickname: String(nickname || '') }),
  }),
  getAnchorWorkspaces: () => anchorRequestJson('/api/workspaces'),
  getDaemonReleases: () => requestJson('/api/daemon/releases').catch(() => null),
  checkDaemonUpdate: () => requestJson('/api/daemon/update/check').catch(() => null),
  getDaemonUpdateStatus: () => requestJson('/api/daemon/update/status').catch(() => null),
  stageDaemonUpdate: (opts = {}) => requestJson('/api/daemon/update/stage', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(opts),
  }),
  applyDaemonUpdateAndRestart: () => requestJson('/api/daemon/update/apply-restart', {
    method: 'POST',
  }),
  pullDaemonUpdate: (opts = {}) => requestJson('/api/daemon/update/pull', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(opts),
  }),
  upgradeNode: (nodeId, opts = {}) => anchorRequestJson(`/api/nodes/${encodeURIComponent(nodeId)}/upgrade`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(opts),
  }),
  upgradeAllNodes: (opts = {}) => anchorRequestJson('/api/nodes/upgrade-all', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(opts),
  }),
  execOnNode: (nodeId, payload) => anchorRequestJson(`/api/nodes/${encodeURIComponent(nodeId)}/exec`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  }),
  getSecurityVault: () => anchorRequestJson('/api/security/vault').catch(() => null),
  saveSecurityVaultEntry: (deviceKey, payload) => anchorRequestJson(`/api/security/vault/${encodeURIComponent(deviceKey)}`, {
    method: 'PUT',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  }),
  deleteSecurityVaultEntry: (deviceKey) => anchorRequestJson(`/api/security/vault/${encodeURIComponent(deviceKey)}`, {
    method: 'DELETE',
  }),
  rollbackDaemon: (restart = true) => requestJson('/api/daemon/rollback', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ restart: Boolean(restart) }),
  }),
  rescueNode: (nodeId, action, deviceId = null) => requestJson(`/api/nodes/${encodeURIComponent(nodeId)}/rescue`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ action, ...(deviceId ? { deviceId } : {}) }),
  }),
  acpCall: (method, params = {}) => defaultNode.acpCall(method, params),
  getRuntimeStatus: () => requestJson('/api/runtime/status'),
  getStartupGate: () => requestJson('/api/runtime/startup-gate').catch(() => null),
  resolveStartupGate: (allowInference) => {
    const controller = typeof AbortController !== 'undefined' ? new AbortController() : null;
    const timer = controller ? setTimeout(() => controller.abort(), 8000) : null;
    return requestJson('/api/runtime/startup-gate/resolve', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ allowInference: Boolean(allowInference) }),
      ...(controller ? { signal: controller.signal } : {}),
    }).finally(() => {
      if (timer) clearTimeout(timer);
    });
  },
  getClusterStatus: () => requestJson('/api/cluster/status').catch(() => null),
  getDaemonPermissions: () => requestJson('/api/daemon/permissions').catch(() => null),
  activateDaemonPermission: (id) => requestJson('/api/daemon/permissions/activate', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ id }),
  }),
  completeDaemonPermissionsSetup: () => requestJson('/api/daemon/permissions/complete', {
    method: 'POST',
  }),
  restartDaemon: () => requestJson('/api/daemon/restart', {
    method: 'POST',
  }),
  getProviders: () => requestJson('/api/providers').catch(() => ({ pool: [], subagentDefaults: {} })),
  upsertProvider: (entry) => requestJson('/api/providers', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(entry),
  }),
  deleteProvider: (id) => requestJson(`/api/providers/${encodeURIComponent(id)}`, {
    method: 'DELETE',
  }),
  updateProviderDefaults: (payload) => requestJson('/api/providers/defaults', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  }),
  startProviderOAuth: (id) => requestJson(`/api/providers/${encodeURIComponent(id)}/oauth/start`, {
    method: 'POST',
  }),
  importLocalCodexOAuth: (id) => requestJson(`/api/providers/${encodeURIComponent(id)}/oauth/import-local`, {
    method: 'POST',
  }),
  disconnectProviderOAuth: (id) => requestJson(`/api/providers/${encodeURIComponent(id)}/oauth`, {
    method: 'DELETE',
  }),
  discoverProviderModels: (payload) => requestJson('/api/providers/discover-models', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  }),
  probeProvider: (payload) => requestJson('/api/providers/probe', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  }),
  getProviderQuota: (id, refresh = false) => requestJson(
    `/api/providers/${encodeURIComponent(id)}/quota${refresh ? '?refresh=1' : ''}`,
  ),
  getUsageStats: (params = {}) => {
    const qs = new URLSearchParams();
    for (const [k, v] of Object.entries(params || {})) {
      if (v !== undefined && v !== null && String(v).trim() !== '') qs.set(k, String(v).trim());
    }
    const q = qs.toString();
    return requestJson(q ? `/api/stats/usage?${q}` : '/api/stats/usage');
  },
  addKnownCachePattern: (scope, targetKey, reason = '') => requestJson('/api/stats/cache-known-patterns', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ scope, targetKey, reason }),
  }),
  removeKnownCachePattern: (id) => requestJson(`/api/stats/cache-known-patterns/${encodeURIComponent(id)}`, {
    method: 'DELETE',
  }),
  promoteClusterCeo: () => requestJson('/api/cluster/promote', { method: 'POST' }),
  dispatchClusterTicket: (payload) => requestJson('/api/cluster/ticket/dispatch', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  }),
  listDirs: (dirPath, opts = {}) => {
    const qs = new URLSearchParams();
    if (dirPath) qs.set('path', dirPath);
    if (opts && opts.includeFiles) qs.set('includeFiles', 'true');
    const q = qs.toString();
    return requestJson(q ? `/api/fs/dirs?${q}` : '/api/fs/dirs');
  },
  getWorkspaces: () => requestJson('/api/workspaces'),
  createWorkspace: (name, cwd, machineId = null, machineName = null) => requestJson('/api/workspaces', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      name,
      cwd,
      ...(machineId && machineId !== 'local' ? { machineId, machineName: machineName || machineId } : {}),
    }),
  }),
  getZTermStatus: () => requestJson('/api/zterm/status'),
  getZTermMachines: () => requestJson('/api/zterm/machines'),
  ztermLogin: (payload) => requestJson('/api/zterm/login', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  }),
  ztermLogout: () => requestJson('/api/zterm/logout', { method: 'POST' }),
  updateWorkspace: (wsId, payload) => requestJson(`/api/workspaces/${encodeURIComponent(wsId)}`, {
    method: 'PATCH',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  }),
  deleteWorkspace: (wsId) => requestJson(`/api/workspaces/${encodeURIComponent(wsId)}`, {
    method: 'DELETE',
  }),
  createProject: (wsId, name) => requestJson(`/api/workspaces/${encodeURIComponent(wsId)}/projects`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ name }),
  }),
  updateProject: (projId, payload) => requestJson(`/api/projects/${encodeURIComponent(projId)}`, {
    method: 'PATCH',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  }),
  deleteProject: (projId) => requestJson(`/api/projects/${encodeURIComponent(projId)}`, {
    method: 'DELETE',
  }),
  getProjectOverview: (projId) => requestJson(`/api/projects/${encodeURIComponent(projId)}/overview`),
  setProjectConcurrency: (projId, payload) => requestJson(`/api/projects/${encodeURIComponent(projId)}/concurrency`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  }),
  getChatHistory: async (agentKey) => {
    const baseKey = activeRouteBaseUrl || getDaemonBaseUrl() || 'local';
    const cacheKey = `${baseKey}::${agentKey || '_default'}`;
    const cached = loadPersistedChatCache(cacheKey);
    const params = new URLSearchParams();
    if (agentKey) params.set('agentKey', agentKey);
    if (cached && cached.latestSeq > 0 && cached.msgMap.size > 0) {
      params.set('sinceSeq', String(cached.latestSeq));
    }
    const qs = params.toString() ? `?${params.toString()}` : '';
    const { notModified, etag, data } = await fetchWithEtag(`/api/chat/history${qs}`, cached?.etag || '');
    if (notModified && cached) {
      const ordered = Array.from(cached.msgMap.values())
        .sort((a, b) => Number(a.seq || 0) - Number(b.seq || 0));
      return { messages: ordered, tasks: cached.tasks || [], unchanged: true };
    }
    const incoming = Array.isArray(data?.messages) ? data.messages : [];
    const msgMap = (data?.incremental && cached) ? new Map(cached.msgMap) : new Map();
    for (const m of incoming) {
      if (m && Number.isFinite(Number(m.seq))) {
        msgMap.set(Number(m.seq), m);
      }
    }
    const ordered = Array.from(msgMap.values())
      .sort((a, b) => Number(a.seq || 0) - Number(b.seq || 0))
      .slice(-80);
    const trimmedMap = new Map(ordered.map((m) => [Number(m.seq), m]));
    const latestSeq = Number(data?.latestSeq || ordered[ordered.length - 1]?.seq || 0);
    const nextTasks = Array.isArray(data?.tasks) ? data.tasks : [];
    savePersistedChatCache(cacheKey, { etag, latestSeq, msgMap: trimmedMap, tasks: nextTasks });
    return { messages: ordered, tasks: nextTasks, incremental: Boolean(data?.incremental) };
  },
  getLiveness: () => requestJson('/api/liveness'),
  getTasks: async () => {
    const baseKey = activeRouteBaseUrl || getDaemonBaseUrl() || 'local';
    const cached = tasksEtagCache.get(baseKey);
    try {
      const { notModified, etag, data } = await fetchWithEtag('/api/tasks', cached?.etag || '');
      if (notModified && cached) {
        return { tasks: cached.tasks, unchanged: true };
      }
      const tasks = Array.isArray(data?.tasks) ? data.tasks : [];
      tasksEtagCache.set(baseKey, { etag, tasks });
      return { tasks };
    } catch {
      return cached ? { tasks: cached.tasks } : { tasks: [] };
    }
  },
  getApprovals: (agentKey) => requestJson(
    agentKey ? `/api/approvals?agentKey=${encodeURIComponent(agentKey)}` : '/api/approvals',
  ).catch(() => ({ approvals: [] })),
  getApprovalInbox: () => requestJson('/api/approvals/inbox').catch(() => ({ totalTickets: 0, totalItems: 0, projects: [], tickets: [] })),
  auditApprovalTask: (taskId) => requestJson(`/api/tasks/${encodeURIComponent(taskId)}/approval/audit`, {
    method: 'POST',
  }),
  dispatchAuditorBatch: ({ projectId, workspaceCwd, items }) => requestJson('/api/auditor/dispatch', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ projectId, workspaceCwd, items }),
  }),
  resolveApprovalInbox: (items, actor = 'human') => requestJson('/api/approvals/inbox/resolve', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ items, actor }),
  }),
  getAgentState: (agentKey) => requestJson(`/api/agents/${encodeURIComponent(agentKey)}/state`),
  getAgentDebugContext: (agentKey, taskId, reqIndex = null) => {
    const params = new URLSearchParams();
    if (taskId) params.set('taskId', taskId);
    if (reqIndex !== null && reqIndex !== undefined && Number.isInteger(Number(reqIndex))) {
      params.set('reqIndex', String(reqIndex));
    }
    const qs = params.toString() ? `?${params.toString()}` : '';
    return requestJson(`/api/agents/${encodeURIComponent(agentKey)}/debug-context${qs}`);
  },
  getTask: (taskId) => requestJson(`/api/tasks/${encodeURIComponent(taskId)}`),
  getTaskTrace: (taskId) => requestJson(`/api/tasks/${encodeURIComponent(taskId)}/trace`),
  getTaskJournal: (taskId) => requestJson(`/api/tasks/${encodeURIComponent(taskId)}/journal`),
  requestRawJson: async (url, opts) => {
    const res = await fetch(url, opts);
    const data = await res.json().catch(() => ({ ok: false, error: `HTTP ${res.status}` }));
    return { status: res.status, data };
  },
  openEventStream: (path = '/api/events') => new EventSource(buildDaemonUrl(path)),
  getAgentPaths: (agentKey) => requestJson(`/api/agents/${encodeURIComponent(agentKey)}/paths`).catch(() => ({ ok: false, primaryPath: null, allowedPaths: [] })),
  addAgentPath: (agentKey, path) => requestJson(`/api/agents/${encodeURIComponent(agentKey)}/paths`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ path }),
  }),
  removeAgentPath: (agentKey, path) => requestJson(`/api/agents/${encodeURIComponent(agentKey)}/paths/remove`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ path }),
  }),
  getMemoryPending: (projectId) => requestJson(
    projectId ? `/api/memory/pending?projectId=${encodeURIComponent(projectId)}` : '/api/memory/pending',
  ).catch(() => ({ items: [], grouped: [] })),
  getMemoryStored: (projectId) => requestJson(
    projectId ? `/api/memory/stored?projectId=${encodeURIComponent(projectId)}` : '/api/memory/stored',
  ).catch(() => ({ items: [], grouped: [], total: 0 })),
  approveMemory: (id) => requestJson(`/api/memory/${encodeURIComponent(id)}/approve`, { method: 'POST' }),
  removeMemory: (id) => requestJson(`/api/memory/${encodeURIComponent(id)}/remove`, { method: 'POST' }),
  reviseMemory: (id, comment) => requestJson(`/api/memory/${encodeURIComponent(id)}/revise`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ comment }),
  }),
  reviewMemory: (id, autoReject = false) => requestJson(`/api/memory/${encodeURIComponent(id)}/review`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ autoReject: Boolean(autoReject) }),
  }),
  getMemoryReconcile: (projectId) => requestJson(
    projectId ? `/api/memory/reconcile?projectId=${encodeURIComponent(projectId)}` : '/api/memory/reconcile',
  ).catch(() => ({ ok: false, latestRun: null, openCount: 0, conflicts: [] })),
  runMemoryReconcile: (projectId) => requestJson('/api/memory/reconcile/run', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(projectId ? { projectId } : {}),
  }),
  resolveMemoryReconcileConflict: (id, action, note = '') => requestJson(`/api/memory/reconcile/${encodeURIComponent(id)}/resolve`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ action, note }),
  }),
  listBugs: ({ projectId = '', q = '', kind = '', includeClosed = true } = {}) => {
    const qs = new URLSearchParams();
    if (projectId) qs.set('projectId', projectId);
    if (q) qs.set('q', q);
    if (kind) qs.set('kind', kind);
    qs.set('includeClosed', includeClosed ? 'true' : 'false');
    return requestJson(`/api/bugs?${qs.toString()}`).catch((err) => ({ ok: false, error: err?.message || 'failed', count: 0, bugs: [] }));
  },
  createBug: (payload) => requestJson('/api/bugs', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload || {}),
  }),
  reopenBug: (id, reason, evidence = '') => requestJson(`/api/bugs/${encodeURIComponent(id)}/reopen`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ reason, evidence }),
  }),
  auditBug: (id, focus = '') => requestJson(`/api/bugs/${encodeURIComponent(id)}/review`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(focus ? { focus } : {}),
  }),
  inspectStalledTask: (id, target = 'superior') => requestJson(`/api/tasks/${encodeURIComponent(id)}/inspect-stall`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ target }),
  }),
  reviewProject: (projectId, focus = '') => requestJson(`/api/projects/${encodeURIComponent(projectId)}/review`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(focus ? { focus } : {}),
  }),
  updateBug: (id, payload) => requestJson(`/api/bugs/${encodeURIComponent(id)}/update`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload || {}),
  }),
  dispatchBugs: (bugIds) => requestJson('/api/bugs/dispatch', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ bugIds: Array.isArray(bugIds) ? bugIds : [bugIds] }),
  }),
  readFile: (path, cwd = '') => {
    const qs = new URLSearchParams({ path });
    if (cwd) qs.set('cwd', cwd);
    return requestJson(`/api/files/read?${qs.toString()}`);
  },
  openFileInSystem: (path, cwd = '') => requestJson('/api/files/open', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ path, cwd }),
  }),
  flushMemoryRejectionReflection: () => requestJson('/api/memory/rejection-reflection/flush', { method: 'POST' }).catch(() => null),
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
  auditTask: (taskId, focus = '') => requestJson(`/api/tasks/${encodeURIComponent(taskId)}/audit`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(focus ? { focus } : {}),
  }),
  batchReviewTasks: (taskIds, focus = '') => requestJson('/api/tasks/batch-review', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      taskIds: Array.isArray(taskIds) ? taskIds : [taskIds],
      ...(focus ? { focus } : {}),
    }),
  }),
  auditTicket: (ticketId, focus = '') => requestJson(`/api/tickets/${encodeURIComponent(ticketId)}/audit`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(focus ? { focus } : {}),
  }),
  reworkFromAudit: (auditTaskId, note = '') => requestJson(`/api/tasks/${encodeURIComponent(auditTaskId)}/audit-rework`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(note ? { note } : {}),
  }),
  unarchiveTask: (taskId) => requestJson(`/api/tasks/${encodeURIComponent(taskId)}/unarchive`, { method: 'POST' }),
  removeTask: (taskId) => requestJson(`/api/tasks/${encodeURIComponent(taskId)}/remove`, { method: 'POST' }),
  closeTask: (taskId, actor, note) => requestJson(`/api/tasks/${encodeURIComponent(taskId)}/close`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ actor, note }),
  }),
  stopTask: (taskId) => requestJson(`/api/tasks/${encodeURIComponent(taskId)}/stop`, { method: 'POST' }),
  stopAllReasoning: (reason = 'global-emergency-brake') => requestJson('/api/runtime/stop-all', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ reason }),
  }),
  resumeAllReasoning: () => requestJson('/api/runtime/resume-all', { method: 'POST' }),
  stopAgent: (agentKey, reason = 'agent-cascade-stop') => requestJson('/api/runtime/stop-agent', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ agentKey, reason }),
  }),
  setProjectPaused: (projectId, paused) => requestJson(`/api/projects/${encodeURIComponent(projectId)}/pause`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ paused: Boolean(paused) }),
  }),
  setAgentPaused: (agentKey, paused) => requestJson(`/api/agents/${encodeURIComponent(agentKey)}/pause`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ paused: Boolean(paused) }),
  }),
  resumeTask: (taskId) => requestJson(`/api/tasks/${encodeURIComponent(taskId)}/resume`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: '{}',
  }),
  reopenTask: (taskId) => requestJson(`/api/tasks/${encodeURIComponent(taskId)}/reopen`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: '{}',
  }),
  startTask: (taskId) => requestJson(`/api/tasks/${encodeURIComponent(taskId)}/start`, { method: 'POST' }),
  getTaskDetail: (taskId, detailId) => requestJson(`/api/tasks/${encodeURIComponent(taskId)}/detail/${encodeURIComponent(detailId)}`).catch(() => null),
  searchArchivedTasks: (q, agentKey) => {
    const qs = new URLSearchParams({ q: q || '' });
    if (agentKey) qs.set('agentKey', agentKey);
    return requestJson(`/api/tasks/archived?${qs.toString()}`).catch(() => ({ tasks: [] }));
  },
  setAgentRuntime: (agentKey, live) => requestJson(`/api/agents/${encodeURIComponent(agentKey)}/runtime`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ live }),
  }),
  rerunSession: (agentKey, seq, input) => requestJson(`/api/agents/${encodeURIComponent(agentKey)}/session/rerun`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ seq, input }),
  }),
  removeSessionSeq: (agentKey, seq) => requestJson(`/api/agents/${encodeURIComponent(agentKey)}/session/remove`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ seq }),
  }),
  forkSessionSeq: (agentKey, seq) => requestJson(`/api/agents/${encodeURIComponent(agentKey)}/session/fork`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ seq }),
  }),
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
  setBusyInputMode: (mode) => requestJson('/api/settings/busy-input-mode', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ mode }),
  }),
  getChatQueue: (agentKey) => requestJson(`/api/chat/queue${agentKey ? `?agentKey=${encodeURIComponent(agentKey)}` : ''}`),
  editChatQueueItem: (id, text) => requestJson(`/api/chat/queue/${encodeURIComponent(id)}`, {
    method: 'PATCH',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ text }),
  }),
  deleteChatQueueItem: (id) => requestJson(`/api/chat/queue/${encodeURIComponent(id)}`, {
    method: 'DELETE',
  }),
  mergeChatQueueItems: (agentKey, ids = [], text = null) => requestJson('/api/chat/queue/merge', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ agentKey, ids, ...(text ? { text } : {}) }),
  }),
  steerChatQueueItem: (id) => requestJson(`/api/chat/queue/${encodeURIComponent(id)}/steer`, {
    method: 'POST',
  }),
  listPatrolJobs: (projectId) => requestJson(`/api/patrol-jobs${projectId ? `?projectId=${encodeURIComponent(projectId)}` : ''}`),
  createPatrolJob: (payload) => requestJson('/api/patrol-jobs', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  }),
  updatePatrolJob: (id, payload) => requestJson(`/api/patrol-jobs/${encodeURIComponent(id)}`, {
    method: 'PATCH',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  }),
  deletePatrolJob: (id) => requestJson(`/api/patrol-jobs/${encodeURIComponent(id)}`, {
    method: 'DELETE',
  }),
  triggerPatrolJob: (id) => requestJson(`/api/patrol-jobs/${encodeURIComponent(id)}/trigger`, {
    method: 'POST',
  }),
  getSafetyGuard: () => requestJson('/api/safety-guard'),
  saveSafetyGuard: (cfg) => requestJson('/api/safety-guard', {
    method: 'PUT',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(cfg),
  }),
  resetSafetyGuard: () => requestJson('/api/safety-guard/reset', {
    method: 'POST',
  }),
  testSafetyGuard: (payload) => requestJson('/api/safety-guard/test', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  }),
  getQqbotStatus: () => requestJson('/api/qqbot/status'),
  startQqbotQr: () => requestJson('/api/qqbot/qr/start', { method: 'POST' }),
  cancelQqbotQr: () => requestJson('/api/qqbot/qr/cancel', { method: 'POST' }),
  generateQqbotPairCode: () => requestJson('/api/qqbot/pair/code', { method: 'POST' }),
  startQqbotGateway: () => requestJson('/api/qqbot/gateway/start', { method: 'POST' }),
  stopQqbotGateway: () => requestJson('/api/qqbot/gateway/stop', { method: 'POST' }),
  selectQqbot: (appId) => requestJson('/api/qqbot/bots/select', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ appId }),
  }),
  removeQqbot: (appId) => requestJson('/api/qqbot/bots/remove', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ appId }),
  }),
  sendQqbotMessage: (payload) => requestJson('/api/qqbot/send', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload || {}),
  }),
  getSystemMetrics: () => requestJson('/api/system/metrics'),
  updateSystemPowerMode: (cfg, nodeId = null, isSelf = true) => {
    const opts = {
      method: 'PUT',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify(cfg),
    };
    if (nodeId && !isSelf) {
      return anchorRequestJson(`/api/nodes/${encodeURIComponent(nodeId)}/proxy/api/system/power-mode`, opts);
    }
    return requestJson('/api/system/power-mode', opts);
  },
  getNodesMetrics: () => anchorRequestJson('/api/nodes/metrics'),
  getProvidersHealth: () => requestJson('/api/providers/health'),
  probeProvidersHealth: (providerId = null) => requestJson('/api/providers/health/probe', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(providerId ? { providerId } : {}),
  }),
  listDesigns: (projectId = '') => requestJson(`/api/designs${projectId ? `?projectId=${encodeURIComponent(projectId)}` : ''}`),
  createDesign: (payload) => requestJson('/api/designs', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  }),
  getDesign: (designId) => requestJson(`/api/designs/${encodeURIComponent(designId)}`),
  deleteDesign: (designId) => requestJson(`/api/designs/${encodeURIComponent(designId)}`, {
    method: 'DELETE',
  }),
  interjectDesign: (designId, content) => requestJson(`/api/designs/${encodeURIComponent(designId)}/interject`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ content }),
  }),
  continueDesign: (designId, extraRounds = 3, guidance = '') => requestJson(`/api/designs/${encodeURIComponent(designId)}/continue`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ extraRounds, guidance: guidance || null }),
  }),
  stopDesign: (designId) => requestJson(`/api/designs/${encodeURIComponent(designId)}/stop`, {
    method: 'POST',
  }),
  finalizeDesign: (designId) => requestJson(`/api/designs/${encodeURIComponent(designId)}/finalize`, {
    method: 'POST',
  }),
  deliverDesignToTicket: (designId) => requestJson(`/api/designs/${encodeURIComponent(designId)}/deliver-ticket`, {
    method: 'POST',
  }),
  deliverDesignToBug: (designId, kind = 'feature', severity = null) => requestJson(`/api/designs/${encodeURIComponent(designId)}/deliver-bug`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ kind, ...(severity ? { severity } : {}) }),
  }),
  getDesignDocumentUrl: (designId, download = false) => buildDaemonUrl(
    `/api/designs/${encodeURIComponent(designId)}/document${download ? '?download=1' : ''}`,
  ),
  updateDesignParticipants: (designId, participants) => requestJson(`/api/designs/${encodeURIComponent(designId)}/participants`, {
    method: 'PATCH',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ participants }),
  }),
};
