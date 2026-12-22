/**
 * Views layer: sole owner of Project Center Overview presentation.
 * Strictly consumes `center.overview` from `GET /api/projects/{project_id}/center`
 * without fabricating progress percentages or synthetic needs-attention items.
 */

import { apiClient } from '../api/client.js';
import * as projectOverviewInspectorChips from '../operators/inspector-panel-chips.js';
import { state } from '../state/store.js';
import {
  esc,
  cleanTaskDisplayTitle,
  formatOwnerLabel,
  formatAttributedOwnerLabel,
  formatTimelineTime,
} from '../operators/task-tree.js';
import { withPreservedScroll } from '../operators/scroll-preserve.js';
import {
  renderLastActivityIsoSpanHtml,
  tickLiveActivityTimers,
} from '../operators/task-activity.js';
import {
  renderSwarmBoardPanelHtml,
  bindSwarmBoardHandlers,
} from '../components/swarm-board-panel.js';
import {
  PROJECT_USAGE_RANGE_OPTIONS,
  renderTaskExecutionStatsBarHtml,
  formatCompactTokenCount,
  formatExactCount,
  formatExecDuration,
  formatPercent,
} from '../operators/task-stats-format.js';

// @table:ui object=OverviewRoleLabel kind=overview_role_labels module=project_overview
const OWNER_ROLE_LABEL_TABLE = {
  ceo: '全局总控',
  explicit: '项目经理',
  implicit: '执行 Leader',
  worker: 'Worker',
  reviewer: 'Reviewer',
  patrol: '巡检',
  auditor: '深度审计',
  tech_master: '技术大师',
};

// @table:ui object=OverviewAttentionKind kind=overview_attention_kinds module=project_overview
const ATTENTION_KIND_META_TABLE = {
  ask_user: { label: '需要你回复', actionLabel: '前往回复 →', badgeCls: 'pc-biz-waiting', expectedInput: '请回答上方问题或选择预设选项' },
  approval: { label: '待人工审批', actionLabel: '前往审批 →', badgeCls: 'pc-biz-waiting', expectedInput: '请批准或拒绝该请求，可附说明' },
  design_paused_for_human: { label: '设计方案待裁决', actionLabel: '查看设计 →', badgeCls: 'pc-biz-review', expectedInput: '请确认当前设计方案或补充修改意见' },
  dead_upstream: { label: '依赖阻塞', actionLabel: '只读观测 →', badgeCls: 'pc-biz-failed', expectedInput: '系统内部自动处理（深度审计与交互 Agent 协调清理），仅提供只读观测' },
  pending_review: { label: '内部待审', actionLabel: '只读观测 →', badgeCls: 'pc-biz-review', expectedInput: '系统内部由父任务或独立 Reviewer 自动裁决，无需人工验收，仅提供只读观测' },
  failed: { label: '异常未闭环', actionLabel: '只读观测 →', badgeCls: 'pc-biz-failed', expectedInput: '系统内部由交互 Agent / 后台编排自动处理或止损，仅提供只读观测' },
};

// @table:ui object=OverviewInternalProgressMeta kind=overview_internal_progress module=project_overview
export const INTERNAL_PROGRESS_STATE_META_TABLE = {
  in_progress: { pulse: true, prefix: '最近活动 ', timerMode: 'executing', badgeCls: 'pc-biz-running' },
  waiting_parent: { pulse: false, prefix: '更新于 ', timerMode: 'waiting', badgeCls: 'pc-biz-waiting' },
  awaiting_handler: { pulse: false, prefix: '更新于 ', timerMode: 'waiting', badgeCls: 'pc-biz-review' },
  orphan_pending: { pulse: false, prefix: '更新于 ', timerMode: 'problem', badgeCls: 'pc-biz-failed' },
};

export function renderInternalUrgentProgressHtml(item) {
  const prog = item?.internalProgress;
  if (!prog || typeof prog !== 'object' || !prog.label) {
    return { pillsHtml: '', guidanceText: '' };
  }
  const st = String(prog.state || '').trim().toLowerCase();
  const meta = INTERNAL_PROGRESS_STATE_META_TABLE[st] || INTERNAL_PROGRESS_STATE_META_TABLE.awaiting_handler;
  const dotHtml = meta.pulse ? '<span class="pulse-dot"></span>' : '';
  const timerHtml = prog.lastActivityAt
    ? renderLastActivityIsoSpanHtml(prog.lastActivityAt, { mode: meta.timerMode, prefix: meta.prefix, compact: true })
    : '';
  const pillsHtml = `<span class="pc-status-badge ${esc(meta.badgeCls)}" style="display:inline-flex;align-items:center;gap:5px;">${dotHtml}${esc(prog.label)}</span>${timerHtml}`;
  const rawActor = prog.actorLabel ? String(prog.actorLabel).trim() : '';
  const actorDisplay = rawActor
    ? (/:(?:explicit|implicit|ceo|memory|patrol|auditor|tech_master)$/i.test(rawActor) ? formatOwnerLabel(rawActor) : rawActor)
    : '';
  const guidanceText = actorDisplay ? `${prog.label}（${actorDisplay}）` : String(prog.label || '');
  return { pillsHtml, guidanceText };
}

// @table:ui object=OverviewDeliveryOutcome kind=overview_delivery_outcomes module=project_overview
const DELIVERY_OUTCOME_LABEL_TABLE = {
  verified_delivered: '已审查交付',
  executed_pending_review: '待审查',
  plan_proposed: '方案已提出',
  investigated_only: '已完成调研',
  handed_off: '已移交',
  rejected: '已打回',
};

// @table:ui object=SwarmConcurrencyPreset kind=swarm_concurrency_presets module=project_overview
export const SWARM_CONCURRENCY_PRESET_TABLE = [
  { value: 2, label: '2', hint: '仅交互+后台编排（禁扇出）' },
  { value: 4, label: '4', hint: '最多 3 路 Worker' },
  { value: 6, label: '6', hint: '最多 5 路 Worker' },
  { value: 8, label: '8', hint: '最多 7 路 Worker' },
];

export function resolveProjectSwarmConcurrency(center, proj) {
  const sc = center?.swarmConcurrency;
  const globalMax = Math.max(2, Number(sc?.globalMaxConcurrency || 16));
  const rawMax = sc?.maxConcurrency ?? proj?.maxConcurrency ?? 8;
  const maxConcurrency = Math.min(globalMax, Math.max(2, Math.round(Number(rawMax) || 8)));
  const rawHigh = sc?.highConcurrency ?? proj?.highConcurrency ?? true;
  const highConcurrency = Boolean(rawHigh) && maxConcurrency >= 3;
  const rawBerserk = sc?.berserkMode ?? proj?.berserkMode ?? false;
  const berserkMode = Boolean(rawBerserk) && highConcurrency;
  const mode = highConcurrency ? 'parallel' : 'serial';
  const maxParallelFanout = highConcurrency ? Math.min(16, Math.max(1, maxConcurrency - 1)) : 1;
  return {
    highConcurrency,
    maxConcurrency,
    berserkMode,
    globalMaxConcurrency: globalMax,
    mode,
    maxParallelFanout,
  };
}

const SWARM_MAX_POLICY_TABLE = {
  serial: () => 2,
  ensureAtLeast4: ({ globalMax, curMax }) => Math.min(globalMax, curMax >= 3 ? curMax : 4),
  keep: ({ curMax }) => curMax,
  absolute: ({ globalMax, value }) => Math.min(globalMax, Math.max(2, Math.round(Number(value) || 2))),
  step: ({ globalMax, curMax, delta }) => Math.min(globalMax, Math.max(2, curMax + delta)),
};

const SWARM_BOOL_POLICY_TABLE = {
  false: () => false,
  true: () => true,
  deriveFromMax: ({ nextMax }) => nextMax >= 3,
  preserveParallel: ({ curParallel }) => curParallel,
  preserveBerserk: ({ curBerserk }) => curBerserk,
  preserveBerserkIfParallel: ({ curBerserk, nextMax }) => (nextMax >= 3 ? curBerserk : false),
};

// @table:ui object=SwarmConcurrencyTransition kind=swarm_concurrency_transition module=project_overview
export const SWARM_CONCURRENCY_TRANSITION_TABLE = [
  { actionType: 'toggle', curParallel: true, curBerserk: null, maxPolicy: 'serial', highPolicy: 'false', berserkPolicy: 'false' },
  { actionType: 'toggle', curParallel: false, curBerserk: null, maxPolicy: 'ensureAtLeast4', highPolicy: 'deriveFromMax', berserkPolicy: 'false' },
  { actionType: 'toggleBerserk', curParallel: false, curBerserk: false, maxPolicy: 'ensureAtLeast4', highPolicy: 'deriveFromMax', berserkPolicy: 'deriveFromMax' },
  { actionType: 'toggleBerserk', curParallel: true, curBerserk: false, maxPolicy: 'keep', highPolicy: 'true', berserkPolicy: 'true' },
  { actionType: 'toggleBerserk', curParallel: true, curBerserk: true, maxPolicy: 'keep', highPolicy: 'true', berserkPolicy: 'false' },
  { actionType: 'set', curParallel: null, curBerserk: null, maxPolicy: 'absolute', highPolicy: 'deriveFromMax', berserkPolicy: 'preserveBerserkIfParallel' },
  { actionType: 'step', curParallel: null, curBerserk: null, maxPolicy: 'step', highPolicy: 'deriveFromMax', berserkPolicy: 'preserveBerserkIfParallel' },
  { actionType: null, curParallel: null, curBerserk: null, maxPolicy: 'keep', highPolicy: 'preserveParallel', berserkPolicy: 'preserveBerserk' },
];

export function buildSwarmConcurrencyUpdate(current, action) {
  const globalMax = Math.max(2, Number(current?.globalMaxConcurrency || 16));
  const curMax = Math.min(globalMax, Math.max(2, Math.round(Number(current?.maxConcurrency || 8))));
  const curParallel = Boolean(current?.highConcurrency) && curMax >= 3;
  const curBerserk = Boolean(current?.berserkMode) && curParallel;
  const actionType = action?.type || null;
  const row = SWARM_CONCURRENCY_TRANSITION_TABLE.find((candidate) => (
    (candidate.actionType === null || candidate.actionType === actionType)
    && (candidate.curParallel === null || candidate.curParallel === curParallel)
    && (candidate.curBerserk === null || candidate.curBerserk === curBerserk)
  )) || SWARM_CONCURRENCY_TRANSITION_TABLE[SWARM_CONCURRENCY_TRANSITION_TABLE.length - 1];
  const ctx = {
    globalMax,
    curMax,
    curParallel,
    curBerserk,
    value: action?.value,
    delta: Math.round(Number(action?.delta) || 0),
  };
  const nextMax = SWARM_MAX_POLICY_TABLE[row.maxPolicy](ctx);
  const evalCtx = { ...ctx, nextMax };
  return {
    highConcurrency: SWARM_BOOL_POLICY_TABLE[row.highPolicy](evalCtx),
    maxConcurrency: nextMax,
    berserkMode: SWARM_BOOL_POLICY_TABLE[row.berserkPolicy](evalCtx),
  };
}

// @table:ui object=UrgentOpenRoute kind=urgent_open_route module=project_overview
export const URGENT_OPEN_ROUTE_TABLE = [
  { id: 'design', views: ['design'], panels: ['design'], kinds: ['design_paused_for_human'], requiresSessionTarget: false, handler: 'design', focusTab: null },
  { id: 'approvals', views: ['approvals'], panels: [], kinds: ['approval'], requiresSessionTarget: false, handler: 'approvalInbox', focusTab: null },
  { id: 'ask_user', views: [], panels: [], kinds: ['ask_user'], requiresSessionTarget: true, handler: 'agentSession', focusTab: null },
  { id: 'dead_upstream', views: [], panels: [], kinds: ['dead_upstream'], requiresSessionTarget: false, handler: 'taskDetail', focusTab: 'deps' },
  { id: 'task_detail', views: [], panels: [], kinds: [], requiresSessionTarget: false, handler: 'taskDetail', focusTab: 'summary' },
];

function rowMatchesUrgentRoute(row, route, kind, hasSessionTarget) {
  if (row.requiresSessionTarget && !hasSessionTarget) return false;
  const matchesView = row.views.includes(String(route.view || ''));
  const matchesPanel = row.panels.includes(String(route.panel || ''));
  const matchesKind = row.kinds.includes(String(kind || ''));
  return matchesView || matchesPanel || matchesKind || (row.views.length === 0 && row.panels.length === 0 && row.kinds.length === 0);
}

export function resolveUrgentOpenRoute(item, projectId) {
  if (!item) return null;
  const route = item.targetRoute || {};
  const kind = item.urgentKind || item.kind || '';
  const targetTaskId = route.taskId || item.sourceTaskId || item.id || null;
  const targetAgentKey = route.agentKey || item.initiator || null;
  const hasSessionTarget = Boolean(targetAgentKey || targetTaskId);
  const row = URGENT_OPEN_ROUTE_TABLE.find((candidate) => rowMatchesUrgentRoute(candidate, route, kind, hasSessionTarget));
  if (!row) return null;
  return {
    id: row.id,
    handler: row.handler,
    focusTab: row.focusTab,
    designId: route.designId || item.id || '',
    projectId: item.sourceProjectId || projectId || '',
    targetTaskId,
    targetAgentKey,
  };
}

const URGENT_OPEN_HANDLER_TABLE = {
  design: (target, actions) => actions.openPanel?.('design', { designId: target.designId, projectId: target.projectId }),
  approvalInbox: (_target, actions) => actions.openApprovalInbox?.(),
  agentSession: (target, actions) => actions.openAgentSession?.(target.targetAgentKey, target.targetTaskId),
  taskDetail: (target, actions) => {
    if (target.targetTaskId) actions.openTaskDetail?.(target.targetTaskId, { focusTab: target.focusTab || 'summary' });
  },
};

// @table:ui object=OverviewSectionTab kind=overview_section_tabs module=project_overview
export const OVERVIEW_SECTION_TAB_TABLE = [
  { id: 'all', label: '全部' },
  { id: 'human', label: '需你裁决' },
  { id: 'internal', label: '内部观察' },
  { id: 'running', label: '运行中' },
  { id: 'usage', label: '用量统计' },
  { id: 'patrol', label: '巡检' },
  { id: 'completed', label: '近期完成' },
];

const overviewUsageCache = new Map();
const overviewUsageSeq = new Map();

export function renderProjectUsagePanelHtml({
  projectId = '',
  isGlobalCeoScope = false,
  range = 'today',
  usageState = null,
} = {}) {
  const safeRange = PROJECT_USAGE_RANGE_OPTIONS.some((o) => o.id === range) ? range : 'today';
  const loading = Boolean(usageState?.loading);
  const error = usageState?.error ? String(usageState.error) : '';
  const data = usageState?.data || null;
  const s = data?.summary || {};
  const byTask = Array.isArray(data?.byTask) ? data.byTask : [];
  const byModel = Array.isArray(data?.byModel) ? data.byModel : [];
  const topModel = byModel[0]?.model || byTask[0]?.primaryModel || '—';
  const totalCalls = Number(s.calls || 0);
  const totalTokens = Number(s.totalTokens || 0);
  const inputTokens = Number(s.inputTokens || 0);
  const outputTokens = Number(s.outputTokens || 0);
  const cachedInputTokens = Number(s.cachedInputTokens || 0);
  const totalLatencyMs = Number(s.totalLatencyMs || 0);
  const cacheHitRate = Number(s.cacheHitRate || 0);
  const cacheColor = inputTokens === 0 ? 'inherit' : (cacheHitRate >= 50 ? '#86efac' : '#fbbf24');

  const rangeBtnsHtml = PROJECT_USAGE_RANGE_OPTIONS.map((opt) => (
    `<button type="button" role="tab" class="pc-swarm-pill${safeRange === opt.id ? ' is-active' : ''}" data-pc-usage-range="${esc(opt.id)}" aria-selected="${safeRange === opt.id ? 'true' : 'false'}">${esc(opt.label)}</button>`
  )).join('');

  const kpiHtml = data ? `
    <div class="pc-usage-kpi-grid">
      <div class="pc-usage-kpi">
        <span class="muted">总 Token</span>
        <strong>${esc(formatCompactTokenCount(totalTokens))}</strong>
        <span class="pc-usage-kpi-sub">入 ${esc(formatCompactTokenCount(inputTokens))} / 出 ${esc(formatCompactTokenCount(outputTokens))}</span>
      </div>
      <div class="pc-usage-kpi">
        <span class="muted">调用次数</span>
        <strong>${esc(formatExactCount(totalCalls))}</strong>
        <span class="pc-usage-kpi-sub">累计模型 ${esc(formatExecDuration(totalLatencyMs) || '—')}</span>
      </div>
      <div class="pc-usage-kpi">
        <span class="muted">主用模型</span>
        <strong class="pc-usage-model-val" title="${esc(topModel)}">${esc(topModel)}</strong>
        <span class="pc-usage-kpi-sub">${byModel.length > 1 ? `共 ${byModel.length} 个模型` : (data?.timezone || 'UTC+8')}</span>
      </div>
      <div class="pc-usage-kpi">
        <span class="muted">缓存命中率</span>
        <strong style="color:${cacheColor};">${esc(formatPercent(cacheHitRate))}</strong>
        <span class="pc-usage-kpi-sub">命中 ${esc(formatCompactTokenCount(cachedInputTokens))}</span>
      </div>
    </div>
  ` : '';

  let tableHtml = '';
  if (loading && !data) {
    tableHtml = '<div class="pc-empty">正在加载执行与 Token 统计…</div>';
  } else if (error && !data) {
    tableHtml = `<div class="pc-empty">统计加载失败：${esc(error)}</div>`;
  } else if (byTask.length === 0) {
    tableHtml = '<div class="pc-empty">当前时间窗口暂无任务模型调用记录。</div>';
  } else {
    tableHtml = `
      <div class="pc-usage-table-wrap">
        <table class="pc-usage-table">
          <thead>
            <tr>
              ${isGlobalCeoScope ? '<th>项目</th>' : ''}
              <th>任务</th>
              <th>状态</th>
              <th>模型</th>
              <th class="is-num">耗时</th>
              <th class="is-num">调用</th>
              <th class="is-num">输入</th>
              <th class="is-num">输出</th>
              <th class="is-num">缓存命中</th>
            </tr>
          </thead>
          <tbody>
            ${byTask.slice(0, 50).map((row) => {
              const rowCache = Number(row.cacheHitRate || 0);
              const rowCacheColor = Number(row.inputTokens || 0) === 0
                ? 'inherit'
                : (rowCache >= 50 ? '#86efac' : '#fbbf24');
              const durText = formatExecDuration(row.durationMs || row.totalLatencyMs) || '—';
              return `
                <tr class="is-clickable" data-pc-exec-task="${esc(row.taskId || '')}">
                  ${isGlobalCeoScope ? `<td class="pc-usage-proj">${esc(row.projectName || row.projectId || '—')}</td>` : ''}
                  <td class="pc-usage-task" title="${esc(row.taskTitle || row.taskId || '')}">${esc(row.taskTitle || row.taskId || '—')}</td>
                  <td><span class="pc-scope-chip">${esc(row.status || '—')}</span></td>
                  <td><code>${esc(row.primaryModel || '—')}</code></td>
                  <td class="is-num" title="模型累计 ${esc(formatExecDuration(row.totalLatencyMs) || '—')}">${esc(durText)}</td>
                  <td class="is-num">${esc(formatExactCount(row.calls))}</td>
                  <td class="is-num">${esc(formatCompactTokenCount(row.inputTokens))}</td>
                  <td class="is-num">${esc(formatCompactTokenCount(row.outputTokens))}</td>
                  <td class="is-num" style="color:${rowCacheColor};">${esc(formatPercent(rowCache))}</td>
                </tr>
              `;
            }).join('')}
          </tbody>
        </table>
      </div>
    `;
  }

  return `
    <section class="pc-section pc-tier-section pc-usage-panel" id="pc-overview-usage" data-pc-tier="usage" data-pc-section="usage-stats" data-pc-usage-project="${esc(projectId)}" data-pc-usage-active-range="${esc(safeRange)}">
      <div class="pc-section-head">
        <h4 class="pc-section-title">${isGlobalCeoScope ? '全局执行与 Token 统计' : '项目执行与 Token 统计'}</h4>
        <div class="pc-usage-head-controls">
          <div class="pc-swarm-presets" role="tablist" aria-label="统计时间窗口">${rangeBtnsHtml}</div>
          <button type="button" class="subtle-btn" data-pc-usage-refresh="1"${loading ? ' disabled' : ''}>${loading ? '同步中…' : '刷新统计'}</button>
        </div>
      </div>
      ${kpiHtml}
      ${tableHtml}
    </section>
  `;
}

// @table:ui object=OverviewPatrolTone kind=overview_patrol_tones module=project_overview
const PATROL_TONE_BADGE_TABLE = {
  live: 'pc-biz-executing',
  danger: 'pc-biz-failed',
  warn: 'pc-biz-waiting',
  ok: 'pc-biz-completed',
  muted: 'pc-biz-idle',
};

function renderPatrolCardHtml(p, { isGlobalCeoScope = false } = {}) {
  const toneCls = PATROL_TONE_BADGE_TABLE[String(p.tone || '').trim()] || 'pc-biz-idle';
  const isLive = Boolean(p.isLiveRunning);
  const pulseHtml = isLive ? '<span class="pulse-dot"></span>' : '';
  const stateLabel = p.runtimeLabel || (p.enabled ? '空闲待下次' : '已暂停');
  const enabledLabel = p.enabled ? '调度已启用' : '调度已暂停';
  const scheduleLabel = p.scheduleHuman || '周期未知';
  const nextRunText = p.nextRunAt ? formatTimelineTime(p.nextRunAt) : '未排程';
  const lastCheckText = p.lastRunAt ? formatTimelineTime(p.lastRunAt) : '尚未执行';
  const lastChangeText = p.lastChangedAt ? formatTimelineTime(p.lastChangedAt) : '暂无变更';
  const deltaSummary = p.lastDelta || p.checkState?.lastDelta || p.lastSummary || '等待首次基线核查';
  const focusText = p.checkState?.nextCheckFocus || '';
  const openActions = Array.isArray(p.actionItems)
    ? p.actionItems.filter((a) => String(a?.status || '').toLowerCase() !== 'verified_closed')
    : [];
  const deltaLog = Array.isArray(p.deltaLog) ? p.deltaLog.slice(-6).reverse() : [];
  const projectLabel = p.projectName || p.projectId || '全局';
  const deliverTarget = formatOwnerLabel(p.deliverToAgentKey || '');
  const showEnterProject = Boolean(isGlobalCeoScope && p.projectId && p.projectId !== 'global');

  const actionPreviewHtml = openActions.length > 0
    ? `<div class="pc-guidance-box" style="margin-top:4px;">
        <div class="pc-guidance-row"><span class="pc-guidance-key">行动项 (${openActions.length})</span><span>${esc(openActions[0].issueFound || '')}${openActions[0].remediationPlan ? ` → ${esc(openActions[0].remediationPlan)}` : ''}</span></div>
        ${openActions.length > 1 ? `<div class="pc-guidance-row"><span class="pc-guidance-key">其余待跟进</span><span>另有 ${openActions.length - 1} 项未闭环</span></div>` : ''}
      </div>`
    : '';

  const deltaRowsHtml = deltaLog.length === 0
    ? '<div class="muted" style="font-size:11.5px;">暂无增量检查轨迹。</div>'
    : deltaLog.map((d) => {
        const badge = d.changed ? '<span class="pc-status-badge pc-biz-waiting">有变更</span>' : '<span class="pc-status-badge pc-biz-idle">无变化</span>';
        const memTag = d.memoryWritten ? '<span class="pc-scope-chip">已落记忆</span>' : '';
        return `<div style="display:flex;align-items:flex-start;justify-content:space-between;gap:8px;padding:4px 0;border-bottom:1px solid rgba(255,255,255,0.06);font-size:11.5px;">
          <span style="display:inline-flex;align-items:center;gap:6px;flex-wrap:wrap;">${badge}${memTag}<span>${esc(d.deltaSummary || d.outcome || '')}</span></span>
          <span class="timeline-time-pill" style="flex-shrink:0;">${esc(formatTimelineTime(d.checkedAt))}</span>
        </div>`;
      }).join('');

  return `
    <article class="pc-item-card${isLive ? ' is-live-running' : ''}" data-pc-patrol-card="${esc(p.id || '')}">
      <div class="pc-item-row">
        <span class="pc-item-title${isLive ? ' pc-item-title-live' : ''}" title="${esc(p.title || '')}">${pulseHtml}<span>${esc(p.title || p.id || '巡检任务')}</span></span>
        <span class="pc-item-meta">
          <span class="pc-status-badge ${esc(toneCls)}">${esc(stateLabel)}</span>
          <span class="pc-scope-chip">${esc(enabledLabel)}</span>
        </span>
      </div>
      <div class="pc-item-meta">
        ${isGlobalCeoScope ? `<span class="pc-source-pill">${esc(projectLabel)}</span>` : ''}
        <span>周期 ${esc(scheduleLabel)}</span>
        <span>·</span>
        <span>下次 ${esc(nextRunText)}</span>
        ${deliverTarget ? `<span>·</span><span>升级 → ${esc(deliverTarget)}</span>` : ''}
      </div>
      <div class="pc-item-meta">
        <span>上次检查 ${esc(lastCheckText)}</span>
        <span>·</span>
        <span>上次变更 ${esc(lastChangeText)}</span>
        <span>·</span>
        <span>累计 ${Number(p.runCount || 0)} 次</span>
      </div>
      <div class="pc-item-summary card-clamp-2" title="${esc(deltaSummary)}">增量：${esc(deltaSummary)}</div>
      ${focusText ? `<div class="muted" style="font-size:11.5px;">下次关注：${esc(focusText)}</div>` : ''}
      ${actionPreviewHtml}
      <div class="pc-urgent-actions">
        <button type="button" class="subtle-btn pc-touch-btn" data-pc-patrol-trigger="${esc(p.id || '')}">立即巡检</button>
        <button type="button" class="subtle-btn pc-touch-btn" data-pc-patrol-toggle="${esc(p.id || '')}" data-patrol-enabled="${p.enabled ? '1' : '0'}">${p.enabled ? '暂停' : '启用'}</button>
        <button type="button" class="subtle-btn pc-touch-btn" data-pc-patrol-drawer-toggle="${esc(p.id || '')}">规则与增量 ▾</button>
        ${p.lastTaskId ? `<button type="button" class="subtle-btn pc-touch-btn" data-pc-patrol-session="${esc(p.lastTaskId)}" data-agent-key="${esc(p.runnerAgentKey || p.deliverToAgentKey || '')}">最近执行 →</button>` : ''}
        ${showEnterProject ? `<button type="button" class="subtle-btn pc-touch-btn" data-pc-open-project="${esc(p.projectId)}">进入项目 →</button>` : ''}
      </div>
      <div class="pc-patrol-drawer hidden" data-pc-patrol-drawer="${esc(p.id || '')}" style="margin-top:8px;padding-top:8px;border-top:1px solid rgba(255,255,255,0.08);">
        <div style="margin-bottom:8px;">
          <div style="font-size:11.5px;color:var(--muted);margin-bottom:4px;">最近增量日志（仅变更落记忆）</div>
          ${deltaRowsHtml}
        </div>
        <div>
          <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:4px;">
            <span style="font-size:11.5px;color:var(--muted);">软性处置规则与巡检技巧（Playbook，支持巡检自更新与人工微调）</span>
            ${p.playbookPath ? `<code style="font-size:10.5px;">${esc(String(p.playbookPath).split('/').slice(-2).join('/'))}</code>` : ''}
          </div>
          <textarea class="ws-modal-input" rows="6" data-pc-patrol-playbook-input="${esc(p.id || '')}" style="font-size:11.5px;width:100%;box-sizing:border-box;">${esc(p.playbookContent || '')}</textarea>
          <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-top:6px;">
            <span class="muted" data-pc-patrol-playbook-msg="${esc(p.id || '')}" style="font-size:11px;"></span>
            <button type="button" class="send-btn pc-touch-btn" data-pc-patrol-playbook-save="${esc(p.id || '')}">保存软规则</button>
          </div>
        </div>
      </div>
    </article>
  `;
}

function resolveRoleLabel(role, owner) {
  const key = String(role || '').trim().toLowerCase();
  if (key && Object.prototype.hasOwnProperty.call(OWNER_ROLE_LABEL_TABLE, key)) {
    return OWNER_ROLE_LABEL_TABLE[key];
  }
  return formatOwnerLabel(owner || '') || '执行者';
}

function resolveAttentionKindMeta(kind) {
  const key = String(kind || '').trim().toLowerCase();
  if (key && Object.prototype.hasOwnProperty.call(ATTENTION_KIND_META_TABLE, key)) {
    return ATTENTION_KIND_META_TABLE[key];
  }
  return { label: kind || '需介入', actionLabel: '前往处理 →' };
}

function resolveDeliveryOutcomeLabel(outcome) {
  const key = String(outcome || '').trim().toLowerCase();
  if (!key) return '';
  return DELIVERY_OUTCOME_LABEL_TABLE[key] || outcome;
}

const GOAL_TERMINAL_META_TABLE = {
  succeeded: { label: '已完成', cls: 'pc-biz-completed' },
  failed: { label: '失败', cls: 'pc-biz-failed' },
  stopped: { label: '已停止', cls: 'pc-biz-waiting' },
};

function renderWorkGoalCardHtml(wg, { isHistorical = false } = {}) {
  const done = Math.max(0, Number(wg.doneNodes || 0));
  const total = Math.max(0, Number(wg.totalNodes || 0));
  const barWidth = total > 0 ? Math.min(100, Math.round((done / total) * 100)) : 0;
  const leaderLabel = wg.leader ? formatOwnerLabel(wg.leader) : '未指定 Leader';
  const terminalKey = String(wg.terminalOutcome || wg.status || '').trim().toLowerCase();
  const terminalMeta = isHistorical ? (GOAL_TERMINAL_META_TABLE[terminalKey] || null) : null;
  const wgTitle = wg.displayTitle || cleanTaskDisplayTitle(wg.title || wg.rootTaskId || '');
  const sourceText = wg.sourceActorLabel || (wg.sourceProjectName ? `${wg.sourceProjectName} · Leader` : `Leader · ${leaderLabel}`);
  const isLiveGoal = !isHistorical && (Number(wg.inProgressCount || 0) > 0 || Boolean(wg.hasBusyNode));
  const goalPulseHtml = isLiveGoal ? '<span class="pulse-dot"></span>' : '';
  const goalActivityIso = isLiveGoal ? (wg.lastActivityAt || '') : '';
  const goalTimerHtml = goalActivityIso
    ? renderLastActivityIsoSpanHtml(goalActivityIso, {
        taskId: wg.rootTaskId || '',
        mode: isLiveGoal ? 'executing' : 'waiting',
        compact: true,
        liveGreen: isLiveGoal,
      })
    : '';
  return `
    <article class="pc-item-card${isHistorical ? ' is-historical-goal' : ''}${isLiveGoal ? ' is-live-running' : ''}" data-pc-work-goal="${esc(wg.rootTaskId || '')}">
      <div class="pc-item-row">
        <span class="pc-item-title${isLiveGoal ? ' pc-item-title-live' : ''}" title="${esc(wg.title || '')}">${goalPulseHtml}<span>${esc(wgTitle)}</span></span>
        <span class="pc-item-meta">
          ${terminalMeta ? `<span class="pc-status-badge ${esc(terminalMeta.cls)}">${esc(terminalMeta.label)}</span>` : ''}
          <button type="button" class="subtle-btn pc-touch-btn" data-pc-open-goal-board="${esc(wg.rootTaskId || '')}">看板 →</button>
          <button type="button" class="subtle-btn pc-touch-btn" data-pc-open-goal-graph="${esc(wg.rootTaskId || '')}">拓扑图 →</button>
        </span>
      </div>
      <div class="pc-item-meta">
        <span class="pc-source-pill">${esc(sourceText)}</span>
        ${goalTimerHtml}
        <span>进行中 ${Number(wg.inProgressCount || 0)}</span>
        <span>·</span>
        <span>待审查 ${Number(wg.pendingReviewCount || 0)}</span>
        <span>·</span>
        <span>等待中 ${Number(wg.waitingCount || 0)}</span>
      </div>
      <div class="pc-progress-wrap" aria-label="已完成 ${done} / ${total} 节点">
        <div class="pc-progress-track"><div class="pc-progress-fill" style="width:${barWidth}%;"></div></div>
        <span class="pc-progress-ratio">${done} / ${total}</span>
      </div>
      ${wg.currentSummary ? `<div class="pc-item-summary">${esc(wg.currentSummary)}</div>` : ''}
    </article>
  `;
}

function renderDeliverableCardHtml(item, idx, isLatest) {
  const outcomeLabel = resolveDeliveryOutcomeLabel(item.deliveryOutcome);
  const completedTime = formatTimelineTime(item.completedAt);
  const hasReport = Boolean(item.reportPath);
  const canOpenFull = Boolean(hasReport || item.fullContentAvailable || item.taskId);
  const displayTitle = item.displayTitle || cleanTaskDisplayTitle(item.title || item.taskId || '交付物');
  const sourceLabel = formatAttributedOwnerLabel(item);
  const reportName = hasReport ? (String(item.reportPath).split('/').pop() || item.reportPath) : '';
  return `
    <article class="pc-item-card${canOpenFull ? ' is-clickable' : ''}" data-pc-deliverable-idx="${idx}" data-pc-deliverable-task="${esc(item.taskId || '')}" data-pc-deliverable-report="${esc(item.reportPath || '')}">
      <div class="pc-item-row">
        <span class="pc-item-meta">
          ${sourceLabel ? `<span class="pc-source-pill">${esc(sourceLabel)}</span>` : ''}
          ${outcomeLabel ? `<span class="pc-status-badge pc-biz-completed">${esc(outcomeLabel)}</span>` : ''}
        </span>
        ${completedTime ? `<span class="timeline-time-pill">${esc(completedTime)}</span>` : ''}
      </div>
      <div class="pc-item-title" title="${esc(item.title || '')}">${isLatest ? '★ ' : ''}${esc(displayTitle)}</div>
      ${item.summary ? `<div class="pc-item-summary card-clamp-2">${esc(item.summary)}</div>` : ''}
      <div class="pc-item-row">
        <span class="pc-item-meta">${reportName ? `<code>${esc(reportName)}</code>` : (item.taskId ? `<code>${esc(item.taskId)}</code>` : '')}</span>
        <span class="pc-item-meta">
          ${hasReport ? `<button type="button" class="subtle-btn pc-touch-btn" data-pc-open-report="${esc(item.reportPath)}">查看报告</button>` : ''}
          ${item.taskId ? `<button type="button" class="subtle-btn pc-touch-btn" data-pc-open-deliverable-session="${esc(item.taskId)}" data-agent-key="${esc(item.owner || '')}">查看会话</button>` : ''}
          ${item.taskId ? `<button type="button" class="subtle-btn pc-touch-btn" data-pc-open-deliverable-detail="${esc(item.taskId)}">详情 →</button>` : ''}
        </span>
      </div>
    </article>
  `;
}

/**
 * Pure renderer for `center.overview` inside the Project Center Overview tab.
 * Never fabricates progress percentages or synthetic `needsAttention` items.
 */
export function renderProjectCenterOverview(containerEl, data = {}, callbacks = {}) {
  if (!containerEl) return;
  const {
    center = null,
    proj = null,
    loading = false,
    error = '',
  } = data || {};
  const {
    openTaskDetail = null,
    openScopedBoard = null,
    openProjectScope = null,
    openPanel = null,
    openDoc = null,
    openAgentSession = null,
    openApprovalInbox = null,
    refreshCenter = null,
  } = callbacks || {};

  const projectId = center?.projectId || proj?.id || state.projId || '';
  const projectCwd = proj?.cwd || '';

  if (loading && !center) {
    containerEl.innerHTML = `
      <div class="pc-overview" data-pc-overview-proj="${esc(projectId)}">
        <div class="pc-loading-box" role="status" aria-live="polite">
          <strong>正在加载项目总览...</strong>
          <span>正在同步项目目标、执行进度、待办事项与最近交付。</span>
        </div>
      </div>
    `;
    return;
  }

  if (error && !center) {
    containerEl.innerHTML = `
      <div class="pc-overview" data-pc-overview-proj="${esc(projectId)}">
        <div class="pc-error-box" role="alert">
          <span>加载项目总览失败：${esc(error)}</span>
          <button type="button" class="subtle-btn" data-pc-retry-overview="1">重试</button>
        </div>
      </div>
    `;
    containerEl.querySelector('[data-pc-retry-overview]')?.addEventListener('click', () => {
      refreshCenter?.();
    });
    return;
  }

  const overview = center?.overview || null;
  if (!overview) {
    containerEl.innerHTML = `
      <div class="pc-overview" data-pc-overview-proj="${esc(projectId)}">
        <div class="pc-loading-box">
          <strong>当前项目暂无总览投影数据</strong>
          <span>等待后端返回项目中心数据，或点击刷新重试。</span>
          <div><button type="button" class="subtle-btn" data-pc-retry-overview="1">刷新总览</button></div>
        </div>
      </div>
    `;
    containerEl.querySelector('[data-pc-retry-overview]')?.addEventListener('click', () => {
      refreshCenter?.();
    });
    return;
  }

  const kpis = overview.kpis || {};
  const tiered = overview.tieredOverview || null;
  const isGlobalCeoScope = Boolean(tiered ? tiered.isGlobalCeoScope : projectId === 'global');
  const executingNow = Array.isArray(overview.executingNow) ? overview.executingNow : [];
  const workGoals = Array.isArray(overview.workGoals) ? overview.workGoals : [];
  const historicalGoals = Array.isArray(overview.historicalGoals) ? overview.historicalGoals : [];
  const historicalGoalsTotal = Number(overview.historicalGoalsTotal ?? historicalGoals.length);
  const historicalGoalsHasMore = Boolean(overview.historicalGoalsHasMore);
  const needsAttention = Array.isArray(overview.needsAttention) ? overview.needsAttention : [];
  const patrols = Array.isArray(overview.patrols) ? overview.patrols : [];
  const patrolAlertCount = patrols.filter((p) => p.tone === 'danger' || p.tone === 'warn' || p.isLiveRunning).length;
  const recentDeliverables = Array.isArray(tiered?.completed)
    ? tiered.completed
    : (Array.isArray(overview.recentDeliverables) ? overview.recentDeliverables : []);

  const urgentItems = Array.isArray(tiered?.urgent) ? tiered.urgent : needsAttention;
  const { partitionUrgentItemsPure } = projectOverviewInspectorChips;
  const urgentPartition = partitionUrgentItemsPure(urgentItems);
  const humanUrgentEntries = urgentPartition.human;
  const internalUrgentEntries = urgentPartition.internal;
  const runningByProject = Array.isArray(tiered?.runningByProject) ? tiered.runningByProject : [];
  const summaryCounts = tiered?.counts || {
    urgent: urgentItems.length,
    humanUrgent: humanUrgentEntries.length,
    internalUrgent: internalUrgentEntries.length,
    running: Number(kpis.inProgress || 0) + Number(kpis.waiting || 0),
    pendingReview: Number(kpis.pendingReview || 0),
    completed: Number(overview.recentDeliverablesTotal ?? recentDeliverables.length),
    projects: Math.max(1, runningByProject.length),
    onlineNodes: 1,
    totalNodes: 1,
  };
  const humanUrgentCount = Number(summaryCounts.humanUrgent ?? humanUrgentEntries.length);
  const internalUrgentCount = Number(summaryCounts.internalUrgent ?? internalUrgentEntries.length);

  const swarmState = !isGlobalCeoScope && projectId && projectId !== 'global'
    ? resolveProjectSwarmConcurrency(center, proj)
    : null;
  const swarmPresets = swarmState
    ? SWARM_CONCURRENCY_PRESET_TABLE.filter((p) => p.value <= swarmState.globalMaxConcurrency)
    : [];
  const swarmBarHtml = swarmState ? `
    <section class="pc-swarm-bar" data-pc-section="swarm-concurrency" data-swarm-mode="${esc(swarmState.mode)}" data-berserk-mode="${swarmState.berserkMode ? '1' : '0'}">
      <div class="pc-swarm-main">
        <button type="button" class="pc-swarm-toggle ${swarmState.highConcurrency ? 'is-on' : 'is-off'}" data-pc-swarm-toggle="1" title="切换 Swarm 多路并行扇出开关">
          ${swarmState.highConcurrency ? 'Swarm 并发：开' : 'Swarm 并发：关（仅交互+后台编排）'}
        </button>
        <button type="button" class="pc-swarm-toggle pc-swarm-berserk ${swarmState.berserkMode ? 'is-berserk' : 'is-off'}" data-pc-swarm-berserk="1" title="狂暴模式：开启后允许显式 Agent 将单条需求拆成多个并行 Lead 极致爆发（默认关）">
          ${swarmState.berserkMode ? '狂暴模式：开' : '狂暴模式：关'}
        </button>
        <div class="pc-swarm-presets" role="group" aria-label="项目并发档位">
          ${swarmPresets.map((preset) => {
            const active = swarmState.maxConcurrency === preset.value
              && (preset.value <= 2 ? !swarmState.highConcurrency : swarmState.highConcurrency);
            return `<button type="button" class="pc-swarm-pill${active ? ' is-active' : ''}" data-pc-swarm-preset="${esc(preset.value)}" title="${esc(preset.hint)}">${esc(preset.label)}</button>`;
          }).join('')}
        </div>
        <div class="pc-swarm-stepper" role="group" aria-label="微调项目并发上限">
          <button type="button" class="pc-swarm-step-btn" data-pc-swarm-step="-1" aria-label="减少并发上限"${swarmState.maxConcurrency <= 2 ? ' disabled' : ''}>-</button>
          <span class="pc-swarm-val" data-pc-swarm-current="${esc(swarmState.maxConcurrency)}">${esc(swarmState.maxConcurrency)}</span>
          <button type="button" class="pc-swarm-step-btn" data-pc-swarm-step="1" aria-label="增加并发上限"${swarmState.maxConcurrency >= swarmState.globalMaxConcurrency ? ' disabled' : ''}>+</button>
        </div>
      </div>
      <div class="pc-swarm-hint" data-pc-swarm-hint="1">${!swarmState.highConcurrency
        ? `总并发 ${esc(swarmState.maxConcurrency)} · 仅交互 Agent + 后台编排串行推进，禁止多路 Worker 扇出`
        : swarmState.berserkMode
          ? `总并发 ${esc(swarmState.maxConcurrency)} · 狂暴模式已开：允许显式多路拆 Lead 极致爆发（Worker 上限 ${esc(swarmState.maxParallelFanout)}）`
          : `总并发 ${esc(swarmState.maxConcurrency)} · 交互 Agent + 最多 ${esc(swarmState.maxParallelFanout)} 路并行 Worker · 狂暴模式：关（默认单需求交 1 个 Lead）`}</div>
    </section>
  ` : '';

  const rawOverviewTab = data?.overviewTab || containerEl.dataset.overviewTab || 'all';
  const activeOverviewTab = OVERVIEW_SECTION_TAB_TABLE.some((t) => t.id === rawOverviewTab)
    ? rawOverviewTab
    : 'all';
  const nodePillHtml = isGlobalCeoScope && Number(summaryCounts.totalNodes || 1) > 0
    ? `<span class="pc-summary-pill is-node">节点 ${esc(summaryCounts.onlineNodes || 1)}/${esc(summaryCounts.totalNodes || 1)}${tiered?.machineName ? ` · ${esc(tiered.machineName)}` : ''}</span>`
    : '';
  const summaryStripHtml = `
    <div class="pc-summary-strip ha-tab-strip" role="tablist" aria-label="总览分类" data-pc-section="kpis" data-pc-overview-tabs="1">
      <button type="button" role="tab" class="pc-summary-chip${activeOverviewTab === 'all' ? ' is-active' : ''}" data-pc-overview-tab="all" aria-selected="${activeOverviewTab === 'all' ? 'true' : 'false'}">
        <span class="pc-summary-label">全部</span>
      </button>
      <button type="button" role="tab" class="pc-summary-chip${humanUrgentCount > 0 ? ' is-urgent' : ''}${activeOverviewTab === 'human' ? ' is-active' : ''}" data-pc-overview-tab="human" aria-selected="${activeOverviewTab === 'human' ? 'true' : 'false'}">
        <span class="pc-summary-label">需你裁决</span>
        <strong class="pc-summary-val">${esc(humanUrgentCount)}</strong>
      </button>
      ${internalUrgentCount > 0 ? `<button type="button" role="tab" class="pc-summary-chip${activeOverviewTab === 'internal' ? ' is-active' : ''}" data-pc-overview-tab="internal" aria-selected="${activeOverviewTab === 'internal' ? 'true' : 'false'}">
        <span class="pc-summary-label">内部观察</span>
        <strong class="pc-summary-val">${esc(internalUrgentCount)}</strong>
      </button>` : ''}
      <button type="button" role="tab" class="pc-summary-chip${Number(summaryCounts.running || 0) > 0 ? ' is-running' : ''}${activeOverviewTab === 'running' ? ' is-active' : ''}" data-pc-overview-tab="running" aria-selected="${activeOverviewTab === 'running' ? 'true' : 'false'}">
        <span class="pc-summary-label">运行中</span>
        <strong class="pc-summary-val">${esc(summaryCounts.running || 0)}</strong>
      </button>
      <button type="button" role="tab" class="pc-summary-chip${patrolAlertCount > 0 ? ' is-urgent' : ''}${activeOverviewTab === 'patrol' ? ' is-active' : ''}" data-pc-overview-tab="patrol" aria-selected="${activeOverviewTab === 'patrol' ? 'true' : 'false'}">
        <span class="pc-summary-label">巡检</span>
        <strong class="pc-summary-val">${esc(patrols.length)}</strong>
      </button>
      <button type="button" role="tab" class="pc-summary-chip${activeOverviewTab === 'completed' ? ' is-active' : ''}" data-pc-overview-tab="completed" aria-selected="${activeOverviewTab === 'completed' ? 'true' : 'false'}">
        <span class="pc-summary-label">近期完成</span>
        <strong class="pc-summary-val">${esc(summaryCounts.completed || 0)}</strong>
      </button>
      <button type="button" role="tab" class="pc-summary-chip${activeOverviewTab === 'usage' ? ' is-active' : ''}" data-pc-overview-tab="usage" aria-selected="${activeOverviewTab === 'usage' ? 'true' : 'false'}">
        <span class="pc-summary-label">用量统计</span>
      </button>
      ${isGlobalCeoScope ? `<span class="pc-summary-pill">${esc(summaryCounts.projects || 1)} 项目</span>` : ''}
      ${nodePillHtml}
      ${loading ? '<span class="muted" style="font-size:11px;margin-left:auto;">同步中…</span>' : ''}
    </div>
  `;

  // Tier 1a: Human-Only Decisions
  const stripMdTitleNoise = (raw) => String(raw || '')
    .trim()
    .replace(/\*\*|__|`/g, '')
    .replace(/^[#*\s_]+/, '')
    .replace(/[*_\s]+$/, '')
    .replace(/[：:]\s*$/, '')
    .trim();

  const renderUrgentMetaCard = ({ item, idx }, isHuman) => {
    const kind = String(item.urgentKind || item.kind || (isHuman ? 'ask_user' : 'pending_review')).trim().toLowerCase();
    const meta = resolveAttentionKindMeta(kind);
    const targetPid = item.sourceProjectId || '';
    const projectLabel = item.sourceProjectName || (targetPid && targetPid !== 'global' ? targetPid : '全局 (CEO)');
    const actorRoleLabel = formatOwnerLabel(item.owner || item.initiator || '');
    const sourceLabel = item.sourceActorLabel || (item.sourceProjectName ? `${item.sourceProjectName} · ${actorRoleLabel}` : actorRoleLabel);
    const rawDispTitle = item.displayTitle || cleanTaskDisplayTitle(item.title || item.id || '待处理事项');
    const displayTitle = stripMdTitleNoise(rawDispTitle) || rawDispTitle;
    const rawRootTitle = item.rootTaskTitle ? cleanTaskDisplayTitle(item.rootTaskTitle) : '';
    const rootTitle = stripMdTitleNoise(rawRootTitle) || rawRootTitle;
    const showRootCrumb = Boolean(rootTitle && rootTitle !== displayTitle);
    const updatedLabel = formatTimelineTime(item.updatedAt);
    const showEnterProject = Boolean(isGlobalCeoScope && targetPid && targetPid !== 'global');
    const guidance = item.actionGuidance || {};
    const handlerText = guidance.handlerLabel || (isHuman ? '由你处理' : '系统内部自动裁决');
    const expectedText = guidance.expectedInput || meta.expectedInput || '';
    const routeLabel = guidance.routeTargetLabel || (isGlobalCeoScope ? '全局总控 · CEO' : `${item.sourceProjectName || projectId || '当前项目'} · 交互 Agent`);
    const routeAgentKey = guidance.routeTargetAgentKey || item.initiator || '';
    const canInlineReply = isHuman && kind === 'ask_user' && Boolean(routeAgentKey);
    const hasSessionTarget = Boolean(item.owner || item.initiator || item.sourceTaskId || item.id);
    const hierarchyHtml = `
      <div class="pc-urgent-hierarchy">
        <span class="pc-hier-proj">${esc(projectLabel)}</span>
        <span class="pc-hier-sep" aria-hidden="true">›</span>
        ${showRootCrumb
          ? `<span class="pc-hier-root" title="${esc(rootTitle)}">${rootTitle.startsWith('主任务') ? esc(rootTitle) : `主任务：${esc(rootTitle)}`}</span>`
          : `<span class="pc-hier-role">${esc(actorRoleLabel)}</span>`}
      </div>
    `;
    if (isHuman) {
      return `
        <article class="pc-urgent-card is-human-gate" data-pc-urgent-idx="${idx}" data-pc-source-task="${esc(item.sourceTaskId || '')}" data-pc-attention-idx="${idx}">
          ${hierarchyHtml}
          <div class="pc-item-title" title="${esc(item.title || '')}">${esc(displayTitle)}</div>
          <div class="pc-item-row">
            <span class="pc-item-meta">
              <span class="pc-status-badge ${esc(meta.badgeCls || 'pc-biz-waiting')}">${esc(guidance.statusLabel || meta.label)}</span>
              ${sourceLabel ? `<span class="pc-source-pill">${esc(sourceLabel)}</span>` : ''}
            </span>
            ${updatedLabel ? `<span class="timeline-time-pill">${esc(updatedLabel)}</span>` : ''}
          </div>
          ${item.question ? `<div class="pc-urgent-reason">${esc(item.question)}</div>` : ''}
          <div class="pc-guidance-box">
            <div class="pc-guidance-row"><span class="pc-guidance-key">处理方</span><span>${esc(handlerText)}</span></div>
            ${expectedText ? `<div class="pc-guidance-row"><span class="pc-guidance-key">需提供</span><span>${esc(expectedText)}</span></div>` : ''}
            <div class="pc-guidance-row"><span class="pc-guidance-key">路由至</span><span>${esc(routeLabel)}</span></div>
          </div>
          <div class="pc-urgent-actions">
            <button type="button" class="send-btn pc-touch-btn" data-pc-urgent-open="${idx}" data-pc-attention-open="${idx}">${esc(meta.actionLabel)}</button>
            ${canInlineReply ? `<button type="button" class="subtle-btn pc-touch-btn" data-pc-human-reply-toggle="${idx}">在此反馈</button>` : ''}
            ${showEnterProject ? `<button type="button" class="subtle-btn pc-touch-btn" data-pc-open-project="${esc(targetPid)}">进入项目 →</button>` : ''}
          </div>
          ${canInlineReply ? `<form class="pc-human-reply-form" data-pc-human-reply-form="${idx}" hidden>
            <div class="pc-guidance-row"><span class="pc-guidance-key">发送至</span><span>${esc(routeLabel)}</span></div>
            <div class="pc-human-reply-input-row">
              <input type="text" class="pc-human-reply-input" data-pc-human-reply-input="${idx}" placeholder="输入你的决定或补充信息，将直接路由给 ${esc(routeLabel)}…" />
              <button type="submit" class="send-btn pc-touch-btn">提交</button>
            </div>
          </form>` : ''}
        </article>
      `;
    }
    const internalProg = renderInternalUrgentProgressHtml(item);
    const liveExpectedText = internalProg.guidanceText || expectedText;
    return `
      <article class="pc-urgent-card is-internal-ro" data-pc-urgent-idx="${idx}" data-pc-source-task="${esc(item.sourceTaskId || '')}">
        ${hierarchyHtml}
        <div class="pc-item-title" title="${esc(item.title || '')}">${esc(displayTitle)}</div>
        <div class="pc-item-row">
          <span class="pc-item-meta">
            <span class="pc-status-badge ${esc(meta.badgeCls || 'pc-biz-review')}">${esc(guidance.statusLabel || meta.label)}</span>
            ${internalProg.pillsHtml || '<span class="pc-scope-chip">内部自动裁决 · 只读观测</span>'}
            ${sourceLabel ? `<span class="pc-source-pill">${esc(sourceLabel)}</span>` : ''}
          </span>
          ${updatedLabel ? `<span class="timeline-time-pill">${esc(updatedLabel)}</span>` : ''}
        </div>
        ${item.question ? `<div class="pc-urgent-reason">${esc(item.question)}</div>` : ''}
        <div class="pc-guidance-box">
          <div class="pc-guidance-row"><span class="pc-guidance-key">处理方</span><span>${esc(handlerText)}</span></div>
          ${liveExpectedText ? `<div class="pc-guidance-row"><span class="pc-guidance-key">状态</span><span>${esc(liveExpectedText)}</span></div>` : ''}
        </div>
        <div class="pc-urgent-actions">
          ${hasSessionTarget ? `<button type="button" class="subtle-btn pc-touch-btn" data-pc-urgent-session="${idx}">查看会话 →</button>` : ''}
          <button type="button" class="subtle-btn pc-touch-btn" data-pc-urgent-open="${idx}">只读详情</button>
          ${showEnterProject ? `<button type="button" class="subtle-btn pc-touch-btn" data-pc-open-project="${esc(targetPid)}">进入项目 →</button>` : ''}
        </div>
      </article>
    `;
  };

  const renderGroupedUrgentCardsHtml = (entries, isHuman) => {
    if (!isGlobalCeoScope) {
      return `<div class="pc-list ha-card-grid">${entries.map((entry) => renderUrgentMetaCard(entry, isHuman)).join('')}</div>`;
    }
    const groups = new Map();
    for (const entry of entries) {
      const it = entry.item || {};
      const pid = it.sourceProjectId || 'global';
      const pname = it.sourceProjectName || (pid !== 'global' ? pid : '全局 (CEO)');
      if (!groups.has(pid)) {
        groups.set(pid, { projectId: pid, projectName: pname, items: [] });
      }
      groups.get(pid).items.push(entry);
    }
    return `
      <div class="pc-list">
        ${Array.from(groups.values()).map((grp) => `
          <details class="pc-project-group" data-pc-urgent-project="${esc(grp.projectId)}" open>
            <summary class="pc-project-group-summary">
              <span class="pc-project-group-title">${esc(grp.projectName)}</span>
              <span class="pc-item-meta">
                <span class="pc-status-badge ${isHuman ? 'pc-biz-waiting' : 'pc-biz-review'}">${esc(grp.items.length)} 项</span>
              </span>
            </summary>
            <div class="pc-project-group-body pc-project-group-body-grid">
              ${grp.items.map((entry) => renderUrgentMetaCard(entry, isHuman)).join('')}
              ${grp.projectId && grp.projectId !== 'global' ? `<div class="pc-project-group-foot">
                <button type="button" class="subtle-btn pc-touch-btn" data-pc-open-project="${esc(grp.projectId)}">进入项目 →</button>
              </div>` : ''}
            </div>
          </details>
        `).join('')}
      </div>
    `;
  };

  const ceoOwnHumanUrgent = isGlobalCeoScope
    ? humanUrgentEntries.filter(({ item }) => !item.sourceProjectId || item.sourceProjectId === 'global')
    : humanUrgentEntries;
  const projectProjectedHumanUrgent = isGlobalCeoScope
    ? humanUrgentEntries.filter(({ item }) => item.sourceProjectId && item.sourceProjectId !== 'global')
    : [];

  const projectedApprovalsByProject = new Map();
  for (const entry of projectProjectedHumanUrgent) {
    const it = entry.item || {};
    const pid = String(it.sourceProjectId || '').trim();
    if (!pid || pid === 'global') continue;
    const pname = it.sourceProjectName || pid;
    if (!projectedApprovalsByProject.has(pid)) {
      projectedApprovalsByProject.set(pid, {
        projectId: pid,
        projectName: pname,
        count: 0,
        leadTitle: it.displayTitle || cleanTaskDisplayTitle(it.title || it.id || ''),
      });
    }
    projectedApprovalsByProject.get(pid).count += 1;
  }

  const ceoProjectionBannerHtml = projectedApprovalsByProject.size > 0
    ? `
      <section class="pc-section pc-tier-section" id="pc-overview-proj-approvals" data-pc-tier="urgent" data-pc-urgent-role="projection">
        <div class="pc-section-head">
          <h4 class="pc-section-title">各项目待裁决汇总投影 <span class="pc-section-count">${projectProjectedHumanUrgent.length}</span></h4>
          <span class="pc-scope-chip">归属原项目 · CEO 只读投影</span>
        </div>
        <div class="pc-ceo-proj-strip">
          ${Array.from(projectedApprovalsByProject.values()).map((grp) => `
            <button type="button" class="pc-ceo-proj-pill" data-pc-open-project="${esc(grp.projectId)}">
              <span class="pc-ceo-dot is-alert" aria-hidden="true"></span>
              <span>${esc(grp.projectName)}</span>
              <strong>${esc(grp.count)} 项</strong>
              <span class="pc-ceo-proj-go">前往原项目裁决 →</span>
            </button>
          `).join('')}
        </div>
      </section>
    `
    : '';

  const humanUrgentHtml = isGlobalCeoScope
    ? `
      ${ceoOwnHumanUrgent.length > 0 ? `
        <section class="pc-section pc-tier-section is-urgent-tier" id="pc-overview-attention" data-pc-tier="urgent" data-pc-urgent-role="human"${needsAttention.length > 0 ? ' data-pc-section="needs-attention"' : ''}>
          <div class="pc-section-head">
            <h4 class="pc-section-title">全局总控自身待裁决 <span class="pc-section-count">${ceoOwnHumanUrgent.length}</span></h4>
          </div>
          ${renderGroupedUrgentCardsHtml(ceoOwnHumanUrgent, true)}
        </section>
      ` : (projectProjectedHumanUrgent.length === 0 && (internalUrgentEntries.length === 0 || activeOverviewTab === 'human')
        ? `<section class="pc-section pc-tier-calm" id="pc-overview-attention" data-pc-tier="urgent" data-pc-urgent-role="human"><span>✓ 全局总控自身当前无待你裁决事项。</span></section>`
        : '')}
      ${ceoProjectionBannerHtml}
    `
    : (humanUrgentEntries.length > 0
      ? `
        <section class="pc-section pc-tier-section is-urgent-tier" id="pc-overview-attention" data-pc-tier="urgent" data-pc-urgent-role="human"${needsAttention.length > 0 ? ' data-pc-section="needs-attention"' : ''}>
          <div class="pc-section-head">
            <h4 class="pc-section-title">需要你裁决 <span class="pc-section-count">${humanUrgentEntries.length}</span></h4>
          </div>
          ${renderGroupedUrgentCardsHtml(humanUrgentEntries, true)}
        </section>
      `
      : (activeOverviewTab === 'human'
        ? `<section class="pc-section pc-tier-calm" id="pc-overview-attention" data-pc-tier="urgent" data-pc-urgent-role="human"><span>✓ 当前无待你裁决事项。</span></section>`
        : ''));

  const internalUrgentHtml = internalUrgentEntries.length > 0
    ? `
      <section class="pc-section pc-tier-section is-internal-tier" id="pc-overview-internal" data-pc-tier="urgent" data-pc-urgent-role="internal">
        <div class="pc-section-head">
          <h4 class="pc-section-title">内部自动裁决 · 只读观测 <span class="pc-section-count">${internalUrgentEntries.length}</span></h4>
        </div>
        ${renderGroupedUrgentCardsHtml(internalUrgentEntries, false)}
      </section>
    `
    : '';

  const showHumanSection = activeOverviewTab === 'all' || activeOverviewTab === 'human';
  const showInternalSection = activeOverviewTab === 'all' || activeOverviewTab === 'internal';
  const showRunningSection = activeOverviewTab === 'all' || activeOverviewTab === 'running';
  const showUsageSection = activeOverviewTab === 'all' || activeOverviewTab === 'usage';
  const showPatrolSection = activeOverviewTab === 'all' || activeOverviewTab === 'patrol';
  const showCompletedSection = activeOverviewTab === 'all' || activeOverviewTab === 'completed';
  const urgentHtml = (showHumanSection ? humanUrgentHtml : '') + (showInternalSection ? internalUrgentHtml : '');
  const rawUsageRange = data?.usageRange || containerEl.dataset.usageRange || 'today';
  const activeUsageRange = PROJECT_USAGE_RANGE_OPTIONS.some((o) => o.id === rawUsageRange)
    ? rawUsageRange
    : 'today';
  const usageCacheKey = `${isGlobalCeoScope ? '__global__' : projectId}:${activeUsageRange}`;
  const cachedUsage = overviewUsageCache.get(usageCacheKey) || null;
  const usageHtml = showUsageSection
    ? renderProjectUsagePanelHtml({
        projectId,
        isGlobalCeoScope,
        range: activeUsageRange,
        usageState: cachedUsage,
      })
    : '';

  const highlightedPatrols = isGlobalCeoScope ? patrols.filter((p) => p.highlightInGlobal) : patrols;
  const calmPatrols = isGlobalCeoScope ? patrols.filter((p) => !p.highlightInGlobal) : [];
  const patrolHtml = `
    <section class="pc-section pc-tier-section" id="pc-overview-patrol" data-pc-tier="patrol" data-pc-section="patrol">
      <div class="pc-section-head">
        <h4 class="pc-section-title">${isGlobalCeoScope ? '全局巡检总览' : '项目巡检'} <span class="pc-section-count">${patrols.length}</span></h4>
        <button type="button" class="subtle-btn" data-pc-nav-panel="patrol">新建 / 管理巡检 →</button>
      </div>
      ${patrols.length === 0
        ? '<div class="pc-empty">当前暂无配置的周期巡检任务，可在右侧或「新建 / 管理巡检」按模板创建。</div>'
        : `
          ${highlightedPatrols.length > 0
            ? `<div class="pc-list ha-card-grid">${highlightedPatrols.map((p) => renderPatrolCardHtml(p, { isGlobalCeoScope })).join('')}</div>`
            : (isGlobalCeoScope ? '<div class="pc-empty">✓ 当前所有跨项目巡检均运行平稳、无新增告警。</div>' : '')}
          ${calmPatrols.length > 0
            ? `<details class="pc-deliverable-history" data-fold-key="overview-global-calm-patrols"${highlightedPatrols.length === 0 ? ' open' : ''}>
                <summary>其余正常巡检任务（${calmPatrols.length} 项）</summary>
                <div class="pc-list ha-card-grid" style="margin-top:8px;">
                  ${calmPatrols.map((p) => renderPatrolCardHtml(p, { isGlobalCeoScope })).join('')}
                </div>
              </details>`
            : ''}
        `}
    </section>
  `;

  // Tier 2: Running Scope (CEO renders compact square tiles with 3-level progressive disclosure;
  // Single Project shows executing + work goals)
  const renderCeoTaskTreeHtml = (tasks) => {
    const list = Array.isArray(tasks) ? tasks : [];
    if (list.length === 0) {
      return '<div class="pc-empty">暂无实时运行任务树，点击右上角进入原项目查看。</div>';
    }
    const byId = new Map(list.map((tk) => [String(tk.taskId || ''), tk]));
    const childrenMap = new Map();
    const roots = [];
    for (const tk of list) {
      const pid = String(tk.parentTaskId || '').trim();
      if (pid && byId.has(pid) && pid !== String(tk.taskId || '')) {
        if (!childrenMap.has(pid)) childrenMap.set(pid, []);
        childrenMap.get(pid).push(tk);
      } else {
        roots.push(tk);
      }
    }
    const renderNode = (tk, depth = 0, visited = new Set()) => {
      const tid = String(tk.taskId || '');
      if (!tid || visited.has(tid) || depth > 4) return '';
      const nextVisited = new Set(visited);
      nextVisited.add(tid);
      const displayTitle = tk.displayTitle || cleanTaskDisplayTitle(tk.title || tid);
      const actorLabel = formatAttributedOwnerLabel(tk);
      const rowLive = Boolean(tk.isRuntimeBusy) || tk.boardLane === 'in_progress';
      const rowPulseHtml = rowLive ? '<span class="pulse-dot"></span>' : '';
      const rowActivityIso = tk.lastActivityAt || tk.updatedAt || '';
      const rowTimerHtml = rowActivityIso
        ? renderLastActivityIsoSpanHtml(rowActivityIso, {
            taskId: tid,
            mode: rowLive ? 'executing' : 'waiting',
            compact: true,
            liveGreen: rowLive,
            waitingOnTimer: Boolean(tk.waitingOnTimer),
          })
        : '';
      const kids = childrenMap.get(tid) || [];
      const kidsHtml = kids.length > 0
        ? `<div class="pc-ceo-task-children">${kids.map((c) => renderNode(c, depth + 1, nextVisited)).join('')}</div>`
        : '';
      return `
        <div class="pc-ceo-task-branch${rowLive ? ' is-live' : ''}">
          <div class="pc-project-task-row is-clickable${rowLive ? ' is-live-running' : ''}" data-pc-exec-task="${esc(tid)}">
            <div class="pc-item-row">
              <span class="pc-item-title${rowLive ? ' pc-item-title-live' : ''}" title="${esc(tk.title || '')}">${rowPulseHtml}<span>${esc(displayTitle)}</span></span>
              ${rowTimerHtml}
            </div>
            <div class="pc-item-meta">
              ${actorLabel ? `<span class="pc-source-pill">${esc(actorLabel)}</span>` : ''}
              ${tk.currentProgress ? `<span class="pc-item-summary">${esc(tk.currentProgress)}</span>` : ''}
            </div>
            ${renderTaskExecutionStatsBarHtml(tk, { compact: true, showLiveTimer: true })}
          </div>
          ${kidsHtml}
        </div>
      `;
    };
    return `<div class="pc-ceo-task-tree">${roots.map((r) => renderNode(r, 0)).join('')}</div>`;
  };

  let runningHtml = '';
  if (isGlobalCeoScope && (runningByProject.length > 0 || projectedApprovalsByProject.size > 0)) {
    const mergedByProj = new Map();
    for (const grp of runningByProject) {
      const pid = String(grp.projectId || '').trim();
      if (!pid) continue;
      mergedByProj.set(pid, {
        projectId: pid,
        projectName: grp.projectName || pid,
        inProgressCount: Number(grp.inProgressCount || 0),
        pendingReviewCount: Number(grp.pendingReviewCount || 0),
        waitingCount: Number(grp.waitingCount || 0),
        humanApprovalCount: 0,
        leadSummary: '',
        activeTasks: Array.isArray(grp.activeTasks) ? grp.activeTasks : [],
        lastActivityAt: grp.lastActivityAt || grp.latestUpdatedAt || '',
      });
    }
    for (const [pid, apGrp] of projectedApprovalsByProject.entries()) {
      if (!mergedByProj.has(pid)) {
        mergedByProj.set(pid, {
          projectId: pid,
          projectName: apGrp.projectName,
          inProgressCount: 0,
          pendingReviewCount: 0,
          waitingCount: 0,
          humanApprovalCount: apGrp.count,
          leadSummary: apGrp.leadTitle || `原项目有 ${apGrp.count} 项待审批`,
          activeTasks: [],
          lastActivityAt: '',
        });
      } else {
        const cur = mergedByProj.get(pid);
        cur.humanApprovalCount = apGrp.count;
        if (!cur.leadSummary && apGrp.leadTitle) cur.leadSummary = apGrp.leadTitle;
      }
    }
    const ceoTiles = Array.from(mergedByProj.values()).map((t) => {
      if (!t.leadSummary) {
        const firstTask = t.activeTasks.find((x) => !x.parentTaskId) || t.activeTasks[0];
        t.leadSummary = firstTask
          ? (firstTask.displayTitle || cleanTaskDisplayTitle(firstTask.title || firstTask.taskId || ''))
          : (t.humanApprovalCount > 0
            ? `原项目有 ${t.humanApprovalCount} 项待裁决`
            : `${t.inProgressCount + t.waitingCount} 个任务推进中`);
      }
      return t;
    }).sort((a, b) => (
      (b.humanApprovalCount - a.humanApprovalCount)
      || (b.inProgressCount - a.inProgressCount)
      || String(a.projectName).localeCompare(String(b.projectName))
    ));
    const expandedPid = String(state?.ceoExpandedProjectId || '').trim();
    const expandedTile = ceoTiles.find((t) => t.projectId === expandedPid) || null;
    const expandedDrawerHtml = expandedTile
      ? `
        <div class="pc-ceo-tile-drawer" data-pc-expanded-project="${esc(expandedTile.projectId)}">
          <div class="pc-ceo-tile-drawer-head">
            <span class="pc-ceo-tile-drawer-title">
              <span class="pc-ceo-dot ${expandedTile.humanApprovalCount > 0 ? 'is-alert' : 'is-live'}" aria-hidden="true"></span>
              <span>${esc(expandedTile.projectName)}</span>
            </span>
            <span class="pc-ceo-tile-drawer-actions">
              ${expandedTile.projectId !== 'global' ? `<button type="button" class="subtle-btn pc-touch-btn" data-pc-open-project="${esc(expandedTile.projectId)}">进入原项目 →</button>` : ''}
              <button type="button" class="subtle-btn pc-touch-btn" data-pc-ceo-tile="${esc(expandedTile.projectId)}">收起</button>
            </span>
          </div>
          ${expandedTile.humanApprovalCount > 0 && expandedTile.projectId !== 'global' ? `
            <div class="pc-ceo-tile-approval-proj">
              <span>原项目有 ${esc(expandedTile.humanApprovalCount)} 项待你裁决（归属该项目，CEO 仅做投影）</span>
              <button type="button" class="subtle-btn pc-touch-btn" data-pc-open-project="${esc(expandedTile.projectId)}">前往原项目裁决 →</button>
            </div>
          ` : ''}
          ${renderCeoTaskTreeHtml(expandedTile.activeTasks)}
        </div>
      `
      : '';

    runningHtml = `
      <section class="pc-section pc-tier-section" id="pc-overview-running" data-pc-tier="running" data-pc-section="running-by-project">
        <div class="pc-section-head">
          <h4 class="pc-section-title">活跃项目总览 <span class="pc-section-count">${ceoTiles.length}</span></h4>
          <button type="button" class="subtle-btn" data-pc-nav-panel="board">全部看板 →</button>
        </div>
        <div class="pc-ceo-tile-grid">
          ${ceoTiles.map((tile) => {
            const isAlert = tile.humanApprovalCount > 0;
            const isOpen = expandedTile?.projectId === tile.projectId;
            return `
              <button type="button" class="pc-ceo-proj-tile ${isAlert ? 'is-alert' : 'is-live'}${isOpen ? ' is-expanded' : ''}" data-pc-ceo-tile="${esc(tile.projectId)}" aria-expanded="${isOpen ? 'true' : 'false'}">
                <span class="pc-ceo-tile-head">
                  <span class="pc-ceo-dot ${isAlert ? 'is-alert' : 'is-live'}" aria-hidden="true"></span>
                  <span class="pc-ceo-tile-name">${esc(tile.projectName)}</span>
                </span>
                <span class="pc-ceo-tile-summary">${esc(tile.leadSummary)}</span>
                <span class="pc-ceo-tile-foot">
                  <span class="pc-ceo-tile-pills">
                    ${isAlert ? `<span class="pc-ceo-tile-pill is-alert">${esc(tile.humanApprovalCount)} 待审</span>` : ''}
                    ${tile.inProgressCount > 0 ? `<span class="pc-ceo-tile-pill is-live">${esc(tile.inProgressCount)} 运行</span>` : ''}
                    ${!isAlert && tile.inProgressCount === 0 && tile.waitingCount > 0 ? `<span class="pc-ceo-tile-pill">${esc(tile.waitingCount)} 等待</span>` : ''}
                  </span>
                  <span class="pc-ceo-tile-caret">${isOpen ? '收起 ▴' : '展开 ▾'}</span>
                </span>
              </button>
            `;
          }).join('')}
        </div>
        ${expandedDrawerHtml}
      </section>
    `;
  } else {
    const executingItemsHtml = executingNow.length === 0
      ? '<div class="pc-empty">当前没有正在执行的任务。</div>'
      : `<div class="pc-list ha-card-grid">${executingNow.map((tk) => {
          const ownerLabel = formatAttributedOwnerLabel(tk);
          const roleLabel = resolveRoleLabel(tk.ownerRole, tk.owner);
          const activityIso = tk.lastActivityAt || tk.updatedAt || '';
          const timerHtml = activityIso
            ? renderLastActivityIsoSpanHtml(activityIso, {
                taskId: tk.taskId || '',
                mode: 'executing',
                compact: true,
                liveGreen: true,
                waitingOnTimer: Boolean(tk.waitingOnTimer),
              })
            : '';
          const displayTitle = tk.displayTitle || cleanTaskDisplayTitle(tk.title || tk.taskId || '');
          return `
            <article class="pc-item-card is-clickable is-live-running" data-pc-exec-task="${esc(tk.taskId || '')}">
              <div class="pc-item-row">
                <span class="pc-item-title pc-item-title-live" title="${esc(tk.title || '')}"><span class="pulse-dot"></span><span>${esc(displayTitle)}</span></span>
                <span class="pc-item-meta">
                  <span class="pc-source-pill">${esc(ownerLabel || roleLabel)}</span>
                  ${timerHtml}
                </span>
              </div>
              ${tk.currentStep ? `<div class="pc-item-summary">${esc(tk.currentStep)}</div>` : ''}
              ${renderTaskExecutionStatsBarHtml(tk, { compact: true, showLiveTimer: true })}
            </article>
          `;
        }).join('')}</div>`;
    runningHtml = `
      <section class="pc-section pc-tier-section" id="pc-overview-running" data-pc-tier="running" data-pc-section="executing-now">
        <div class="pc-section-head">
          <h4 class="pc-section-title">正在执行 <span class="pc-section-count">${executingNow.length}</span></h4>
          <button type="button" class="subtle-btn" data-pc-nav-panel="members">查看成员 →</button>
        </div>
        ${executingItemsHtml}
      </section>
      <section class="pc-section" data-pc-section="work-goals">
        <div class="pc-section-head">
          <h4 class="pc-section-title">活跃工作目标 <span class="pc-section-count">${workGoals.length}</span></h4>
          <button type="button" class="subtle-btn" data-pc-nav-panel="board">全部看板 →</button>
        </div>
        ${workGoals.length === 0
          ? '<div class="pc-empty">当前没有进行中的根目标。</div>'
          : `<div class="pc-list ha-card-grid">${workGoals.map((wg) => renderWorkGoalCardHtml(wg, { isHistorical: false })).join('')}</div>`}
      </section>
    `;
  }

  const historicalGoalsHtml = historicalGoals.length > 0
    ? `<section class="pc-section" data-pc-section="historical-goals">
        <details class="pc-deliverable-history pc-historical-goals-fold" data-fold-key="overview-historical-goals:${esc(projectId)}">
          <summary class="pc-historical-goals-summary">
            <span class="pc-section-title">历史工作目标 <span class="pc-section-count">${historicalGoalsTotal}</span></span>
            <span class="muted" style="font-size:11.5px;">展开查看已结束目标 ▾</span>
          </summary>
          <div class="pc-list ha-card-grid" style="margin-top:8px;">
            ${historicalGoals.map((wg) => renderWorkGoalCardHtml(wg, { isHistorical: true })).join('')}
            ${historicalGoalsHasMore
              ? `<div style="margin-top:8px;display:flex;justify-content:center;">
                  <button type="button" class="subtle-btn pc-touch-btn" data-pc-load-more-history="1">加载更多历史目标（已加载 ${historicalGoals.length} / 共 ${historicalGoalsTotal}）</button>
                </div>`
              : ''}
          </div>
        </details>
      </section>`
    : '';

  // Tier 3: Recent Deliverables
  const latestDeliverables = recentDeliverables.slice(0, 3);
  const olderDeliverables = recentDeliverables.slice(3);
  const deliverablesHtml = `
    <section class="pc-section pc-tier-section" id="pc-overview-completed" data-pc-tier="completed" data-pc-section="recent-deliverables">
      <div class="pc-section-head">
        <h4 class="pc-section-title">近期完成 <span class="pc-section-count">${recentDeliverables.length}</span></h4>
      </div>
      ${recentDeliverables.length === 0
        ? '<div class="pc-empty">暂无已验证交付记录。</div>'
        : `
          <div class="pc-list ha-card-grid">
            ${latestDeliverables.map((d, idx) => renderDeliverableCardHtml(d, idx, idx === 0)).join('')}
          </div>
          ${olderDeliverables.length > 0
            ? `<details class="pc-deliverable-history">
                <summary>展开更早交付记录（${olderDeliverables.length} 条）</summary>
                <div class="pc-list ha-card-grid" style="margin-top:6px;">
                  ${olderDeliverables.map((d, idx) => renderDeliverableCardHtml(d, idx + latestDeliverables.length, false)).join('')}
                </div>
              </details>`
            : ''}
        `}
    </section>
  `;

  const swarmBoardHtml = (!isGlobalCeoScope || (center?.swarmBoard?.messages?.length || 0) > 0)
    ? renderSwarmBoardPanelHtml(center?.swarmBoard || null, {
        projectId,
        foldKey: `overview-swarm:${projectId}`,
        showComposer: true,
      })
    : '';

  const nextHtml = `
    <div class="pc-overview" data-pc-overview-proj="${esc(projectId)}" data-pc-overview-tab-active="${esc(activeOverviewTab)}">
      ${swarmBarHtml}
      ${summaryStripHtml}
      ${urgentHtml}
      ${showRunningSection ? runningHtml : ''}
      ${showUsageSection ? usageHtml : ''}
      ${showPatrolSection ? patrolHtml : ''}
      ${showCompletedSection ? deliverablesHtml : ''}
      ${showCompletedSection ? historicalGoalsHtml : ''}
      ${activeOverviewTab === 'all' ? swarmBoardHtml : ''}
    </div>
  `;

  if (containerEl.dataset.lastOverviewHtml === nextHtml && containerEl.dataset.overviewProjId === projectId) {
    return;
  }
  containerEl.dataset.overviewTab = activeOverviewTab;
  containerEl.dataset.usageRange = activeUsageRange;
  withPreservedScroll(containerEl, () => {
    containerEl.innerHTML = nextHtml;
  });
  containerEl.dataset.overviewProjId = projectId;
  containerEl.dataset.lastOverviewHtml = nextHtml;
  tickLiveActivityTimers(containerEl);

  const fetchOverviewUsageStats = (force = false) => {
    const existing = overviewUsageCache.get(usageCacheKey);
    const stale = !existing || (Date.now() - Number(existing.fetchedAt || 0) > 15_000);
    if (!force && existing && (existing.loading || !stale)) {
      return;
    }
    const nextSeq = (overviewUsageSeq.get(usageCacheKey) || 0) + 1;
    overviewUsageSeq.set(usageCacheKey, nextSeq);
    overviewUsageCache.set(usageCacheKey, {
      ...(existing || {}),
      loading: true,
      error: '',
    });
    const params = { range: activeUsageRange };
    if (!isGlobalCeoScope && projectId && projectId !== 'global') {
      params.projectId = projectId;
    }
    apiClient.getUsageStats(params)
      .then((res) => {
        if (overviewUsageSeq.get(usageCacheKey) !== nextSeq) return;
        overviewUsageCache.set(usageCacheKey, {
          loading: false,
          error: res && res.ok === false ? (res.error || '获取统计失败') : '',
          data: res && res.ok !== false ? res : (existing?.data || null),
          fetchedAt: Date.now(),
        });
        if (containerEl.dataset.overviewProjId !== projectId) return;
        if (containerEl.dataset.usageRange !== activeUsageRange) return;
        delete containerEl.dataset.lastOverviewHtml;
        renderProjectCenterOverview(containerEl, { ...data, overviewTab: containerEl.dataset.overviewTab || activeOverviewTab, usageRange: activeUsageRange }, callbacks);
      })
      .catch((err) => {
        if (overviewUsageSeq.get(usageCacheKey) !== nextSeq) return;
        overviewUsageCache.set(usageCacheKey, {
          loading: false,
          error: err?.message || String(err),
          data: existing?.data || null,
          fetchedAt: Date.now(),
        });
        if (containerEl.dataset.overviewProjId !== projectId) return;
        if (containerEl.dataset.usageRange !== activeUsageRange) return;
        delete containerEl.dataset.lastOverviewHtml;
        renderProjectCenterOverview(containerEl, { ...data, overviewTab: containerEl.dataset.overviewTab || activeOverviewTab, usageRange: activeUsageRange }, callbacks);
      });
  };

  if (showUsageSection && (!cachedUsage || (Date.now() - Number(cachedUsage.fetchedAt || 0) > 15_000))) {
    fetchOverviewUsageStats(false);
  }

  containerEl.querySelectorAll('[data-pc-usage-range]').forEach((btn) => {
    btn.addEventListener('click', (ev) => {
      ev.stopPropagation();
      const nextRange = btn.getAttribute('data-pc-usage-range') || 'today';
      containerEl.dataset.usageRange = nextRange;
      delete containerEl.dataset.lastOverviewHtml;
      renderProjectCenterOverview(containerEl, { ...data, overviewTab: activeOverviewTab, usageRange: nextRange }, callbacks);
    });
  });

  containerEl.querySelector('[data-pc-usage-refresh]')?.addEventListener('click', (ev) => {
    ev.stopPropagation();
    fetchOverviewUsageStats(true);
  });

  bindSwarmBoardHandlers(containerEl, {
    projectId,
    rootTaskId: center?.swarmBoard?.rootTaskId || center?.rootTaskId || '',
    refreshFn: refreshCenter,
    onSelectTask: (tid) => openTaskDetail?.(tid, null),
  });

  // Bind interactive targets cleanly
  if (swarmState) {
    const applySwarmUpdate = async (action) => {
      const payload = buildSwarmConcurrencyUpdate(swarmState, action);
      const btns = containerEl.querySelectorAll('[data-pc-swarm-toggle], [data-pc-swarm-berserk], [data-pc-swarm-preset], [data-pc-swarm-step]');
      btns.forEach((b) => { b.disabled = true; });
      const hintEl = containerEl.querySelector('[data-pc-swarm-hint]');
      if (hintEl) hintEl.textContent = '正在更新 Swarm 并发配置…';
      try {
        const res = await apiClient.updateProject(projectId, payload);
        if (proj && typeof proj === 'object') {
          proj.highConcurrency = payload.highConcurrency;
          proj.maxConcurrency = payload.maxConcurrency;
          proj.berserkMode = payload.berserkMode;
        }
        for (const ws of (Array.isArray(state.workspaces) ? state.workspaces : [])) {
          for (const p of (Array.isArray(ws?.projects) ? ws.projects : [])) {
            if (p && p.id === projectId) {
              p.highConcurrency = payload.highConcurrency;
              p.maxConcurrency = payload.maxConcurrency;
              p.berserkMode = payload.berserkMode;
            }
          }
        }
        for (const p of (Array.isArray(state.globalProjects) ? state.globalProjects : [])) {
          if (p && p.id === projectId) {
            p.highConcurrency = payload.highConcurrency;
            p.maxConcurrency = payload.maxConcurrency;
            p.berserkMode = payload.berserkMode;
          }
        }
        const nextCenter = center ? {
          ...center,
          swarmConcurrency: res?.swarmConcurrency || {
            ...center.swarmConcurrency,
            highConcurrency: payload.highConcurrency,
            maxConcurrency: payload.maxConcurrency,
            berserkMode: payload.berserkMode,
            globalMaxConcurrency: swarmState.globalMaxConcurrency,
          },
        } : null;
        if (nextCenter) {
          delete containerEl.dataset.lastOverviewHtml;
          renderProjectCenterOverview(containerEl, { ...data, center: nextCenter }, callbacks);
        }
        refreshCenter?.();
        callbacks?.refreshWorkspaces?.();
      } catch (err) {
        if (hintEl) hintEl.textContent = `更新失败：${err?.message || '未知错误'}`;
        btns.forEach((b) => { b.disabled = false; });
      }
    };
    containerEl.querySelector('[data-pc-swarm-toggle]')?.addEventListener('click', () => {
      void applySwarmUpdate({ type: 'toggle' });
    });
    containerEl.querySelector('[data-pc-swarm-berserk]')?.addEventListener('click', () => {
      void applySwarmUpdate({ type: 'toggleBerserk' });
    });
    containerEl.querySelectorAll('[data-pc-swarm-preset]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const v = Number(btn.getAttribute('data-pc-swarm-preset'));
        if (Number.isFinite(v)) void applySwarmUpdate({ type: 'set', value: v });
      });
    });
    containerEl.querySelectorAll('[data-pc-swarm-step]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const delta = Number(btn.getAttribute('data-pc-swarm-step'));
        if (Number.isFinite(delta)) void applySwarmUpdate({ type: 'step', delta });
      });
    });
  }

  containerEl.querySelectorAll('[data-pc-ceo-tile]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const pid = btn.getAttribute('data-pc-ceo-tile') || '';
      state.ceoExpandedProjectId = state.ceoExpandedProjectId === pid ? '' : pid;
      delete containerEl.dataset.lastOverviewHtml;
      renderProjectCenterOverview(containerEl, data, callbacks);
    });
  });

  containerEl.querySelectorAll('[data-pc-overview-tab]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const nextTab = btn.getAttribute('data-pc-overview-tab') || 'all';
      containerEl.dataset.overviewTab = nextTab;
      delete containerEl.dataset.lastOverviewHtml;
      renderProjectCenterOverview(containerEl, { ...data, overviewTab: nextTab }, callbacks);
    });
  });

  containerEl.querySelectorAll('[data-pc-kpi-target]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const target = btn.getAttribute('data-pc-kpi-target');
      if (target === 'attention') {
        containerEl.querySelector('#pc-overview-attention')?.scrollIntoView({ behavior: 'smooth', block: 'start' });
      } else if (target === 'internal') {
        containerEl.querySelector('#pc-overview-internal')?.scrollIntoView({ behavior: 'smooth', block: 'start' });
      } else if (target === 'running') {
        containerEl.querySelector('#pc-overview-running')?.scrollIntoView({ behavior: 'smooth', block: 'start' });
      } else if (target === 'patrol') {
        containerEl.querySelector('#pc-overview-patrol')?.scrollIntoView({ behavior: 'smooth', block: 'start' });
      } else if (target === 'completed') {
        containerEl.querySelector('#pc-overview-completed')?.scrollIntoView({ behavior: 'smooth', block: 'start' });
      } else if (target) {
        openPanel?.(target);
      }
    });
  });

  containerEl.querySelectorAll('[data-pc-patrol-trigger]').forEach((btn) => {
    btn.addEventListener('click', async (ev) => {
      ev.stopPropagation();
      const jid = btn.getAttribute('data-pc-patrol-trigger');
      if (!jid) return;
      btn.disabled = true;
      btn.textContent = '触发中…';
      await apiClient.triggerPatrolJob(jid).catch(() => null);
      refreshCenter?.();
    });
  });

  containerEl.querySelectorAll('[data-pc-patrol-toggle]').forEach((btn) => {
    btn.addEventListener('click', async (ev) => {
      ev.stopPropagation();
      const jid = btn.getAttribute('data-pc-patrol-toggle');
      if (!jid) return;
      const curEnabled = btn.getAttribute('data-patrol-enabled') === '1';
      btn.disabled = true;
      await apiClient.updatePatrolJob(jid, { enabled: !curEnabled }).catch(() => null);
      refreshCenter?.();
    });
  });

  containerEl.querySelectorAll('[data-pc-patrol-drawer-toggle]').forEach((btn) => {
    btn.addEventListener('click', (ev) => {
      ev.stopPropagation();
      const jid = btn.getAttribute('data-pc-patrol-drawer-toggle');
      const drawer = jid ? containerEl.querySelector(`[data-pc-patrol-drawer="${jid}"]`) : null;
      if (!drawer) return;
      drawer.classList.toggle('hidden');
    });
  });

  containerEl.querySelectorAll('[data-pc-patrol-playbook-save]').forEach((btn) => {
    btn.addEventListener('click', async (ev) => {
      ev.stopPropagation();
      const jid = btn.getAttribute('data-pc-patrol-playbook-save');
      if (!jid) return;
      const inputEl = containerEl.querySelector(`[data-pc-patrol-playbook-input="${jid}"]`);
      const msgEl = containerEl.querySelector(`[data-pc-patrol-playbook-msg="${jid}"]`);
      const playbookContent = String(inputEl?.value || '').trim();
      if (!playbookContent) return;
      btn.disabled = true;
      if (msgEl) msgEl.textContent = '保存中…';
      try {
        await apiClient.updatePatrolJob(jid, { playbookContent });
        if (msgEl) msgEl.textContent = '已保存';
        refreshCenter?.();
      } catch (err) {
        if (msgEl) msgEl.textContent = `保存失败：${err?.message || '未知错误'}`;
        btn.disabled = false;
      }
    });
  });

  containerEl.querySelectorAll('[data-pc-patrol-session]').forEach((btn) => {
    btn.addEventListener('click', (ev) => {
      ev.stopPropagation();
      const tid = btn.getAttribute('data-pc-patrol-session');
      const aKey = btn.getAttribute('data-agent-key') || '';
      if (tid || aKey) {
        openAgentSession?.(aKey || null, tid || null);
      }
    });
  });

  containerEl.querySelectorAll('[data-pc-open-project]').forEach((btn) => {
    btn.addEventListener('click', (ev) => {
      ev.stopPropagation();
      const pid = btn.getAttribute('data-pc-open-project');
      if (pid) openProjectScope?.(pid, { panelKind: 'overview' });
    });
  });

  containerEl.querySelectorAll('[data-pc-nav-panel]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const panel = btn.getAttribute('data-pc-nav-panel');
      if (panel) openPanel?.(panel);
    });
  });

  containerEl.querySelectorAll('[data-pc-exec-task]').forEach((card) => {
    card.addEventListener('click', (ev) => {
      if (ev.target?.closest?.('button')) return;
      const tid = card.getAttribute('data-pc-exec-task');
      if (tid) openTaskDetail?.(tid, null);
    });
  });

  containerEl.querySelectorAll('[data-pc-open-goal-board]').forEach((btn) => {
    btn.addEventListener('click', (ev) => {
      ev.stopPropagation();
      const rootId = btn.getAttribute('data-pc-open-goal-board');
      if (rootId) openScopedBoard?.(rootId);
    });
  });

  containerEl.querySelectorAll('[data-pc-open-goal-graph]').forEach((btn) => {
    btn.addEventListener('click', (ev) => {
      ev.stopPropagation();
      const rootId = btn.getAttribute('data-pc-open-goal-graph');
      if (rootId) callbacks?.openScopedGraph?.(rootId);
    });
  });

  containerEl.querySelectorAll('[data-pc-urgent-session]').forEach((btn) => {
    btn.addEventListener('click', (ev) => {
      ev.stopPropagation();
      const idx = Number(btn.getAttribute('data-pc-urgent-session'));
      const item = urgentItems[idx];
      if (!item) return;
      const route = item.targetRoute || {};
      const targetTaskId = route.taskId || item.sourceTaskId || item.id || null;
      const targetAgentKey = item.owner || route.agentKey || item.initiator || null;
      if (targetAgentKey || targetTaskId) {
        openAgentSession?.(targetAgentKey, targetTaskId);
      }
    });
  });

  containerEl.querySelectorAll('[data-pc-human-reply-toggle]').forEach((btn) => {
    btn.addEventListener('click', (ev) => {
      ev.stopPropagation();
      const idx = btn.getAttribute('data-pc-human-reply-toggle');
      const form = containerEl.querySelector(`[data-pc-human-reply-form="${idx}"]`);
      if (!form) return;
      form.hidden = !form.hidden;
      if (!form.hidden) {
        form.querySelector('input')?.focus();
      }
    });
  });

  containerEl.querySelectorAll('[data-pc-human-reply-form]').forEach((form) => {
    form.addEventListener('submit', async (ev) => {
      ev.preventDefault();
      const idx = Number(form.getAttribute('data-pc-human-reply-form'));
      const item = urgentItems[idx];
      if (!item) return;
      const inputEl = form.querySelector(`[data-pc-human-reply-input="${idx}"]`);
      const text = String(inputEl?.value || '').trim();
      if (!text) return;
      const route = item.targetRoute || {};
      const guidance = item.actionGuidance || {};
      const targetAgentKey = guidance.routeTargetAgentKey || route.agentKey || item.initiator || '';
      const targetProjId = item.sourceProjectId || route.projectId || projectId;
      const submitBtn = form.querySelector('button[type="submit"]');
      if (submitBtn) {
        submitBtn.disabled = true;
        submitBtn.textContent = '发送中…';
      }
      try {
        await apiClient.sendChat({
          agentKey: targetAgentKey,
          projectId: targetProjId,
          message: text,
        });
        if (inputEl) inputEl.value = '';
        form.hidden = true;
        refreshCenter?.();
      } catch (err) {
        if (submitBtn) {
          submitBtn.disabled = false;
          submitBtn.textContent = '重试';
        }
      }
    });
  });

  containerEl.querySelectorAll('[data-pc-urgent-open]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const idx = Number(btn.getAttribute('data-pc-urgent-open'));
      const item = urgentItems[idx];
      const target = resolveUrgentOpenRoute(item, projectId);
      if (!target) return;
      const handler = URGENT_OPEN_HANDLER_TABLE[target.handler];
      handler?.(target, { openPanel, openApprovalInbox, openAgentSession, openTaskDetail });
    });
  });

  containerEl.querySelectorAll('[data-pc-open-report]').forEach((btn) => {
    btn.addEventListener('click', (ev) => {
      ev.stopPropagation();
      const reportPath = btn.getAttribute('data-pc-open-report');
      if (reportPath) openDoc?.(reportPath, projectCwd);
    });
  });

  containerEl.querySelectorAll('[data-pc-open-deliverable-session]').forEach((btn) => {
    btn.addEventListener('click', (ev) => {
      ev.stopPropagation();
      const tid = btn.getAttribute('data-pc-open-deliverable-session');
      const aKey = btn.getAttribute('data-agent-key') || '';
      if (tid || aKey) openAgentSession?.(aKey, tid || null);
    });
  });

  containerEl.querySelectorAll('[data-pc-open-deliverable-detail]').forEach((btn) => {
    btn.addEventListener('click', (ev) => {
      ev.stopPropagation();
      const tid = btn.getAttribute('data-pc-open-deliverable-detail');
      if (tid) openTaskDetail?.(tid, { focusTab: 'deliverable' });
    });
  });

  containerEl.querySelector('[data-pc-load-more-history]')?.addEventListener('click', (ev) => {
    ev.stopPropagation();
    const btn = ev.currentTarget;
    if (btn) {
      btn.disabled = true;
      btn.textContent = '加载更多历史目标中…';
    }
    void callbacks?.loadMoreHistoricalGoals?.();
  });
}

let projOverviewSeq = 0;

/**
 * Legacy `OVERVIEW_VIEW_ROUTE_TABLE.project` entry point.
 * Fetches `GET /api/projects/{project_id}/center` and delegates directly to `renderProjectCenterOverview`.
 */
export async function renderProjectOverview(containerEl, proj, refreshAll) {
  if (!containerEl || !proj?.id) return;
  const seq = ++projOverviewSeq;
  renderProjectCenterOverview(containerEl, { proj, loading: true });
  try {
    const center = await apiClient.getProjectCenter(proj.id, {
      section: 'overview',
      historyLimit: 6,
      deliverablesLimit: 6,
      viewerAgentKey: state.agentKey || '',
    });
    if (seq !== projOverviewSeq || state.projId !== proj.id) return;
    renderProjectCenterOverview(containerEl, { center, proj }, {
      refreshCenter: () => { void renderProjectOverview(containerEl, proj, refreshAll); },
    });
  } catch (err) {
    if (seq !== projOverviewSeq) return;
    renderProjectCenterOverview(containerEl, { proj, error: err?.message || String(err) }, {
      refreshCenter: () => { void renderProjectOverview(containerEl, proj, refreshAll); },
    });
  }
}
