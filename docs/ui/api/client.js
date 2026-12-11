/**
 * API layer: sole owner of the daemon endpoint, token, and shared HTTP client configuration.
 * Exports apiClient plus base URL and node client helpers for all UI request paths.
 */

import {
  clearRemoteAuthNotice,
  reportRemoteAuthFailure,
} from '../operators/remote-auth-guard.js';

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
  let res;
  try {
    res = await fetch(resolvedUrl, { headers });
  } catch (err) {
    reportRemoteAuthFailure({ error: err, url: resolvedUrl });
    throw err;
  }
  if (res.status === 304) {
    clearRemoteAuthNotice();
    return { notModified: true, etag: res.headers.get('etag') || etag, data: null };
  }
  const contentType = res.headers?.get('content-type') || '';
  if (
    res.type === 'opaqueredirect'
    || (contentType.toLowerCase().includes('text/html') && resolvedUrl.includes('/api/'))
  ) {
    const err = new Error(`远端返回了登录/HTML 页面而非 JSON（HTTP ${res.status}）`);
    err.status = res.status;
    err.code = 'REMOTE_AUTH_REDIRECT';
    reportRemoteAuthFailure({
      status: res.status,
      contentType,
      redirected: res.redirected,
      responseType: res.type,
      error: err,
      url: resolvedUrl,
    });
    throw err;
  }
  const data = await res.json().catch(() => ({}));
  if (!res.ok) {
    const err = new Error(data.error || `HTTP ${res.status}`);
    err.status = res.status;
    err.data = data;
    reportRemoteAuthFailure({
      status: res.status,
      contentType,
      redirected: res.redirected,
      responseType: res.type,
      error: err,
      url: resolvedUrl,
    });
    throw err;
  }
  clearRemoteAuthNotice();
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

export function setDaemonToken(token) {
  const clean = String(token || '').trim();
  if (typeof window !== 'undefined') {
    try {
      if (!clean) window.localStorage?.removeItem(DAEMON_TOKEN_STORAGE_KEY);
      else window.localStorage?.setItem(DAEMON_TOKEN_STORAGE_KEY, clean);
    } catch {
      // Ignore storage errors
    }
  }
  return clean;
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
    let res;
    try {
      res = await fetch(resolvedUrl, { ...options, headers });
    } catch (err) {
      reportRemoteAuthFailure({ error: err, url: resolvedUrl });
      throw err;
    }
    const contentType = res.headers?.get('content-type') || '';
    if (
      res.type === 'opaqueredirect'
      || (contentType.toLowerCase().includes('text/html') && resolvedUrl.includes('/api/'))
    ) {
      const err = new Error(`远端返回了登录/HTML 页面而非 JSON（HTTP ${res.status}）`);
      err.status = res.status;
      err.code = 'REMOTE_AUTH_REDIRECT';
      reportRemoteAuthFailure({
        status: res.status,
        contentType,
        redirected: res.redirected,
        responseType: res.type,
        error: err,
        url: resolvedUrl,
      });
      throw err;
    }
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      const err = new Error(data.error || `HTTP ${res.status}`);
      err.status = res.status;
      err.data = data;
      reportRemoteAuthFailure({
        status: res.status,
        contentType,
        redirected: res.redirected,
        responseType: res.type,
        error: err,
        url: resolvedUrl,
      });
      throw err;
    }
    if (baseUrl === null) clearRemoteAuthNotice();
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

const post = (url, body) => requestJson(url, body === undefined ? { method: 'POST' } : { method: 'POST', body: JSON.stringify(body) });
const patch = (url, body) => requestJson(url, { method: 'PATCH', body: JSON.stringify(body) });
const put = (url, body) => requestJson(url, { method: 'PUT', body: JSON.stringify(body) });
const del = (url, body) => requestJson(url, body === undefined ? { method: 'DELETE' } : { method: 'DELETE', body: JSON.stringify(body) });
const aPost = (url, body) => anchorRequestJson(url, body === undefined ? { method: 'POST' } : { method: 'POST', body: JSON.stringify(body) });
const aPatch = (url, body) => anchorRequestJson(url, { method: 'PATCH', body: JSON.stringify(body) });
const aPut = (url, body) => anchorRequestJson(url, { method: 'PUT', body: JSON.stringify(body) });
const aDel = (url) => anchorRequestJson(url, { method: 'DELETE' });

const execOp = (resource, id, op, params = {}) => post(
  `/api/op/${encodeURIComponent(resource)}/${encodeURIComponent(id)}`,
  { op, ...params },
);

export const apiClient = {
  execOp,
  getHealth: () => requestJson('/api/health', { cache: 'no-store' }).catch(() => null),
  getDaemonMeta: () => requestJson('/api/meta').catch(() => null),
  getNodes: () => anchorRequestJson('/api/nodes').catch(() => null),
  updateNodeNickname: (nodeId, nickname) => aPatch(`/api/nodes/${encodeURIComponent(nodeId)}`, { nickname: String(nickname || '') }),
  getAnchorWorkspaces: () => anchorRequestJson('/api/workspaces'),
  getDaemonReleases: () => requestJson('/api/daemon/releases').catch(() => null),
  checkDaemonUpdate: () => requestJson('/api/daemon/update/check').catch(() => null),
  getDaemonUpdateStatus: () => requestJson('/api/daemon/update/status').catch(() => null),
  stageDaemonUpdate: (opts = {}) => post('/api/daemon/update/stage', opts),
  applyDaemonUpdateAndRestart: () => post('/api/daemon/update/apply-restart'),
  pullDaemonUpdate: (opts = {}) => post('/api/daemon/update/pull', opts),
  upgradeNode: (nodeId, opts = {}) => aPost(`/api/nodes/${encodeURIComponent(nodeId)}/upgrade`, opts),
  upgradeAllNodes: (opts = {}) => aPost('/api/nodes/upgrade-all', opts),
  execOnNode: (nodeId, payload) => aPost(`/api/nodes/${encodeURIComponent(nodeId)}/exec`, payload),
  getSecurityVault: () => anchorRequestJson('/api/security/vault').catch(() => null),
  saveSecurityVaultEntry: (deviceKey, payload) => aPut(`/api/security/vault/${encodeURIComponent(deviceKey)}`, payload),
  deleteSecurityVaultEntry: (deviceKey) => aDel(`/api/security/vault/${encodeURIComponent(deviceKey)}`),
  rollbackDaemon: (restart = true) => post('/api/daemon/rollback', { restart: Boolean(restart) }),
  rescueNode: (nodeId, action, deviceId = null) => post(`/api/nodes/${encodeURIComponent(nodeId)}/rescue`, { action, ...(deviceId ? { deviceId } : {}) }),
  acpCall: (method, params = {}) => defaultNode.acpCall(method, params),
  getUiSchema: () => requestJson('/api/system/ui-schema').catch(() => null),
  getRuntimeStatus: () => requestJson('/api/runtime/status?includeTasks=false'),
  setPlaygroundDir: (playgroundDir) => requestJson('/api/config/playground', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ playgroundDir }),
  }),
  getDashboard: ({ statusGroup = 'active', limit = 150, offset = 0 } = {}) => {
    const qs = new URLSearchParams();
    if (statusGroup) qs.set('statusGroup', statusGroup);
    if (Number.isFinite(Number(limit)) && Number(limit) > 0) qs.set('limit', String(Number(limit)));
    if (Number.isFinite(Number(offset)) && Number(offset) > 0) qs.set('offset', String(Number(offset)));
    const q = qs.toString();
    return requestJson(q ? `/api/dashboard?${q}` : '/api/dashboard');
  },
  getStartupGate: () => requestJson('/api/runtime/startup-gate').catch(() => null),
  resolveStartupGate: (allowInference) => {
    const controller = typeof AbortController !== 'undefined' ? new AbortController() : null;
    const timer = controller ? setTimeout(() => controller.abort(), 8000) : null;
    return requestJson('/api/runtime/startup-gate/resolve', {
      method: 'POST',
      body: JSON.stringify({ allowInference: Boolean(allowInference) }),
      ...(controller ? { signal: controller.signal } : {}),
    }).finally(() => {
      if (timer) clearTimeout(timer);
    });
  },
  getClusterStatus: () => requestJson('/api/cluster/status').catch(() => null),
  getDaemonPermissions: () => requestJson('/api/daemon/permissions').catch(() => null),
  activateDaemonPermission: (id) => post('/api/daemon/permissions/activate', { id }),
  completeDaemonPermissionsSetup: () => post('/api/daemon/permissions/complete'),
  restartDaemon: () => post('/api/daemon/restart'),
  getProviders: () => requestJson('/api/providers').catch(() => ({ pool: [], subagentDefaults: {} })),
  upsertProvider: (entry) => post('/api/providers', entry),
  deleteProvider: (id) => del(`/api/providers/${encodeURIComponent(id)}`),
  updateProviderDefaults: (payload) => post('/api/providers/defaults', payload),
  startProviderOAuth: (id) => post(`/api/providers/${encodeURIComponent(id)}/oauth/start`),
  importLocalCodexOAuth: (id) => post(`/api/providers/${encodeURIComponent(id)}/oauth/import-local`),
  disconnectProviderOAuth: (id) => del(`/api/providers/${encodeURIComponent(id)}/oauth`),
  discoverProviderModels: (payload) => post('/api/providers/discover-models', payload),
  probeProvider: (payload) => post('/api/providers/probe', payload),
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
  addKnownCachePattern: (scope, targetKey, reason = '') => post('/api/stats/cache-known-patterns', { scope, targetKey, reason }),
  removeKnownCachePattern: (id) => del(`/api/stats/cache-known-patterns/${encodeURIComponent(id)}`),
  promoteClusterCeo: () => post('/api/cluster/promote'),
  dispatchClusterTicket: (payload) => post('/api/cluster/ticket/dispatch', payload),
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
  ztermLogin: (payload) => post('/api/zterm/login', payload),
  ztermLogout: () => post('/api/zterm/logout'),
  updateWorkspace: (wsId, payload) => patch(`/api/workspaces/${encodeURIComponent(wsId)}`, payload),
  deleteWorkspace: (wsId) => del(`/api/workspaces/${encodeURIComponent(wsId)}`),
  createProject: (wsId, name) => post(`/api/workspaces/${encodeURIComponent(wsId)}/projects`, { name }),
  updateProject: (projId, payload) => patch(`/api/projects/${encodeURIComponent(projId)}`, payload),
  deleteProject: (projId) => del(`/api/projects/${encodeURIComponent(projId)}`),
  getProjectOverview: (projId) => requestJson(`/api/projects/${encodeURIComponent(projId)}/overview`),
  setProjectConcurrency: (projId, payload) => post(`/api/projects/${encodeURIComponent(projId)}/concurrency`, payload),
  getChatHistory: async (agentKey, opts = {}) => {
    const activeTasksOnly = opts.activeTasksOnly !== false;
    const taskLimit = Number.isFinite(Number(opts.taskLimit)) ? Number(opts.taskLimit) : 60;
    const baseKey = activeRouteBaseUrl || getDaemonBaseUrl() || 'local';
    const cacheKey = `${baseKey}::${agentKey || '_default'}`;
    const cached = loadPersistedChatCache(cacheKey);
    const params = new URLSearchParams();
    if (agentKey) params.set('agentKey', agentKey);
    if (activeTasksOnly) params.set('activeTasksOnly', 'true');
    if (taskLimit > 0) params.set('taskLimit', String(taskLimit));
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
  getStateSnapshot: ({ sinceVersion = null, activeLimit = 150 } = {}) => {
    const params = new URLSearchParams();
    if (Number.isFinite(Number(sinceVersion)) && Number(sinceVersion) > 0) {
      params.set('sinceVersion', String(Number(sinceVersion)));
    }
    if (Number.isFinite(Number(activeLimit)) && Number(activeLimit) > 0) {
      params.set('activeLimit', String(Number(activeLimit)));
    }
    const qs = params.toString() ? `?${params.toString()}` : '';
    return requestJson(`/api/state/snapshot${qs}`).catch(() => null);
  },
  getTasks: async (opts = {}) => {
    const statusGroup = opts.statusGroup || 'active';
    const projectId = opts.projectId || '';
    const limit = Number.isFinite(Number(opts.limit)) ? Number(opts.limit) : (statusGroup === 'all' ? null : 150);
    const offset = Number.isFinite(Number(opts.offset)) ? Number(opts.offset) : 0;
    const sinceVersion = Number.isFinite(Number(opts.sinceVersion)) ? Number(opts.sinceVersion) : null;
    const params = new URLSearchParams();
    if (projectId) params.set('projectId', projectId);
    if (statusGroup && statusGroup !== 'all') params.set('statusGroup', statusGroup);
    if (limit !== null && limit > 0) params.set('limit', String(limit));
    if (offset > 0) params.set('offset', String(offset));
    if (sinceVersion !== null && offset === 0) params.set('sinceVersion', String(sinceVersion));
    const qs = params.toString() ? `?${params.toString()}` : '';
    const baseKey = activeRouteBaseUrl || getDaemonBaseUrl() || 'local';
    const sliceKey = `${baseKey}::${projectId || '*'}::${statusGroup}::${limit ?? 'all'}::${offset}`;
    const cached = tasksEtagCache.get(sliceKey);
    try {
      const { notModified, etag, data } = await fetchWithEtag(`/api/tasks${qs}`, cached?.etag || '');
      if (notModified && cached) {
        return {
          tasks: cached.tasks,
          total: cached.total,
          hasMore: cached.hasMore,
          tasksVersion: cached.tasksVersion,
          unchanged: true,
        };
      }
      if (data?.unchanged && cached) {
        return {
          tasks: cached.tasks,
          total: cached.total,
          hasMore: cached.hasMore,
          tasksVersion: Number(data.tasksVersion || cached.tasksVersion || 0),
          unchanged: true,
        };
      }
      const tasks = Array.isArray(data?.tasks) ? data.tasks : [];
      const total = Number.isFinite(Number(data?.total)) ? Number(data.total) : tasks.length;
      const hasMore = Boolean(data?.hasMore);
      const tasksVersion = Number(data?.tasksVersion || 0);
      tasksEtagCache.set(sliceKey, { etag, tasks, total, hasMore, tasksVersion });
      return { tasks, total, hasMore, tasksVersion };
    } catch {
      return cached
        ? { tasks: cached.tasks, total: cached.total, hasMore: cached.hasMore, tasksVersion: cached.tasksVersion }
        : { tasks: [], total: 0, hasMore: false, tasksVersion: 0 };
    }
  },
  getTaskCompact: (taskId) => requestJson(`/api/tasks/${encodeURIComponent(taskId)}?view=compact`),
  getApprovals: (agentKey) => requestJson(
    agentKey ? `/api/approvals?agentKey=${encodeURIComponent(agentKey)}` : '/api/approvals',
  ).catch(() => ({ approvals: [] })),
  getApprovalInbox: () => requestJson('/api/approvals/inbox').catch(() => ({ totalTickets: 0, totalItems: 0, projects: [], tickets: [] })),
  auditApprovalTask: (taskId) => post(`/api/tasks/${encodeURIComponent(taskId)}/approval/audit`),
  dispatchAuditorBatch: ({ projectId, workspaceCwd, items }) => post('/api/auditor/dispatch', { projectId, workspaceCwd, items }),
  resolveApprovalInbox: (items, actor = 'human') => post('/api/approvals/inbox/resolve', { items, actor }),
  getAgentState: (agentKey, opts = {}) => {
    const params = new URLSearchParams();
    if (Number.isFinite(Number(opts.completedLimit))) {
      params.set('completedLimit', String(Number(opts.completedLimit)));
    }
    const qs = params.toString() ? `?${params.toString()}` : '';
    return requestJson(`/api/agents/${encodeURIComponent(agentKey)}/state${qs}`);
  },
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
    const resolved = /^https?:\/\//i.test(String(url || '')) ? url : buildDaemonUrl(url);
    const res = await fetch(resolved, opts);
    const data = await res.json().catch(() => ({ ok: false, error: `HTTP ${res.status}` }));
    return { status: res.status, data };
  },
  openEventStream: (path = '/api/events') => new EventSource(buildDaemonUrl(path)),
  getAgentPaths: (agentKey) => requestJson(`/api/agents/${encodeURIComponent(agentKey)}/paths`).catch(() => ({ ok: false, primaryPath: null, allowedPaths: [] })),
  addAgentPath: (agentKey, path) => post(`/api/agents/${encodeURIComponent(agentKey)}/paths`, { path }),
  removeAgentPath: (agentKey, path) => post(`/api/agents/${encodeURIComponent(agentKey)}/paths/remove`, { path }),
  getMemoryPending: (projectId) => requestJson(
    projectId ? `/api/memory/pending?projectId=${encodeURIComponent(projectId)}` : '/api/memory/pending',
  ).catch(() => ({ items: [], grouped: [] })),
  getMemoryStored: (projectId) => requestJson(
    projectId ? `/api/memory/stored?projectId=${encodeURIComponent(projectId)}` : '/api/memory/stored',
  ).catch(() => ({ items: [], grouped: [], total: 0 })),
  approveMemory: (id) => execOp('memory', id, 'approve'),
  removeMemory: (id) => execOp('memory', id, 'remove'),
  reviseMemory: (id, comment) => post(`/api/memory/${encodeURIComponent(id)}/revise`, { comment }),
  reviewMemory: (id, autoReject = false) => post(`/api/memory/${encodeURIComponent(id)}/review`, { autoReject: Boolean(autoReject) }),
  getMemoryReconcile: (projectId) => requestJson(
    projectId ? `/api/memory/reconcile?projectId=${encodeURIComponent(projectId)}` : '/api/memory/reconcile',
  ).catch(() => ({ ok: false, latestRun: null, openCount: 0, conflicts: [] })),
  runMemoryReconcile: (projectId) => post('/api/memory/reconcile/run', projectId ? { projectId } : {}),
  resolveMemoryReconcileConflict: (id, action, note = '') => post(`/api/memory/reconcile/${encodeURIComponent(id)}/resolve`, { action, note }),
  listBugs: ({ projectId = '', q = '', kind = '', includeClosed = true, statusGroup = '', limit = 40, offset = 0 } = {}) => {
    const qs = new URLSearchParams();
    if (projectId) qs.set('projectId', projectId);
    if (q) qs.set('q', q);
    if (kind) qs.set('kind', kind);
    qs.set('includeClosed', includeClosed ? 'true' : 'false');
    if (statusGroup) qs.set('statusGroup', statusGroup);
    if (Number.isFinite(Number(limit)) && Number(limit) > 0) qs.set('limit', String(Number(limit)));
    if (Number.isFinite(Number(offset)) && Number(offset) > 0) qs.set('offset', String(Number(offset)));
    return requestJson(`/api/bugs?${qs.toString()}`).catch((err) => ({ ok: false, error: err?.message || 'failed', count: 0, total: 0, hasMore: false, bugs: [] }));
  },
  createBug: (payload) => post('/api/bugs', payload || {}),
  reopenBug: (id, reason, evidence = '') => execOp('bug', id, 'reopen', { reason, evidence }),
  auditBug: (id, focus = '') => execOp('bug', id, 'audit', focus ? { focus } : {}),
  inspectStalledTask: (id, target = 'superior') => execOp('task', id, 'inspect_stall', { target }),
  reviewProject: (projectId, focus = '') => post(`/api/projects/${encodeURIComponent(projectId)}/review`, focus ? { focus } : {}),
  updateBug: (id, payload) => execOp('bug', id, 'update', payload || {}),
  dispatchBugOp: (id) => execOp('bug', id, 'dispatch_ticket'),
  dispatchBugs: (bugIds) => post('/api/bugs/dispatch', { bugIds: Array.isArray(bugIds) ? bugIds : [bugIds] }),
  readFile: (path, cwd = '') => {
    const qs = new URLSearchParams({ path });
    if (cwd) qs.set('cwd', cwd);
    return requestJson(`/api/files/read?${qs.toString()}`);
  },
  openFileInSystem: (path, cwd = '') => post('/api/files/open', { path, cwd }),
  flushMemoryRejectionReflection: () => post('/api/memory/rejection-reflection/flush').catch(() => null),
  searchCheckpoints: (params) => {
    const qs = new URLSearchParams(params);
    return requestJson(`/api/checkpoints/search?${qs.toString()}`).catch(() => ({ checkpoints: [] }));
  },
  editCheckpoint: (taskId, ckptId, payload) => post(`/api/tasks/${encodeURIComponent(taskId)}/checkpoints/${encodeURIComponent(ckptId)}/edit`, payload),
  removeCheckpoint: (taskId, ckptId) => post(`/api/tasks/${encodeURIComponent(taskId)}/checkpoints/${encodeURIComponent(ckptId)}/remove`),
  archiveTask: (taskId) => execOp('task', taskId, 'archive'),
  auditTask: (taskId, focus = '') => execOp('task', taskId, 'audit', focus ? { focus } : {}),
  batchReviewTasks: (taskIds, focus = '') => post('/api/tasks/batch-review', {
    taskIds: Array.isArray(taskIds) ? taskIds : [taskIds],
    ...(focus ? { focus } : {}),
  }),
  auditTicket: (ticketId, focus = '') => execOp('ticket', ticketId, 'audit', focus ? { focus } : {}),
  triageTicket: (ticketId, note = '') => execOp('ticket', ticketId, 'triage', note ? { note } : {}),
  startTicketProgress: (ticketId, linkedTaskId = '', note = '') => execOp('ticket', ticketId, 'start_progress', {
    ...(linkedTaskId ? { linkedTaskId } : {}),
    ...(note ? { note } : {}),
  }),
  updateTicket: (ticketId, payload = {}) => execOp('ticket', ticketId, 'update', payload || {}),
  resolveTicket: (ticketId, resolution) => execOp('ticket', ticketId, 'resolve', { resolution }),
  rejectTicket: (ticketId, reason) => execOp('ticket', ticketId, 'reject', { reason }),
  reworkFromAudit: (auditTaskId, note = '') => execOp('task', auditTaskId, 'audit_rework', note ? { note } : {}),
  unarchiveTask: (taskId) => execOp('task', taskId, 'unarchive'),
  removeTask: (taskId) => execOp('task', taskId, 'remove'),
  closeTask: (taskId, actor = 'user', note = '') => execOp('task', taskId, 'close', { actor: actor || 'user', note }),
  stopTask: (taskId) => execOp('task', taskId, 'stop'),
  stopAllReasoning: (reason = 'global-emergency-brake') => post('/api/runtime/stop-all', { reason }),
  resumeAllReasoning: () => post('/api/runtime/resume-all'),
  stopAgent: (agentKey, reason = 'agent-cascade-stop') => post('/api/runtime/stop-agent', { agentKey, reason }),
  setProjectPaused: (projectId, paused) => post(`/api/projects/${encodeURIComponent(projectId)}/pause`, { paused: Boolean(paused) }),
  setAgentPaused: (agentKey, paused) => post(`/api/agents/${encodeURIComponent(agentKey)}/pause`, { paused: Boolean(paused) }),
  resumeTask: (taskId) => execOp('task', taskId, 'resume'),
  reopenTask: (taskId) => execOp('task', taskId, 'reopen'),
  startTask: (taskId) => post(`/api/tasks/${encodeURIComponent(taskId)}/start`),
  getTaskDetail: (taskId, detailId) => requestJson(`/api/tasks/${encodeURIComponent(taskId)}/detail/${encodeURIComponent(detailId)}`).catch(() => null),
  searchArchivedTasks: (q, agentKey) => {
    const qs = new URLSearchParams({ q: q || '' });
    if (agentKey) qs.set('agentKey', agentKey);
    return requestJson(`/api/tasks/archived?${qs.toString()}`).catch(() => ({ tasks: [] }));
  },
  setAgentRuntime: (agentKey, live) => post(`/api/agents/${encodeURIComponent(agentKey)}/runtime`, { live }),
  rerunSession: (agentKey, seq, input) => post(`/api/agents/${encodeURIComponent(agentKey)}/session/rerun`, { seq, input }),
  removeSessionSeq: (agentKey, seq) => post(`/api/agents/${encodeURIComponent(agentKey)}/session/remove`, { seq }),
  forkSessionSeq: (agentKey, seq) => post(`/api/agents/${encodeURIComponent(agentKey)}/session/fork`, { seq }),
  approveTask: (taskId, decision, note) => post(`/api/tasks/${encodeURIComponent(taskId)}/approval`, { decision, note }),
  addBoardTodo: (agentKey, item) => post(`/api/agents/${encodeURIComponent(agentKey)}/board`, { item }),
  addTicket: (agentKey, payload) => post(
    `/api/agents/${encodeURIComponent(agentKey)}/tickets`,
    (payload && typeof payload === 'object') ? payload : { ticket: String(payload || '') },
  ),
  sendComm: (agentKey, toAgentKey, subject, body) => post(`/api/agents/${encodeURIComponent(agentKey)}/comm`, { toAgentKey, subject, body }),
  addAllowedPath: (agentKey, path) => post(`/api/agents/${encodeURIComponent(agentKey)}/paths`, { path }),
  setRuntimeMode: (mode) => post('/api/runtime/mode', { mode }),
  sendChat: (payload) => post('/api/chat', payload),
  setBusyInputMode: (mode) => post('/api/settings/busy-input-mode', { mode }),
  getChatQueue: (agentKey) => requestJson(`/api/chat/queue${agentKey ? `?agentKey=${encodeURIComponent(agentKey)}` : ''}`),
  editChatQueueItem: (id, text) => patch(`/api/chat/queue/${encodeURIComponent(id)}`, { text }),
  deleteChatQueueItem: (id) => del(`/api/chat/queue/${encodeURIComponent(id)}`),
  mergeChatQueueItems: (agentKey, ids = [], text = null) => post('/api/chat/queue/merge', { agentKey, ids, ...(text ? { text } : {}) }),
  steerChatQueueItem: (id) => post(`/api/chat/queue/${encodeURIComponent(id)}/steer`),
  listPatrolJobs: (projectId) => requestJson(`/api/patrol-jobs${projectId ? `?projectId=${encodeURIComponent(projectId)}` : ''}`),
  createPatrolJob: (payload) => post('/api/patrol-jobs', payload),
  updatePatrolJob: (id, payload) => patch(`/api/patrol-jobs/${encodeURIComponent(id)}`, payload),
  deletePatrolJob: (id) => execOp('patrol', id, 'delete'),
  triggerPatrolJob: (id) => execOp('patrol', id, 'trigger'),
  getSafetyGuard: () => requestJson('/api/safety-guard'),
  saveSafetyGuard: (cfg) => put('/api/safety-guard', cfg),
  resetSafetyGuard: () => post('/api/safety-guard/reset'),
  testSafetyGuard: (payload) => post('/api/safety-guard/test', payload),
  getQqbotStatus: () => requestJson('/api/qqbot/status'),
  startQqbotQr: () => post('/api/qqbot/qr/start'),
  cancelQqbotQr: () => post('/api/qqbot/qr/cancel'),
  generateQqbotPairCode: () => post('/api/qqbot/pair/code'),
  startQqbotGateway: () => post('/api/qqbot/gateway/start'),
  stopQqbotGateway: () => post('/api/qqbot/gateway/stop'),
  selectQqbot: (appId) => post('/api/qqbot/bots/select', { appId }),
  removeQqbot: (appId) => post('/api/qqbot/bots/remove', { appId }),
  sendQqbotMessage: (payload) => post('/api/qqbot/send', payload || {}),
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
  probeProvidersHealth: (providerId = null) => post('/api/providers/health/probe', providerId ? { providerId } : {}),
  listDesigns: (projectId = '') => requestJson(`/api/designs${projectId ? `?projectId=${encodeURIComponent(projectId)}` : ''}`),
  createDesign: (payload) => post('/api/designs', payload),
  getDesign: (designId) => requestJson(`/api/designs/${encodeURIComponent(designId)}`),
  deleteDesign: (designId) => execOp('design', designId, 'delete'),
  interjectDesign: (designId, content) => execOp('design', designId, 'interject', { content }),
  continueDesign: (designId, extraRounds = 3, guidance = '') => execOp('design', designId, 'continue', { extraRounds, guidance: guidance || null }),
  stopDesign: (designId) => execOp('design', designId, 'stop'),
  finalizeDesign: (designId) => execOp('design', designId, 'finalize'),
  deliverDesignToTicket: (designId) => execOp('design', designId, 'deliver_ticket'),
  deliverDesignToBug: (designId, kind = 'feature', severity = null) => execOp('design', designId, 'deliver_bug', { kind, ...(severity ? { severity } : {}) }),
  getDesignDocumentUrl: (designId, download = false) => buildDaemonUrl(
    `/api/designs/${encodeURIComponent(designId)}/document${download ? '?download=1' : ''}`,
  ),
  updateDesignParticipants: (designId, participants) => patch(`/api/designs/${encodeURIComponent(designId)}/participants`, { participants }),
};
