/**
 * Single owner of the top-bar "Restart to Update ->" OTA pill.
 *
 * Strictly passive & user-controlled:
 * - Never restarts the daemon automatically while reasoning is in progress.
 * - Shows the blue pill ONLY when a downloaded/staged daemon release OR a WiFi-cached
 *   Android APK update is ready on disk.
 * - Lets the user choose when to click Restart, warning transparently if active tasks are running.
 */

import { apiClient, buildDaemonUrl, createNodeClient } from '../api/client.js';
import { renderModalShellHtml } from './op-table.js';

let _bound = false;
let _applying = false;
let _daemonStatus = null;
let _clientUpdate = null;
let _bootReleaseId = null;
let _bootTarget = null;

export function resolveDaemonReleaseReloadAction(bootReleaseId, incomingReleaseId, applying = false) {
  const incoming = typeof incomingReleaseId === 'string' ? incomingReleaseId.trim() : '';
  const boot = typeof bootReleaseId === 'string' ? bootReleaseId.trim() : '';
  if (applying || !incoming) {
    return { nextBootReleaseId: boot || null, shouldReload: false };
  }
  if (!boot) {
    return { nextBootReleaseId: incoming, shouldReload: false };
  }
  if (boot !== incoming) {
    return { nextBootReleaseId: incoming, shouldReload: true };
  }
  return { nextBootReleaseId: boot, shouldReload: false };
}

function readClientUpdateState() {
  if (typeof window !== 'undefined' && window.__HA_CLIENT_UPDATE_READY__) {
    return window.__HA_CLIENT_UPDATE_READY__;
  }
  return _clientUpdate;
}

function renderPill(buttonEl) {
  if (!buttonEl) return;
  if (_applying) {
    buttonEl.classList.remove('hidden');
    buttonEl.disabled = true;
    buttonEl.textContent = '重启中，正在自动重连…';
    return;
  }

  const daemonReady = Boolean(_daemonStatus?.pendingUpdateReady && _daemonStatus?.pendingRelease);
  const clientReady = Boolean(readClientUpdateState()?.ready);

  if (!daemonReady && !clientReady) {
    buttonEl.classList.add('hidden');
    buttonEl.disabled = false;
    return;
  }

  buttonEl.classList.remove('hidden');
  buttonEl.disabled = false;

  if (daemonReady) {
    const rel = _daemonStatus.pendingRelease;
    const ver = rel.version || rel.releaseId || '新版本';
    const liveCount = Number(_daemonStatus.activeRunningTasksCount || 0);
    const liveHint = liveCount > 0 ? `（当前 ${liveCount} 个任务运行中）` : '（当前空闲，可立即安全更新）';
    buttonEl.textContent = '重启更新 →';
    buttonEl.title = `新版本 ${ver} 已下载就绪${liveHint}，点击在合适时机重启以完成更新`;
  } else if (clientReady) {
    const c = readClientUpdateState();
    const ver = c?.versionName ? `v${c.versionName}` : '新版本';
    buttonEl.textContent = '安装更新 →';
    buttonEl.title = `客户端 ${ver} 已在 WiFi 下自动下载完成，点击立即安装`;
  }
}

const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const RECOVERY_DELAYS_MS = [500, 600, 750, 900, ...Array(25).fill(1000)];
const RELOAD_SETTLE_MS = 250;
const NODE_CHANGED = '节点已切换，无法确认原节点的更新结果。';

function checkTarget(target) {
  if (buildDaemonUrl('/') !== target) throw new Error(NODE_CHANGED);
}

async function waitForDaemonRecovered(started, releaseId, target, probe) {
  // Activation writes the manifest before the old process exits. Only a runtime
  // started after submission can have an uptime within this elapsed interval.
  for (const ms of RECOVERY_DELAYS_MS) {
    checkTarget(target);
    await delay(ms);
    checkTarget(target);
    const elapsed = performance.now() - started;
    try {
      const live = await apiClient.getLiveness(probe);
      checkTarget(target);
      if (!live?.ok || !Number.isSafeInteger(live.uptimeMs) || live.uptimeMs < 0 || live.uptimeMs > elapsed) continue;
      const status = await apiClient.getDaemonUpdateStatus(probe);
      checkTarget(target);
      if (status?.ok && status.currentReleaseId === releaseId) return status;
    } catch (error) {
      checkTarget(target);
      if (!(error instanceof TypeError || error.name === 'TimeoutError' || error.name === 'AbortError' || error.status >= 500)) throw error;
    }
  }
  throw new Error('等待超时，尚未确认节点已重启并运行新版本。');
}

function showOtaDialog(title, message, confirm = false) {
  const modal = document.createElement('div');
  modal.id = 'ha-ota-dialog';
  modal.className = 'changes-modal';
  modal.setAttribute('role', 'dialog');
  modal.setAttribute('aria-modal', 'true');
  modal.setAttribute('aria-label', title);
  modal.innerHTML = renderModalShellHtml({
    dialogCls: 'ws-modal-dialog',
    titleHtml: '<strong></strong>',
    bodyHtml: `
      <div class="ws-modal-form">
        <div role="status"></div>
        <div class="ws-modal-row">
          <button type="button" class="subtle-btn">${confirm ? '取消' : '关闭'}</button>
          ${confirm ? '<button type="button" class="send-btn">重启并更新</button>' : ''}
        </div>
      </div>`,
  });
  modal.querySelector('strong').textContent = title;
  modal.querySelector('[role="status"]').textContent = message;
  document.body.appendChild(modal);
  const cancel = modal.querySelector('.subtle-btn');
  cancel.focus();
  return new Promise((resolve) => {
    const close = (accepted) => {
      modal.remove();
      resolve(accepted);
    };
    cancel.onclick = () => close(false);
    modal.querySelector('.changes-modal-backdrop').onclick = cancel.onclick;
    if (confirm) modal.querySelector('.send-btn').onclick = () => close(true);
  });
}

async function handlePillClick(buttonEl) {
  if (_applying) return;
  const daemonReady = Boolean(_daemonStatus?.pendingUpdateReady && _daemonStatus?.pendingRelease);
  const clientReady = Boolean(readClientUpdateState()?.ready);

  if (daemonReady) {
    _applying = true;
    buttonEl.disabled = true;
    const target = buildDaemonUrl('/');
    try {
      const probe = { otaProbe: true, node: createNodeClient(target) };
      const fresh = await apiClient.getDaemonUpdateStatus(probe);
      checkTarget(target);
      if (!fresh?.ok) throw new Error('无法确认更新状态，未执行重启。');
      _daemonStatus = fresh;
      if (!fresh.pendingUpdateReady || !fresh.pendingRelease?.releaseId || !fresh.pendingRelease.version) {
        throw new Error('当前没有可确认的更新版本。');
      }
      const expectedReleaseId = fresh.pendingRelease.releaseId;
      const count = fresh.activeRunningTasksCount;
      const hint = count > 0 ? `当前有 ${count} 个任务正在运行，重启会暂时中断任务。` : '';
      const message = `${hint}现在重启节点并更新到 ${fresh.pendingRelease.version} 吗？页面会自动重新连接。`;
      const confirmed = await showOtaDialog('确认重启更新', message, true);
      checkTarget(target);
      if (!confirmed) return;
      if (_daemonStatus.pendingRelease?.releaseId !== expectedReleaseId) {
        throw new Error('待更新版本已变更，请重新确认。');
      }
      renderPill(buttonEl);
      const started = performance.now();
      checkTarget(target);
      const res = await apiClient.applyDaemonUpdateAndRestart(expectedReleaseId);
      checkTarget(target);
      const activatedId = res?.applied?.activated?.releaseId;
      if (!res?.ok || !res.restart?.ok || !activatedId || res.applied.applied?.releaseId !== expectedReleaseId) {
        throw new Error(res?.error || res?.restart?.error || '未收到有效的更新和重启回执。');
      }
      const recovered = await waitForDaemonRecovered(started, activatedId, target, probe);
      checkTarget(target);
      _daemonStatus = recovered;
      buttonEl.textContent = '更新成功，已重新连接';
      await delay(RELOAD_SETTLE_MS);
      checkTarget(target);
      window.location.reload();
    } catch (error) {
      const switched = buildDaemonUrl('/') !== target;
      if (switched) {
        _daemonStatus = null;
        buttonEl.textContent = '';
      }
      const message = error instanceof TypeError || error.name === 'TimeoutError' || error.name === 'AbortError'
        ? '与节点的连接中断，无法确认更新结果。请稍后查看更新状态。'
        : error.message;
      await showOtaDialog('更新未完成', switched ? NODE_CHANGED : message);
    } finally {
      _applying = false;
      renderPill(buttonEl);
    }
    return;
  }

  if (clientReady && window.HumanAgentAndroid?.postCommand) {
    window.HumanAgentAndroid.postCommand(JSON.stringify({ action: 'installDownloadedUpdate' }));
  }
}

export function initOtaUpdater({ buttonEl } = {}) {
  if (!buttonEl || _bound) return;
  _bound = true;

  const refresh = async () => {
    if (_applying) return;
    const target = buildDaemonUrl('/');
    if (_bootTarget !== target) {
      _bootTarget = target;
      _bootReleaseId = null;
    }
    const st = await apiClient.getDaemonUpdateStatus();
    if (!st?.ok || _applying) return;
    if (buildDaemonUrl('/') !== target) return;
    const reloadAction = resolveDaemonReleaseReloadAction(
      _bootReleaseId,
      st.currentReleaseId,
      _applying,
    );
    _bootReleaseId = reloadAction.nextBootReleaseId;
    if (reloadAction.shouldReload) {
      window.location.reload();
      return;
    }
    _daemonStatus = st;
    renderPill(buttonEl);
  };

  buttonEl.addEventListener('click', () => {
    void handlePillClick(buttonEl);
  });

  window.addEventListener('ha:check-daemon-release', () => {
    void refresh();
  });

  document.addEventListener('visibilitychange', () => {
    if (!document.hidden) void refresh();
  });

  window.addEventListener('ha:daemon-update-ready', (ev) => {
    const detail = ev?.detail || {};
    if (detail.pendingUpdateReady && detail.pendingRelease) {
      _daemonStatus = {
        ...(_daemonStatus || { ok: true }),
        pendingUpdateReady: true,
        pendingRelease: detail.pendingRelease,
      };
      if (!_applying) renderPill(buttonEl);
    }
    void refresh();
  });

  window.addEventListener('ha:client-update-ready', (ev) => {
    _clientUpdate = ev?.detail || window.__HA_CLIENT_UPDATE_READY__ || null;
    if (!_applying) renderPill(buttonEl);
  });

  if (window.__HA_CLIENT_UPDATE_READY__) {
    _clientUpdate = window.__HA_CLIENT_UPDATE_READY__;
    renderPill(buttonEl);
  }

  void refresh();
  setInterval(() => {
    if (!document.hidden) void refresh();
  }, 60_000);
}
