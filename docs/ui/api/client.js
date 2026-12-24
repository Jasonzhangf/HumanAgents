/**
 * API layer: sole owner of the daemon endpoint, token, and shared HTTP client configuration.
 * Compiles domain mutations (`POST /api/op/{resource}/{id}`), read views (`GET /api/query/{resource}/{view}`),
 * stateless REST routes, and ETag-cached read routes strictly from declarative specification tables.
 */

import {
  clearRemoteAuthNotice,
  reportRemoteAuthFailure,
} from '../operators/remote-auth-guard.js';

const DAEMON_URL_STORAGE_KEY = 'ha.daemonBaseUrl';
const DAEMON_TOKEN_STORAGE_KEY = 'ha.daemonToken';
const CHAT_CACHE_STORAGE_PREFIX = 'ha.chatCache.v1.';
let activeRouteBaseUrl = '';
let activeNavReadController = typeof AbortController !== 'undefined' ? new AbortController() : null;

const chatHistoryCache = new Map();
const tasksEtagCache = new Map();

export function isAbortError(err) {
  return Boolean(
    err && (
      err.name === 'AbortError'
      || err.code === 'ABORT_ERR'
      || err.code === 20
      || err.aborted === true
    ),
  );
}

export function abortInFlightNavigationReads() {
  if (activeNavReadController) {
    try {
      activeNavReadController.abort();
    } catch {}
  }
  activeNavReadController = typeof AbortController !== 'undefined' ? new AbortController() : null;
}

export function getNavigationReadSignal() {
  return activeNavReadController ? activeNavReadController.signal : undefined;
}

function loadPersistedChatCache(cacheKey) {
  if (chatHistoryCache.has(cacheKey)) return chatHistoryCache.get(cacheKey);
  if (typeof window === 'undefined' || !window.sessionStorage) return null;
  try {
    const raw = window.sessionStorage.getItem(`${CHAT_CACHE_STORAGE_PREFIX}${cacheKey}`);
    if (!raw) return null;
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed?.messages)) return null;
    const msgMap = new Map();
    for (const m of parsed.messages) {
      if (m && Number.isFinite(Number(m.seq))) msgMap.set(Number(m.seq), m);
    }
    const entry = {
      etag: parsed.etag || '',
      latestSeq: Number(parsed.latestSeq || 0),
      oldestSeq: Number(parsed.oldestSeq || 0),
      hasMoreBefore: Boolean(parsed.hasMoreBefore),
      sessionBoundaryTs: parsed.sessionBoundaryTs || null,
      msgMap,
      tasks: Array.isArray(parsed.tasks) ? parsed.tasks : [],
    };
    chatHistoryCache.set(cacheKey, entry);
    return entry;
  } catch {
    return null;
  }
}

function clearPersistedChatCache(agentKey = null) {
  const baseKey = activeRouteBaseUrl || getDaemonBaseUrl() || 'local';
  if (agentKey) {
    const cacheKey = `${baseKey}::${agentKey}`;
    chatHistoryCache.delete(cacheKey);
    if (typeof window !== 'undefined' && window.sessionStorage) {
      try {
        window.sessionStorage.removeItem(`${CHAT_CACHE_STORAGE_PREFIX}${cacheKey}`);
      } catch {}
    }
    return;
  }
  chatHistoryCache.clear();
  if (typeof window !== 'undefined' && window.sessionStorage) {
    try {
      const keysToDrop = [];
      for (let i = 0; i < window.sessionStorage.length; i++) {
        const k = window.sessionStorage.key(i);
        if (k && k.startsWith(CHAT_CACHE_STORAGE_PREFIX)) keysToDrop.push(k);
      }
      for (const k of keysToDrop) window.sessionStorage.removeItem(k);
    } catch {}
  }
}

export function invalidateChatCache(agentKey = null) {
  clearPersistedChatCache(agentKey);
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
        oldestSeq: entry.oldestSeq || 0,
        hasMoreBefore: Boolean(entry.hasMoreBefore),
        sessionBoundaryTs: entry.sessionBoundaryTs || null,
        messages: ordered,
        tasks: entry.tasks || [],
      }),
    );
  } catch {}
}

function normalizeBaseUrl(raw) {
  return String(raw || '').trim().replace(/\/+$/, '');
}

export function setActiveRouteBaseUrl(url) {
  activeRouteBaseUrl = normalizeBaseUrl(url);
  return activeRouteBaseUrl;
}

function normalizeBootstrapEndpoint(raw) {
  const clean = normalizeBaseUrl(raw);
  if (!clean) return '';
  return /^https?:\/\//i.test(clean) ? clean : `http://${clean}`;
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
      // Native shells own the active endpoint; a stale persisted web value must never
      // override a freshly injected bootstrap endpoint.
      const bootEp = normalizeBootstrapEndpoint(window.__HA_CLIENT_BOOTSTRAP__?.activeEndpoint);
      if (bootEp) return bootEp;
      const saved = normalizeBaseUrl(window.localStorage?.getItem(DAEMON_URL_STORAGE_KEY));
      if (saved) return saved;
    } catch {}
  }
  return '';
}

/**
 * Resolve the persisted daemon base for boot. Native bootstrap wins; for a plain web
 * page, a stale cross-origin `ha.daemonBaseUrl` is probed quickly and dropped when
 * unreachable so the page falls back to its own same-origin daemon.
 */
export async function resolveReachableDaemonBase() {
  if (typeof window === 'undefined') return '';
  const params = (() => { try { return new URLSearchParams(window.location.search || ''); } catch { return null; } })();
  if (params?.has('daemon')) return getDaemonBaseUrl();
  const bootEp = normalizeBootstrapEndpoint(window.__HA_CLIENT_BOOTSTRAP__?.activeEndpoint);
  if (bootEp) {
    try { window.localStorage?.setItem(DAEMON_URL_STORAGE_KEY, bootEp); } catch {}
    return bootEp;
  }
  const saved = normalizeBaseUrl(window.localStorage?.getItem(DAEMON_URL_STORAGE_KEY));
  if (!saved) return '';
  let pageOrigin = '';
  try { pageOrigin = normalizeBaseUrl(window.location.origin); } catch {}
  if (!pageOrigin || saved === pageOrigin) return saved;
  let reachable = false;
  const controller = typeof AbortController !== 'undefined' ? new AbortController() : null;
  const timer = controller ? setTimeout(() => controller.abort(), 1600) : null;
  try {
    const res = await fetch(`${saved}/api/meta`, {
      cache: 'no-store',
      ...(controller ? { signal: controller.signal } : {}),
    });
    reachable = Boolean(res?.ok);
  } catch {
    reachable = false;
  } finally {
    if (timer) clearTimeout(timer);
  }
  if (reachable) return saved;
  if (/^https?:$/.test(window.location.protocol)) {
    setDaemonBaseUrl('');
    return '';
  }
  return saved;
}

export function setDaemonBaseUrl(url) {
  const clean = normalizeBaseUrl(url);
  if (typeof window !== 'undefined') {
    try {
      if (!clean || clean === 'local') window.localStorage?.removeItem(DAEMON_URL_STORAGE_KEY);
      else window.localStorage?.setItem(DAEMON_URL_STORAGE_KEY, clean);
    } catch {}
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
    } catch {}
  }
  return clean;
}

export function buildDaemonUrl(path, explicitBaseUrl = null) {
  const base = explicitBaseUrl !== null
    ? normalizeBaseUrl(explicitBaseUrl)
    : (activeRouteBaseUrl || getDaemonBaseUrl());
  if (!base || /^https?:\/\//i.test(path)) return path;
  return `${base}${path.startsWith('/') ? path : `/${path}`}`;
}

async function parseGuardedApiResponse(res, resolvedUrl, clearOnSuccess = true) {
  const contentType = res.headers?.get('content-type') || '';
  if (
    res.type === 'opaqueredirect'
    || (contentType.toLowerCase().includes('text/html') && resolvedUrl.includes('/api/'))
  ) {
    const err = new Error(`远端返回了登录/HTML 页面而非 JSON（HTTP ${res.status}）`);
    err.status = res.status;
    err.code = 'REMOTE_AUTH_REDIRECT';
    reportRemoteAuthFailure({ status: res.status, contentType, redirected: res.redirected, responseType: res.type, error: err, url: resolvedUrl });
    throw err;
  }
  const data = await res.json().catch(() => ({}));
  if (!res.ok) {
    const err = new Error(data.error || `HTTP ${res.status}`);
    err.status = res.status;
    err.data = data;
    reportRemoteAuthFailure({ status: res.status, contentType, redirected: res.redirected, responseType: res.type, error: err, url: resolvedUrl });
    throw err;
  }
  if (clearOnSuccess) clearRemoteAuthNotice();
  return data;
}

async function fetchWithEtag(path, etag = '', signal = undefined) {
  const resolvedUrl = buildDaemonUrl(path);
  const tok = getDaemonToken();
  const headers = { ...(tok ? { Authorization: `Bearer ${tok}` } : {}), ...(etag ? { 'If-None-Match': etag } : {}) };
  const effectiveSignal = signal !== undefined ? signal : getNavigationReadSignal();
  let res;
  try {
    res = await fetch(resolvedUrl, effectiveSignal ? { headers, signal: effectiveSignal } : { headers });
  } catch (err) {
    if (!isAbortError(err)) reportRemoteAuthFailure({ error: err, url: resolvedUrl });
    throw err;
  }
  if (res.status === 304) {
    clearRemoteAuthNotice();
    return { notModified: true, etag: res.headers.get('etag') || etag, data: null };
  }
  const data = await parseGuardedApiResponse(res, resolvedUrl, true);
  return { notModified: false, etag: res.headers.get('etag') || '', data };
}

export function createNodeClient(baseUrl = null, token = null) {
  const req = async (url, options = {}) => {
    const resolvedUrl = buildDaemonUrl(url, baseUrl);
    const tok = token !== null ? String(token || '').trim() : getDaemonToken();
    const { persistentRead = false, otaProbe = false, timeoutMs: explicitTimeoutMs = 0, ...fetchOptions } = options;
    const method = String(fetchOptions.method || 'GET').toUpperCase();
    const navSignal = (!persistentRead && (method === 'GET' || method === 'HEAD') && !fetchOptions.signal)
      ? getNavigationReadSignal()
      : undefined;
    const timeoutMs = Number(explicitTimeoutMs) > 0
      ? Number(explicitTimeoutMs)
      : ((method === 'GET' || method === 'HEAD') && !fetchOptions.signal && !navSignal ? 12000 : 0);
    let timeoutController = null;
    let timeoutTimer = null;
    if (timeoutMs > 0 && !fetchOptions.signal) {
      timeoutController = typeof AbortController !== 'undefined' ? new AbortController() : null;
      if (timeoutController) timeoutTimer = setTimeout(() => timeoutController.abort(), timeoutMs);
    }
    const headers = { ...(fetchOptions.headers || {}) };
    if (typeof fetchOptions.body === 'string' && !headers['content-type'] && !headers['Content-Type']) {
      headers['content-type'] = 'application/json';
    }
    if (tok && !headers.Authorization && !headers.authorization) {
      headers.Authorization = `Bearer ${tok}`;
    }
    let res;
    try {
      res = await fetch(resolvedUrl, {
        ...fetchOptions,
        ...(navSignal ? { signal: navSignal } : {}),
        ...(timeoutController ? { signal: timeoutController.signal } : {}),
        headers,
      });
    } catch (err) {
      // A dropped connection during an OTA restart is expected, not a login prompt.
      if (!otaProbe && !isAbortError(err)) reportRemoteAuthFailure({ error: err, url: resolvedUrl });
      throw err;
    } finally {
      if (timeoutTimer) clearTimeout(timeoutTimer);
    }
    return parseGuardedApiResponse(res, resolvedUrl, baseUrl === null);
  };
  return {
    requestJson: req,
    getDaemonMeta: () => req('/api/meta', { persistentRead: true }).catch(() => null),
    acpCall: (method, params = {}) => req('/acp', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ jsonrpc: '2.0', id: Date.now(), method, params }),
    }),
  };
}

const defaultNode = createNodeClient(null, null);
const requestJson = (url, options = {}) => defaultNode.requestJson(url, options);
const anchorRequestJson = (url, options = {}) => createNodeClient(getDaemonBaseUrl(), null).requestJson(url, options);
const post = (url, body) => requestJson(url, body === undefined ? { method: 'POST' } : { method: 'POST', body: JSON.stringify(body) });

function encodeQueryString(params = {}) {
  const qs = new URLSearchParams();
  for (const [k, v] of Object.entries(params || {})) {
    if (v !== undefined && v !== null && String(v).trim() !== '') qs.set(k, String(v).trim());
  }
  return qs.toString();
}

function buildQueryPath(resource, view, params = {}) {
  const q = encodeQueryString(params);
  const base = `/api/query/${encodeURIComponent(resource)}/${encodeURIComponent(view)}`;
  return q ? `${base}?${q}` : base;
}

const execOpWith = (reqFn, resource, id, op, params = {}, options = {}) => reqFn(
  `/api/op/${encodeURIComponent(resource)}/${encodeURIComponent(id)}`,
  { method: 'POST', body: JSON.stringify({ op, ...params }), ...options },
);
const execOp = (resource, id, op, params = {}, options = {}) => execOpWith(requestJson, resource, id, op, params, options);
const anchorExecOp = (resource, id, op, params = {}, options = {}) => execOpWith(anchorRequestJson, resource, id, op, params, options);
const execQuery = (resource, view, params = {}) => requestJson(buildQueryPath(resource, view, params));
const anchorExecQuery = (resource, view, params = {}) => anchorRequestJson(buildQueryPath(resource, view, params));

// [methodName, resource, idOrFn, op, bodyMapper?, anchorOrOpts?]
const idArg = (id) => id;
const NO_FALLBACK = Symbol('no_fallback');
const API_OP_METHOD_TABLE = [
  ['updateNodeNickname', 'node', idArg, 'update_nickname', (_id, nickname) => ({ nickname: String(nickname || '') }), true],
  ['saveSecurityVaultEntry', 'vault', idArg, 'save', (_k, payload) => payload || {}, true],
  ['deleteSecurityVaultEntry', 'vault', idArg, 'delete', null, true],
  ['setPlaygroundDir', 'config', 'global', 'set_playground', (playgroundDir) => ({ playgroundDir })],
  ['activateDaemonPermission', 'daemon', idArg, 'permission_activate', (id) => ({ id })],
  ['completeDaemonPermissionsSetup', 'daemon', 'local', 'permissions_complete'],
  ['restartDaemon', 'daemon', 'local', 'restart'],
  ['applyDaemonUpdateAndRestart', 'daemon', 'local', 'apply_update_restart', (expectedReleaseId) => ({ expectedReleaseId }), { timeoutMs: 30000 }],
  ['upsertProvider', 'provider', (entry) => entry?.id || 'pool', 'upsert', (entry) => entry || {}],
  ['updateProviderDefaults', 'provider', 'defaults', 'set_defaults', (payload) => payload || {}],
  ['deleteProvider', 'provider', idArg, 'delete'],
  ['startProviderOAuth', 'provider', idArg, 'oauth_start'],
  ['importLocalCodexOAuth', 'provider', idArg, 'oauth_import_local'],
  ['disconnectProviderOAuth', 'provider', idArg, 'oauth_disconnect'],
  ['discoverProviderModels', 'provider', 'pool', 'discover_models', (payload) => payload || {}],
  ['probeProvider', 'provider', 'pool', 'probe', (payload) => payload || {}],
  ['probeProvidersHealth', 'provider', (pid = null) => pid || 'all', 'health_probe', (pid = null) => (pid ? { providerId: pid } : {})],
  ['addKnownCachePattern', 'stats', 'cache', 'add_cache_pattern', (scope, targetKey, reason = '') => ({ scope, targetKey, reason })],
  ['removeKnownCachePattern', 'stats', idArg, 'remove_cache_pattern'],
  ['promoteClusterCeo', 'cluster', 'local', 'promote'],
  ['updateConnectionRoutePolicy', 'connection_route', 'global', 'update_policy', (payload) => payload || {}],
  ['probeConnectionRoute', 'connection_route', (payload) => payload?.nodeId || 'global', 'probe', (payload) => payload || {}],
  ['ztermLogin', 'zterm', 'global', 'login', (payload) => payload || {}],
  ['ztermLogout', 'zterm', 'global', 'logout'],
  ['deliverFileToMobile', 'zterm', 'global', 'deliver', (payload) => ({ target: 'mobile', ...(payload || {}) })],
  ['pullZtermFileHubItem', 'zterm', 'global', 'hub_pull', (payload) => payload || {}],
  ['ztermExec', 'zterm', 'global', 'exec', (payload) => payload || {}],
  ['createWorkspace', 'workspace', 'new', 'create', (name, cwd, machineId = null, machineName = null) => ({
    name,
    cwd,
    ...(machineId && machineId !== 'local' ? { machineId, machineName: machineName || machineId } : {}),
  })],
  ['updateWorkspace', 'workspace', idArg, 'update', (_wsId, payload) => payload || {}],
  ['deleteWorkspace', 'workspace', idArg, 'delete', (_id, opts = {}) => (opts?.force ? { force: true } : {})],
  ['createProject', 'workspace', idArg, 'create_project', (_wsId, name) => ({ name })],
  ['updateProject', 'project', idArg, 'update', (_projId, payload) => payload || {}],
  ['deleteProject', 'project', idArg, 'delete'],
  ['postProjectSwarmBoard', 'project', idArg, 'swarm_post', (_projectId, payload) => payload || {}],
  ['auditProjectDeadUpstream', 'project', idArg, 'audit_dead_upstream', (_projectId, payload = {}) => payload || {}],
  ['setProjectPaused', 'project', idArg, 'pause', (_id, paused) => ({ paused: Boolean(paused) })],
  ['auditApprovalTask', 'task', idArg, 'approval_audit'],
  ['resolveApprovalInbox', 'approval_inbox', 'batch', 'resolve', (items, actor = 'human') => ({ items, actor })],
  ['addAgentPath', 'agent', idArg, 'add_path', (_k, path) => ({ path })],
  ['addAllowedPath', 'agent', idArg, 'add_path', (_k, path) => ({ path })],
  ['removeAgentPath', 'agent', idArg, 'remove_path', (_k, path) => ({ path })],
  ['setAgentPaused', 'agent', idArg, 'pause', (_k, paused) => ({ paused: Boolean(paused) })],
  ['setAgentRuntime', 'agent', idArg, 'runtime', (_k, live) => ({ live })],
  ['rerunSession', 'agent', idArg, 'session_rerun', (_k, seq, input, providerId = '', images = [], agentMode = '') => ({
    seq,
    input,
    ...(providerId ? { providerId } : {}),
    ...(Array.isArray(images) && images.length > 0 ? { images } : {}),
    ...(agentMode ? { agentMode } : {}),
  })],
  ['removeSessionSeq', 'agent', idArg, 'session_remove', (_k, seq) => ({ seq })],
  ['forkSessionSeq', 'agent', idArg, 'session_fork', (_k, seq) => ({ seq })],
  ['addBoardTodo', 'agent', idArg, 'add_board', (_k, item) => ({ item })],
  ['addTicket', 'agent', idArg, 'add_ticket', (_k, payload) => ((payload && typeof payload === 'object') ? payload : { ticket: String(payload || '') })],
  ['sendComm', 'agent', idArg, 'comm', (_k, toAgentKey, subject, body) => ({ toAgentKey, subject, body })],
  ['approveMemory', 'memory', idArg, 'approve'],
  ['removeMemory', 'memory', idArg, 'remove'],
  ['reviseMemory', 'memory', idArg, 'revise', (_id, comment) => ({ comment })],
  ['reviewMemory', 'memory', idArg, 'review', (_id, autoReject = false) => ({ autoReject: Boolean(autoReject) })],
  ['runMemoryReconcile', 'memory', (pid) => pid || 'global', 'reconcile_run', (pid) => (pid ? { projectId: pid } : {})],
  ['flushMemoryRejectionReflection', 'memory', 'global', 'flush_rejection_reflection', null, { fallback: null }],
  ['resolveMemoryReconcileConflict', 'memory_conflict', idArg, 'resolve', (_id, action, note = '') => ({ action, note })],
  ['createBug', 'bug', 'new', 'create', (payload) => payload || {}],
  ['reopenBug', 'bug', idArg, 'reopen', (_id, reason, evidence = '') => ({ reason, evidence })],
  ['auditBug', 'bug', idArg, 'review', (_id, focus = '') => (focus ? { focus } : {})],
  ['updateBug', 'bug', idArg, 'update', (_id, payload) => payload || {}],
  ['dispatchBugOp', 'bug', idArg, 'dispatch_ticket'],
  ['dispatchBugs', 'bug', 'batch', 'dispatch_batch', (bugIds) => ({ bugIds: Array.isArray(bugIds) ? bugIds : [bugIds] })],
  ['openFileInSystem', 'fs', 'local', 'open', (path, cwd = '', reveal = false) => ({ path, cwd, ...(reveal ? { reveal: true } : {}) })],
  ['inspectStalledTask', 'task', idArg, 'inspect_stall', (_id, target = 'superior') => ({ target })],
  ['editCheckpoint', 'task', idArg, 'checkpoint_edit', (_tid, ckptId, payload) => ({ ckptId, ...(payload || {}) })],
  ['removeCheckpoint', 'task', idArg, 'checkpoint_remove', (_tid, ckptId) => ({ ckptId })],
  ['archiveTask', 'task', idArg, 'archive'],
  ['unarchiveTask', 'task', idArg, 'unarchive'],
  ['removeTask', 'task', idArg, 'remove'],
  ['closeTask', 'task', idArg, 'close', (_tid, actor = 'user', note = '') => ({ actor: actor || 'user', note })],
  ['stopTask', 'task', idArg, 'stop'],
  ['resumeTask', 'task', idArg, 'resume'],
  ['startTask', 'task', idArg, 'resume'],
  ['reopenTask', 'task', idArg, 'reopen'],
  ['approveTask', 'task', idArg, 'approve', (_tid, decision, note) => ({ decision, note })],
  ['auditTask', 'task', idArg, 'audit', (_tid, focus = '') => (focus ? { focus } : {})],
  ['switchTaskModel', 'task', idArg, 'switch_model', (_tid, payload) => payload || {}],
  ['reworkFromAudit', 'task', idArg, 'audit_rework', (_tid, note = '') => (note ? { note } : {})],
  ['batchReviewTasks', 'task', 'batch', 'batch_review', (taskIds, focus = '') => ({ taskIds: Array.isArray(taskIds) ? taskIds : [taskIds], ...(focus ? { focus } : {}) })],
  ['auditTicket', 'ticket', idArg, 'audit', (_id, focus = '') => (focus ? { focus } : {})],
  ['triageTicket', 'ticket', idArg, 'triage', (_id, note = '') => (note ? { note } : {})],
  ['resolveTicket', 'ticket', idArg, 'resolve', (_id, resolution) => ({ resolution })],
  ['rejectTicket', 'ticket', idArg, 'reject', (_id, reason) => ({ reason })],
  ['stopAllReasoning', 'runtime', 'global', 'stop_all', (reason = 'global-emergency-brake') => ({ reason })],
  ['resumeAllReasoning', 'runtime', 'global', 'resume_all'],
  ['stopAgent', 'runtime', idArg, 'stop_agent', (agentKey, reason = 'agent-cascade-stop') => ({ agentKey, reason })],
  ['stopIntake', 'runtime', idArg, 'stop_intake', (requestId, reason = 'intake-card-stop') => ({ requestId, reason })],
  ['setRuntimeMode', 'runtime', 'global', 'set_mode', (mode) => ({ mode })],
  ['setBusyInputMode', 'runtime', 'global', 'set_busy_input_mode', (mode) => ({ mode })],
  ['setMemoryAuditTriggerMode', 'runtime', 'global', 'set_memory_audit_trigger_mode', (mode) => ({ mode })],
  ['resolveStartupGate', 'runtime', 'global', 'resolve_startup_gate', (allowInference) => ({ allowInference: Boolean(allowInference) }), { timeoutMs: 8000 }],
  ['editChatQueueItem', 'chat_queue', idArg, 'edit', (_id, text) => ({ text })],
  ['deleteChatQueueItem', 'chat_queue', idArg, 'delete'],
  ['mergeChatQueueItems', 'chat_queue', (ak) => ak || 'global', 'merge', (agentKey, ids = [], text = null) => ({ agentKey, ids, ...(text ? { text } : {}) })],
  ['steerChatQueueItem', 'chat_queue', idArg, 'steer'],
  ['createPatrolJob', 'patrol', 'new', 'create', (payload) => payload || {}],
  ['updatePatrolJob', 'patrol', idArg, 'update', (_id, payload) => payload || {}],
  ['deletePatrolJob', 'patrol', idArg, 'delete'],
  ['triggerPatrolJob', 'patrol', idArg, 'trigger'],
  ['startQqbotQr', 'qqbot', 'global', 'qr_start'],
  ['cancelQqbotQr', 'qqbot', 'global', 'qr_cancel'],
  ['generateQqbotPairCode', 'qqbot', 'global', 'pair_code'],
  ['startQqbotGateway', 'qqbot', 'global', 'gateway_start'],
  ['stopQqbotGateway', 'qqbot', 'global', 'gateway_stop'],
  ['selectQqbot', 'qqbot', idArg, 'select_bot', (appId) => ({ appId })],
  ['removeQqbot', 'qqbot', idArg, 'remove_bot', (appId) => ({ appId })],
  ['sendQqbotMessage', 'qqbot', 'global', 'send', (payload) => payload || {}],
  ['createDesign', 'design', 'new', 'create', (payload) => payload || {}],
  ['deleteDesign', 'design', idArg, 'delete'],
  ['interjectDesign', 'design', idArg, 'interject', (_id, content) => ({ content })],
  ['continueDesign', 'design', idArg, 'continue', (_id, extraRounds = 3, guidance = '') => ({ extraRounds, guidance: guidance || null })],
  ['stopDesign', 'design', idArg, 'stop'],
  ['finalizeDesign', 'design', idArg, 'finalize'],
  ['deliverDesignToBug', 'design', idArg, 'deliver_bug', (_id, kind = 'feature', severity = null) => ({ kind, ...(severity ? { severity } : {}) })],
  ['updateDesignParticipants', 'design', idArg, 'update_participants', (_id, participants) => ({ participants })],
  ['updateSystemPowerMode', 'system', 'local', 'set_power_mode', (cfg) => cfg || {}, {
    resolveOpRunner: (_cfg, nodeId = null, isSelf = true) => {
      if (nodeId && !isSelf) {
        const proxyBase = [getDaemonBaseUrl(), 'api', 'nodes', encodeURIComponent(nodeId), 'proxy'].join('/');
        const remoteReq = createNodeClient(proxyBase, null).requestJson;
        return (resource, id, op, params = {}, options = {}) => execOpWith(remoteReq, resource, id, op, params, options);
      }
      return execOp;
    },
  }],
  ['uploadInboundFile', 'system', 'local', 'upload_inbound_file', (payload) => payload || {}],
  ['createAgentSession', 'agent', idArg, 'session_create', (_id, opts = {}) => ({ ...(opts?.title ? { title: opts.title } : {}), ...(opts?.kind ? { kind: opts.kind } : {}) })],
  ['selectAgentSession', 'agent', idArg, 'session_select', (_id, sessionId) => ({ sessionId })],
  ['renameAgentSession', 'agent', idArg, 'session_rename', (_id, sessionId, title) => ({ sessionId, title })],
  ['archiveAgentSession', 'agent', idArg, 'session_archive', (_id, sessionId) => ({ sessionId })],
];

// [methodName, resource, view, queryMapper?, fallbackValue?, anchor?]
const API_QUERY_METHOD_TABLE = [
  ['getSecurityVault', 'vault', 'list', null, null, true],
  ['getStartupGate', 'runtime', 'startup_gate', null, null],
  ['getClusterStatus', 'cluster', 'status', null, null],
  ['getConnectionRouteStatus', 'connection_route', 'status', (nodeId) => (nodeId ? { nodeId } : {}), null],
  ['getDaemonPermissions', 'daemon', 'permissions', null, null],
  ['getProviderQuota', 'provider', 'quota', (id, refresh = false) => ({ id, ...(refresh ? { refresh: '1' } : {}) }), NO_FALLBACK],
  ['listDirs', 'fs', 'dirs', (dirPath, opts = {}) => ({ ...(dirPath ? { path: dirPath } : {}), ...(opts?.includeFiles ? { includeFiles: 'true' } : {}) }), NO_FALLBACK],
  ['getZTermStatus', 'zterm', 'status', null, NO_FALLBACK],
  ['getZTermMachines', 'zterm', 'machines', null, NO_FALLBACK],
  ['getZtermTargets', 'zterm', 'targets', null, () => ({ ok: false, daemonAvailable: false, targets: [], mobileTargets: [] })],
  ['getZtermDeliveries', 'zterm', 'deliveries', null, () => ({ ok: false, deliveries: [] })],
  ['getZtermFileHub', 'zterm', 'file_hub', null, () => ({ ok: false, items: [] })],
  ['getZTermSessions', 'zterm', 'sessions', (device) => ({ device }), NO_FALLBACK],
  ['getProjectOverview', 'project', 'overview', (projId) => ({ id: projId }), NO_FALLBACK],
  ['getProjectCenter', 'project', 'center', (projectId, opts = {}) => ({
    id: projectId,
    ...(opts?.rootTaskId ? { rootTaskId: opts.rootTaskId } : {}),
    ...(opts?.viewerAgentKey ? { viewerAgentKey: opts.viewerAgentKey } : {}),
    ...(opts?.section ? { section: opts.section } : {}),
    ...(opts?.sinceVersion ? { sinceVersion: opts.sinceVersion } : {}),
    ...(Number.isFinite(Number(opts?.historyLimit)) ? { historyLimit: Number(opts.historyLimit) } : {}),
    ...(Number.isFinite(Number(opts?.historyOffset)) && Number(opts.historyOffset) > 0 ? { historyOffset: Number(opts.historyOffset) } : {}),
    ...(Number.isFinite(Number(opts?.doneLimit)) ? { doneLimit: Number(opts.doneLimit) } : {}),
    ...(Number.isFinite(Number(opts?.doneOffset)) && Number(opts.doneOffset) > 0 ? { doneOffset: Number(opts.doneOffset) } : {}),
    ...(Number.isFinite(Number(opts?.deliverablesLimit)) ? { deliverablesLimit: Number(opts.deliverablesLimit) } : {}),
  }), NO_FALLBACK],
  ['getMemoryStored', 'memory', 'stored', (projectId) => (projectId ? { projectId } : {}), () => ({ items: [], grouped: [], total: 0 })],
  ['getMemoryReconcile', 'memory', 'reconcile', (projectId) => (projectId ? { projectId } : {}), () => ({ ok: false, latestRun: null, openCount: 0, conflicts: [] })],
  ['readFile', 'fs', 'read', (path, cwd = '') => ({ path, ...(cwd ? { cwd } : {}) }), NO_FALLBACK],
  ['searchCheckpoints', 'checkpoint', 'search', (params) => params || {}, () => ({ checkpoints: [] })],
  ['getTaskDetail', 'task', 'detail', (taskId, detailId) => ({ taskId, detailId }), null],
  ['searchArchivedTasks', 'task', 'archived', (q, agentKey) => ({ q: q || '', ...(agentKey ? { agentKey } : {}) }), () => ({ tasks: [] })],
  ['getAgentSessions', 'agent', 'sessions', (opts = {}) => ({
    ...(opts?.agentKey ? { agentKey: opts.agentKey } : {}),
    ...(opts?.projectId ? { projectId: opts.projectId } : {}),
    ...(opts?.includeArchived ? { includeArchived: 'true' } : {}),
    ...(Number.isFinite(Number(opts?.limit)) ? { limit: Number(opts.limit) } : {}),
  }), () => ({ ok: false, sessions: [], byAgent: {} })],
  ['getChatQueue', 'chat', 'queue', (agentKey, sessionId = null) => ({
    ...(agentKey ? { agentKey } : {}),
    ...(sessionId ? { sessionId } : {}),
  }), NO_FALLBACK],
  ['listPatrolJobs', 'patrol', 'jobs', (projectId) => (projectId ? { projectId } : {}), NO_FALLBACK],
  ['getQqbotStatus', 'qqbot', 'status', null, NO_FALLBACK],
  ['listDesigns', 'design', 'list', (projectId = '') => (projectId ? { projectId } : {}), NO_FALLBACK],
];

// Read views + conversational chat turn intake ONLY (zero domain mutations; all domain mutations live in API_OP_METHOD_TABLE).
// [methodName, verb, pathOrBuilder, payloadOrQueryMapper?, fallbackValue?, options?]
const API_REST_METHOD_TABLE = [
  ['getHealth', 'GET', '/api/health', null, null, { fetchOpts: { cache: 'no-store', persistentRead: true } }],
  ['getDaemonMeta', 'GET', '/api/meta', null, null, { fetchOpts: { persistentRead: true } }],
  ['getAnchorWorkspaces', 'GET', '/api/workspaces', null, NO_FALLBACK, { anchor: true, fetchOpts: { persistentRead: true } }],
  ['getAnchorSnapshot', 'GET', '/api/state/snapshot', ({ sinceVersion } = {}) => ({ sinceVersion }), NO_FALLBACK, { anchor: true }],
  ['getDaemonUpdateStatus', 'GET', '/api/daemon/update/status', null, null, { ota: true, fetchOpts: { persistentRead: true, cache: 'no-store' } }],
  ['getUiSchema', 'GET', '/api/system/ui-schema', null, null, { timeoutMs: 5000, fetchOpts: { persistentRead: true, timeoutMs: 5000 } }],
  ['getRuntimeStatus', 'GET', '/api/runtime/status?includeTasks=false'],
  ['getProviders', 'GET', '/api/providers', null, () => ({ pool: [], subagentDefaults: {} }), { fetchOpts: { persistentRead: true } }],
  ['getUsageStats', 'GET', '/api/stats/usage', (params = {}) => params],
  ['getWorkspaces', 'GET', '/api/workspaces'],
  ['getProjectSwarmBoard', 'GET', (projectId) => `/api/projects/${encodeURIComponent(projectId)}/swarm-board`, (_projectId, opts = {}) => ({
    ...(opts?.rootTaskId ? { rootTaskId: opts.rootTaskId } : {}),
    ...(opts?.since ? { since: opts.since } : {}),
    ...(opts?.limit ? { limit: opts.limit } : {}),
  })],
  ['getLiveness', 'GET', '/api/liveness', null, NO_FALLBACK, { ota: true }],
  ['getStateSnapshot', 'GET', '/api/state/snapshot', ({ sinceVersion = null, activeLimit = 150 } = {}) => ({
    ...(Number(sinceVersion) > 0 ? { sinceVersion: Number(sinceVersion) } : {}),
    ...(Number(activeLimit) > 0 ? { activeLimit: Number(activeLimit) } : {}),
  }), null],
  ['getTaskCompact', 'GET', (taskId) => `/api/tasks/${encodeURIComponent(taskId)}?view=compact`],
  ['getApprovalInbox', 'GET', '/api/approvals/inbox', null, () => ({ totalTickets: 0, totalItems: 0, projects: [], tickets: [] })],
  ['getAgentState', 'GET', (agentKey) => `/api/agents/${encodeURIComponent(agentKey)}/state`, (_k, opts = {}) => ({
    ...(Number.isFinite(Number(opts?.completedLimit)) ? { completedLimit: Number(opts.completedLimit) } : {}),
    ...(opts?.sinceVersion ? { sinceVersion: opts.sinceVersion } : {}),
    ...(Number.isFinite(Number(opts?.ticketsLimit)) ? { ticketsLimit: Number(opts.ticketsLimit) } : {}),
    ...(Number.isFinite(Number(opts?.ticketsOffset)) && Number(opts.ticketsOffset) > 0 ? { ticketsOffset: Number(opts.ticketsOffset) } : {}),
    ...(opts?.includeClosedTickets !== undefined ? { includeClosedTickets: opts.includeClosedTickets ? 'true' : 'false' } : {}),
    ...(opts?.includeInbox === false ? { includeInbox: 'false' } : {}),
    ...(opts?.includeTickets === false ? { includeTickets: 'false' } : {}),
  })],
  ['getAgentDebugContext', 'GET', (agentKey) => `/api/agents/${encodeURIComponent(agentKey)}/debug-context`, (_k, taskId, reqIndex = null) => ({
    ...(taskId ? { taskId } : {}),
    ...(reqIndex !== null && reqIndex !== undefined && Number.isInteger(Number(reqIndex)) ? { reqIndex: Number(reqIndex) } : {}),
  })],
  ['getTask', 'GET', (taskId) => `/api/tasks/${encodeURIComponent(taskId)}`],
  ['getTaskJournal', 'GET', (taskId) => `/api/tasks/${encodeURIComponent(taskId)}/journal`],
  ['getAgentPaths', 'GET', (agentKey) => `/api/agents/${encodeURIComponent(agentKey)}/paths`, null, () => ({ ok: false, primaryPath: null, allowedPaths: [] })],
  ['getMemoryPending', 'GET', '/api/memory/pending', (projOrOpts) => {
    if (projOrOpts && typeof projOrOpts === 'object') {
      return {
        ...(projOrOpts.projectId ? { projectId: projOrOpts.projectId } : {}),
        ...(projOrOpts.summaryOnly ? { summaryOnly: 'true' } : {}),
      };
    }
    return projOrOpts ? { projectId: projOrOpts } : {};
  }, () => ({ items: [], grouped: [] })],
  ['listBugs', 'GET', '/api/bugs', ({ projectId = '', q = '', kind = '', includeClosed = true, statusGroup = '', limit = 40, offset = 0 } = {}) => ({
    ...(projectId ? { projectId } : {}),
    ...(q ? { q } : {}),
    ...(kind ? { kind } : {}),
    includeClosed: includeClosed ? 'true' : 'false',
    ...(statusGroup ? { statusGroup } : {}),
    ...(Number(limit) > 0 ? { limit: Number(limit) } : {}),
    ...(Number(offset) > 0 ? { offset: Number(offset) } : {}),
  }), (err) => ({ ok: false, error: err?.message || 'failed', count: 0, total: 0, hasMore: false, bugs: [] })],
  ['sendChat', 'POST', '/api/chat', (payload) => payload],
  ['listMcpServers', 'GET', '/api/mcp/servers', (workspaceCwd = '') => (workspaceCwd ? { workspaceCwd } : {}), () => ({ ok: false, servers: [] })],
  ['listSkills', 'GET', '/api/skills', (params = {}) => params, () => ({ ok: false, skills: [] })],
  ['upsertMcpServer', 'PUT', (name) => `/api/mcp/servers/${encodeURIComponent(name)}`, (_name, cfg) => cfg],
  ['deleteMcpServer', 'DELETE', (name) => `/api/mcp/servers/${encodeURIComponent(name)}`],
  ['probeMcpServer', 'POST', (name, workspaceCwd = '') => `/api/mcp/servers/${encodeURIComponent(name)}/probe${workspaceCwd ? `?workspaceCwd=${encodeURIComponent(workspaceCwd)}` : ''}`, null],
  ['listMcpExternalCandidates', 'GET', '/api/mcp/external-candidates', (workspaceCwd = '') => (workspaceCwd ? { workspaceCwd } : {}), () => ({ ok: false, candidates: [], sources: [] })],
  ['importMcpServer', 'POST', '/api/mcp/import', (payload) => payload],
  ['getSystemMetrics', 'GET', '/api/system/metrics'],
  ['getNodesMetrics', 'GET', '/api/nodes/metrics', null, NO_FALLBACK, { anchor: true }],
  ['getProvidersHealth', 'GET', '/api/providers/health'],
];

const API_ETAG_QUERY_TABLE = [
  {
    name: 'getChatHistory',
    path: '/api/chat/history',
    prepare: (agentKey, opts = {}) => {
      const activeTasksOnly = opts.activeTasksOnly !== false;
      const taskLimit = Number.isFinite(Number(opts.taskLimit)) ? Number(opts.taskLimit) : 60;
      const tailLimit = Number.isFinite(Number(opts.limit)) && Number(opts.limit) > 0 ? Number(opts.limit) : 15;
      const sessionId = opts.sessionId ? String(opts.sessionId).trim() : '';
      const baseKey = activeRouteBaseUrl || getDaemonBaseUrl() || 'local';
      const cacheKey = `${baseKey}::${agentKey || '_default'}::${sessionId || '_auto'}`;
      const cached = loadPersistedChatCache(cacheKey);
      const hasCachedMsgs = Boolean(cached && cached.latestSeq > 0 && cached.msgMap.size > 0);
      const query = {
        ...(agentKey ? { agentKey } : {}),
        ...(sessionId ? { sessionId } : {}),
        ...(activeTasksOnly ? { activeTasksOnly: 'true' } : {}),
        ...(taskLimit > 0 ? { taskLimit } : {}),
        ...(hasCachedMsgs ? { sinceSeq: cached.latestSeq } : { limit: tailLimit }),
      };
      return { cacheKey, cached, query };
    },
    onNotModified: (cached) => {
      const ordered = Array.from(cached.msgMap.values()).sort((a, b) => Number(a.seq || 0) - Number(b.seq || 0));
      return {
        sessionId: cached.sessionId || null,
        isMainSession: Boolean(cached.isMainSession),
        sessions: cached.sessions || null,
        sessionPolicy: cached.sessionPolicy || null,
        messages: ordered,
        tasks: cached.tasks || [],
        unchanged: true,
        hasMoreBefore: Boolean(cached.hasMoreBefore),
        oldestSeq: Number(cached.oldestSeq || ordered[0]?.seq || 0),
        sessionBoundaryTs: cached.sessionBoundaryTs || null,
      };
    },
    onFresh: ({ cacheKey, cached, etag, data }) => {
      const msgMap = (data?.incremental && cached) ? new Map(cached.msgMap) : new Map();
      for (const m of (Array.isArray(data?.messages) ? data.messages : [])) {
        if (m && Number.isFinite(Number(m.seq))) msgMap.set(Number(m.seq), m);
      }
      const sortedAll = Array.from(msgMap.values()).sort((a, b) => Number(a.seq || 0) - Number(b.seq || 0));
      const wasTrimmed = sortedAll.length > 60;
      const ordered = wasTrimmed ? sortedAll.slice(-60) : sortedAll;
      const trimmedMap = new Map(ordered.map((m) => [Number(m.seq), m]));
      const latestSeq = Number(data?.latestSeq || ordered[ordered.length - 1]?.seq || 0);
      const oldestSeq = Number(ordered[0]?.seq || data?.oldestSeq || 0);
      const hasMoreBefore = wasTrimmed
        ? true
        : (data?.incremental
          ? Boolean(cached?.hasMoreBefore ?? (oldestSeq > 1))
          : Boolean(data?.hasMoreBefore));
      const sessionBoundaryTs = data?.incremental
        ? (cached?.sessionBoundaryTs || data?.sessionBoundaryTs || null)
        : (data?.sessionBoundaryTs || null);
      const nextTasks = Array.isArray(data?.tasks) ? data.tasks : [];
      const sessionId = data?.sessionId || cached?.sessionId || null;
      const isMainSession = Boolean(data?.isMainSession ?? cached?.isMainSession);
      const sessions = Array.isArray(data?.sessions) ? data.sessions : (cached?.sessions || null);
      const sessionPolicy = data?.sessionPolicy || cached?.sessionPolicy || null;
      savePersistedChatCache(cacheKey, {
        etag,
        latestSeq,
        oldestSeq,
        hasMoreBefore,
        sessionBoundaryTs,
        sessionId,
        isMainSession,
        sessions,
        sessionPolicy,
        msgMap: trimmedMap,
        tasks: nextTasks,
      });
      return {
        sessionId,
        isMainSession,
        session: data?.session || null,
        sessions,
        sessionPolicy,
        messages: ordered,
        tasks: nextTasks,
        incremental: Boolean(data?.incremental),
        hasMoreBefore,
        oldestSeq,
        sessionBoundaryTs,
        totalMessages: Number(data?.totalMessages || ordered.length),
      };
    },
    onError: null,
  },
  {
    name: 'getOlderChatHistory',
    path: '/api/chat/history',
    ignoreEtag: true,
    prepare: (agentKey, { beforeSeq, limit = 15, sessionId = '' } = {}) => {
      const before = Number(beforeSeq || 0);
      if (!before || before <= 1) {
        return {
          shortCircuit: { messages: [], addedCount: 0, hasMoreBefore: false, oldestSeq: before },
        };
      }
      const sid = sessionId ? String(sessionId).trim() : '';
      const baseKey = activeRouteBaseUrl || getDaemonBaseUrl() || 'local';
      const cacheKey = `${baseKey}::${agentKey || '_default'}::${sid || '_auto'}`;
      const cached = loadPersistedChatCache(cacheKey);
      const query = {
        ...(agentKey ? { agentKey } : {}),
        ...(sid ? { sessionId: sid } : {}),
        beforeSeq: before,
        limit: Math.max(1, Math.min(200, Number(limit) || 15)),
        activeTasksOnly: 'true',
        taskLimit: 0,
      };
      return { cacheKey, cached, query };
    },
    onNotModified: (cached) => ({
      messages: Array.from(cached.msgMap.values()).sort((a, b) => Number(a.seq || 0) - Number(b.seq || 0)),
      addedCount: 0,
      hasMoreBefore: Boolean(cached.hasMoreBefore),
      oldestSeq: Number(cached.oldestSeq || 0),
    }),
    onFresh: ({ cacheKey, cached, data }) => {
      const msgMap = cached ? new Map(cached.msgMap) : new Map();
      const beforeSize = msgMap.size;
      for (const m of (Array.isArray(data?.messages) ? data.messages : [])) {
        if (m && Number.isFinite(Number(m.seq))) msgMap.set(Number(m.seq), m);
      }
      const ordered = Array.from(msgMap.values()).sort((a, b) => Number(a.seq || 0) - Number(b.seq || 0)).slice(-240);
      const trimmedMap = new Map(ordered.map((m) => [Number(m.seq), m]));
      const latestSeq = Number(cached?.latestSeq || ordered[ordered.length - 1]?.seq || 0);
      const oldestSeq = Number(ordered[0]?.seq || data?.oldestSeq || 0);
      const hasMoreBefore = Boolean(data?.hasMoreBefore);
      savePersistedChatCache(cacheKey, {
        etag: cached?.etag || '',
        latestSeq,
        oldestSeq,
        hasMoreBefore,
        msgMap: trimmedMap,
        tasks: cached?.tasks || [],
      });
      return {
        messages: ordered,
        addedCount: Math.max(0, msgMap.size - beforeSize),
        hasMoreBefore,
        oldestSeq,
      };
    },
    onError: null,
  },
  {
    name: 'getTasks',
    path: '/api/tasks',
    prepare: (opts = {}) => {
      const statusGroup = opts.statusGroup || 'active';
      const projectId = opts.projectId || '';
      const limit = Number.isFinite(Number(opts.limit)) ? Number(opts.limit) : (statusGroup === 'all' ? null : 150);
      const offset = Number.isFinite(Number(opts.offset)) ? Number(opts.offset) : 0;
      const sinceVersion = Number.isFinite(Number(opts.sinceVersion)) ? Number(opts.sinceVersion) : null;
      const query = {
        ...(projectId ? { projectId } : {}),
        ...(statusGroup && statusGroup !== 'all' ? { statusGroup } : {}),
        ...(limit !== null && limit > 0 ? { limit } : {}),
        ...(offset > 0 ? { offset } : {}),
        ...(sinceVersion !== null && offset === 0 ? { sinceVersion } : {}),
      };
      const baseKey = activeRouteBaseUrl || getDaemonBaseUrl() || 'local';
      const cacheKey = `${baseKey}::${projectId || '*'}::${statusGroup}::${limit ?? 'all'}::${offset}`;
      return { cacheKey, cached: tasksEtagCache.get(cacheKey), query };
    },
    isUnchangedData: (data) => Boolean(data?.unchanged),
    onNotModified: (cached, data) => ({
      tasks: cached.tasks,
      total: cached.total,
      hasMore: cached.hasMore,
      tasksVersion: Number(data?.tasksVersion || cached.tasksVersion || 0),
      unchanged: true,
    }),
    onFresh: ({ cacheKey, etag, data }) => {
      const tasks = Array.isArray(data?.tasks) ? data.tasks : [];
      const entry = {
        etag,
        tasks,
        total: Number.isFinite(Number(data?.total)) ? Number(data.total) : tasks.length,
        hasMore: Boolean(data?.hasMore),
        tasksVersion: Number(data?.tasksVersion || 0),
      };
      tasksEtagCache.set(cacheKey, entry);
      return { tasks: entry.tasks, total: entry.total, hasMore: entry.hasMore, tasksVersion: entry.tasksVersion };
    },
    onError: (err, cached) => {
      if (isAbortError(err)) {
        return { tasks: [], total: 0, hasMore: false, tasksVersion: 0, aborted: true };
      }
      return cached
        ? { tasks: cached.tasks, total: cached.total, hasMore: cached.hasMore, tasksVersion: cached.tasksVersion }
        : { tasks: [], total: 0, hasMore: false, tasksVersion: 0 };
    },
  },
];

function applyFallbackResult(fallback, err) {
  const base = typeof fallback === 'function' ? fallback(err) : fallback;
  if (isAbortError(err) && base && typeof base === 'object' && !Array.isArray(base)) {
    return { ...base, aborted: true };
  }
  return base;
}

function compileDeclarativeApiMethods() {
  const out = {};
  for (const [name, resource, idSpec, op, mapBody = null, anchorOrOpts = false] of API_OP_METHOD_TABLE) {
    const isObjOpts = typeof anchorOrOpts === 'object' && anchorOrOpts !== null;
    const isAnchor = anchorOrOpts === true || Boolean(isObjOpts && anchorOrOpts.anchor);
    const timeoutMs = isObjOpts ? Number(anchorOrOpts.timeoutMs || 0) : 0;
    const hasFallback = isObjOpts && Object.prototype.hasOwnProperty.call(anchorOrOpts, 'fallback');
    const fallback = hasFallback ? anchorOrOpts.fallback : NO_FALLBACK;
    const resolveOpRunner = isObjOpts && typeof anchorOrOpts.resolveOpRunner === 'function'
      ? anchorOrOpts.resolveOpRunner
      : null;
    const defaultRunner = isAnchor ? anchorExecOp : execOp;
    out[name] = (...args) => {
      const runner = resolveOpRunner ? resolveOpRunner(...args) : defaultRunner;
      const targetId = typeof idSpec === 'function' ? idSpec(...args) : idSpec;
      const body = mapBody ? mapBody(...args) : {};
      let p;
      if (timeoutMs > 0) {
        const controller = typeof AbortController !== 'undefined' ? new AbortController() : null;
        const timer = controller ? setTimeout(() => controller.abort(), timeoutMs) : null;
        p = runner(resource, targetId, op, body, controller ? { signal: controller.signal } : {})
          .finally(() => { if (timer) clearTimeout(timer); });
      } else {
        p = runner(resource, targetId, op, body);
      }
      return fallback === NO_FALLBACK
        ? p
        : p.catch((err) => applyFallbackResult(fallback, err));
    };
  }
  for (const [name, resource, view, mapQuery = null, fallback = NO_FALLBACK, isAnchor = false] of API_QUERY_METHOD_TABLE) {
    const runner = isAnchor ? anchorExecQuery : execQuery;
    out[name] = (...args) => {
      const p = runner(resource, view, mapQuery ? mapQuery(...args) : {});
      return fallback === NO_FALLBACK
        ? p
        : p.catch((err) => applyFallbackResult(fallback, err));
    };
  }
  for (const [name, verb, pathSpec, mapper = null, fallback = NO_FALLBACK, opts = {}] of API_REST_METHOD_TABLE) {
    out[name] = (...args) => {
      const reqRunner = opts.anchor ? anchorRequestJson : requestJson;
      let url = typeof pathSpec === 'function' ? pathSpec(...args) : pathSpec;
      let p;
      if (verb === 'GET') {
        const q = mapper ? encodeQueryString(mapper(...args)) : '';
        if (q) url += (url.includes('?') ? '&' : '?') + q;
        if (opts.ota && args[0]?.otaProbe) {
          const controller = new AbortController();
          const timer = setTimeout(() => controller.abort(), 5000);
          const probeRequest = args[0].node?.requestJson ?? reqRunner;
          return probeRequest(url, { otaProbe: true, cache: 'no-store', signal: controller.signal })
            .finally(() => clearTimeout(timer));
        }
        p = reqRunner(url, opts.fetchOpts || {});
      } else if (verb === 'POST') {
        p = mapper ? post(url, mapper(...args)) : post(url);
      } else if (verb === 'PUT' && mapper) {
        p = reqRunner(url, {
          method: 'PUT',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify(mapper(...args)),
          ...(opts.fetchOpts || {}),
        });
      } else {
        p = reqRunner(url, { method: verb, ...(opts.fetchOpts || {}) });
      }
      return fallback === NO_FALLBACK
        ? p
        : p.catch((err) => applyFallbackResult(fallback, err));
    };
  }
  for (const row of API_ETAG_QUERY_TABLE) {
    out[row.name] = async (...args) => {
      const prep = row.prepare(...args);
      if (prep.shortCircuit) return prep.shortCircuit;
      const { cacheKey, cached, query } = prep;
      const q = encodeQueryString(query);
      const url = q ? `${row.path}?${q}` : row.path;
      try {
        const { notModified, etag, data } = await fetchWithEtag(url, row.ignoreEtag ? '' : (cached?.etag || ''));
        if ((notModified || (row.isUnchangedData && row.isUnchangedData(data))) && cached) {
          return row.onNotModified(cached, data);
        }
        return row.onFresh({ cacheKey, cached, etag, data });
      } catch (err) {
        if (row.onError) return row.onError(err, cached);
        throw err;
      }
    };
  }
  return out;
}

export const apiClient = {
  execOp,
  execQuery,
  invalidateChatCache,
  ...compileDeclarativeApiMethods(),
  acpCall: (method, params = {}) => defaultNode.acpCall(method, params),
  requestRawJson: async (url, opts) => {
    const resolved = /^https?:\/\//i.test(String(url || '')) ? url : buildDaemonUrl(url);
    const res = await fetch(resolved, opts);
    const data = await res.json().catch(() => ({ ok: false, error: `HTTP ${res.status}` }));
    return { status: res.status, data };
  },
  openEventStream: (path = '/api/events') => new EventSource(buildDaemonUrl(path)),
  getDesignDocumentUrl: (designId, download = false) => buildDaemonUrl(
    `/api/designs/${encodeURIComponent(designId)}/document${download ? '?download=1' : ''}`,
  ),
  getRawFileUrl: (filePath, { cwd = '', download = false } = {}) => {
    const qs = encodeQueryString({
      path: filePath,
      ...(cwd ? { cwd } : {}),
      ...(download ? { download: '1' } : {}),
    });
    const relOrAbs = buildDaemonUrl(`/api/query/fs/raw${qs ? `?${qs}` : ''}`);
    if (relOrAbs.startsWith('/') && typeof window !== 'undefined' && /^https?:\/\//i.test(String(window.location?.origin || ''))) {
      return `${window.location.origin}${relOrAbs}`;
    }
    return relOrAbs;
  },
};
