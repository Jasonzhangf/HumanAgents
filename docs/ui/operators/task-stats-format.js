/**
 * Operator layer: single shared pure formatter & declarative time-range table
 * for per-task, per-project, and global execution/token telemetry.
 */

import { esc, isTerminalTaskStatus } from './task-tree.js';

// @table:ui object=StatsTimeRangeOption kind=stats_time_ranges module=stats
export const STATS_TIME_RANGE_OPTIONS_TABLE = [
  { id: 'today', label: '当日' },
  { id: 'last_week', label: '7日' },
  { id: 'cycle', label: '周期（30日）' },
  { id: 'history', label: '历史' },
  { id: 'custom', label: '自定义' },
];

export const PROJECT_USAGE_RANGE_OPTIONS = STATS_TIME_RANGE_OPTIONS_TABLE.filter(
  (item) => item.id !== 'custom',
);

export function formatCompactTokenCount(n) {
  const num = Number(n || 0);
  if (!Number.isFinite(num) || num <= 0) return '0';
  if (num >= 1_000_000) return `${(num / 1_000_000).toFixed(2)}M`;
  if (num >= 10_000) return `${(num / 1_000).toFixed(1)}K`;
  if (num >= 1_000) return `${(num / 1_000).toFixed(1).replace(/\.0$/, '')}K`;
  return Math.round(num).toLocaleString('en-US');
}

export function formatExactCount(n) {
  const num = Number(n || 0);
  return Number.isFinite(num) ? Math.round(num).toLocaleString('en-US') : '0';
}

export function formatPercent(v) {
  const num = Number(v || 0);
  return `${Number.isFinite(num) ? num.toFixed(1) : '0.0'}%`;
}

export function formatExecDuration(ms) {
  const n = Number(ms);
  if (!Number.isFinite(n) || n <= 0) return '';
  if (n < 1000) return `${Math.round(n)}ms`;
  const totalSec = n / 1000;
  if (totalSec < 60) return `${totalSec.toFixed(1).replace(/\.0$/, '')}s`;
  const mins = Math.floor(totalSec / 60);
  const secs = Math.round(totalSec % 60);
  if (mins < 60) return secs > 0 ? `${mins}m ${secs}s` : `${mins}m`;
  const hrs = Math.floor(mins / 60);
  const remMins = mins % 60;
  return remMins > 0 ? `${hrs}h ${remMins}m` : `${hrs}h`;
}

export function computeCacheHitRatePct(inputTokens, cachedInputTokens, backendRate = null) {
  if (backendRate !== null && backendRate !== undefined && Number.isFinite(Number(backendRate))) {
    return Math.max(0, Math.min(100, Number(backendRate)));
  }
  const inTok = Number(inputTokens || 0);
  const cachedTok = Number(cachedInputTokens || 0);
  if (!Number.isFinite(inTok) || inTok <= 0) return null;
  return Math.max(0, Math.min(100, (cachedTok / inTok) * 100));
}

export function formatCacheHitRateText(pct) {
  if (pct === null || pct === undefined || !Number.isFinite(pct)) return '';
  return `${pct.toFixed(1).replace(/\.0$/, '')}%`;
}

export function extractTaskTelemetry(task = null, nowMs = Date.now()) {
  if (!task || typeof task !== 'object') {
    return {
      isLive: false,
      startedAt: '',
      durationMs: 0,
      durationText: '',
      totalLatencyMs: 0,
      modelCalls: 0,
      toolCalls: 0,
      model: '',
      providerId: '',
      modelLabel: '',
      inputTokens: 0,
      outputTokens: 0,
      cachedInputTokens: 0,
      totalTokens: 0,
      cacheHitRatePct: null,
      cacheHitRateText: '',
      hasTelemetry: false,
    };
  }
  const ls = (task.liveStats && typeof task.liveStats === 'object') ? task.liveStats : {};
  const tech = (task.technicalDetails && typeof task.technicalDetails === 'object') ? task.technicalDetails : {};
  const isLive = Boolean(task.isRuntimeBusy) || !isTerminalTaskStatus(task);
  const startedAt = String(task.createdAt || ls.firstCallAt || '').trim();
  const createdMs = startedAt ? Date.parse(startedAt) : NaN;
  const endRaw = task.closedAt || task.updatedAt || ls.lastExecutionAt || '';
  const endMs = isLive ? nowMs : (endRaw ? Date.parse(endRaw) : NaN);
  const wallMs = Number.isFinite(createdMs) && Number.isFinite(endMs)
    ? Math.max(0, endMs - createdMs)
    : 0;
  const backendDurationMs = Number(ls.durationMs || 0);
  const totalLatencyMs = Number(ls.totalLatencyMs || 0);
  const durationMs = isLive
    ? Math.max(wallMs, backendDurationMs, totalLatencyMs)
    : Math.max(backendDurationMs, wallMs, totalLatencyMs);

  const model = String(ls.model || tech.model || task.modelOverride || '').trim();
  const providerId = String(ls.providerId || tech.providerId || task.providerId || '').trim();
  const modelCalls = Number(ls.modelCalls ?? task.turnCount ?? tech.turnCount ?? 0) || 0;
  const toolCalls = Number(ls.toolCalls || 0) || 0;
  const inputTokens = Number(ls.inputTokens || 0) || 0;
  const outputTokens = Number(ls.outputTokens || 0) || 0;
  const cachedInputTokens = Number(ls.cachedInputTokens || 0) || 0;
  const totalTokens = Number(ls.totalTokens ?? tech.totalTokens ?? (inputTokens + outputTokens)) || 0;
  const cacheHitRatePct = computeCacheHitRatePct(inputTokens, cachedInputTokens, ls.cacheHitRate);
  const cacheHitRateText = formatCacheHitRateText(cacheHitRatePct);
  const modelLabel = model
    ? (providerId && providerId !== 'default' ? `${providerId} / ${model}` : model)
    : (providerId || '');
  const hasTelemetry = Boolean(
    modelCalls > 0 || toolCalls > 0 || totalTokens > 0 || inputTokens > 0 || outputTokens > 0 || totalLatencyMs > 0,
  );
  return {
    isLive,
    startedAt,
    durationMs,
    durationText: formatExecDuration(durationMs),
    totalLatencyMs,
    modelCalls,
    toolCalls,
    model,
    providerId,
    modelLabel,
    inputTokens,
    outputTokens,
    cachedInputTokens,
    totalTokens,
    cacheHitRatePct,
    cacheHitRateText,
    hasTelemetry,
  };
}

/**
 * Shared execution & token telemetry chip strip rendered during live runs,
 * on task cards, delegated worker cards, project overview, and task history.
 */
export function renderTaskExecutionStatsBarHtml(task, opts = {}) {
  const {
    compact = false,
    showLiveTimer = true,
    showIfEmpty = false,
    extraClass = '',
    prefixHtml = '',
  } = opts;
  const tel = extractTaskTelemetry(task);
  if (!showIfEmpty && !tel.hasTelemetry && !tel.model && !tel.durationText) {
    return '';
  }

  const chips = [];
  if (prefixHtml) {
    chips.push(prefixHtml);
  }
  if (tel.durationText || (showLiveTimer && tel.isLive && tel.startedAt)) {
    const durInner = (showLiveTimer && tel.isLive && tel.startedAt)
      ? `<strong class="live-timer" data-started-at="${esc(tel.startedAt)}">${esc(tel.durationText || '0s')}</strong>`
      : `<strong>${esc(tel.durationText)}</strong>`;
    chips.push(`<span class="task-live-stat-chip is-duration" title="任务执行耗时${tel.totalLatencyMs > 0 ? `（模型累计 ${esc(formatExecDuration(tel.totalLatencyMs))}）` : ''}">耗时：${durInner}</span>`);
  }
  if (tel.modelCalls > 0 || tel.toolCalls > 0 || showIfEmpty) {
    const callsLabel = (!compact && tel.toolCalls > 0)
      ? `${tel.modelCalls} 次模型 / ${tel.toolCalls} 次工具`
      : `${tel.modelCalls} 次`;
    chips.push(`<span class="task-live-stat-chip is-calls" title="模型调用 ${tel.modelCalls} 次${tel.toolCalls > 0 ? ` · 工具调用 ${tel.toolCalls} 次` : ''}">调用：<strong>${esc(callsLabel)}</strong></span>`);
  }
  if (tel.model || tel.providerId) {
    chips.push(`<span class="task-live-stat-chip is-model" title="${esc(tel.modelLabel || tel.model || tel.providerId)}">模型：<code>${esc(tel.model || tel.providerId)}</code></span>`);
  }
  if (tel.inputTokens > 0 || tel.outputTokens > 0) {
    const tokTitle = `输入 ${formatExactCount(tel.inputTokens)} · 输出 ${formatExactCount(tel.outputTokens)} · 缓存 ${formatExactCount(tel.cachedInputTokens)} · 总计 ${formatExactCount(tel.totalTokens)}`;
    chips.push(`<span class="task-live-stat-chip is-tokens" title="${esc(tokTitle)}">入/出：<strong>${esc(formatCompactTokenCount(tel.inputTokens))} / ${esc(formatCompactTokenCount(tel.outputTokens))}</strong></span>`);
  } else if (tel.totalTokens > 0 || showIfEmpty) {
    chips.push(`<span class="task-live-stat-chip is-tokens" title="总 Token ${esc(formatExactCount(tel.totalTokens))}">Token：<strong>${esc(formatCompactTokenCount(tel.totalTokens))}</strong></span>`);
  }
  if (tel.cacheHitRateText) {
    const cacheCls = tel.cacheHitRatePct >= 50 ? ' is-cache-high' : ' is-cache-low';
    chips.push(`<span class="task-live-stat-chip${cacheCls}" title="输入 ${formatExactCount(tel.inputTokens)} · 缓存命中 ${formatExactCount(tel.cachedInputTokens)}">缓存：<strong>${esc(tel.cacheHitRateText)}</strong></span>`);
  }
  if (chips.length === 0) return '';

  const cls = ['task-live-stats-bar', compact ? 'is-compact' : '', extraClass].filter(Boolean).join(' ');
  return `<div class="${esc(cls)}" aria-label="执行与 Token 统计">${chips.join('')}</div>`;
}
