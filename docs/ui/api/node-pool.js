/**
 * API layer: sole owner of multi-node connection routing and per-node SSE subscriptions.
 * Exports NodeConnectionPool and createNodePool for direct, fallback, and shared client access.
 */

import {
  buildDaemonUrl,
  createNodeClient,
  getDaemonBaseUrl,
  getDaemonToken,
} from './client.js';

function normalizeUrl(raw) {
  return String(raw || '').trim().replace(/\/+$/, '');
}

const READONLY_ACP_METHODS = new Set([
  'initialize',
  'session/load',
  'ha/meta',
  'ha/cluster.status',
  'ha/tasks.list',
  'meta/get',
  'nodes/list',
  'tasks/list',
  'tasks/get',
  'tickets/list',
  'bugs/list',
  'approvals/inbox',
  'runtime/status',
  'workspaces/list',
]);

export function isReadOnlyNodeRequest(path, options = {}) {
  if (options.readOnly === true) return true;
  if (options.readOnly === false) return false;
  const cleanPath = String(path || '').split('?')[0];
  if (cleanPath === '/acp') {
    let acpMethod = typeof options.acpMethod === 'string' ? options.acpMethod : '';
    if (!acpMethod && typeof options.body === 'string') {
      try {
        acpMethod = String(JSON.parse(options.body)?.method || '');
      } catch {
        acpMethod = '';
      }
    }
    // Unknown ACP methods are treated as writes (never auto-retried).
    return READONLY_ACP_METHODS.has(acpMethod);
  }
  const method = String(options.method || 'GET').toUpperCase();
  return method === 'GET' || method === 'HEAD';
}

/**
 * Isolated multi-node connection pool for decoupled Web / Mac / Mobile UIs.
 * - Discovers cluster nodes from a single anchor Daemon (`GET /api/nodes`).
 * - Routes requests directly to a peer's `endpointUrl` when reachable, and
 *   transparently falls back to the anchor's `/api/nodes/{nodeId}/proxy` when
 *   direct IP access is unavailable (e.g. mobile/NAT).
 * - Manages per-node SSE subscriptions without coupling to any UI view layer.
 */
export class NodeConnectionPool {
  constructor({
    anchorBaseUrl = null,
    token = null,
    clientFactory = createNodeClient,
    eventSourceFactory = null,
  } = {}) {
    this._anchorBaseUrl = anchorBaseUrl !== null ? normalizeUrl(anchorBaseUrl) : null;
    this._token = token;
    this._clientFactory = clientFactory;
    this._eventSourceFactory = eventSourceFactory
      || ((url) => (typeof EventSource !== 'undefined' ? new EventSource(url) : null));

    this.selfNodeId = null;
    this.activeCeoNodeId = null;
    /** @type {Map<string, object>} */
    this._nodes = new Map();
    /** @type {Map<string, boolean>} */
    this._directReachable = new Map();
    /** @type {Map<string, { mode: string, baseUrl: string, client: object }>} */
    this._clients = new Map();
    /** @type {Map<string, EventSource>} */
    this._streams = new Map();
  }

  getAnchorBaseUrl() {
    return this._anchorBaseUrl !== null ? this._anchorBaseUrl : getDaemonBaseUrl();
  }

  getToken() {
    return this._token !== null ? String(this._token || '').trim() : getDaemonToken();
  }

  getAnchorClient() {
    const base = this.getAnchorBaseUrl();
    const key = `__anchor__:${base}`;
    const existing = this._clients.get(key);
    if (existing) return existing.client;
    const client = this._clientFactory(base, this.getToken());
    this._clients.set(key, { mode: 'self', baseUrl: base, client });
    return client;
  }

  async discoverNodes() {
    const anchor = this.getAnchorClient();
    const data = await anchor.requestJson('/api/nodes');
    this.selfNodeId = data?.selfNodeId || this.selfNodeId;
    this.activeCeoNodeId = data?.activeCeoNodeId || null;
    const list = Array.isArray(data?.nodes) ? data.nodes : [];
    const seen = new Set();
    for (const raw of list) {
      if (!raw?.nodeId) continue;
      seen.add(raw.nodeId);
      const prev = this._nodes.get(raw.nodeId);
      const lanUrl = normalizeUrl(raw.lanUrl);
      const tailscaleUrl = normalizeUrl(raw.tailscaleUrl);
      const endpointUrl = lanUrl || tailscaleUrl || normalizeUrl(raw.endpointUrl);
      const prevMode = prev?.routeSummary?.mode || null;
      const nextMode = raw?.routeSummary?.mode || null;
      const prevPin = prev?.routeSummary?.pinnedTransport || null;
      const nextPin = raw?.routeSummary?.pinnedTransport || null;
      if (
        prev
        && (normalizeUrl(prev.endpointUrl) !== endpointUrl || prevMode !== nextMode || prevPin !== nextPin)
      ) {
        this._directReachable.delete(raw.nodeId);
        this._clients.delete(raw.nodeId);
      }
      this._nodes.set(raw.nodeId, {
        ...raw,
        lanUrl: lanUrl || null,
        tailscaleUrl: tailscaleUrl || null,
        endpointUrl: endpointUrl || null,
        routeSummary: raw.routeSummary || null,
        proxyBase: raw.proxyBase || `/api/nodes/${encodeURIComponent(raw.nodeId)}/proxy`,
      });
    }
    for (const existingId of Array.from(this._nodes.keys())) {
      if (!seen.has(existingId)) {
        this._nodes.delete(existingId);
        this._directReachable.delete(existingId);
        this._clients.delete(existingId);
      }
    }
    return this.listNodes();
  }

  listNodes() {
    return Array.from(this._nodes.values()).map((n) => ({
      ...n,
      connectionMode: this.resolveNodeTransport(n.nodeId).mode,
    }));
  }

  resolveNodeTransport(nodeId) {
    const anchorBase = this.getAnchorBaseUrl();
    const id = String(nodeId || '').trim();
    if (!id || id === 'self' || (this.selfNodeId && id === this.selfNodeId)) {
      return { mode: 'self', baseUrl: anchorBase };
    }
    const peer = this._nodes.get(id);
    const pinned = peer?.routeSummary?.mode === 'manual' ? peer?.routeSummary?.pinnedTransport : null;
    const forceProxyForTransport = pinned === 'udp_punch' || pinned === 'relay';
    const directFailed = this._directReachable.get(id) === false;
    const directUrl = pinned === 'lan'
      ? (peer?.lanUrl || peer?.endpointUrl)
      : (pinned === 'tailscale'
        ? (peer?.tailscaleUrl || peer?.endpointUrl)
        : (peer?.lanUrl || peer?.tailscaleUrl || peer?.endpointUrl));
    if (!forceProxyForTransport && directUrl && !directFailed) {
      return { mode: 'direct', baseUrl: directUrl };
    }
    const proxyPath = peer?.proxyBase || `/api/nodes/${encodeURIComponent(id)}/proxy`;
    return {
      mode: 'proxy',
      baseUrl: buildDaemonUrl(proxyPath, anchorBase),
    };
  }

  getNodeMode(nodeId) {
    return this.resolveNodeTransport(nodeId).mode;
  }

  getNodeClient(nodeId) {
    const transport = this.resolveNodeTransport(nodeId);
    const key = String(nodeId || 'self').trim() || 'self';
    const cached = this._clients.get(key);
    if (cached && cached.mode === transport.mode && cached.baseUrl === transport.baseUrl) {
      return cached.client;
    }
    const client = this._clientFactory(transport.baseUrl, this.getToken());
    this._clients.set(key, { ...transport, client });
    return client;
  }

  async probeNodeDirect(nodeId) {
    const peer = this._nodes.get(nodeId);
    if (!peer || peer.isSelf || !peer.endpointUrl) {
      return this.resolveNodeTransport(nodeId);
    }
    const directClient = this._clientFactory(peer.endpointUrl, this.getToken());
    try {
      const meta = await directClient.getDaemonMeta();
      const ok = Boolean(meta && meta.ok !== false);
      this._directReachable.set(nodeId, ok);
    } catch {
      this._directReachable.set(nodeId, false);
    }
    this._clients.delete(nodeId);
    return this.resolveNodeTransport(nodeId);
  }

  async requestNode(nodeId, path, options = {}) {
    const transport = this.resolveNodeTransport(nodeId);
    const client = this.getNodeClient(nodeId);
    const reqOptions = { ...options };
    if (options.idempotencyKey) {
      reqOptions.headers = {
        ...(options.headers || {}),
        'X-Idempotency-Key': String(options.idempotencyKey),
      };
    }
    try {
      return await client.requestJson(path, reqOptions);
    } catch (err) {
      // Network/CORS failure on direct IP (no HTTP status):
      // - Read-only queries automatically fall back to anchor proxy.
      // - Write commands (including unknown ACP methods) NEVER auto-retry until backed by
      //   server-side persistent idempotency deduplication (design v8 §7.3).
      if (transport.mode === 'direct' && (err?.status === undefined || err?.status === null)) {
        this._directReachable.set(nodeId, false);
        this._clients.delete(nodeId);
        if (isReadOnlyNodeRequest(path, options)) {
          const proxyClient = this.getNodeClient(nodeId);
          return await proxyClient.requestJson(path, reqOptions);
        }
        const unknownErr = new Error('结果未知，请查询（直连写命令丢响应，未自动经代理重投以避免重复执行）');
        unknownErr.unknownOutcome = true;
        unknownErr.cause = err;
        throw unknownErr;
      }
      throw err;
    }
  }

  async acpCall(nodeId, method, params = {}, options = {}) {
    return this.requestNode(nodeId, '/acp', {
      ...options,
      acpMethod: method,
      method: 'POST',
      headers: { 'content-type': 'application/json', ...(options.headers || {}) },
      body: JSON.stringify({ jsonrpc: '2.0', id: Date.now(), method, params }),
    });
  }

  subscribeNode(nodeId, { path = '/api/events', eventName = 'update', onEvent, onError } = {}) {
    const key = `${nodeId || 'self'}:${path}`;
    const existing = this._streams.get(key);
    if (existing) return existing;
    const transport = this.resolveNodeTransport(nodeId);
    const url = buildDaemonUrl(path, transport.baseUrl);
    const es = this._eventSourceFactory(url);
    if (!es) return null;
    if (typeof onEvent === 'function') {
      es.addEventListener(eventName, (ev) => {
        let parsed = ev.data;
        try {
          parsed = JSON.parse(ev.data);
        } catch {
          // Keep raw string payload
        }
        onEvent(parsed, { nodeId, mode: transport.mode, rawEvent: ev });
      });
    }
    if (typeof onError === 'function') {
      es.onerror = (err) => onError(err, { nodeId, mode: transport.mode });
    }
    this._streams.set(key, es);
    return es;
  }

  unsubscribeNode(nodeId) {
    const prefix = `${nodeId || 'self'}:`;
    for (const [k, es] of Array.from(this._streams.entries())) {
      if (k.startsWith(prefix)) {
        try {
          es?.close?.();
        } catch {
          // Ignore close errors
        }
        this._streams.delete(k);
      }
    }
  }

  dispose() {
    for (const es of this._streams.values()) {
      try {
        es?.close?.();
      } catch {
        // Ignore close errors
      }
    }
    this._streams.clear();
    this._clients.clear();
  }
}

export function createNodePool(options = {}) {
  return new NodeConnectionPool(options);
}
