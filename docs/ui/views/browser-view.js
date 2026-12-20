/**
 * Views layer: sole owner of the live browser stream view and stream loop lifecycle.
 * Exports renderBrowserView and stopBrowserStreamLoop for navigation and cleanup.
 */

import { apiClient } from '../api/client.js';
import { state } from '../state/store.js';
import { esc } from '../operators/task-tree.js';

let pollTimer = null;
let mountEpoch = 0;

const browserUiState = {
  device: '',
  sessionId: '',
  controlMode: 'agent_active',
  width: 1280,
  height: 800,
  leaseRevision: 0,
  nodes: [],
  localDeviceId: 'local',
};

export function stopBrowserStreamLoop() {
  mountEpoch += 1;
  if (pollTimer) {
    clearTimeout(pollTimer);
    pollTimer = null;
  }
}

async function fetchJson(url, opts) {
  return apiClient.requestRawJson(url, opts);
}

function collectSessionsForDevice(nodes, deviceId, localSessions) {
  const node = (nodes || []).find((n) => n.deviceId === deviceId);
  if (node?.isLocal) {
    return (localSessions || []).map((s) => ({
      sessionId: s.sessionId,
      url: s.url || '',
      title: s.title || '',
      controlMode: s.controlMode || 'agent_active',
    }));
  }
  const metaSessions = node?.metadata?.sessions || [];
  return metaSessions.map((s) => ({
    sessionId: s.sessionId,
    url: s.url || '',
    title: s.title || '',
    controlMode: s.controlMode || 'agent_active',
  }));
}

export async function renderBrowserView(containerEl) {
  stopBrowserStreamLoop();
  const myEpoch = mountEpoch;

  containerEl.innerHTML = `
    <div class="browser-stream-shell">
      <div class="browser-stream-toolbar">
        <div class="browser-stream-group">
          <label class="browser-stream-label">设备</label>
          <select id="ha-br-device" class="browser-stream-select"></select>
          <label class="browser-stream-label">会话</label>
          <select id="ha-br-session" class="browser-stream-select"></select>
          <button type="button" id="ha-br-new-btn" class="subtle-btn">+ 新建会话</button>
          <button type="button" id="ha-br-refresh-nodes" class="subtle-btn" title="刷新节点与会话">刷新列表</button>
        </div>
        <div class="browser-stream-group browser-stream-nav">
          <button type="button" id="ha-br-back" class="subtle-btn" title="后退">←</button>
          <button type="button" id="ha-br-fwd" class="subtle-btn" title="前进">→</button>
          <button type="button" id="ha-br-reload" class="subtle-btn" title="刷新页面">↻</button>
          <input id="ha-br-url" class="browser-stream-url" placeholder="输入网址后按回车打开或导航（如 https://example.com）" />
        </div>
      </div>

      <div class="browser-stream-stage-wrap">
        <div class="browser-stream-overlay-bar" id="ha-br-overlay-bar">
          <span id="ha-br-mode-badge" class="browser-mode-badge agent">观察模式 · Agent 控制</span>
          <span id="ha-br-reason" class="browser-stream-reason"></span>
          <span class="browser-stream-spacer"></span>
          <button type="button" id="ha-br-takeover-btn" class="browser-takeover-btn primary">请求接管</button>
          <button type="button" id="ha-br-close-sess-btn" class="subtle-btn" title="关闭当前浏览器会话">关闭会话</button>
        </div>

        <div class="browser-stream-viewport" id="ha-br-viewport">
          <img id="ha-br-img" class="browser-stream-img locked" tabindex="0" alt="浏览器实时画面" />
          <div id="ha-br-empty" class="browser-stream-empty">
            <div>当前设备暂无活动浏览器会话</div>
            <div class="muted" style="font-size:12px;margin-top:6px;">点击上方「+ 新建会话」或在地址栏输入网址，即可同时支持本地/远程 Agent 自动化与页面内人工接管</div>
          </div>
          <div id="ha-br-toast" class="browser-stream-toast hidden"></div>
        </div>
      </div>
    </div>
  `;

  const deviceEl = containerEl.querySelector('#ha-br-device');
  const sessionEl = containerEl.querySelector('#ha-br-session');
  const newBtn = containerEl.querySelector('#ha-br-new-btn');
  const refreshNodesBtn = containerEl.querySelector('#ha-br-refresh-nodes');
  const backBtn = containerEl.querySelector('#ha-br-back');
  const fwdBtn = containerEl.querySelector('#ha-br-fwd');
  const reloadBtn = containerEl.querySelector('#ha-br-reload');
  const urlEl = containerEl.querySelector('#ha-br-url');
  const modeBadge = containerEl.querySelector('#ha-br-mode-badge');
  const reasonEl = containerEl.querySelector('#ha-br-reason');
  const takeoverBtn = containerEl.querySelector('#ha-br-takeover-btn');
  const closeSessBtn = containerEl.querySelector('#ha-br-close-sess-btn');
  const imgEl = containerEl.querySelector('#ha-br-img');
  const emptyEl = containerEl.querySelector('#ha-br-empty');
  const toastEl = containerEl.querySelector('#ha-br-toast');

  let toastTimer = null;
  function showToast(msg) {
    if (!toastEl) return;
    toastEl.textContent = msg;
    toastEl.classList.remove('hidden');
    if (toastTimer) clearTimeout(toastTimer);
    toastTimer = setTimeout(() => toastEl.classList.add('hidden'), 2400);
  }

  function applyModeUi(mode, reason) {
    browserUiState.controlMode = mode || 'agent_active';
    const isHuman = browserUiState.controlMode === 'human_control';
    const isPending = browserUiState.controlMode === 'takeover_pending';
    const hasSession = Boolean(browserUiState.sessionId);

    reasonEl.textContent = reason || '';
    imgEl.classList.toggle('interactive', isHuman && hasSession);
    imgEl.classList.toggle('locked', !isHuman || !hasSession);
    backBtn.disabled = !isHuman || !hasSession;
    fwdBtn.disabled = !isHuman || !hasSession;
    reloadBtn.disabled = !isHuman || !hasSession;
    closeSessBtn.disabled = !hasSession;

    if (!hasSession) {
      modeBadge.textContent = '未连接会话';
      modeBadge.className = 'browser-mode-badge idle';
      takeoverBtn.textContent = '请求接管';
      takeoverBtn.className = 'browser-takeover-btn primary';
      takeoverBtn.disabled = true;
      return;
    }

    if (isHuman) {
      modeBadge.textContent = '人工接管中';
      modeBadge.className = 'browser-mode-badge human';
      takeoverBtn.textContent = '完成并交还 Agent';
      takeoverBtn.className = 'browser-takeover-btn release';
      takeoverBtn.disabled = false;
    } else if (isPending) {
      modeBadge.textContent = '等待当前操作完成';
      modeBadge.className = 'browser-mode-badge pending';
      takeoverBtn.textContent = '等待接管...';
      takeoverBtn.className = 'browser-takeover-btn primary';
      takeoverBtn.disabled = true;
    } else {
      modeBadge.textContent = '观察模式 · Agent 控制';
      modeBadge.className = 'browser-mode-badge agent';
      takeoverBtn.textContent = '请求接管';
      takeoverBtn.className = 'browser-takeover-btn primary';
      takeoverBtn.disabled = false;
    }
  }

  let cachedLocalSessions = [];
  function populateSessionsDropdown() {
    const sessions = collectSessionsForDevice(
      browserUiState.nodes,
      browserUiState.device,
      cachedLocalSessions,
    );
    if (
      browserUiState.sessionId &&
      !sessions.some((s) => s.sessionId === browserUiState.sessionId)
    ) {
      sessions.unshift({
        sessionId: browserUiState.sessionId,
        url: '',
        title: '',
        controlMode: browserUiState.controlMode,
      });
    }
    sessionEl.innerHTML = '';
    if (sessions.length === 0) {
      const opt = document.createElement('option');
      opt.value = '';
      opt.textContent = '（无活动会话）';
      sessionEl.appendChild(opt);
      browserUiState.sessionId = '';
    } else {
      for (const s of sessions) {
        const opt = document.createElement('option');
        opt.value = s.sessionId;
        const suffix = s.controlMode === 'human_control' ? ' [人工接管中]' : '';
        opt.textContent = `${s.sessionId}${suffix}`;
        if (s.sessionId === browserUiState.sessionId) opt.selected = true;
        sessionEl.appendChild(opt);
      }
      if (!browserUiState.sessionId) {
        browserUiState.sessionId = sessions[0].sessionId;
        sessionEl.value = browserUiState.sessionId;
      }
    }
    applyModeUi(browserUiState.controlMode, reasonEl.textContent);
  }

  async function refreshNodes() {
    const { data } = await fetchJson('/api/browser/nodes');
    if (myEpoch !== mountEpoch) return;
    browserUiState.localDeviceId = data.localDeviceId || 'local';
    browserUiState.nodes = data.nodes || [];
    cachedLocalSessions = data.localSessions || [];

    deviceEl.innerHTML = '';
    for (const n of browserUiState.nodes) {
      const opt = document.createElement('option');
      opt.value = n.deviceId;
      opt.textContent = n.isLocal ? `${n.deviceId}（本机）` : `${n.deviceId}（远端）`;
      deviceEl.appendChild(opt);
    }
    const activeNodeMatch = state.activeNodeId
      ? browserUiState.nodes.find((n) => n.deviceId === state.activeNodeId)
      : null;
    const localNodeMatch = browserUiState.nodes.find((n) => n.isLocal);
    if (
      !browserUiState.device ||
      !browserUiState.nodes.some((n) => n.deviceId === browserUiState.device)
    ) {
      browserUiState.device = activeNodeMatch?.deviceId
        || localNodeMatch?.deviceId
        || browserUiState.nodes[0]?.deviceId
        || browserUiState.localDeviceId;
    }
    deviceEl.value = browserUiState.device;
    populateSessionsDropdown();
  }

  async function openNewSession(targetUrl) {
    const dev = deviceEl.value || browserUiState.localDeviceId;
    const sid = `ui-${Date.now().toString(36)}`;
    const url = (targetUrl || urlEl.value || 'https://example.com').trim();
    showToast(`正在 ${dev} 打开浏览器会话...`);
    newBtn.disabled = true;
    try {
      const { data } = await fetchJson('/api/browser/op', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          device: dev,
          requestId: `ui-open-${Date.now()}`,
          sessionId: sid,
          op: 'open',
          url,
        }),
      });
      if (!data.ok) {
        showToast(`打开失败：${data.error || '未知错误'}`);
        return;
      }
      browserUiState.device = dev;
      browserUiState.sessionId = sid;
      await refreshNodes();
      applyModeUi(data.controlMode || 'agent_active', '');
      showToast(`已在 ${dev} 启动会话 ${sid}`);
    } finally {
      newBtn.disabled = false;
    }
  }

  async function sendHumanInput(event) {
    if (!browserUiState.sessionId) return;
    if (browserUiState.controlMode !== 'human_control') {
      showToast('当前为观察模式，请先点击画面上方「请求接管」');
      return;
    }
    const { status, data } = await fetchJson('/api/browser/input', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        device: browserUiState.device,
        sessionId: browserUiState.sessionId,
        event,
      }),
    });
    if (status === 423 || data?.locked) {
      applyModeUi(data.controlMode || 'agent_active', '');
      showToast('输入已锁定：请先点击「请求接管」');
    } else if (!data?.ok && data?.error) {
      showToast(`操作失败：${data.error}`);
    }
  }

  deviceEl.addEventListener('change', () => {
    browserUiState.device = deviceEl.value;
    browserUiState.sessionId = '';
    imgEl.removeAttribute('src');
    emptyEl.classList.remove('hidden');
    populateSessionsDropdown();
  });

  sessionEl.addEventListener('change', () => {
    browserUiState.sessionId = sessionEl.value;
    imgEl.removeAttribute('src');
    emptyEl.classList.toggle('hidden', Boolean(browserUiState.sessionId));
    applyModeUi(browserUiState.controlMode, '');
  });

  refreshNodesBtn.addEventListener('click', () => refreshNodes());
  newBtn.addEventListener('click', () => openNewSession(urlEl.value || 'https://example.com'));

  urlEl.addEventListener('keydown', (e) => {
    if (e.key !== 'Enter') return;
    const u = urlEl.value.trim();
    if (!u) return;
    if (!browserUiState.sessionId) {
      openNewSession(u);
    } else if (browserUiState.controlMode === 'human_control') {
      sendHumanInput({ kind: 'navigate', url: u });
    } else {
      showToast('观察模式下请先点击「请求接管」再修改地址');
    }
  });

  backBtn.addEventListener('click', () => sendHumanInput({ kind: 'back' }));
  fwdBtn.addEventListener('click', () => sendHumanInput({ kind: 'forward' }));
  reloadBtn.addEventListener('click', () => sendHumanInput({ kind: 'reload' }));

  takeoverBtn.addEventListener('click', async () => {
    if (!browserUiState.sessionId) return;
    const isHuman = browserUiState.controlMode === 'human_control';
    const action = isHuman ? 'release_to_agent' : 'request_takeover';
    takeoverBtn.disabled = true;
    try {
      const { data } = await fetchJson('/api/browser/takeover-intent', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          device: browserUiState.device,
          action,
          sessionId: browserUiState.sessionId,
          streamTargetId: '',
          leaseRevision: browserUiState.leaseRevision,
        }),
      });
      if (!data.ok) {
        showToast(`切换控制权失败：${data.error || '未知错误'}`);
      } else if (action === 'request_takeover') {
        applyModeUi(data.controlMode || 'takeover_pending', '正在接管浏览器控制权');
        showToast('已请求接管，开放人工操作');
      } else {
        applyModeUi(data.controlMode || 'agent_active', '');
        showToast('已交还 Agent 继续执行');
      }
    } finally {
      takeoverBtn.disabled = false;
    }
  });

  closeSessBtn.addEventListener('click', async () => {
    if (!browserUiState.sessionId) return;
    const sid = browserUiState.sessionId;
    await fetchJson('/api/browser/op', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        device: browserUiState.device,
        requestId: `ui-close-${Date.now()}`,
        sessionId: sid,
        op: 'close',
      }),
    });
    browserUiState.sessionId = '';
    imgEl.removeAttribute('src');
    emptyEl.classList.remove('hidden');
    await refreshNodes();
    showToast(`已关闭会话 ${sid}`);
  });

  imgEl.addEventListener('click', (e) => {
    if (!browserUiState.sessionId) return;
    if (browserUiState.controlMode !== 'human_control') {
      showToast('当前为观察模式，点击画面上方「请求接管」即可直接点击操作');
      return;
    }
    imgEl.focus();
    const rect = imgEl.getBoundingClientRect();
    if (!rect.width || !rect.height) return;
    const x = ((e.clientX - rect.left) / rect.width) * browserUiState.width;
    const y = ((e.clientY - rect.top) / rect.height) * browserUiState.height;
    sendHumanInput({ kind: 'click', x, y, button: 'left', clickCount: 1 });
  });

  imgEl.addEventListener(
    'wheel',
    (e) => {
      if (browserUiState.controlMode !== 'human_control') return;
      e.preventDefault();
      const rect = imgEl.getBoundingClientRect();
      const x = ((e.clientX - rect.left) / Math.max(rect.width, 1)) * browserUiState.width;
      const y = ((e.clientY - rect.top) / Math.max(rect.height, 1)) * browserUiState.height;
      sendHumanInput({ kind: 'wheel', x, y, deltaX: e.deltaX, deltaY: e.deltaY });
    },
    { passive: false },
  );

  imgEl.addEventListener('keydown', (e) => {
    if (browserUiState.controlMode !== 'human_control') return;
    e.preventDefault();
    if (e.key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) {
      sendHumanInput({ kind: 'insert_text', text: e.key });
    } else {
      sendHumanInput({ kind: 'key', key: e.key, code: e.code, keyCode: e.keyCode });
    }
  });

  async function pollLoop() {
    if (myEpoch !== mountEpoch) return;
    const dev = browserUiState.device;
    const sid = browserUiState.sessionId;
    if (dev && sid) {
      try {
        const { data } = await fetchJson(
          `/api/browser/frame?device=${encodeURIComponent(dev)}&sessionId=${encodeURIComponent(sid)}&quality=65`,
        );
        if (myEpoch !== mountEpoch) return;
        if (data.controlMode) applyModeUi(data.controlMode, data.reason);
        if (data.leaseRevision !== undefined) browserUiState.leaseRevision = data.leaseRevision;
        if (data.ok && data.dataBase64) {
          browserUiState.width = data.width || 1280;
          browserUiState.height = data.height || 800;
          imgEl.src = `data:${data.mimeType || 'image/jpeg'};base64,${data.dataBase64}`;
          emptyEl.classList.add('hidden');
          if (document.activeElement !== urlEl && data.url) {
            urlEl.value = data.url;
          }
        } else if (data.error) {
          emptyEl.classList.remove('hidden');
          emptyEl.innerHTML = `<div>${esc(data.error)}</div>`;
        }
      } catch (err) {
        if (myEpoch === mountEpoch) showToast(`画面刷新异常：${err.message}`);
      }
    } else {
      emptyEl.classList.remove('hidden');
    }
    if (myEpoch === mountEpoch) {
      pollTimer = setTimeout(pollLoop, 700);
    }
  }

  await refreshNodes();
  if (myEpoch === mountEpoch) {
    pollLoop();
  }
}
