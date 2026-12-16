/**
 * Views layer: sole owner of Project Center Overview presentation.
 * Strictly consumes `center.overview` from `GET /api/projects/{project_id}/center`
 * without fabricating progress percentages or synthetic needs-attention items.
 */

import { apiClient } from '../api/client.js';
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
  renderSwarmBoardPanelHtml,
  bindSwarmBoardHandlers,
} from '../components/swarm-board-panel.js';

// @table:ui object=OverviewRoleLabel kind=overview_role_labels module=project_overview
export const OWNER_ROLE_LABEL_TABLE = Object.freeze({
  ceo: '全局总控',
  explicit: '项目经理',
  implicit: '执行 Leader',
  worker: 'Worker',
  reviewer: 'Reviewer',
  patrol: '巡检',
  auditor: '深度审计',
});

// @table:ui object=OverviewAttentionKind kind=overview_attention_kinds module=project_overview
export const ATTENTION_KIND_META_TABLE = Object.freeze({
  ask_user: Object.freeze({ label: '需要你回复', actionLabel: '前往回复 →', badgeCls: 'pc-biz-waiting' }),
  approval: Object.freeze({ label: '待人工审批', actionLabel: '前往审批 →', badgeCls: 'pc-biz-waiting' }),
  design_paused_for_human: Object.freeze({ label: '设计方案待裁决', actionLabel: '查看设计 →', badgeCls: 'pc-biz-review' }),
  dead_upstream: Object.freeze({ label: '依赖阻塞', actionLabel: '查看详情', badgeCls: 'pc-biz-failed' }),
  pending_review: Object.freeze({ label: '待你验收', actionLabel: '查看详情', badgeCls: 'pc-biz-review' }),
  failed: Object.freeze({ label: '异常未闭环', actionLabel: '查看详情', badgeCls: 'pc-biz-failed' }),
});

// @table:ui object=OverviewGoalSource kind=overview_goal_sources module=project_overview
export const GOAL_SOURCE_LABEL_TABLE = Object.freeze({
  requirements_file: '项目需求文档',
  active_root_task: '当前活跃目标',
  project_workspace: '项目工作区',
});

// @table:ui object=OverviewDeliveryOutcome kind=overview_delivery_outcomes module=project_overview
export const DELIVERY_OUTCOME_LABEL_TABLE = Object.freeze({
  verified_delivered: '已审查交付',
  executed_pending_review: '待审查',
  plan_proposed: '方案已提出',
  investigated_only: '已完成调研',
  handed_off: '已移交',
  rejected: '已打回',
});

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

const GOAL_TERMINAL_META_TABLE = Object.freeze({
  succeeded: Object.freeze({ label: '已完成', cls: 'pc-biz-completed' }),
  failed: Object.freeze({ label: '失败', cls: 'pc-biz-failed' }),
  stopped: Object.freeze({ label: '已停止', cls: 'pc-biz-waiting' }),
});

function renderWorkGoalCardHtml(wg, { isHistorical = false } = {}) {
  const done = Math.max(0, Number(wg.doneNodes || 0));
  const total = Math.max(0, Number(wg.totalNodes || 0));
  const barWidth = total > 0 ? Math.min(100, Math.round((done / total) * 100)) : 0;
  const leaderLabel = wg.leader ? formatOwnerLabel(wg.leader) : '未指定 Leader';
  const terminalKey = String(wg.terminalOutcome || wg.status || '').trim().toLowerCase();
  const terminalMeta = isHistorical ? (GOAL_TERMINAL_META_TABLE[terminalKey] || null) : null;
  const wgTitle = wg.displayTitle || cleanTaskDisplayTitle(wg.title || wg.rootTaskId || '');
  const sourceText = wg.sourceActorLabel || (wg.sourceProjectName ? `${wg.sourceProjectName} · Leader` : `Leader · ${leaderLabel}`);
  return `
    <article class="pc-item-card${isHistorical ? ' is-historical-goal' : ''}" data-pc-work-goal="${esc(wg.rootTaskId || '')}">
      <div class="pc-item-row">
        <span class="pc-item-title" title="${esc(wg.title || '')}">${esc(wgTitle)}</span>
        <span class="pc-item-meta">
          ${terminalMeta ? `<span class="pc-status-badge ${esc(terminalMeta.cls)}">${esc(terminalMeta.label)}</span>` : ''}
          <button type="button" class="subtle-btn pc-touch-btn" data-pc-open-goal-board="${esc(wg.rootTaskId || '')}">看板 →</button>
        </span>
      </div>
      <div class="pc-item-meta">
        <span class="pc-source-pill">${esc(sourceText)}</span>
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

  const goal = overview.goal || {};
  const kpis = overview.kpis || {};
  const tiered = overview.tieredOverview || null;
  const isGlobalCeoScope = Boolean(tiered ? tiered.isGlobalCeoScope : projectId === 'global');
  const executingNow = Array.isArray(overview.executingNow) ? overview.executingNow : [];
  const workGoals = Array.isArray(overview.workGoals) ? overview.workGoals : [];
  const historicalGoals = Array.isArray(overview.historicalGoals) ? overview.historicalGoals : [];
  const historicalGoalsTotal = Number(overview.historicalGoalsTotal ?? historicalGoals.length);
  const historicalGoalsHasMore = Boolean(overview.historicalGoalsHasMore);
  const needsAttention = Array.isArray(overview.needsAttention) ? overview.needsAttention : [];
  const recentDeliverables = Array.isArray(tiered?.completed)
    ? tiered.completed
    : (Array.isArray(overview.recentDeliverables) ? overview.recentDeliverables : []);

  const urgentItems = Array.isArray(tiered?.urgent) ? tiered.urgent : needsAttention;
  const runningByProject = Array.isArray(tiered?.runningByProject) ? tiered.runningByProject : [];
  const summaryCounts = tiered?.counts || {
    urgent: urgentItems.length,
    running: Number(kpis.inProgress || 0) + Number(kpis.waiting || 0),
    pendingReview: Number(kpis.pendingReview || 0),
    completed: Number(overview.recentDeliverablesTotal ?? recentDeliverables.length),
    projects: Math.max(1, runningByProject.length),
    onlineNodes: 1,
    totalNodes: 1,
  };

  // Goal banner only shown for single-project scopes with requirements file or legacy mock without tieredOverview
  const goalTitle = goal.title || center?.projectName || proj?.name || projectId || '项目目标';
  const goalStage = goal.currentStage || '';
  const goalSourceLabel = GOAL_SOURCE_LABEL_TABLE[goal.source] || '';
  const reqPath = goal.requirementsPath || '';
  const showGoalCard = !isGlobalCeoScope && (goal.source === 'requirements_file' || !tiered);
  const goalCardHtml = showGoalCard ? `
    <section class="pc-goal-card" data-pc-section="goal">
      <div class="pc-goal-head">
        <div>
          <div class="pc-goal-kicker">项目目标${goalSourceLabel ? ` · ${esc(goalSourceLabel)}` : ''}</div>
          <h4 class="pc-goal-title">${esc(goalTitle)}</h4>
        </div>
        ${reqPath ? `<button type="button" class="subtle-btn pc-touch-btn" data-pc-open-req="${esc(reqPath)}" title="${esc(reqPath)}">查看项目需求 →</button>` : ''}
      </div>
      <div class="pc-goal-meta">
        ${goalStage ? `<span class="pc-stage-pill">当前阶段：${esc(goalStage)}</span>` : ''}
        ${loading ? '<span class="muted">同步中…</span>' : ''}
        ${error ? `<span class="pc-err-inline">刷新失败：${esc(error)}</span>` : ''}
      </div>
    </section>
  ` : '';

  const nodePillHtml = isGlobalCeoScope && Number(summaryCounts.totalNodes || 1) > 0
    ? `<span class="pc-summary-pill is-node">节点 ${esc(summaryCounts.onlineNodes || 1)}/${esc(summaryCounts.totalNodes || 1)}${tiered?.machineName ? ` · ${esc(tiered.machineName)}` : ''}</span>`
    : '';
  const summaryStripHtml = `
    <div class="pc-summary-strip" data-pc-section="kpis">
      <button type="button" class="pc-summary-chip${Number(summaryCounts.urgent || 0) > 0 ? ' is-urgent' : ''}" data-pc-kpi-target="${Number(summaryCounts.urgent || 0) > 0 ? 'attention' : 'board'}">
        <span class="pc-summary-label">需处理</span>
        <strong class="pc-summary-val">${esc(summaryCounts.urgent || 0)}</strong>
      </button>
      <button type="button" class="pc-summary-chip${Number(summaryCounts.running || 0) > 0 ? ' is-running' : ''}" data-pc-kpi-target="running">
        <span class="pc-summary-label">运行中</span>
        <strong class="pc-summary-val">${esc(summaryCounts.running || 0)}</strong>
      </button>
      <button type="button" class="pc-summary-chip" data-pc-kpi-target="completed">
        <span class="pc-summary-label">近期完成</span>
        <strong class="pc-summary-val">${esc(summaryCounts.completed || 0)}</strong>
      </button>
      ${isGlobalCeoScope ? `<span class="pc-summary-pill">${esc(summaryCounts.projects || 1)} 项目</span>` : ''}
      ${nodePillHtml}
      ${loading ? '<span class="muted" style="font-size:11px;margin-left:auto;">同步中…</span>' : ''}
    </div>
  `;

  // Tier 1: Urgent & Blocking / Needs Attention / Pending Review
  const urgentHtml = urgentItems.length > 0
    ? `
      <section class="pc-section pc-tier-section is-urgent-tier" id="pc-overview-attention" data-pc-tier="urgent"${needsAttention.length > 0 ? ' data-pc-section="needs-attention"' : ''}>
        <div class="pc-section-head">
          <h4 class="pc-section-title">急需处理与问题 <span class="pc-section-count">${urgentItems.length}</span></h4>
        </div>
        <div class="pc-list">
          ${urgentItems.map((item, idx) => {
            const kind = item.urgentKind || item.kind || 'ask_user';
            const meta = resolveAttentionKindMeta(kind);
            const isHumanGate = kind === 'ask_user' || kind === 'approval' || kind === 'design_paused_for_human';
            const sourceLabel = item.sourceActorLabel || (item.sourceProjectName ? `${item.sourceProjectName} · ${formatOwnerLabel(item.initiator || item.owner)}` : formatOwnerLabel(item.initiator || item.owner));
            const displayTitle = item.displayTitle || cleanTaskDisplayTitle(item.title || item.id || '待处理事项');
            const updatedLabel = formatTimelineTime(item.updatedAt);
            const targetPid = item.sourceProjectId || '';
            const showEnterProject = Boolean(isGlobalCeoScope && targetPid && targetPid !== 'global');
            const primaryBtnCls = isHumanGate ? 'send-btn pc-touch-btn' : 'subtle-btn pc-touch-btn';
            return `
              <article class="pc-urgent-card${isHumanGate ? ' is-human-gate' : ''}" data-pc-urgent-idx="${idx}" data-pc-source-task="${esc(item.sourceTaskId || '')}"${isHumanGate ? ` data-pc-attention-idx="${idx}"` : ''}>
                <div class="pc-item-row">
                  <span class="pc-item-meta">
                    <span class="pc-status-badge ${esc(meta.badgeCls || 'pc-biz-waiting')}">${esc(meta.label)}</span>
                    ${sourceLabel ? `<span class="pc-source-pill">${esc(sourceLabel)}</span>` : ''}
                  </span>
                  ${updatedLabel ? `<span class="timeline-time-pill">${esc(updatedLabel)}</span>` : ''}
                </div>
                <div class="pc-item-title" title="${esc(item.title || '')}">${esc(displayTitle)}</div>
                ${item.question ? `<div class="pc-urgent-reason">${esc(item.question)}</div>` : ''}
                <div class="pc-urgent-actions">
                  <button type="button" class="${primaryBtnCls}" data-pc-urgent-open="${idx}"${isHumanGate ? ` data-pc-attention-open="${idx}"` : ''}>${esc(meta.actionLabel)}</button>
                  ${showEnterProject ? `<button type="button" class="subtle-btn pc-touch-btn" data-pc-open-project="${esc(targetPid)}">进入项目 →</button>` : ''}
                </div>
              </article>
            `;
          }).join('')}
        </div>
      </section>
    `
    : (isGlobalCeoScope
      ? `<section class="pc-section pc-tier-calm" id="pc-overview-attention" data-pc-tier="urgent"><span>✓ 当前所辖项目均运行正常，无待你裁决或依赖阻塞项。</span></section>`
      : '');

  // Tier 2: Running Scope (CEO grouped by project; Single Project shows executing + work goals)
  let runningHtml = '';
  if (isGlobalCeoScope && runningByProject.length > 0) {
    runningHtml = `
      <section class="pc-section pc-tier-section" id="pc-overview-running" data-pc-tier="running" data-pc-section="running-by-project">
        <div class="pc-section-head">
          <h4 class="pc-section-title">进行中项目 <span class="pc-section-count">${runningByProject.length}</span></h4>
          <button type="button" class="subtle-btn" data-pc-nav-panel="board">全部看板 →</button>
        </div>
        <div class="pc-list">
          ${runningByProject.map((grp, gIdx) => {
            const activeTasks = Array.isArray(grp.activeTasks) ? grp.activeTasks : [];
            const latestTime = formatTimelineTime(grp.latestUpdatedAt);
            const openByDefault = gIdx < 3 ? ' open' : '';
            return `
              <details class="pc-project-group" data-pc-project-group="${esc(grp.projectId || '')}"${openByDefault}>
                <summary class="pc-project-group-summary">
                  <span class="pc-project-group-title">${esc(grp.projectName || grp.projectId || '未命名项目')}</span>
                  <span class="pc-item-meta">
                    ${Number(grp.inProgressCount || 0) > 0 ? `<span class="pc-status-badge pc-biz-executing">运行 ${Number(grp.inProgressCount)}</span>` : ''}
                    ${Number(grp.pendingReviewCount || 0) > 0 ? `<span class="pc-status-badge pc-biz-review">待审 ${Number(grp.pendingReviewCount)}</span>` : ''}
                    ${Number(grp.waitingCount || 0) > 0 ? `<span class="pc-status-badge pc-biz-waiting">等待 ${Number(grp.waitingCount)}</span>` : ''}
                    ${latestTime ? `<span class="timeline-time-pill">${esc(latestTime)}</span>` : ''}
                  </span>
                </summary>
                <div class="pc-project-group-body">
                  ${activeTasks.map((tk) => {
                    const displayTitle = tk.displayTitle || cleanTaskDisplayTitle(tk.title || tk.taskId || '');
                    const actorLabel = formatAttributedOwnerLabel(tk);
                    const updatedLabel = formatTimelineTime(tk.updatedAt);
                    return `
                      <div class="pc-project-task-row is-clickable" data-pc-exec-task="${esc(tk.taskId || '')}">
                        <div class="pc-item-row">
                          <span class="pc-item-title" title="${esc(tk.title || '')}">${esc(displayTitle)}</span>
                          ${updatedLabel ? `<span class="timeline-time-pill">${esc(updatedLabel)}</span>` : ''}
                        </div>
                        <div class="pc-item-meta">
                          ${actorLabel ? `<span class="pc-source-pill">${esc(actorLabel)}</span>` : ''}
                          ${tk.currentProgress ? `<span class="pc-item-summary">${esc(tk.currentProgress)}</span>` : ''}
                        </div>
                      </div>
                    `;
                  }).join('')}
                  ${grp.projectId && grp.projectId !== 'global' ? `<div class="pc-project-group-foot">
                    <button type="button" class="subtle-btn pc-touch-btn" data-pc-open-project="${esc(grp.projectId)}">进入项目 →</button>
                  </div>` : ''}
                </div>
              </details>
            `;
          }).join('')}
        </div>
      </section>
    `;
  } else {
    const executingItemsHtml = executingNow.length === 0
      ? '<div class="pc-empty">当前没有正在执行的任务。</div>'
      : `<div class="pc-list">${executingNow.map((tk) => {
          const ownerLabel = formatAttributedOwnerLabel(tk);
          const roleLabel = resolveRoleLabel(tk.ownerRole, tk.owner);
          const updatedLabel = formatTimelineTime(tk.updatedAt);
          const displayTitle = tk.displayTitle || cleanTaskDisplayTitle(tk.title || tk.taskId || '');
          return `
            <article class="pc-item-card is-clickable" data-pc-exec-task="${esc(tk.taskId || '')}">
              <div class="pc-item-row">
                <span class="pc-item-title" title="${esc(tk.title || '')}">${esc(displayTitle)}</span>
                <span class="pc-item-meta">
                  <span class="pc-source-pill">${esc(ownerLabel || roleLabel)}</span>
                  ${updatedLabel ? `<span class="timeline-time-pill">${esc(updatedLabel)}</span>` : ''}
                </span>
              </div>
              ${tk.currentStep ? `<div class="pc-item-summary">${esc(tk.currentStep)}</div>` : ''}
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
          : `<div class="pc-list">${workGoals.map((wg) => renderWorkGoalCardHtml(wg, { isHistorical: false })).join('')}</div>`}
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
          <div class="pc-list" style="margin-top:8px;">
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
          <div class="pc-list">
            ${latestDeliverables.map((d, idx) => renderDeliverableCardHtml(d, idx, idx === 0)).join('')}
          </div>
          ${olderDeliverables.length > 0
            ? `<details class="pc-deliverable-history">
                <summary>展开更早交付记录（${olderDeliverables.length} 条）</summary>
                <div class="pc-list" style="margin-top:6px;">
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
    <div class="pc-overview" data-pc-overview-proj="${esc(projectId)}">
      ${goalCardHtml}
      ${summaryStripHtml}
      ${urgentHtml}
      ${runningHtml}
      ${deliverablesHtml}
      ${historicalGoalsHtml}
      ${swarmBoardHtml}
    </div>
  `;

  if (containerEl.dataset.lastOverviewHtml === nextHtml && containerEl.dataset.overviewProjId === projectId) {
    return;
  }
  withPreservedScroll(containerEl, () => {
    containerEl.innerHTML = nextHtml;
  });
  containerEl.dataset.overviewProjId = projectId;
  containerEl.dataset.lastOverviewHtml = nextHtml;

  bindSwarmBoardHandlers(containerEl, {
    projectId,
    rootTaskId: center?.swarmBoard?.rootTaskId || center?.rootTaskId || '',
    refreshFn: refreshCenter,
    onSelectTask: (tid) => openTaskDetail?.(tid, null),
  });

  // Bind interactive targets cleanly
  containerEl.querySelector('[data-pc-open-req]')?.addEventListener('click', (ev) => {
    const req = ev.currentTarget.getAttribute('data-pc-open-req');
    if (req) openDoc?.(req, projectCwd);
  });

  containerEl.querySelectorAll('[data-pc-kpi-target]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const target = btn.getAttribute('data-pc-kpi-target');
      if (target === 'attention') {
        containerEl.querySelector('#pc-overview-attention')?.scrollIntoView({ behavior: 'smooth', block: 'start' });
      } else if (target === 'running') {
        containerEl.querySelector('#pc-overview-running')?.scrollIntoView({ behavior: 'smooth', block: 'start' });
      } else if (target === 'completed') {
        containerEl.querySelector('#pc-overview-completed')?.scrollIntoView({ behavior: 'smooth', block: 'start' });
      } else if (target) {
        openPanel?.(target);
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

  containerEl.querySelectorAll('[data-pc-urgent-open]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const idx = Number(btn.getAttribute('data-pc-urgent-open'));
      const item = urgentItems[idx];
      if (!item) return;
      const route = item.targetRoute || {};
      const kind = item.urgentKind || item.kind || '';
      if (route.view === 'design' || route.panel === 'design' || kind === 'design_paused_for_human') {
        openPanel?.('design', {
          designId: route.designId || item.id || '',
          projectId: item.sourceProjectId || projectId,
        });
        return;
      }
      if (route.view === 'approvals' || kind === 'approval') {
        openApprovalInbox?.();
        return;
      }
      const targetTaskId = route.taskId || item.sourceTaskId || item.id || null;
      const targetAgentKey = route.agentKey || item.initiator || null;
      if (kind === 'ask_user' && (targetAgentKey || targetTaskId)) {
        openAgentSession?.(targetAgentKey, targetTaskId);
        return;
      }
      if (targetTaskId) {
        openTaskDetail?.(targetTaskId, { focusTab: kind === 'dead_upstream' ? 'deps' : 'summary' });
      }
    });
  });

  containerEl.querySelectorAll('[data-pc-open-report]').forEach((btn) => {
    btn.addEventListener('click', (ev) => {
      ev.stopPropagation();
      const reportPath = btn.getAttribute('data-pc-open-report');
      if (reportPath) openDoc?.(reportPath, projectCwd);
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
