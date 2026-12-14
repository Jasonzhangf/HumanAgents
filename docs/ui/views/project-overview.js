/**
 * Views layer: sole owner of Project Center Overview presentation.
 * Strictly consumes `center.overview` from `GET /api/projects/{project_id}/center`
 * without fabricating progress percentages or synthetic needs-attention items.
 */

import { apiClient } from '../api/client.js';
import { state } from '../state/store.js';
import { esc, formatOwnerLabel, formatTimelineTime } from '../operators/task-tree.js';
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
  planner: 'Planner',
  patrol: '巡检',
  auditor: '深度审计',
});

// @table:ui object=OverviewAttentionKind kind=overview_attention_kinds module=project_overview
export const ATTENTION_KIND_META_TABLE = Object.freeze({
  ask_user: Object.freeze({ label: '需要你回复', actionLabel: '前往回复 →' }),
  approval: Object.freeze({ label: '待人工审批', actionLabel: '前往审批 →' }),
  design_paused_for_human: Object.freeze({ label: '设计方案待裁决', actionLabel: '查看设计 →' }),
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
  return `
    <article class="pc-item-card${isHistorical ? ' is-historical-goal' : ''}" data-pc-work-goal="${esc(wg.rootTaskId || '')}">
      <div class="pc-item-row">
        <span class="pc-item-title">${esc(wg.title || wg.rootTaskId || '')}</span>
        <span class="pc-item-meta">
          ${terminalMeta ? `<span class="pc-status-badge ${esc(terminalMeta.cls)}">${esc(terminalMeta.label)}</span>` : ''}
          <button type="button" class="subtle-btn" data-pc-open-goal-board="${esc(wg.rootTaskId || '')}">查看 →</button>
        </span>
      </div>
      <div class="pc-item-meta">
        <span class="board-role-pill">Leader · ${esc(leaderLabel)}</span>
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
  const reportName = hasReport ? (String(item.reportPath).split('/').pop() || item.reportPath) : '';
  return `
    <article class="pc-item-card${canOpenFull ? ' is-clickable' : ''}" data-pc-deliverable-idx="${idx}" data-pc-deliverable-task="${esc(item.taskId || '')}" data-pc-deliverable-report="${esc(item.reportPath || '')}">
      <div class="pc-item-row">
        <span class="pc-item-title">${isLatest ? '★ ' : ''}${esc(item.title || item.taskId || '交付物')}</span>
        <span class="pc-item-meta">
          ${outcomeLabel ? `<span class="board-role-pill">${esc(outcomeLabel)}</span>` : ''}
          ${completedTime ? `<span class="timeline-time-pill">${esc(completedTime)}</span>` : ''}
        </span>
      </div>
      ${item.summary ? `<div class="pc-item-summary card-clamp-2" title="点击展开或收起全文">${esc(item.summary)}</div>` : ''}
      <div class="pc-item-row">
        <span class="pc-item-meta">${reportName ? `<code>${esc(reportName)}</code>` : (item.taskId ? `<code>${esc(item.taskId)}</code>` : '')}</span>
        <span class="pc-item-meta">
          ${hasReport ? `<button type="button" class="subtle-btn" data-pc-open-report="${esc(item.reportPath)}">查看完整报告</button>` : ''}
          ${item.taskId ? `<button type="button" class="subtle-btn" data-pc-open-deliverable-detail="${esc(item.taskId)}">查看交付详情 →</button>` : ''}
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
  const executingNow = Array.isArray(overview.executingNow) ? overview.executingNow : [];
  const workGoals = Array.isArray(overview.workGoals) ? overview.workGoals : [];
  const historicalGoals = Array.isArray(overview.historicalGoals) ? overview.historicalGoals : [];
  const historicalGoalsTotal = Number(overview.historicalGoalsTotal ?? historicalGoals.length);
  const historicalGoalsHasMore = Boolean(overview.historicalGoalsHasMore);
  const needsAttention = Array.isArray(overview.needsAttention) ? overview.needsAttention : [];
  const recentDeliverables = Array.isArray(overview.recentDeliverables) ? overview.recentDeliverables : [];

  const inProgressCount = Number(kpis.inProgress || 0);
  const pendingReviewCount = Number(kpis.pendingReview || 0);
  const waitingCount = Number(kpis.waiting || 0);
  const attentionCount = Number(kpis.needsAttention ?? needsAttention.length);

  // a. Project Goal card
  const goalTitle = goal.title || center?.projectName || proj?.name || projectId || '项目目标';
  const goalStage = goal.currentStage || '';
  const goalSourceLabel = GOAL_SOURCE_LABEL_TABLE[goal.source] || '';
  const reqPath = goal.requirementsPath || '';
  const goalCardHtml = `
    <section class="pc-goal-card" data-pc-section="goal">
      <div class="pc-goal-head">
        <div>
          <div class="pc-goal-kicker">项目目标${goalSourceLabel ? ` · ${esc(goalSourceLabel)}` : ''}</div>
          <h4 class="pc-goal-title">${esc(goalTitle)}</h4>
        </div>
        ${reqPath ? `<button type="button" class="subtle-btn" data-pc-open-req="${esc(reqPath)}" title="${esc(reqPath)}">查看项目需求 →</button>` : ''}
      </div>
      <div class="pc-goal-meta">
        ${goalStage ? `<span class="pc-stage-pill">当前阶段：${esc(goalStage)}</span>` : ''}
        ${loading ? '<span class="muted">同步中…</span>' : ''}
        ${error ? `<span style="color:#fca5a5;">刷新失败：${esc(error)}</span>` : ''}
      </div>
    </section>
  `;

  // b. 4 real KPI stat chips
  const kpiStripHtml = `
    <div class="pc-kpi-strip" data-pc-section="kpis">
      <button type="button" class="pc-kpi-chip${inProgressCount > 0 ? ' is-active-kpi' : ''}" data-pc-kpi-target="board">
        <span class="pc-kpi-label">进行中</span>
        <span class="pc-kpi-val">${esc(inProgressCount)}</span>
      </button>
      <button type="button" class="pc-kpi-chip" data-pc-kpi-target="board">
        <span class="pc-kpi-label">待审查</span>
        <span class="pc-kpi-val">${esc(pendingReviewCount)}</span>
      </button>
      <button type="button" class="pc-kpi-chip" data-pc-kpi-target="graph">
        <span class="pc-kpi-label">等待中</span>
        <span class="pc-kpi-val">${esc(waitingCount)}</span>
      </button>
      <button type="button" class="pc-kpi-chip${attentionCount > 0 ? ' is-attention' : ''}" data-pc-kpi-target="${attentionCount > 0 ? 'attention' : 'board'}">
        <span class="pc-kpi-label">需介入</span>
        <span class="pc-kpi-val">${esc(attentionCount)}</span>
      </button>
    </div>
  `;

  // e. Needs Attention section (ONLY rendered when needsAttention.length > 0)
  const attentionHtml = needsAttention.length > 0
    ? `
      <section class="pc-section is-attention-section" id="pc-overview-attention" data-pc-section="needs-attention">
        <div class="pc-section-head">
          <h4 class="pc-section-title">需要你介入 <span class="pc-section-count">${needsAttention.length}</span></h4>
        </div>
        <div class="pc-list">
          ${needsAttention.map((item, idx) => {
            const meta = resolveAttentionKindMeta(item.kind);
            const initiatorLabel = item.initiator ? formatOwnerLabel(item.initiator) : '';
            return `
              <article class="pc-attention-card" data-pc-attention-idx="${idx}">
                <div class="pc-item-row">
                  <span class="pc-item-meta">
                    <span class="pc-attention-kind">${esc(meta.label)}</span>
                    <strong class="pc-item-title">${esc(item.title || item.id || '待处理事项')}</strong>
                  </span>
                  <button type="button" class="send-btn" data-pc-attention-open="${idx}">${esc(meta.actionLabel)}</button>
                </div>
                ${item.question ? `<div class="pc-attention-question">${esc(item.question)}</div>` : ''}
                <div class="pc-item-meta">
                  ${item.sourceTaskId ? `<span>来源任务：<code>${esc(item.sourceTaskId)}</code></span>` : ''}
                  ${initiatorLabel ? `<span>发起方：${esc(initiatorLabel)}</span>` : ''}
                </div>
              </article>
            `;
          }).join('')}
        </div>
      </section>
    `
    : '';

  // c. Currently Executing tasks list
  const executingHtml = `
    <section class="pc-section" data-pc-section="executing-now">
      <div class="pc-section-head">
        <h4 class="pc-section-title">正在执行 <span class="pc-section-count">${executingNow.length}</span></h4>
        <button type="button" class="subtle-btn" data-pc-nav-panel="members">查看成员 →</button>
      </div>
      ${executingNow.length === 0
        ? '<div class="pc-empty">当前没有正在执行的任务。</div>'
        : `<div class="pc-list">${executingNow.map((tk) => {
            const ownerLabel = formatOwnerLabel(tk.owner || '');
            const roleLabel = resolveRoleLabel(tk.ownerRole, tk.owner);
            const updatedLabel = formatTimelineTime(tk.updatedAt);
            return `
              <article class="pc-item-card is-clickable" data-pc-exec-task="${esc(tk.taskId || '')}">
                <div class="pc-item-row">
                  <span class="pc-item-title">${esc(tk.title || tk.taskId || '')}</span>
                  <span class="pc-item-meta">
                    <span class="board-role-pill">${esc(roleLabel)}</span>
                    ${ownerLabel ? `<span>${esc(ownerLabel)}</span>` : ''}
                    ${updatedLabel ? `<span class="timeline-time-pill">${esc(updatedLabel)}</span>` : ''}
                  </span>
                </div>
                ${tk.currentStep ? `<div class="pc-item-summary">${esc(tk.currentStep)}</div>` : ''}
              </article>
            `;
          }).join('')}</div>`}
    </section>
  `;

  // d. Active Work Goals (real doneNodes / totalNodes progress bar, never invented percentages)
  const workGoalsHtml = `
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
                  <button type="button" class="subtle-btn" data-pc-load-more-history="1">加载更多历史目标（已加载 ${historicalGoals.length} / 共 ${historicalGoalsTotal}）</button>
                </div>`
              : ''}
          </div>
        </details>
      </section>`
    : '';

  // f. Recent Deliverables (latest shown directly; older history collapsible)
  const latestDeliverables = recentDeliverables.slice(0, 3);
  const olderDeliverables = recentDeliverables.slice(3);
  const deliverablesHtml = `
    <section class="pc-section" data-pc-section="recent-deliverables">
      <div class="pc-section-head">
        <h4 class="pc-section-title">最近交付 <span class="pc-section-count">${recentDeliverables.length}</span></h4>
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

  const swarmBoardHtml = renderSwarmBoardPanelHtml(center?.swarmBoard || null, {
    projectId,
    foldKey: `overview-swarm:${projectId}`,
    showComposer: true,
  });

  const nextHtml = `
    <div class="pc-overview" data-pc-overview-proj="${esc(projectId)}">
      ${goalCardHtml}
      ${kpiStripHtml}
      ${attentionHtml}
      ${executingHtml}
      ${swarmBoardHtml}
      ${workGoalsHtml}
      ${historicalGoalsHtml}
      ${deliverablesHtml}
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
      } else if (target) {
        openPanel?.(target);
      }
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

  containerEl.querySelectorAll('[data-pc-attention-open]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const idx = Number(btn.getAttribute('data-pc-attention-open'));
      const item = needsAttention[idx];
      if (!item) return;
      const route = item.targetRoute || {};
      if (route.view === 'design' || route.panel === 'design' || item.kind === 'design_paused_for_human') {
        openPanel?.('design', {
          designId: route.designId || item.id || '',
          projectId,
        });
        return;
      }
      if (route.view === 'approvals') {
        openApprovalInbox?.();
        return;
      }
      const targetTaskId = route.taskId || item.sourceTaskId || null;
      const targetAgentKey = route.agentKey || null;
      if (targetAgentKey || targetTaskId) {
        openAgentSession?.(targetAgentKey, targetTaskId);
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
