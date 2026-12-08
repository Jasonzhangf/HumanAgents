/**
 * Views layer: sole owner of remote machine and cluster monitor presentation.
 * Exports renderRemoteMonitorView for the remote monitor main view.
 */

import { apiClient } from '../api/client.js';
import { state } from '../state/store.js';
import { esc } from '../operators/task-tree.js';
import { captureScrollState, restoreScrollState } from '../operators/scroll-preserve.js';

let refreshTimer = null;
let expandedNodeConfigId = null;

function stopAutoRefresh() {
  if (refreshTimer) {
    clearInterval(refreshTimer);
    refreshTimer = null;
  }
}

function fmtPct(v) {
  const n = Number(v);
  if (!Number.isFinite(n)) return '—';
  return `${n.toFixed(1)}%`;
}

function fmtBytesGB(bytes) {
  const n = Number(bytes || 0);
  if (!Number.isFinite(n) || n <= 0) return '0 GB';
  return `${(n / (1024 ** 3)).toFixed(1)} GB`;
}

function fmtUptime(secs) {
  const s = Number(secs);
  if (!Number.isFinite(s) || s < 0) return '—';
  if (s < 60) return `${Math.floor(s)}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m`;
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  return `${h}h ${m}m`;
}

function barColor(pct, softLimit = 85) {
  const n = Number(pct || 0);
  if (n >= softLimit) return '#f87171';
  if (n >= softLimit * 0.75) return '#fbbf24';
  return '#22c55e';
}

function renderGaugeBar(pct, color) {
  const clamped = Math.max(0, Math.min(100, Number(pct || 0)));
  return `<div style="width:100%;height:7px;border-radius:999px;background:rgba(255,255,255,0.08);overflow:hidden;">
    <div style="width:${clamped > 0 ? Math.max(2, clamped) : 0}%;height:100%;background:${color};transition:width 0.3s ease;"></div>
  </div>`;
}

function renderGpuBlock(gpus, gpuSoftLimit) {
  if (!Array.isArray(gpus) || gpus.length === 0) {
    return `<div class="muted" style="font-size:11.5px;padding:6px 0;">未检测到 GPU 或无独立 GPU 指标</div>`;
  }
  return gpus.map((g) => {
    const util = g.utilizationPct;
    const vram = g.memoryTotalMb
      ? `${g.memoryUsedMb ?? 0} / ${g.memoryTotalMb} MB`
      : (g.memoryUsedMb != null ? `${g.memoryUsedMb} MB 已用` : '');
    const temp = g.temperatureC != null ? ` · ${g.temperatureC}°C` : '';
    return `<div style="display:flex;flex-direction:column;gap:4px;padding:6px 8px;border-radius:7px;background:rgba(255,255,255,0.03);border:1px solid rgba(255,255,255,0.06);">
      <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;font-size:11.5px;">
        <span style="font-weight:600;color:#e2e8f0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">${esc(g.name || 'GPU')}</span>
        <span style="flex-shrink:0;color:#cbd5e1;">
          <strong>${util != null ? esc(fmtPct(util)) : '—'}</strong>
          ${vram ? `<span class="muted"> · ${esc(vram)}</span>` : ''}${esc(temp)}
        </span>
      </div>
      ${util != null ? renderGaugeBar(util, barColor(util, gpuSoftLimit)) : ''}
    </div>`;
  }).join('');
}

function renderNodeCard(node) {
  const m = node.metrics || null;
  const pm = node.powerMode || {
    enabled: false,
    maxConcurrentTasks: 2,
    memorySoftLimitMb: 512,
    cpuSoftLimitPct: 80,
    gpuSoftLimitPct: 85,
    keepAliveHeartbeatMs: 15000,
    pauseBackgroundPatrols: true,
  };
  const th = node.throttle || null;
  const isOnline = Boolean(node.online);
  const roleLabel = node.role === 'active_ceo' ? '全局主节点' : '本地节点';
  const lowPowerOn = Boolean(pm.enabled);
  const isThrottled = Boolean(th?.throttled);
  const showConfig = expandedNodeConfigId === node.nodeId;

  const cpuPct = m ? Number(m.cpuUsagePct || 0) : null;
  const memPct = m ? Number(m.memoryUsedPct || 0) : null;
  const diskPct = m?.disk ? Number(m.disk.usedPct || 0) : null;
  const rssMb = m ? Number(m.processRssMb || 0) : null;
  const gpus = Array.isArray(m?.gpus) ? m.gpus : [];

  const cardStyle = `padding:14px 16px;border-radius:10px;border:1px solid ${isThrottled ? 'rgba(248,113,113,0.45)' : (lowPowerOn ? 'rgba(56,189,248,0.35)' : 'rgba(255,255,255,0.09)')};background:rgba(255,255,255,0.025);display:flex;flex-direction:column;gap:12px;`;

  return `<div class="remote-node-card" data-node-id="${esc(node.nodeId)}" style="${cardStyle}">
    <div style="display:flex;justify-content:space-between;align-items:center;gap:10px;flex-wrap:wrap;">
      <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
        <span style="display:inline-block;width:9px;height:9px;border-radius:50%;background:${isOnline ? '#22c55e' : '#64748b'};"></span>
        <strong style="font-size:14px;color:#f8fafc;">${esc(node.displayName || node.nodeId)}</strong>
        ${node.isSelf ? '<span class="subtle-btn" style="font-size:10.5px;padding:1px 6px;color:#86efac;">本机</span>' : '<span class="subtle-btn" style="font-size:10.5px;padding:1px 6px;color:#93c5fd;">远程 Agent</span>'}
        <span class="subtle-btn" style="font-size:10.5px;padding:1px 6px;">${esc(roleLabel)}</span>
        <span class="muted" style="font-size:11px;">${esc(node.os || '?')}/${esc(node.arch || '?')}${node.uptimeSecs != null ? ` · 运行 ${esc(fmtUptime(node.uptimeSecs))}` : ''}</span>
      </div>
      <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
        ${lowPowerOn ? '<span class="subtle-btn" style="font-size:11px;padding:2px 8px;color:#38bdf8;border-color:rgba(56,189,248,0.4);">低功耗模式 · 保活</span>' : ''}
        ${isThrottled ? '<span class="subtle-btn" style="font-size:11px;padding:2px 8px;color:#f87171;border-color:rgba(248,113,113,0.45);">限流暂停新任务</span>' : ''}
        <button type="button" class="subtle-btn ${lowPowerOn ? 'active-approve' : ''}" data-toggle-node-low-power="${esc(node.nodeId)}" data-is-self="${node.isSelf ? '1' : '0'}" style="padding:4px 10px;font-size:11.5px;" ${!isOnline ? 'disabled' : ''}>
          ${lowPowerOn ? '关闭低功耗' : '开启低功耗'}
        </button>
        <button type="button" class="subtle-btn" data-toggle-node-config="${esc(node.nodeId)}" style="padding:4px 9px;font-size:11.5px;" ${!isOnline ? 'disabled' : ''}>
          ${showConfig ? '收起阈值' : '性能限制'}
        </button>
      </div>
    </div>

    ${!isOnline ? '<div class="muted" style="font-size:12px;">该节点当前离线，暂无法获取实时指标。</div>' : (!m ? '<div class="muted" style="font-size:12px;">正在等待节点上报实时系统指标…</div>' : `
      <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(175px,1fr));gap:10px;">
        <div style="padding:10px;border-radius:8px;background:rgba(255,255,255,0.02);border:1px solid rgba(255,255,255,0.06);display:flex;flex-direction:column;gap:5px;">
          <div style="display:flex;justify-content:space-between;font-size:11.5px;">
            <span class="muted">实时 CPU 占用</span>
            <strong style="color:${barColor(cpuPct, pm.cpuSoftLimitPct)};">${esc(fmtPct(cpuPct))}</strong>
          </div>
          ${renderGaugeBar(cpuPct, barColor(cpuPct, pm.cpuSoftLimitPct))}
          <div class="muted" style="font-size:10.5px;">${m.cpuCores || '?'} 核${m.loadAvg1m != null ? ` · 1m负载 ${Number(m.loadAvg1m).toFixed(2)}` : ''} · 活动任务 ${m.activeTasks ?? 0} / 排队 ${m.queuedTasks ?? 0}</div>
        </div>

        <div style="padding:10px;border-radius:8px;background:rgba(255,255,255,0.02);border:1px solid rgba(255,255,255,0.06);display:flex;flex-direction:column;gap:5px;">
          <div style="display:flex;justify-content:space-between;font-size:11.5px;">
            <span class="muted">内存 & Agent RSS</span>
            <strong style="color:${rssMb > pm.memorySoftLimitMb && lowPowerOn ? '#f87171' : '#e2e8f0'};">${rssMb != null ? `${rssMb.toFixed(1)} MB` : '—'}</strong>
          </div>
          ${renderGaugeBar(memPct, barColor(memPct, 90))}
          <div class="muted" style="font-size:10.5px;">整机 ${m.memoryUsedMb ?? 0} / ${m.memoryTotalMb ?? 0} MB (${esc(fmtPct(memPct))}) · 软上限 ${pm.memorySoftLimitMb} MB</div>
        </div>

        <div style="padding:10px;border-radius:8px;background:rgba(255,255,255,0.02);border:1px solid rgba(255,255,255,0.06);display:flex;flex-direction:column;gap:5px;">
          <div style="display:flex;justify-content:space-between;font-size:11.5px;">
            <span class="muted">磁盘占用</span>
            <strong style="color:${barColor(diskPct, 90)};">${esc(fmtPct(diskPct))}</strong>
          </div>
          ${renderGaugeBar(diskPct, barColor(diskPct, 90))}
          <div class="muted" style="font-size:10.5px;">${esc(fmtBytesGB(m.disk?.usedBytes))} / ${esc(fmtBytesGB(m.disk?.totalBytes))} · ${esc(m.disk?.mount || '/')}</div>
        </div>
      </div>

      <div style="display:flex;flex-direction:column;gap:6px;">
        <div style="font-size:11.5px;color:#94a3b8;font-weight:600;">实时 GPU 占用 (${gpus.length})</div>
        <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(240px,1fr));gap:8px;">
          ${renderGpuBlock(gpus, pm.gpuSoftLimitPct)}
        </div>
      </div>
    `)}

    ${isThrottled && Array.isArray(th?.reasons) && th.reasons.length > 0 ? `
      <div style="padding:8px 10px;border-radius:7px;background:rgba(248,113,113,0.12);border:1px solid rgba(248,113,113,0.3);font-size:11.5px;color:#fecaca;">
        当前触发低功耗限流（已暂停新任务，心跳保活正常）：${esc(th.reasons.join(' · '))}
      </div>
    ` : ''}

    ${showConfig ? `
      <form class="node-power-form" data-power-form-node="${esc(node.nodeId)}" data-is-self="${node.isSelf ? '1' : '0'}" style="padding:10px 12px;border-radius:8px;background:rgba(15,23,42,0.55);border:1px solid rgba(255,255,255,0.1);display:grid;grid-template-columns:repeat(auto-fit,minmax(150px,1fr));gap:10px;align-items:end;">
        <label style="display:flex;flex-direction:column;gap:4px;font-size:11.5px;">
          <span class="muted">低功耗最大并发 (1-32)</span>
          <input type="number" name="maxConcurrentTasks" min="1" max="32" value="${esc(pm.maxConcurrentTasks)}" class="ws-modal-input" style="padding:5px 8px;font-size:12px;" />
        </label>
        <label style="display:flex;flex-direction:column;gap:4px;font-size:11.5px;">
          <span class="muted">内存软上限 (MB)</span>
          <input type="number" name="memorySoftLimitMb" min="64" max="65536" value="${esc(pm.memorySoftLimitMb)}" class="ws-modal-input" style="padding:5px 8px;font-size:12px;" />
        </label>
        <label style="display:flex;flex-direction:column;gap:4px;font-size:11.5px;">
          <span class="muted">CPU 软上限 (%)</span>
          <input type="number" name="cpuSoftLimitPct" min="10" max="100" value="${esc(pm.cpuSoftLimitPct)}" class="ws-modal-input" style="padding:5px 8px;font-size:12px;" />
        </label>
        <label style="display:flex;flex-direction:column;gap:4px;font-size:11.5px;">
          <span class="muted">GPU 软上限 (%)</span>
          <input type="number" name="gpuSoftLimitPct" min="10" max="100" value="${esc(pm.gpuSoftLimitPct)}" class="ws-modal-input" style="padding:5px 8px;font-size:12px;" />
        </label>
        <label style="display:flex;align-items:center;gap:6px;font-size:12px;padding-bottom:6px;">
          <input type="checkbox" name="pauseBackgroundPatrols" ${pm.pauseBackgroundPatrols ? 'checked' : ''} />
          <span>低功耗暂停后台巡检</span>
        </label>
        <div style="display:flex;gap:6px;justify-content:flex-end;">
          <button type="submit" class="subtle-btn active-approve" style="padding:6px 12px;font-size:12px;">保存并热生效</button>
        </div>
      </form>
    ` : ''}
  </div>`;
}

export async function renderRemoteMonitorView(containerEl) {
  if (!containerEl) return;
  const alreadyMounted = Boolean(containerEl.querySelector('.remote-monitor-root'));
  if (!alreadyMounted) {
    containerEl.innerHTML = '<div class="msg system">正在采集本机与远程 Agent 实时 CPU / GPU 指标…</div>';
  }
  const data = await apiClient.getNodesMetrics().catch((err) => ({ ok: false, error: err?.message || String(err) }));
  if (state.viewMode !== 'remote-monitor') {
    stopAutoRefresh();
    return;
  }

  const nodes = Array.isArray(data?.nodes) ? data.nodes : [];
  const onlineNodes = nodes.filter((n) => n.online);
  const remoteNodes = nodes.filter((n) => !n.isSelf);
  const lowPowerCount = nodes.filter((n) => n.powerMode?.enabled).length;
  const cpuValues = onlineNodes.map((n) => Number(n.metrics?.cpuUsagePct)).filter(Number.isFinite);
  const avgCpu = cpuValues.length ? cpuValues.reduce((a, b) => a + b, 0) / cpuValues.length : null;
  const allGpus = onlineNodes.flatMap((n) => Array.isArray(n.metrics?.gpus) ? n.metrics.gpus : []);
  const gpuUtils = allGpus.map((g) => Number(g.utilizationPct)).filter(Number.isFinite);
  const peakGpu = gpuUtils.length ? Math.max(...gpuUtils) : null;

  const cardStyle = 'padding:12px 14px;border-radius:10px;border:1px solid rgba(255,255,255,0.09);background:rgba(255,255,255,0.025);';
  const kpiStyle = `${cardStyle}display:flex;flex-direction:column;gap:4px;`;

  const prevMonScroll = captureScrollState(containerEl);
  containerEl.innerHTML = `<div class="remote-monitor-root" style="display:flex;flex-direction:column;gap:14px;padding:4px 2px 24px;">
    <div style="${cardStyle}display:flex;justify-content:space-between;align-items:center;gap:10px;flex-wrap:wrap;">
      <div>
        <div style="font-size:14px;font-weight:700;color:#f8fafc;">集群与远程 Agent 实时监控</div>
        <div class="muted" style="font-size:11.5px;">每 5 秒自动刷新 · 支持按节点热切换低功耗模式（限并发/限内存/保活）</div>
      </div>
      <div style="display:flex;gap:8px;align-items:center;">
        <button type="button" class="subtle-btn" id="remote-mon-open-usage" style="padding:5px 10px;font-size:12px;">查看 Token 用量与 Provider 探活</button>
        <button type="button" class="subtle-btn" id="remote-mon-refresh" style="padding:5px 10px;font-size:12px;">立即刷新</button>
      </div>
    </div>

    ${data?.ok === false ? `<div class="msg system" style="color:#f87171;">获取节点指标失败：${esc(data.error || '未知错误')}</div>` : ''}

    <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(170px,1fr));gap:10px;">
      <div style="${kpiStyle}">
        <span class="muted" style="font-size:11px;">在线节点（含本机）</span>
        <strong style="font-size:20px;color:#86efac;">${onlineNodes.length} / ${nodes.length}</strong>
        <span class="muted" style="font-size:11px;">远程 Agent：${remoteNodes.length} 台</span>
      </div>
      <div style="${kpiStyle}">
        <span class="muted" style="font-size:11px;">集群平均 CPU 占用</span>
        <strong style="font-size:20px;">${avgCpu != null ? esc(fmtPct(avgCpu)) : '—'}</strong>
        <span class="muted" style="font-size:11px;">实时采样</span>
      </div>
      <div style="${kpiStyle}">
        <span class="muted" style="font-size:11px;">实时 GPU 峰值 / 数量</span>
        <strong style="font-size:20px;color:#c084fc;">${peakGpu != null ? esc(fmtPct(peakGpu)) : '—'}</strong>
        <span class="muted" style="font-size:11px;">已发现 GPU：${allGpus.length} 张</span>
      </div>
      <div style="${kpiStyle}">
        <span class="muted" style="font-size:11px;">低功耗模式节点</span>
        <strong style="font-size:20px;color:#38bdf8;">${lowPowerCount}</strong>
        <span class="muted" style="font-size:11px;">严控并发与内存 · 心跳保活</span>
      </div>
    </div>

    <div style="display:flex;flex-direction:column;gap:12px;">
      ${nodes.length === 0
        ? '<div class="muted" style="padding:20px;text-align:center;">暂无节点数据。</div>'
        : nodes.map((n) => renderNodeCard(n)).join('')}
    </div>
  </div>`;
  restoreScrollState(containerEl, prevMonScroll);

  containerEl.querySelector('#remote-mon-refresh')?.addEventListener('click', () => {
    void renderRemoteMonitorView(containerEl);
  });
  containerEl.querySelector('#remote-mon-open-usage')?.addEventListener('click', () => {
    stopAutoRefresh();
    document.querySelector('[data-open-usage-stats]')?.click();
  });

  for (const btn of containerEl.querySelectorAll('[data-toggle-node-config]')) {
    btn.addEventListener('click', () => {
      const nid = btn.getAttribute('data-toggle-node-config');
      expandedNodeConfigId = expandedNodeConfigId === nid ? null : nid;
      void renderRemoteMonitorView(containerEl);
    });
  }

  for (const btn of containerEl.querySelectorAll('[data-toggle-node-low-power]')) {
    btn.addEventListener('click', async () => {
      const nid = btn.getAttribute('data-toggle-node-low-power');
      const isSelf = btn.getAttribute('data-is-self') === '1';
      const node = nodes.find((n) => n.nodeId === nid);
      if (!node) return;
      const cur = node.powerMode || {
        enabled: false,
        maxConcurrentTasks: 2,
        memorySoftLimitMb: 512,
        cpuSoftLimitPct: 80,
        gpuSoftLimitPct: 85,
        keepAliveHeartbeatMs: 15000,
        pauseBackgroundPatrols: true,
      };
      btn.disabled = true;
      try {
        await apiClient.updateSystemPowerMode({ ...cur, enabled: !cur.enabled }, nid, isSelf);
      } catch (err) {
        alert(`切换节点低功耗模式失败：${err?.message || err}`);
      }
      void renderRemoteMonitorView(containerEl);
    });
  }

  for (const form of containerEl.querySelectorAll('.node-power-form')) {
    form.addEventListener('submit', async (ev) => {
      ev.preventDefault();
      const nid = form.getAttribute('data-power-form-node');
      const isSelf = form.getAttribute('data-is-self') === '1';
      const node = nodes.find((n) => n.nodeId === nid);
      const cur = node?.powerMode || {};
      const fd = new FormData(form);
      const payload = {
        enabled: cur.enabled ?? true,
        maxConcurrentTasks: Number(fd.get('maxConcurrentTasks') || 2),
        memorySoftLimitMb: Number(fd.get('memorySoftLimitMb') || 512),
        cpuSoftLimitPct: Number(fd.get('cpuSoftLimitPct') || 80),
        gpuSoftLimitPct: Number(fd.get('gpuSoftLimitPct') || 85),
        keepAliveHeartbeatMs: Number(cur.keepAliveHeartbeatMs || 15000),
        pauseBackgroundPatrols: fd.get('pauseBackgroundPatrols') === 'on',
      };
      try {
        await apiClient.updateSystemPowerMode(payload, nid, isSelf);
        expandedNodeConfigId = null;
      } catch (err) {
        alert(`保存节点低功耗阈值失败：${err?.message || err}`);
      }
      void renderRemoteMonitorView(containerEl);
    });
  }

  if (!refreshTimer) {
    refreshTimer = setInterval(() => {
      if (state.viewMode !== 'remote-monitor') {
        stopAutoRefresh();
        return;
      }
      // Avoid clobbering form inputs or open select pickers while user is editing
      const ae = document.activeElement;
      if (
        expandedNodeConfigId
        || document.querySelector('.ha-select-sheet-overlay')
        || (ae && containerEl.contains(ae) && ['INPUT', 'TEXTAREA', 'SELECT'].includes(ae.tagName))
      ) return;
      void renderRemoteMonitorView(containerEl);
    }, 5000);
  }
}
