/**
 * Views layer: sole owner of usage statistics presentation.
 * Exports renderUsageStatsView; projects usage and timing data into the stats main view.
 */

import { apiClient } from '../api/client.js';
import { state } from '../state/store.js';
import { esc } from '../operators/task-tree.js';

const STATS_TIMEZONE_OPTIONS = [
  ['Asia/Shanghai', '北京时间 (UTC+8)'],
  ['America/Los_Angeles', '太平洋时间 (LA)'],
  ['America/New_York', '美东时间 (NY)'],
  ['Asia/Tokyo', '东京时间 (UTC+9)'],
  ['Europe/London', '伦敦时间 (UTC+0)'],
  ['UTC', 'UTC'],
];

const uiState = {
  range: 'today', // 'today' | 'last_week' | 'custom'
  from: new Date(Date.now() - 6 * 86400_000).toISOString().slice(0, 10),
  to: new Date().toISOString().slice(0, 10),
  timezone: '', // empty -> use backend persisted default (Asia/Shanghai)
  saveTimezoneNext: false,
  providerId: '',
  model: '',
  projectId: '',
  agentCategory: '',
  workRole: '',
  activeDetailTab: 'provider-key-model', // 'provider-key-model' | 'project' | 'agent-role'
  probingProvider: null,
};

let metricsRefreshTimer = null;

function stopMetricsRefresh() {
  if (metricsRefreshTimer) {
    clearInterval(metricsRefreshTimer);
    metricsRefreshTimer = null;
  }
}

function fmtBytesGB(bytes) {
  const n = Number(bytes || 0);
  if (!Number.isFinite(n) || n <= 0) return '0 GB';
  return `${(n / (1024 ** 3)).toFixed(1)} GB`;
}

function gaugeBar(pct, warnAt = 75, critAt = 90) {
  const v = Math.max(0, Math.min(100, Number(pct || 0)));
  const color = v >= critAt ? '#f87171' : (v >= warnAt ? '#fbbf24' : '#22c55e');
  return `<div style="width:100%;height:6px;border-radius:999px;background:rgba(255,255,255,0.08);overflow:hidden;">
    <div style="width:${v > 0 ? Math.max(2, v) : 0}%;height:100%;background:${color};transition:width 0.3s ease;"></div>
  </div>`;
}

function circuitBadge(circuit) {
  const c = String(circuit || 'unknown').toLowerCase();
  if (c === 'healthy') return '<span class="subtle-btn" style="font-size:10.5px;padding:1px 6px;color:#4ade80;border-color:rgba(74,222,128,0.4);">健康</span>';
  if (c === 'degraded') return '<span class="subtle-btn" style="font-size:10.5px;padding:1px 6px;color:#fbbf24;border-color:rgba(251,191,36,0.4);">降级</span>';
  if (c === 'open') return '<span class="subtle-btn" style="font-size:10.5px;padding:1px 6px;color:#f87171;border-color:rgba(248,113,113,0.45);">熔断</span>';
  if (c === 'half_open') return '<span class="subtle-btn" style="font-size:10.5px;padding:1px 6px;color:#38bdf8;border-color:rgba(56,189,248,0.4);">半开探测</span>';
  return '<span class="subtle-btn muted" style="font-size:10.5px;padding:1px 6px;">待探测</span>';
}

function renderLocalSystemPanel(sysData, cardStyle, kpiStyle) {
  const m = sysData?.metrics || null;
  const pm = sysData?.powerMode || { enabled: false, maxConcurrentTasks: 2, memorySoftLimitMb: 512, cpuSoftLimitPct: 80, gpuSoftLimitPct: 85 };
  const th = sysData?.throttle || null;
  const gpus = Array.isArray(m?.gpus) ? m.gpus : [];
  const topGpu = gpus.length > 0 ? gpus[0] : null;
  return `<div style="${cardStyle}display:flex;flex-direction:column;gap:10px;" id="stats-local-sys-panel">
    <div style="display:flex;justify-content:space-between;align-items:center;gap:10px;flex-wrap:wrap;">
      <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
        <span style="font-size:13px;font-weight:700;color:#f8fafc;">本机实时资源监控</span>
        ${pm.enabled ? '<span class="subtle-btn" style="font-size:10.5px;padding:1px 7px;color:#38bdf8;border-color:rgba(56,189,248,0.4);">低功耗模式 · 保活</span>' : ''}
        ${th?.throttled ? '<span class="subtle-btn" style="font-size:10.5px;padding:1px 7px;color:#f87171;border-color:rgba(248,113,113,0.45);">已触发限流</span>' : ''}
      </div>
      <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
        <button type="button" class="subtle-btn ${pm.enabled ? 'active-approve' : ''}" id="stats-toggle-low-power" style="padding:4px 10px;font-size:11.5px;">${pm.enabled ? '关闭本机低功耗' : '开启本机低功耗'}</button>
        <button type="button" class="subtle-btn" id="stats-open-remote-monitor" style="padding:4px 10px;font-size:11.5px;color:#93c5fd;">查看远程节点监控 (CPU/GPU) →</button>
      </div>
    </div>
    ${!m ? '<div class="muted" style="font-size:12px;">正在采集本机 CPU / 磁盘 / 内存 / GPU 指标…</div>' : `
      <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(175px,1fr));gap:10px;">
        <div style="${kpiStyle}">
          <span class="muted" style="font-size:11px;">实时 CPU 占用</span>
          <strong style="font-size:20px;color:#f8fafc;">${esc(fmtPct(m.cpuUsagePct))}</strong>
          ${gaugeBar(m.cpuUsagePct, 65, pm.cpuSoftLimitPct || 80)}
          <span class="muted" style="font-size:10.5px;">${m.cpuCores || '?'} 核${m.loadAvg1m != null ? ` · 负载 ${Number(m.loadAvg1m).toFixed(2)}` : ''} · 活动任务 ${m.activeTasks ?? 0}</span>
        </div>
        <div style="${kpiStyle}">
          <span class="muted" style="font-size:11px;">磁盘占用 (${esc(m.disk?.mount || '/')})</span>
          <strong style="font-size:20px;color:#f8fafc;">${esc(fmtPct(m.disk?.usedPct))}</strong>
          ${gaugeBar(m.disk?.usedPct, 75, 90)}
          <span class="muted" style="font-size:10.5px;">${esc(fmtBytesGB(m.disk?.usedBytes))} / ${esc(fmtBytesGB(m.disk?.totalBytes))}</span>
        </div>
        <div style="${kpiStyle}">
          <span class="muted" style="font-size:11px;">内存 & Agent RSS</span>
          <strong style="font-size:20px;color:#f8fafc;">${Number(m.processRssMb || 0).toFixed(1)} MB</strong>
          ${gaugeBar(m.memoryUsedPct, 75, 90)}
          <span class="muted" style="font-size:10.5px;">整机 ${esc(fmtPct(m.memoryUsedPct))} · 低功耗软限 ${pm.memorySoftLimitMb} MB</span>
        </div>
        <div style="${kpiStyle}">
          <span class="muted" style="font-size:11px;">实时 GPU 占用 (${gpus.length})</span>
          <strong style="font-size:20px;color:#c084fc;">${topGpu?.utilizationPct != null ? esc(fmtPct(topGpu.utilizationPct)) : '—'}</strong>
          ${topGpu?.utilizationPct != null ? gaugeBar(topGpu.utilizationPct, 70, pm.gpuSoftLimitPct || 85) : ''}
          <span class="muted" style="font-size:10.5px;">${topGpu ? esc(topGpu.name) : '未检测到独立 GPU 指标'}</span>
        </div>
      </div>
      ${sysData?.resourceSummary ? (() => {
        const rs = sysData.resourceSummary;
        const fmtDelta = (v, unit) => (v == null || !Number.isFinite(Number(v)))
          ? '样本收集中'
          : `${Number(v) >= 0 ? '+' : ''}${Number(v).toFixed(1)}${unit}`;
        return `<div style="padding:8px 10px;border-radius:8px;background:rgba(15,23,42,0.45);border:1px solid rgba(255,255,255,0.08);display:flex;flex-wrap:wrap;gap:12px;align-items:center;justify-content:space-between;font-size:11.5px;">
          <span style="color:#93c5fd;font-weight:600;">任务期 Agent 占用变化估算（活跃 vs 空闲基线）</span>
          <div style="display:flex;flex-wrap:wrap;gap:14px;color:#cbd5e1;">
            <span>CPU 变化：<strong>${esc(fmtDelta(rs.estimatedAgentCpuDeltaPct, '%'))}</strong> <span class="muted">(峰值 ${Number(rs.peakCpuPct || 0).toFixed(1)}%)</span></span>
            <span>内存 RSS 变化：<strong>${esc(fmtDelta(rs.estimatedAgentRssDeltaMb, 'MB'))}</strong> <span class="muted">(峰值 ${Number(rs.peakRssMb || 0).toFixed(1)}MB)</span></span>
            <span>GPU 变化：<strong>${rs.peakGpuPct != null ? esc(fmtDelta(rs.estimatedAgentGpuDeltaPct, '%')) : '无 GPU'}</strong>${rs.peakGpuPct != null ? ` <span class="muted">(峰值 ${Number(rs.peakGpuPct).toFixed(1)}%)</span>` : ''}</span>
            <span class="muted">样本：闲 ${rs.idleSamples || 0} / 忙 ${rs.activeSamples || 0} · 峰值并发 ${rs.maxActiveTasks || 0}</span>
          </div>
        </div>`;
      })() : ''}
    `}
  </div>`;
}

function renderProviderHealthPanel(healthData, cardStyle) {
  const list = Array.isArray(healthData?.providers) ? healthData.providers : [];
  const probingAll = uiState.probingProvider === '__all__';
  const thStyle = 'text-align:left;padding:6px 8px;font-size:11px;color:#94a3b8;border-bottom:1px solid rgba(255,255,255,0.1);white-space:nowrap;';
  const tdStyle = 'padding:6px 8px;font-size:12px;border-bottom:1px solid rgba(255,255,255,0.06);white-space:nowrap;';
  return `<div style="${cardStyle}display:flex;flex-direction:column;gap:8px;">
    <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap;">
      <div>
        <span style="font-size:13px;font-weight:700;color:#f8fafc;">Provider 实时探活与多级备份状态</span>
        <span class="muted" style="font-size:11px;margin-left:8px;">真实最小请求探活 · 连续失败自动熔断并切备份 · 探测恢复后自动切回</span>
      </div>
      <button type="button" class="subtle-btn" id="stats-probe-all-providers" style="padding:4px 10px;font-size:11.5px;" ${probingAll ? 'disabled' : ''}>
        ${probingAll ? '探活中…' : '立即全部探活'}
      </button>
    </div>
    ${list.length === 0 ? '<div class="muted" style="font-size:12px;">暂无已配置 Provider。</div>' : `
      <div style="overflow-x:auto;">
        <table style="width:100%;border-collapse:collapse;">
          <thead><tr>
            <th style="${thStyle}">Provider</th>
            <th style="${thStyle}">状态</th>
            <th style="${thStyle}">模型</th>
            <th style="${thStyle}text-align:right;">10m均延迟 / 最近</th>
            <th style="${thStyle}text-align:right;">连续失败 / 切换</th>
            <th style="${thStyle}">最近错误</th>
            <th style="${thStyle}text-align:right;">操作</th>
          </tr></thead>
          <tbody>
            ${list.map((p) => {
              const isProbing = uiState.probingProvider === p.providerId;
              return `<tr>
                <td style="${tdStyle}"><strong>${esc(p.label || p.providerId)}</strong> <code style="font-size:10.5px;opacity:0.75;">${esc(p.providerId)}</code>${!p.enabled ? ' <span class="muted">(已禁用)</span>' : ''}</td>
                <td style="${tdStyle}">${circuitBadge(p.circuit)}</td>
                <td style="${tdStyle}"><span class="muted">${esc(p.lastModel || p.model || '—')}</span></td>
                <td style="${tdStyle}text-align:right;" title="10分钟均值: ${p.avgLatency10mMs != null ? `${p.avgLatency10mMs} ms (${p.samples10m || 0}次)` : '样本不足'} · 最近单次: ${p.lastLatencyMs != null ? `${p.lastLatencyMs} ms` : '—'}">${p.avgLatency10mMs != null ? `${p.avgLatency10mMs} ms <span class="muted" style="font-size:10.5px;">(${p.samples10m || 0})</span>` : (p.lastLatencyMs != null ? `${p.lastLatencyMs} ms` : '—')}</td>
                <td style="${tdStyle}text-align:right;color:${p.consecutiveFailures > 0 ? '#f87171' : '#94a3b8'};">${p.consecutiveFailures || 0} / ${p.failoverCount || 0}</td>
                <td style="${tdStyle}max-width:260px;overflow:hidden;text-overflow:ellipsis;color:#fca5a5;" title="${esc(p.lastError || '')}">${esc(p.lastError || '—')}</td>
                <td style="${tdStyle}text-align:right;">
                  <button type="button" class="subtle-btn" data-probe-provider="${esc(p.providerId)}" style="padding:2px 8px;font-size:11px;" ${isProbing || !p.enabled ? 'disabled' : ''}>${isProbing ? '探测中…' : '探活'}</button>
                </td>
              </tr>`;
            }).join('')}
          </tbody>
        </table>
      </div>
    `}
  </div>`;
}

function fmtNum(n) {
  const num = Number(n || 0);
  if (!Number.isFinite(num)) return '0';
  if (num >= 1_000_000) return `${(num / 1_000_000).toFixed(2)}M`;
  if (num >= 10_000) return `${(num / 1_000).toFixed(1)}K`;
  return num.toLocaleString('en-US');
}

function fmtExact(n) {
  return Number(n || 0).toLocaleString('en-US');
}

function fmtPct(v) {
  const num = Number(v || 0);
  return `${Number.isFinite(num) ? num.toFixed(1) : '0.0'}%`;
}

function buildQueryParams() {
  const params = { range: uiState.range };
  if (uiState.range === 'custom') {
    if (uiState.from) params.from = uiState.from;
    if (uiState.to) params.to = uiState.to;
  }
  if (uiState.timezone) {
    params.timezone = uiState.timezone;
    if (uiState.saveTimezoneNext) {
      params.saveTimezone = 'true';
    }
  }
  if (uiState.providerId) params.providerId = uiState.providerId;
  if (uiState.model) params.model = uiState.model;
  if (uiState.projectId) params.projectId = uiState.projectId;
  if (uiState.agentCategory) params.agentCategory = uiState.agentCategory;
  if (uiState.workRole) params.workRole = uiState.workRole;
  return params;
}

function renderCacheAnomalyPanel(anomalies, cardStyle) {
  const report = anomalies || {
    status: 'healthy',
    warningCount: 0,
    criticalCount: 0,
    suppressedCount: 0,
    baselineDays: 14,
    activeAlerts: [],
    suppressedItems: [],
    knownPatterns: [],
  };
  const active = Array.isArray(report.activeAlerts) ? report.activeAlerts : [];
  const suppressed = Array.isArray(report.suppressedItems) ? report.suppressedItems : [];
  const patterns = Array.isArray(report.knownPatterns) ? report.knownPatterns : [];
  const isCrit = report.status === 'critical';
  const isWarn = report.status === 'warning';
  const borderColor = isCrit
    ? 'rgba(248,113,113,0.5)'
    : isWarn
      ? 'rgba(251,191,36,0.45)'
      : 'rgba(74,222,128,0.3)';
  const bg = isCrit
    ? 'rgba(248,113,113,0.06)'
    : isWarn
      ? 'rgba(251,191,36,0.05)'
      : 'rgba(74,222,128,0.04)';

  const kindLabel = (k) => {
    if (k === 'historical_drop') return '历史异常下降';
    if (k === 'sustained_low') return '命中率持续偏低';
    if (k === 'bucket_drop') return '时段骤降';
    return '缓存异常';
  };

  const sevBadge = (s) => (s === 'critical'
    ? '<span class="subtle-btn" style="font-size:10.5px;padding:1px 6px;color:#f87171;border-color:rgba(248,113,113,0.5);">严重</span>'
    : '<span class="subtle-btn" style="font-size:10.5px;padding:1px 6px;color:#fbbf24;border-color:rgba(251,191,36,0.5);">警告</span>');

  const statusBadge = isCrit
    ? `<span class="subtle-btn" style="font-size:11px;padding:1px 8px;color:#f87171;border-color:rgba(248,113,113,0.5);">严重告警 · ${active.length} 项</span>`
    : isWarn
      ? `<span class="subtle-btn" style="font-size:11px;padding:1px 8px;color:#fbbf24;border-color:rgba(251,191,36,0.5);">异常预警 · ${active.length} 项</span>`
      : '<span class="subtle-btn" style="font-size:11px;padding:1px 8px;color:#4ade80;border-color:rgba(74,222,128,0.4);">缓存命中正常</span>';

  return `<div style="${cardStyle}border-color:${borderColor};background:${bg};display:flex;flex-direction:column;gap:10px;" id="stats-cache-anomaly-panel">
    <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap;">
      <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
        <span style="font-size:13px;font-weight:700;color:#f8fafc;">缓存命中率异常告警与历史对比</span>
        ${statusBadge}
      </div>
      <span class="muted" style="font-size:11px;">对比近 ${report.baselineDays || 14} 天历史基线 · 识别非规律下降、持续偏低与时段骤降</span>
    </div>
    ${active.length === 0 ? `
      <div style="font-size:12px;color:#bbf7d0;">当前筛选范围内未发现不符合历史规律的缓存命中率异常下降或持续偏低。</div>
    ` : `
      <div style="display:flex;flex-direction:column;gap:8px;">
        ${active.map((a) => `
          <div style="padding:9px 11px;border-radius:8px;background:rgba(15,23,42,0.55);border:1px solid ${a.severity === 'critical' ? 'rgba(248,113,113,0.35)' : 'rgba(251,191,36,0.3)'};display:flex;justify-content:space-between;align-items:flex-start;gap:10px;flex-wrap:wrap;">
            <div style="display:flex;flex-direction:column;gap:4px;min-width:240px;flex:1;">
              <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
                ${sevBadge(a.severity)}
                <span class="subtle-btn" style="font-size:10.5px;padding:1px 6px;color:#93c5fd;">${esc(kindLabel(a.kind))}</span>
                <strong style="font-size:12.5px;color:#f8fafc;">${esc(a.targetLabel)}</strong>
              </div>
              <div style="font-size:12px;color:#e2e8f0;line-height:1.45;">${esc(a.summary)}</div>
              <div class="muted" style="font-size:11px;">
                当前命中 ${esc(fmtPct(a.currentHitRate))}${a.baselineHitRate != null ? ` · 历史基线 ${esc(fmtPct(a.baselineHitRate))}` : ''}${a.dropPoints != null ? ` · 下降 ${Number(a.dropPoints).toFixed(1)}pp` : ''} · 调用 ${fmtExact(a.calls)} 次 · 额外未命中约 ${esc(fmtNum(a.extraUncachedTokens))} Token
              </div>
              ${Array.isArray(a.attributions) && a.attributions.length > 0 ? `
                <div style="margin-top:4px;padding:6px 8px;border-radius:6px;background:rgba(30,41,59,0.55);border:1px solid rgba(148,163,184,0.18);display:flex;flex-direction:column;gap:4px;">
                  <div class="muted" style="font-size:10.5px;font-weight:600;color:#cbd5e1;">自动归因（按未命中 Token 占比）</div>
                  ${a.attributions.map((attr) => `
                    <div style="font-size:11px;color:#e2e8f0;line-height:1.4;display:flex;flex-direction:column;gap:1px;">
                      <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
                        <span class="subtle-btn" style="font-size:10px;padding:0px 5px;color:#fcd34d;border-color:rgba(251,191,36,0.35);">${esc(attr.label)}</span>
                        <span style="color:#93c5fd;font-weight:600;">${Number(attr.sharePercent || 0).toFixed(1)}%</span>
                        <span class="muted">· 未命中 ${esc(fmtNum(attr.uncachedTokens || 0))} Token · ${fmtExact(attr.occurrences || 0)} 次${Array.isArray(attr.sampleTaskIds) && attr.sampleTaskIds.length > 0 ? ` · 样本 ${esc(attr.sampleTaskIds.join(', '))}` : ''}</span>
                      </div>
                      <div class="muted" style="font-size:10.5px;">${esc(attr.detail || '')}</div>
                    </div>
                  `).join('')}
                </div>
              ` : ''}
            </div>
            <button type="button" class="subtle-btn" data-mark-known-cache-scope="${esc(a.scope)}" data-mark-known-cache-key="${esc(a.targetKey)}" data-mark-known-cache-label="${esc(a.targetLabel)}" style="padding:4px 9px;font-size:11px;flex-shrink:0;" title="将其标记为已知规律，后续不再触发异常告警">
              标为已知规律
            </button>
          </div>
        `).join('')}
      </div>
    `}
    ${(suppressed.length > 0 || patterns.length > 0) ? `
      <details style="font-size:11.5px;">
        <summary class="muted" style="cursor:pointer;user-select:none;">已排除的已知规律（当前命中 ${suppressed.length} 项 · 已配置规则 ${patterns.length} 条）</summary>
        <div style="display:flex;flex-direction:column;gap:6px;margin-top:8px;">
          ${suppressed.map((item) => `
            <div style="padding:7px 10px;border-radius:6px;background:rgba(15,23,42,0.35);border:1px solid rgba(255,255,255,0.08);display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap;">
              <div>
                <strong style="color:#cbd5e1;">${esc(item.targetLabel)}</strong>
                <span class="muted"> · 命中 ${esc(fmtPct(item.currentHitRate))} · ${esc(item.knownPatternReason || '已知规律')}</span>
              </div>
              ${item.knownPatternId ? `<button type="button" class="subtle-btn" data-remove-known-cache-id="${esc(item.knownPatternId)}" style="padding:2px 8px;font-size:10.5px;">恢复告警</button>` : '<span class="muted" style="font-size:10.5px;">自动识别</span>'}
            </div>
          `).join('')}
          ${patterns.filter((p) => !suppressed.some((s) => s.knownPatternId === p.id)).map((p) => `
            <div style="padding:7px 10px;border-radius:6px;background:rgba(15,23,42,0.35);border:1px solid rgba(255,255,255,0.08);display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap;">
              <div>
                <code style="font-size:11px;">${esc(p.scope)}:${esc(p.targetKey)}</code>
                <span class="muted"> · ${esc(p.reason)}</span>
              </div>
              <button type="button" class="subtle-btn" data-remove-known-cache-id="${esc(p.id)}" style="padding:2px 8px;font-size:10.5px;">恢复告警</button>
            </div>
          `).join('')}
        </div>
      </details>
    ` : ''}
  </div>`;
}

function renderTimeChart(series, bucketUnit) {
  if (!Array.isArray(series) || series.length === 0) {
    return '<div class="muted" style="padding:24px 0;text-align:center;font-size:12px;">当前时间段内暂无 Token 消耗记录。</div>';
  }
  const maxTok = Math.max(1, ...series.map((p) => Number(p.totalTokens || 0)));
  const bars = series.map((p) => {
    const total = Number(p.totalTokens || 0);
    const cached = Math.min(total, Number(p.cachedInputTokens || 0));
    const output = Math.min(Math.max(0, total - cached), Number(p.outputTokens || 0));
    const uncachedIn = Math.max(0, total - cached - output);
    const totalPct = Math.max(2, Math.round((total / maxTok) * 100));
    const cachedPct = total > 0 ? Math.round((cached / total) * 100) : 0;
    const outPct = total > 0 ? Math.round((output / total) * 100) : 0;
    const inPct = Math.max(0, 100 - cachedPct - outPct);
    const hitRate = Number(p.inputTokens || 0) > 0 ? ((Number(p.cachedInputTokens || 0) / Number(p.inputTokens || 1)) * 100).toFixed(1) : '0.0';
    const tip = `${p.label}\n总 Token: ${fmtExact(total)}\n输入: ${fmtExact(p.inputTokens)} (缓存命中 ${fmtExact(p.cachedInputTokens)} · ${hitRate}%)\n输出: ${fmtExact(p.outputTokens)}\n调用: ${p.calls} 次 · 错误: ${p.errors} 次`;
    const shortLabel = bucketUnit === 'hour' ? String(p.label || '').slice(-5) : String(p.label || '').slice(5);
    return `
      <div title="${esc(tip)}" style="flex:1;min-width:22px;display:flex;flex-direction:column;align-items:center;gap:4px;">
        <div style="font-size:10px;color:#94a3b8;white-space:nowrap;">${total > 0 ? esc(fmtNum(total)) : ''}</div>
        <div style="width:100%;max-width:34px;height:130px;display:flex;align-items:flex-end;background:rgba(255,255,255,0.03);border-radius:4px;overflow:hidden;">
          <div style="width:100%;height:${totalPct}%;display:flex;flex-direction:column-reverse;border-radius:4px 4px 0 0;overflow:hidden;">
            ${cachedPct > 0 ? `<div style="height:${cachedPct}%;background:#22c55e;" title="缓存命中 Token"></div>` : ''}
            ${inPct > 0 ? `<div style="height:${inPct}%;background:#3b82f6;" title="非缓存输入 Token"></div>` : ''}
            ${outPct > 0 ? `<div style="height:${outPct}%;background:#a855f7;" title="输出 Token"></div>` : ''}
          </div>
        </div>
        <div style="font-size:10px;color:#94a3b8;white-space:nowrap;">${esc(shortLabel)}</div>
        ${p.errors > 0 ? `<div style="font-size:9.5px;color:#f87171;">err:${p.errors}</div>` : '<div style="font-size:9.5px;opacity:0;">.</div>'}
      </div>
    `;
  }).join('');

  return `
    <div style="display:flex;align-items:center;gap:14px;font-size:11px;margin-bottom:8px;flex-wrap:wrap;" class="muted">
      <span><span style="display:inline-block;width:9px;height:9px;border-radius:2px;background:#22c55e;margin-right:4px;"></span>缓存命中 Input</span>
      <span><span style="display:inline-block;width:9px;height:9px;border-radius:2px;background:#3b82f6;margin-right:4px;"></span>非缓存 Input</span>
      <span><span style="display:inline-block;width:9px;height:9px;border-radius:2px;background:#a855f7;margin-right:4px;"></span>Output</span>
      <span>· 粒度：${bucketUnit === 'hour' ? '按小时' : '按天'}（悬停柱条查看精确数值）</span>
    </div>
    <div style="display:flex;align-items:flex-end;gap:6px;overflow-x:auto;padding:4px 2px 2px;">${bars}</div>
  `;
}

function renderShareBars(rows, labelFn, palette) {
  if (!Array.isArray(rows) || rows.length === 0) {
    return '<div class="muted" style="font-size:12px;padding:10px 0;">暂无数据</div>';
  }
  return `<div style="display:flex;flex-direction:column;gap:8px;">
    ${rows.map((r, i) => {
      const color = palette[i % palette.length];
      const pct = Math.max(0, Math.min(100, Number(r.sharePercent || 0)));
      return `
        <div style="display:flex;flex-direction:column;gap:4px;">
          <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;font-size:12px;">
            <span style="font-weight:600;color:#e2e8f0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">${esc(labelFn(r))}</span>
            <span style="flex-shrink:0;color:#cbd5e1;font-size:11.5px;">
              ${esc(fmtNum(r.totalTokens))} tok · <strong>${esc(fmtPct(pct))}</strong>
              <span class="muted"> · ${r.calls} 次 · 均值 ${esc(fmtNum(r.avgTokensPerCall))} · 缓存 ${esc(fmtPct(r.cacheHitRate))}${r.errorCalls > 0 ? ` · <span style="color:#f87171;">错误 ${r.errorCalls}</span>` : ''}</span>
            </span>
          </div>
          <div style="width:100%;height:7px;border-radius:999px;background:rgba(255,255,255,0.08);overflow:hidden;">
            <div style="width:${Math.max(pct > 0 ? 1 : 0, pct)}%;height:100%;background:${color};"></div>
          </div>
        </div>
      `;
    }).join('')}
  </div>`;
}

function renderDetailTable(data) {
  const thStyle = 'text-align:left;padding:7px 9px;font-size:11px;color:#94a3b8;border-bottom:1px solid rgba(255,255,255,0.1);white-space:nowrap;';
  const tdStyle = 'padding:7px 9px;font-size:12px;border-bottom:1px solid rgba(255,255,255,0.06);white-space:nowrap;';
  const numStyle = `${tdStyle}text-align:right;font-variant-numeric:tabular-nums;`;

  if (uiState.activeDetailTab === 'provider-key-model') {
    const rows = Array.isArray(data?.byProviderKeyModel) ? data.byProviderKeyModel : [];
    if (rows.length === 0) return '<div class="muted" style="font-size:12px;padding:12px 0;">暂无 Provider / Key / Model 明细数据</div>';
    return `<div style="overflow-x:auto;">
      <table style="width:100%;border-collapse:collapse;">
        <thead><tr>
          <th style="${thStyle}">Provider</th>
          <th style="${thStyle}">Key / 账号指纹</th>
          <th style="${thStyle}">Model</th>
          <th style="${thStyle}text-align:right;">调用次数</th>
          <th style="${thStyle}text-align:right;">总 Token</th>
          <th style="${thStyle}text-align:right;">平均 Token</th>
          <th style="${thStyle}text-align:right;">缓存命中率</th>
          <th style="${thStyle}text-align:right;">错误次数</th>
          <th style="${thStyle}text-align:right;">占比</th>
        </tr></thead>
        <tbody>
          ${rows.map((r) => `<tr>
            <td style="${tdStyle}"><code style="font-size:11px;padding:1px 5px;border-radius:4px;background:rgba(255,255,255,0.08);">${esc(r.providerId)}</code></td>
            <td style="${tdStyle}"><span class="muted" style="font-size:11.5px;">${esc(r.keyId)}</span></td>
            <td style="${tdStyle}"><strong>${esc(r.model)}</strong></td>
            <td style="${numStyle}">${fmtExact(r.calls)}</td>
            <td style="${numStyle}" title="输入 ${fmtExact(r.inputTokens)} / 输出 ${fmtExact(r.outputTokens)} / 缓存 ${fmtExact(r.cachedInputTokens)}">${fmtExact(r.totalTokens)}</td>
            <td style="${numStyle}">${fmtExact(r.avgTokensPerCall)}</td>
            <td style="${numStyle};color:#86efac;">${fmtPct(r.cacheHitRate)}</td>
            <td style="${numStyle};color:${r.errorCalls > 0 ? '#f87171' : '#94a3b8'};">${r.errorCalls} (${fmtPct(r.errorRate)})</td>
            <td style="${numStyle}">${fmtPct(r.sharePercent)}</td>
          </tr>`).join('')}
        </tbody>
      </table>
    </div>`;
  }

  if (uiState.activeDetailTab === 'project') {
    const rows = Array.isArray(data?.byProject) ? data.byProject : [];
    if (rows.length === 0) return '<div class="muted" style="font-size:12px;padding:12px 0;">暂无项目维度数据</div>';
    return `<div style="overflow-x:auto;">
      <table style="width:100%;border-collapse:collapse;">
        <thead><tr>
          <th style="${thStyle}">项目名称</th>
          <th style="${thStyle}text-align:right;">调用次数</th>
          <th style="${thStyle}text-align:right;">输入 Token</th>
          <th style="${thStyle}text-align:right;">输出 Token</th>
          <th style="${thStyle}text-align:right;">总 Token</th>
          <th style="${thStyle}text-align:right;">平均 Token</th>
          <th style="${thStyle}text-align:right;">缓存命中率</th>
          <th style="${thStyle}text-align:right;">错误次数</th>
          <th style="${thStyle}text-align:right;">占比</th>
        </tr></thead>
        <tbody>
          ${rows.map((r) => `<tr>
            <td style="${tdStyle}"><strong>${esc(r.projectName)}</strong></td>
            <td style="${numStyle}">${fmtExact(r.calls)}</td>
            <td style="${numStyle}">${fmtExact(r.inputTokens)}</td>
            <td style="${numStyle}">${fmtExact(r.outputTokens)}</td>
            <td style="${numStyle}">${fmtExact(r.totalTokens)}</td>
            <td style="${numStyle}">${fmtExact(r.avgTokensPerCall)}</td>
            <td style="${numStyle};color:#86efac;">${fmtPct(r.cacheHitRate)}</td>
            <td style="${numStyle};color:${r.errorCalls > 0 ? '#f87171' : '#94a3b8'};">${r.errorCalls}</td>
            <td style="${numStyle}">${fmtPct(r.sharePercent)}</td>
          </tr>`).join('')}
        </tbody>
      </table>
    </div>`;
  }

  const rows = Array.isArray(data?.byProjectAgentRole) ? data.byProjectAgentRole : [];
  if (rows.length === 0) return '<div class="muted" style="font-size:12px;padding:12px 0;">暂无项目 × Agent × 工作角色明细数据</div>';
  return `<div style="overflow-x:auto;">
    <table style="width:100%;border-collapse:collapse;">
      <thead><tr>
        <th style="${thStyle}">项目</th>
        <th style="${thStyle}">Agent 类型</th>
        <th style="${thStyle}">工作角色</th>
        <th style="${thStyle}text-align:right;">调用次数</th>
        <th style="${thStyle}text-align:right;">总 Token</th>
        <th style="${thStyle}text-align:right;">平均 Token</th>
        <th style="${thStyle}text-align:right;">缓存命中率</th>
        <th style="${thStyle}text-align:right;">错误次数</th>
        <th style="${thStyle}text-align:right;">占比</th>
      </tr></thead>
      <tbody>
        ${rows.map((r) => `<tr>
          <td style="${tdStyle}"><strong>${esc(r.projectName)}</strong></td>
          <td style="${tdStyle}"><span class="subtle-btn" style="font-size:10.5px;padding:1px 6px;">${esc(r.agentCategoryLabel)}</span></td>
          <td style="${tdStyle}"><span class="subtle-btn" style="font-size:10.5px;padding:1px 6px;color:#93c5fd;">${esc(r.workRoleLabel)}</span></td>
          <td style="${numStyle}">${fmtExact(r.calls)}</td>
          <td style="${numStyle}">${fmtExact(r.totalTokens)}</td>
          <td style="${numStyle}">${fmtExact(r.avgTokensPerCall)}</td>
          <td style="${numStyle};color:#86efac;">${fmtPct(r.cacheHitRate)}</td>
          <td style="${numStyle};color:${r.errorCalls > 0 ? '#f87171' : '#94a3b8'};">${r.errorCalls}</td>
          <td style="${numStyle}">${fmtPct(r.sharePercent)}</td>
        </tr>`).join('')}
      </tbody>
    </table>
  </div>`;
}

export async function renderUsageStatsView(containerEl) {
  if (!containerEl) return;
  const alreadyMounted = Boolean(containerEl.querySelector('.usage-stats-root'));
  if (!alreadyMounted) {
    containerEl.innerHTML = '<div class="msg system">正在加载用量统计…</div>';
  }
  const [data, sysData, healthData] = await Promise.all([
    apiClient.getUsageStats(buildQueryParams()).catch((err) => ({ ok: false, error: err?.message || String(err) })),
    apiClient.getSystemMetrics().catch(() => null),
    apiClient.getProvidersHealth().catch(() => null),
  ]);
  if (state.viewMode !== 'usage-stats') {
    stopMetricsRefresh();
    return;
  }
  uiState.saveTimezoneNext = false;
  const activeTimezone = (data?.timezone && String(data.timezone).trim()) || uiState.timezone || 'Asia/Shanghai';
  uiState.timezone = activeTimezone;

  const s = data?.summary || {};
  const providers = Array.isArray(data?.availableProviders) ? data.availableProviders : [];
  const models = Array.isArray(data?.availableModels) ? data.availableModels : [];
  const projects = Array.isArray(data?.availableProjects) ? data.availableProjects : [];

  const cardStyle = 'padding:12px 14px;border-radius:10px;border:1px solid rgba(255,255,255,0.09);background:rgba(255,255,255,0.025);';
  const kpiStyle = `${cardStyle}display:flex;flex-direction:column;gap:4px;`;

  containerEl.innerHTML = `<div class="usage-stats-root" style="display:flex;flex-direction:column;gap:14px;padding:4px 2px 24px;">
    ${renderLocalSystemPanel(sysData, cardStyle, kpiStyle)}
    ${renderProviderHealthPanel(healthData, cardStyle)}
    <div style="${cardStyle}display:flex;flex-wrap:wrap;align-items:center;justify-content:space-between;gap:10px;">
      <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
        <button type="button" class="subtle-btn ${uiState.range === 'today' ? 'active-approve' : ''}" data-stats-range="today" style="padding:5px 12px;font-size:12px;">今天</button>
        <button type="button" class="subtle-btn ${uiState.range === 'last_week' ? 'active-approve' : ''}" data-stats-range="last_week" style="padding:5px 12px;font-size:12px;">上一周（7天）</button>
        <button type="button" class="subtle-btn ${uiState.range === 'custom' ? 'active-approve' : ''}" data-stats-range="custom" style="padding:5px 12px;font-size:12px;">自定义日期</button>
        ${uiState.range === 'custom' ? `
          <input type="date" id="stats-from" class="ws-modal-input" style="width:auto;padding:4px 8px;font-size:12px;" value="${esc(uiState.from)}" />
          <span class="muted">至</span>
          <input type="date" id="stats-to" class="ws-modal-input" style="width:auto;padding:4px 8px;font-size:12px;" value="${esc(uiState.to)}" />
        ` : ''}
        <select id="stats-filter-timezone" class="ws-modal-input" title="按天/按小时统计口径时区（默认北京时间）" style="width:auto;padding:4px 8px;font-size:12px;">
          ${STATS_TIMEZONE_OPTIONS.map(([val, label]) => `<option value="${esc(val)}" ${activeTimezone === val ? 'selected' : ''}>${esc(label)}</option>`).join('')}
          ${!STATS_TIMEZONE_OPTIONS.some(([val]) => val === activeTimezone) ? `<option value="${esc(activeTimezone)}" selected>${esc(activeTimezone)}</option>` : ''}
        </select>
      </div>
      <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
        <select id="stats-filter-provider" class="ws-modal-input" style="width:auto;padding:4px 8px;font-size:12px;">
          <option value="">全部 Provider</option>
          ${providers.map((p) => `<option value="${esc(p)}" ${uiState.providerId === p ? 'selected' : ''}>${esc(p)}</option>`).join('')}
        </select>
        <select id="stats-filter-model" class="ws-modal-input" style="width:auto;padding:4px 8px;font-size:12px;">
          <option value="">全部 Model</option>
          ${models.map((m) => `<option value="${esc(m)}" ${uiState.model === m ? 'selected' : ''}>${esc(m)}</option>`).join('')}
        </select>
        <select id="stats-filter-project" class="ws-modal-input" style="width:auto;padding:4px 8px;font-size:12px;">
          <option value="">全部项目</option>
          ${projects.map(([pid, pname]) => `<option value="${esc(pid)}" ${uiState.projectId === pid ? 'selected' : ''}>${esc(pname)}</option>`).join('')}
        </select>
        <select id="stats-filter-agent" class="ws-modal-input" style="width:auto;padding:4px 8px;font-size:12px;">
          <option value="">全部 Agent</option>
          <option value="ceo" ${uiState.agentCategory === 'ceo' ? 'selected' : ''}>总控 CEO</option>
          <option value="explicit" ${uiState.agentCategory === 'explicit' ? 'selected' : ''}>显式 Agent</option>
          <option value="implicit" ${uiState.agentCategory === 'implicit' ? 'selected' : ''}>隐式编排 Agent</option>
          <option value="subagent" ${uiState.agentCategory === 'subagent' ? 'selected' : ''}>子 Agent</option>
          <option value="memory" ${uiState.agentCategory === 'memory' ? 'selected' : ''}>记忆 Agent</option>
        </select>
        <select id="stats-filter-role" class="ws-modal-input" style="width:auto;padding:4px 8px;font-size:12px;">
          <option value="">全部工作角色</option>
          <option value="planner" ${uiState.workRole === 'planner' ? 'selected' : ''}>Planner（规划）</option>
          <option value="worker" ${uiState.workRole === 'worker' ? 'selected' : ''}>Worker（执行）</option>
          <option value="task_review" ${uiState.workRole === 'task_review' ? 'selected' : ''}>Task Review（任务审查）</option>
          <option value="memory_review" ${uiState.workRole === 'memory_review' ? 'selected' : ''}>Memory Review（记忆审查）</option>
          <option value="reviewer" ${uiState.workRole === 'reviewer' ? 'selected' : ''}>Reviewer（历史审查）</option>
          <option value="orchestration" ${uiState.workRole === 'orchestration' ? 'selected' : ''}>隐式编排</option>
          <option value="interaction" ${uiState.workRole === 'interaction' ? 'selected' : ''}>显式对话 / 总控</option>
          <option value="memory" ${uiState.workRole === 'memory' ? 'selected' : ''}>记忆整理</option>
        </select>
        <button type="button" class="send-btn" id="stats-refresh-btn" style="padding:5px 12px;font-size:12px;">刷新</button>
      </div>
    </div>

    <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(160px,1fr));gap:10px;">
      <div style="${kpiStyle}">
        <span class="muted" style="font-size:11.5px;">总消耗 Token</span>
        <strong style="font-size:22px;color:#f8fafc;">${esc(fmtNum(s.totalTokens))}</strong>
        <span class="muted" style="font-size:11px;">输入 ${esc(fmtNum(s.inputTokens))} · 输出 ${esc(fmtNum(s.outputTokens))}</span>
      </div>
      <div style="${kpiStyle}">
        <span class="muted" style="font-size:11.5px;">总调用次数</span>
        <strong style="font-size:22px;color:#93c5fd;">${esc(fmtExact(s.calls))}</strong>
        <span class="muted" style="font-size:11px;">成功 ${esc(fmtExact(s.successCalls))} · 平均延迟 ${esc(s.avgLatencyMs || 0)}ms</span>
      </div>
      <div style="${kpiStyle}">
        <span class="muted" style="font-size:11.5px;">平均每次调用 Token</span>
        <strong style="font-size:22px;color:#c4b5fd;">${esc(fmtNum(s.avgTokensPerCall))}</strong>
        <span class="muted" style="font-size:11px;">精确均值 ${esc(fmtExact(s.avgTokensPerCall))}</span>
      </div>
      <div style="${kpiStyle}${data?.cacheAnomalies?.status === 'critical' ? 'border-color:rgba(248,113,113,0.55);' : data?.cacheAnomalies?.status === 'warning' ? 'border-color:rgba(251,191,36,0.5);' : ''}">
        <span class="muted" style="font-size:11.5px;">缓存命中率</span>
        <strong style="font-size:22px;color:${data?.cacheAnomalies?.status === 'critical' ? '#f87171' : data?.cacheAnomalies?.status === 'warning' ? '#fbbf24' : '#4ade80'};">${esc(fmtPct(s.cacheHitRate))}</strong>
        <span class="muted" style="font-size:11px;">命中 ${esc(fmtNum(s.cachedInputTokens))} Token${(data?.cacheAnomalies?.activeAlerts?.length || 0) > 0 ? ` · ${data.cacheAnomalies.activeAlerts.length} 项异常` : ''}</span>
      </div>
      <div style="${kpiStyle}">
        <span class="muted" style="font-size:11.5px;">错误次数 / 错误率</span>
        <strong style="font-size:22px;color:${(s.errorCalls || 0) > 0 ? '#f87171' : '#86efac'};">${esc(fmtExact(s.errorCalls))}</strong>
        <span class="muted" style="font-size:11px;">错误率 ${esc(fmtPct(s.errorRate))}</span>
      </div>
    </div>

    ${renderCacheAnomalyPanel(data?.cacheAnomalies, cardStyle)}

    <div style="${cardStyle}">
      <div style="font-size:13px;font-weight:600;margin-bottom:6px;">按时间 Token 消耗趋势</div>
      ${renderTimeChart(data?.timeSeries || [], data?.bucketUnit || 'hour')}
    </div>

    <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(320px,1fr));gap:12px;">
      <div style="${cardStyle}">
        <div style="font-size:13px;font-weight:600;margin-bottom:10px;">各 Model 用量与占比</div>
        ${renderShareBars(data?.byModel || [], (r) => r.model, ['#3b82f6', '#8b5cf6', '#10b981', '#f59e0b', '#ec4899', '#06b6d4'])}
      </div>
      <div style="${cardStyle}">
        <div style="font-size:13px;font-weight:600;margin-bottom:10px;">按项目消耗与占比</div>
        ${renderShareBars(data?.byProject || [], (r) => r.projectName, ['#22c55e', '#3b82f6', '#f59e0b', '#a855f7', '#06b6d4', '#f43f5e'])}
      </div>
    </div>

    <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(320px,1fr));gap:12px;">
      <div style="${cardStyle}">
        <div style="font-size:13px;font-weight:600;margin-bottom:10px;">按 Agent 类型分布（显式 / 隐式 / 子 Agent / 记忆）</div>
        ${renderShareBars(data?.byAgentCategory || [], (r) => r.label, ['#38bdf8', '#a78bfa', '#34d399', '#fbbf24', '#fb7185'])}
      </div>
      <div style="${cardStyle}">
        <div style="font-size:13px;font-weight:600;margin-bottom:10px;">按工作角色分布（Planner / Worker / Reviewer 等）</div>
        ${renderShareBars(data?.byWorkRole || [], (r) => r.label, ['#60a5fa', '#c084fc', '#4ade80', '#facc15', '#f472b6', '#2dd4bf'])}
      </div>
    </div>

    <div style="${cardStyle}">
      <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap;margin-bottom:10px;">
        <div style="display:flex;gap:6px;flex-wrap:wrap;">
          <button type="button" class="subtle-btn ${uiState.activeDetailTab === 'provider-key-model' ? 'active-approve' : ''}" data-stats-detail-tab="provider-key-model" style="padding:4px 10px;font-size:12px;">Provider × Key × Model 明细</button>
          <button type="button" class="subtle-btn ${uiState.activeDetailTab === 'project' ? 'active-approve' : ''}" data-stats-detail-tab="project" style="padding:4px 10px;font-size:12px;">项目汇总表</button>
          <button type="button" class="subtle-btn ${uiState.activeDetailTab === 'agent-role' ? 'active-approve' : ''}" data-stats-detail-tab="agent-role" style="padding:4px 10px;font-size:12px;">项目 × Agent × 工作角色明细</button>
        </div>
      </div>
      ${renderDetailTable(data)}
    </div>
  </div>`;

  // Bind controls
  containerEl.querySelectorAll('[data-stats-range]').forEach((btn) => {
    btn.addEventListener('click', () => {
      uiState.range = btn.getAttribute('data-stats-range') || 'today';
      void renderUsageStatsView(containerEl);
    });
  });
  containerEl.querySelectorAll('[data-stats-detail-tab]').forEach((btn) => {
    btn.addEventListener('click', () => {
      uiState.activeDetailTab = btn.getAttribute('data-stats-detail-tab') || 'provider-key-model';
      void renderUsageStatsView(containerEl);
    });
  });
  containerEl.querySelector('#stats-from')?.addEventListener('change', (e) => {
    uiState.from = e.target.value;
    void renderUsageStatsView(containerEl);
  });
  containerEl.querySelector('#stats-to')?.addEventListener('change', (e) => {
    uiState.to = e.target.value;
    void renderUsageStatsView(containerEl);
  });
  containerEl.querySelector('#stats-filter-timezone')?.addEventListener('change', (e) => {
    uiState.timezone = e.target.value;
    uiState.saveTimezoneNext = true;
    void renderUsageStatsView(containerEl);
  });
  containerEl.querySelector('#stats-filter-provider')?.addEventListener('change', (e) => {
    uiState.providerId = e.target.value;
    void renderUsageStatsView(containerEl);
  });
  containerEl.querySelector('#stats-filter-model')?.addEventListener('change', (e) => {
    uiState.model = e.target.value;
    void renderUsageStatsView(containerEl);
  });
  containerEl.querySelector('#stats-filter-project')?.addEventListener('change', (e) => {
    uiState.projectId = e.target.value;
    void renderUsageStatsView(containerEl);
  });
  containerEl.querySelector('#stats-filter-agent')?.addEventListener('change', (e) => {
    uiState.agentCategory = e.target.value;
    void renderUsageStatsView(containerEl);
  });
  containerEl.querySelector('#stats-filter-role')?.addEventListener('change', (e) => {
    uiState.workRole = e.target.value;
    void renderUsageStatsView(containerEl);
  });
  containerEl.querySelector('#stats-refresh-btn')?.addEventListener('click', () => {
    void renderUsageStatsView(containerEl);
  });
  containerEl.querySelector('#stats-open-remote-monitor')?.addEventListener('click', () => {
    stopMetricsRefresh();
    document.querySelector('[data-open-remote-monitor]')?.click();
  });
  containerEl.querySelector('#stats-toggle-low-power')?.addEventListener('click', async (ev) => {
    const btn = ev.currentTarget;
    const cur = sysData?.powerMode || {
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
      await apiClient.updateSystemPowerMode({ ...cur, enabled: !cur.enabled }, null, true);
    } catch (err) {
      alert(`切换低功耗模式失败：${err?.message || err}`);
    }
    void renderUsageStatsView(containerEl);
  });
  containerEl.querySelector('#stats-probe-all-providers')?.addEventListener('click', async () => {
    uiState.probingProvider = '__all__';
    void renderUsageStatsView(containerEl);
    try {
      await apiClient.probeProvidersHealth(null);
    } finally {
      uiState.probingProvider = null;
      if (state.viewMode === 'usage-stats') void renderUsageStatsView(containerEl);
    }
  });
  containerEl.querySelectorAll('[data-mark-known-cache-scope]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      const scope = btn.getAttribute('data-mark-known-cache-scope') || '';
      const targetKey = btn.getAttribute('data-mark-known-cache-key') || '';
      const label = btn.getAttribute('data-mark-known-cache-label') || targetKey;
      if (!scope || !targetKey) return;
      const reason = window.prompt(`将「${label}」标记为已知缓存规律，后续不再触发异常告警。\n请输入说明（可选）：`, '已知周期性/特定 Provider 规律');
      if (reason === null) return;
      btn.disabled = true;
      try {
        await apiClient.addKnownCachePattern(scope, targetKey, reason);
      } catch (err) {
        alert(`保存已知规律失败：${err?.message || err}`);
      }
      void renderUsageStatsView(containerEl);
    });
  });
  containerEl.querySelectorAll('[data-remove-known-cache-id]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      const id = btn.getAttribute('data-remove-known-cache-id') || '';
      if (!id) return;
      btn.disabled = true;
      try {
        await apiClient.removeKnownCachePattern(id);
      } catch (err) {
        alert(`恢复告警失败：${err?.message || err}`);
      }
      void renderUsageStatsView(containerEl);
    });
  });
  containerEl.querySelectorAll('[data-probe-provider]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      const pid = btn.getAttribute('data-probe-provider');
      if (!pid) return;
      uiState.probingProvider = pid;
      void renderUsageStatsView(containerEl);
      try {
        await apiClient.probeProvidersHealth(pid);
      } finally {
        uiState.probingProvider = null;
        if (state.viewMode === 'usage-stats') void renderUsageStatsView(containerEl);
      }
    });
  });

  if (!metricsRefreshTimer) {
    metricsRefreshTimer = setInterval(async () => {
      if (state.viewMode !== 'usage-stats') {
        stopMetricsRefresh();
        return;
      }
      if (uiState.probingProvider) return;
      const freshSys = await apiClient.getSystemMetrics().catch(() => null);
      if (state.viewMode !== 'usage-stats' || !freshSys) return;
      const panel = containerEl.querySelector('#stats-local-sys-panel');
      if (panel) {
        const tmp = document.createElement('div');
        tmp.innerHTML = renderLocalSystemPanel(freshSys, cardStyle, kpiStyle);
        const nextPanel = tmp.firstElementChild;
        if (nextPanel) {
          panel.replaceWith(nextPanel);
          nextPanel.querySelector('#stats-open-remote-monitor')?.addEventListener('click', () => {
            stopMetricsRefresh();
            document.querySelector('[data-open-remote-monitor]')?.click();
          });
          nextPanel.querySelector('#stats-toggle-low-power')?.addEventListener('click', async (ev) => {
            const btn = ev.currentTarget;
            const cur = freshSys?.powerMode || {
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
              await apiClient.updateSystemPowerMode({ ...cur, enabled: !cur.enabled }, null, true);
            } catch (err) {
              alert(`切换低功耗模式失败：${err?.message || err}`);
            }
            void renderUsageStatsView(containerEl);
          });
        }
      }
    }, 5000);
  }
}
