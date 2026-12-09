/**
 * Single owner of the top-bar "Restart to Update ->" OTA pill.
 *
 * Strictly passive & user-controlled:
 * - Never restarts the daemon automatically while reasoning is in progress.
 * - Shows the blue pill ONLY when a downloaded/staged daemon release OR a WiFi-cached
 *   Android APK update is ready on disk.
 * - Lets the user choose when to click Restart, warning transparently if active tasks are running.
 */

import { apiClient, buildDaemonUrl } from '../api/client.js';

let _bound = false;
let _applying = false;
let _daemonStatus = null;
let _clientUpdate = null;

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
    buttonEl.textContent = '正在重启更新...';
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

async function waitForDaemonRecovered(timeoutMs = 25000) {
  const deadline = Date.now() + timeoutMs;
  await new Promise((r) => setTimeout(r, 1200));
  while (Date.now() < deadline) {
    try {
      const resp = await fetch(buildDaemonUrl('/api/health'), { cache: 'no-store' });
      if (resp.ok) {
        const data = await resp.json().catch(() => null);
        if (data?.ok) return true;
      }
    } catch {
      // Daemon still restarting; keep waiting until deadline.
    }
    await new Promise((r) => setTimeout(r, 650));
  }
  return false;
}

async function handlePillClick(buttonEl) {
  if (_applying) return;
  const daemonReady = Boolean(_daemonStatus?.pendingUpdateReady && _daemonStatus?.pendingRelease);
  const clientReady = Boolean(readClientUpdateState()?.ready);

  if (daemonReady) {
    // Re-fetch fresh status right before restarting so running task count is accurate.
    const fresh = await apiClient.getDaemonUpdateStatus();
    if (fresh?.ok) {
      _daemonStatus = fresh;
    }
    if (!_daemonStatus?.pendingUpdateReady) {
      renderPill(buttonEl);
      return;
    }
    const ver = _daemonStatus.pendingRelease?.version || _daemonStatus.pendingRelease?.releaseId || '最新版本';
    const liveCount = Number(_daemonStatus.activeRunningTasksCount || 0);
    const confirmMsg = liveCount > 0
      ? `当前有 ${liveCount} 个推理任务正在运行。\n\n确定现在重启并更新到 ${ver} 吗？\n未完成的持久化任务将在重启后自动从断点继续。`
      : `新版本 ${ver} 已下载就绪，确定现在重启以完成更新吗？`;
    if (typeof window !== 'undefined' && typeof window.confirm === 'function') {
      if (!window.confirm(confirmMsg)) return;
    }

    _applying = true;
    renderPill(buttonEl);
    try {
      const res = await apiClient.applyDaemonUpdateAndRestart();
      if (!res?.ok) {
        throw new Error(res?.error || '应用更新失败');
      }
      const recovered = await waitForDaemonRecovered();
      if (recovered) {
        window.location.reload();
        return;
      }
      _applying = false;
      renderPill(buttonEl);
      window.alert('更新已触发重启，但服务尚未恢复就绪，请稍后刷新页面。');
    } catch (err) {
      _applying = false;
      renderPill(buttonEl);
      window.alert(`应用 OTA 更新失败：${err?.message || err}`);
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
    const st = await apiClient.getDaemonUpdateStatus();
    if (st?.ok) {
      _daemonStatus = st;
      renderPill(buttonEl);
    }
  };

  buttonEl.addEventListener('click', () => {
    void handlePillClick(buttonEl);
  });

  window.addEventListener('ha:daemon-update-ready', (ev) => {
    const detail = ev?.detail || {};
    if (detail.pendingUpdateReady && detail.pendingRelease) {
      _daemonStatus = {
        ...(_daemonStatus || { ok: true }),
        pendingUpdateReady: true,
        pendingRelease: detail.pendingRelease,
      };
      renderPill(buttonEl);
    }
    void refresh();
  });

  window.addEventListener('ha:client-update-ready', (ev) => {
    _clientUpdate = ev?.detail || window.__HA_CLIENT_UPDATE_READY__ || null;
    renderPill(buttonEl);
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
