/**
 * API layer: sole owner of the daemon endpoint, token, and shared HTTP client configuration.
 * Routes domain mutations through `POST /api/op/{resource}/{id}` (`execOp`) and UI read views
 * through `GET /api/query/{resource}/{view}` (`execQuery`).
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
const del = (url, body) => requestJson(url, body === undefined ? { method: 'DELETE' } : { method: 'DELETE', body: JSON.stringify(body) });

function buildQueryPath(resource, view, params = {}) {
  const qs = new URLSearchParams();
  for (const [k, v] of Object.entries(params || {})) {
    if (v !== undefined && v !== null && String(v).trim() !== '') qs.set(k, String(v));
  }
  const q = qs.toString();
  const base = `/api/query/${encodeURIComponent(resource)}/${encodeURIComponent(view)}`;
  return q ? `${base}?${q}` : base;
}

const execOp = (resource, id, op, params = {}, options = {}) => requestJson(
  `/api/op/${encodeURIComponent(resource)}/${encodeURIComponent(id)}`,
  { method: 'POST', body: JSON.stringify({ op, ...params }), ...options },
);
const anchorExecOp = (resource, id, op, params = {}) => anchorRequestJson(
  `/api/op/${encodeURIComponent(resource)}/${encodeURIComponent(id)}`,
  { method: 'POST', body: JSON.stringify({ op, ...params }) },
);
const execQuery = (resource, view, params = {}) => requestJson(buildQueryPath(resource, view, params));
const anchorExecQuery = (resource, view, params = {}) => anchorRequestJson(buildQueryPath(resource, view, params));

export const apiClient = {
  execOp,
  execQuery,
  getHealth: () => requestJson('/api/health', { cache: 'no-store' }).catch(() => null),
  getDaemonMeta: () => requestJson('/api/meta').catch(() => null),
  updateNodeNickname: (nodeId, nickname) => anchorExecOp('node', nodeId, 'update_nickname', { nickname: String(nickname || '') }),
  getAnchorWorkspaces: () => anchorRequestJson('/api/workspaces'),
  getDaemonUpdateStatus: () => requestJson('/api/daemon/update/status').catch(() => null),
  applyDaemonUpdateAndRestart: () => post('/api/daemon/update/apply-restart'),
  getSecurityVault: () => anchorExecQuery('vault', 'list').catch(() => null),
  saveSecurityVaultEntry: (deviceKey, payload) => anchorExecOp('vault', deviceKey, 'save', payload || {}),
  deleteSecurityVaultEntry: (deviceKey) => anchorExecOp('vault', deviceKey, 'delete'),
  acpCall: (method, params = {}) => defaultNode.acpCall(method, params),
  getUiSchema: () => requestJson('/api/system/ui-schema').catch(() => null),
  getRuntimeStatus: () => requestJson('/api/runtime/status?includeTasks=false'),
  setPlaygroundDir: (playgroundDir) => execOp('config', 'global', 'set_playground', { playgroundDir }),
  getStartupGate: () => execQuery('runtime', 'startup_gate').catch(() => null),
  resolveStartupGate: (allowInference) => {
    const controller = typeof AbortController !== 'undefined' ? new AbortController() : null;
    const timer = controller ? setTimeout(() => controller.abort(), 8000) : null;
    return execOp(
      'runtime',
      'global',
      'resolve_startup_gate',
      { allowInference: Boolean(allowInference) },
      controller ? { signal: controller.signal } : {},
    ).finally(() => {
      if (timer) clearTimeout(timer);
    });
  },
  getClusterStatus: () => execQuery('cluster', 'status').catch(() => null),
  getDaemonPermissions: () => execQuery('daemon', 'permissions').catch(() => null),
  activateDaemonPermission: (id) => execOp('daemon', id, 'permission_activate', { id }),
  completeDaemonPermissionsSetup: () => execOp('daemon', 'local', 'permissions_complete'),
  restartDaemon: () => execOp('daemon', 'local', 'restart'),
  getProviders: () => requestJson('/api/providers').catch(() => ({ pool: [], subagentDefaults: {} })),
  upsertProvider: (entry) => post('/api/providers', entry),
  deleteProvider: (id) => execOp('provider', id, 'delete'),
  updateProviderDefaults: (payload) => post('/api/providers/defaults', payload),
  startProviderOAuth: (id) => execOp('provider', id, 'oauth_start'),
  importLocalCodexOAuth: (id) => execOp('provider', id, 'oauth_import_local'),
  disconnectProviderOAuth: (id) => execOp('provider', id, 'oauth_disconnect'),
  discoverProviderModels: (payload) => execOp('provider', 'pool', 'discover_models', payload || {}),
  probeProvider: (payload) => execOp('provider', 'pool', 'probe', payload || {}),
  getProviderQuota: (id, refresh = false) => execQuery('provider', 'quota', { id, ...(refresh ? { refresh: '1' } : {}) }),
  getUsageStats: (params = {}) => {
    const qs = new URLSearchParams();
    for (const [k, v] of Object.entries(params || {})) {
      if (v !== undefined && v !== null && String(v).trim() !== '') qs.set(k, String(v).trim());
    }
    const q = qs.toString();
    return requestJson(q ? `/api/stats/usage?${q}` : '/api/stats/usage');
  },
  addKnownCachePattern: (scope, targetKey, reason = '') => execOp('stats', 'cache', 'add_cache_pattern', { scope, targetKey, reason }),
  removeKnownCachePattern: (id) => execOp('stats', id, 'remove_cache_pattern'),
  promoteClusterCeo: () => execOp('cluster', 'local', 'promote'),
  listDirs: (dirPath, opts = {}) => execQuery('fs', 'dirs', {
    ...(dirPath ? { path: dirPath } : {}),
    ...(opts && opts.includeFiles ? { includeFiles: 'true' } : {}),
  }),
  getWorkspaces: () => requestJson('/api/workspaces'),
  createWorkspace: (name, cwd, machineId = null, machineName = null) => post('/api/workspaces', {
    name,
    cwd,
    ...(machineId && machineId !== 'local' ? { machineId, machineName: machineName || machineId } : {}),
  }),
  getZTermStatus: () => execQuery('zterm', 'status'),
  getZTermMachines: () => execQuery('zterm', 'machines'),
  ztermLogin: (payload) => execOp('zterm', 'global', 'login', payload || {}),
  ztermLogout: () => execOp('zterm', 'global', 'logout'),
  updateWorkspace: (wsId, payload) => patch(`/api/workspaces/${encodeURIComponent(wsId)}`, payload),
  deleteWorkspace: (wsId) => del(`/api/workspaces/${encodeURIComponent(wsId)}`),
  createProject: (wsId, name) => post(`/api/workspaces/${encodeURIComponent(wsId)}/projects`, { name }),
  updateProject: (projId, payload) => patch(`/api/projects/${encodeURIComponent(projId)}`, payload),
  deleteProject: (projId) => del(`/api/projects/${encodeURIComponent(projId)}`),
  getProjectOverview: (projId) => execQuery('project', 'overview', { id: projId }),
  setProjectConcurrency: (projId, payload) => execOp('project', projId, 'concurrency', payload || {}),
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
  getApprovalInbox: () => requestJson('/api/approvals/inbox').catch(() => ({ totalTickets: 0, totalItems: 0, projects: [], tickets: [] })),
  auditApprovalTask: (taskId) => execOp('task', taskId, 'approval_audit'),
  resolveApprovalInbox: (items, actor = 'human') => execOp('approval_inbox', 'batch', 'resolve', { items, actor }),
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
      params.set('reqIndex', String(Number(reqIndex)));
    }
    const qs = params.toString() ? `?${params.toString()}` : '';
    return requestJson(`/api/agents/${encodeURIComponent(agentKey)}/debug-context${qs}`);
  },
  getTask: (taskId) => requestJson(`/api/tasks/${encodeURIComponent(taskId)}`),
  getTaskJournal: (taskId) => requestJson(`/api/tasks/${encodeURIComponent(taskId)}/journal`),
  requestRawJson: async (url, opts) => {
    const resolved = /^https?:\/\//i.test(String(url || '')) ? url : buildDaemonUrl(url);
    const res = await fetch(resolved, opts);
    const data = await res.json().catch(() => ({ ok: false, error: `HTTP ${res.status}` }));
    return { status: res.status, data };
  },
  openEventStream: (path = '/api/events') => new EventSource(buildDaemonUrl(path)),
  getAgentPaths: (agentKey) => requestJson(`/api/agents/${encodeURIComponent(agentKey)}/paths`).catch(() => ({ ok: false, primaryPath: null, allowedPaths: [] })),
  addAgentPath: (agentKey, path) => execOp('agent', agentKey, 'add_path', { path }),
  removeAgentPath: (agentKey, path) => execOp('agent', agentKey, 'remove_path', { path }),
  getMemoryPending: (projectId) => requestJson(
    projectId ? `/api/memory/pending?projectId=${encodeURIComponent(projectId)}` : '/api/memory/pending',
  ).catch(() => ({ items: [], grouped: [] })),
  getMemoryStored: (projectId) => execQuery('memory', 'stored', projectId ? { projectId } : {}).catch(() => ({ items: [], grouped: [], total: 0 })),
  approveMemory: (id) => execOp('memory', id, 'approve'),
  removeMemory: (id) => execOp('memory', id, 'remove'),
  reviseMemory: (id, comment) => execOp('memory', id, 'revise', { comment }),
  reviewMemory: (id, autoReject = false) => execOp('memory', id, 'review', { autoReject: Boolean(autoReject) }),
  getMemoryReconcile: (projectId) => execQuery('memory', 'reconcile', projectId ? { projectId } : {}).catch(() => ({ ok: false, latestRun: null, openCount: 0, conflicts: [] })),
  runMemoryReconcile: (projectId) => execOp('memory', projectId || 'global', 'reconcile_run', projectId ? { projectId } : {}),
  resolveMemoryReconcileConflict: (id, action, note = '') => execOp('memory_conflict', id, 'resolve', { action, note }),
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
  updateBug: (id, payload) => execOp('bug', id, 'update', payload || {}),
  dispatchBugOp: (id) => execOp('bug', id, 'dispatch_ticket'),
  dispatchBugs: (bugIds) => execOp('bug', 'batch', 'dispatch_batch', { bugIds: Array.isArray(bugIds) ? bugIds : [bugIds] }),
  readFile: (path, cwd = '') => execQuery('fs', 'read', { path, ...(cwd ? { cwd } : {}) }),
  openFileInSystem: (path, cwd = '') => execOp('fs', 'local', 'open', { path, cwd }),
  flushMemoryRejectionReflection: () => post('/api/memory/rejection-reflection/flush').catch(() => null),
  searchCheckpoints: (params) => execQuery('checkpoint', 'search', params || {}).catch(() => ({ checkpoints: [] })),
  editCheckpoint: (taskId, ckptId, payload) => execOp('task', taskId, 'checkpoint_edit', { ckptId, ...(payload || {}) }),
  removeCheckpoint: (taskId, ckptId) => execOp('task', taskId, 'checkpoint_remove', { ckptId }),
  archiveTask: (taskId) => execOp('task', taskId, 'archive'),
  auditTask: (taskId, focus = '') => execOp('task', taskId, 'audit', focus ? { focus } : {}),
  batchReviewTasks: (taskIds, focus = '') => execOp('task', 'batch', 'batch_review', {
    taskIds: Array.isArray(taskIds) ? taskIds : [taskIds],
    ...(focus ? { focus } : {}),
  }),
  auditTicket: (ticketId, focus = '') => execOp('ticket', ticketId, 'audit', focus ? { focus } : {}),
  triageTicket: (ticketId, note = '') => execOp('ticket', ticketId, 'triage', note ? { note } : {}),
  resolveTicket: (ticketId, resolution) => execOp('ticket', ticketId, 'resolve', { resolution }),
  rejectTicket: (ticketId, reason) => execOp('ticket', ticketId, 'reject', { reason }),
  reworkFromAudit: (auditTaskId, note = '') => execOp('task', auditTaskId, 'audit_rework', note ? { note } : {}),
  unarchiveTask: (taskId) => execOp('task', taskId, 'unarchive'),
  removeTask: (taskId) => execOp('task', taskId, 'remove'),
  closeTask: (taskId, actor = 'user', note = '') => execOp('task', taskId, 'close', { actor: actor || 'user', note }),
  stopTask: (taskId) => execOp('task', taskId, 'stop'),
  stopAllReasoning: (reason = 'global-emergency-brake') => execOp('runtime', 'global', 'stop_all', { reason }),
  resumeAllReasoning: () => execOp('runtime', 'global', 'resume_all'),
  stopAgent: (agentKey, reason = 'agent-cascade-stop') => execOp('runtime', agentKey, 'stop_agent', { agentKey, reason }),
  setProjectPaused: (projectId, paused) => execOp('project', projectId, 'pause', { paused: Boolean(paused) }),
  setAgentPaused: (agentKey, paused) => execOp('agent', agentKey, 'pause', { paused: Boolean(paused) }),
  resumeTask: (taskId) => execOp('task', taskId, 'resume'),
  reopenTask: (taskId) => execOp('task', taskId, 'reopen'),
  startTask: (taskId) => execOp('task', taskId, 'resume'),
  getTaskDetail: (taskId, detailId) => execQuery('task', 'detail', { taskId, detailId }).catch(() => null),
  searchArchivedTasks: (q, agentKey) => execQuery('task', 'archived', { q: q || '', ...(agentKey ? { agentKey } : {}) }).catch(() => ({ tasks: [] })),
  setAgentRuntime: (agentKey, live) => execOp('agent', agentKey, 'runtime', { live }),
  rerunSession: (agentKey, seq, input) => execOp('agent', agentKey, 'session_rerun', { seq, input }),
  removeSessionSeq: (agentKey, seq) => execOp('agent', agentKey, 'session_remove', { seq }),
  forkSessionSeq: (agentKey, seq) => execOp('agent', agentKey, 'session_fork', { seq }),
  approveTask: (taskId, decision, note) => execOp('task', taskId, 'approve', { decision, note }),
  addBoardTodo: (agentKey, item) => execOp('agent', agentKey, 'add_board', { item }),
  addTicket: (agentKey, payload) => execOp(
    'agent',
    agentKey,
    'add_ticket',
    (payload && typeof payload === 'object') ? payload : { ticket: String(payload || '') },
  ),
  sendComm: (agentKey, toAgentKey, subject, body) => execOp('agent', agentKey, 'comm', { toAgentKey, subject, body }),
  addAllowedPath: (agentKey, path) => execOp('agent', agentKey, 'add_path', { path }),
  setRuntimeMode: (mode) => execOp('runtime', 'global', 'set_mode', { mode }),
  sendChat: (payload) => post('/api/chat', payload),
  getChatQueue: (agentKey) => execQuery('chat', 'queue', agentKey ? { agentKey } : {}),
  editChatQueueItem: (id, text) => execOp('chat_queue', id, 'edit', { text }),
  deleteChatQueueItem: (id) => execOp('chat_queue', id, 'delete'),
  mergeChatQueueItems: (agentKey, ids = [], text = null) => execOp('chat_queue', agentKey || 'global', 'merge', { agentKey, ids, ...(text ? { text } : {}) }),
  steerChatQueueItem: (id) => execOp('chat_queue', id, 'steer'),
  listPatrolJobs: (projectId) => execQuery('patrol', 'jobs', projectId ? { projectId } : {}),
  createPatrolJob: (payload) => execOp('patrol', 'new', 'create', payload || {}),
  updatePatrolJob: (id, payload) => execOp('patrol', id, 'update', payload || {}),
  deletePatrolJob: (id) => execOp('patrol', id, 'delete'),
  triggerPatrolJob: (id) => execOp('patrol', id, 'trigger'),
  getQqbotStatus: () => execQuery('qqbot', 'status'),
  startQqbotQr: () => execOp('qqbot', 'global', 'qr_start'),
  cancelQqbotQr: () => execOp('qqbot', 'global', 'qr_cancel'),
  generateQqbotPairCode: () => execOp('qqbot', 'global', 'pair_code'),
  startQqbotGateway: () => execOp('qqbot', 'global', 'gateway_start'),
  stopQqbotGateway: () => execOp('qqbot', 'global', 'gateway_stop'),
  selectQqbot: (appId) => execOp('qqbot', appId, 'select_bot', { appId }),
  removeQqbot: (appId) => execOp('qqbot', appId, 'remove_bot', { appId }),
  sendQqbotMessage: (payload) => post('/api/qqbot/send', payload || {}),
  getSystemMetrics: () => requestJson('/api/system/metrics'),
  updateSystemPowerMode: (cfg, nodeId = null, isSelf = true) => {
    const opts = {
      method: 'PUT',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify(cfg),
    };
    if (nodeId && !isSelf) {
      const proxyBase = [getDaemonBaseUrl(), 'api', 'nodes', encodeURIComponent(nodeId), 'proxy'].join('/');
      return createNodeClient(proxyBase, null).requestJson('/api/system/power-mode', opts);
    }
    return requestJson('/api/system/power-mode', opts);
  },
  getNodesMetrics: () => anchorRequestJson('/api/nodes/metrics'),
  getProvidersHealth: () => requestJson('/api/providers/health'),
  probeProvidersHealth: (providerId = null) => execOp('provider', providerId || 'all', 'health_probe', providerId ? { providerId } : {}),
  listDesigns: (projectId = '') => execQuery('design', 'list', projectId ? { projectId } : {}),
  createDesign: (payload) => execOp('design', 'new', 'create', payload || {}),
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
  updateDesignParticipants: (designId, participants) => execOp('design', designId, 'update_participants', { participants }),
};
