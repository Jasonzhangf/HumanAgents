/**
 * Views layer: sole owner of Project Center Members view.
 * Renders Management (`Explicit` / `Implicit` / `CEO`) and Execution (`Worker` / `Planner` /
 * `Reviewer` / `Patrol` / `Auditor`) groups with explicit dual Business + Runtime status badges.
 */

import * as membersInspectorChips from '../operators/inspector-panel-chips.js';
import {
  esc,
  formatOwnerLabel,
  formatRoleLabel,
  formatTimelineTime,
  MEMBER_BUSINESS_STATUS_META,
  MEMBER_RUNTIME_STATUS_META,
  resolveMemberBusinessStatusMeta,
  resolveMemberRuntimeStatusMeta,
  isHealthyOnDemandRuntime,
  renderDualStatusBadgesHtml,
  ensureProjectCenterViewStyles,
} from '../operators/task-tree.js';
import {
  openTaskDetailDrawer,
  resolveTaskFromCenterOrPool,
} from '../components/task-detail-drawer.js';
import { withPreservedScroll } from '../operators/scroll-preserve.js';
import { bindActionTable } from '../operators/dom-action-table.js';

export {
  MEMBER_BUSINESS_STATUS_META,
  MEMBER_RUNTIME_STATUS_META,
  resolveMemberBusinessStatusMeta,
  resolveMemberRuntimeStatusMeta,
  isHealthyOnDemandRuntime,
};

function findLeaderRootTasks(agentKey, center) {
  const leaders = Array.isArray(center?.graph?.leaders) ? center.graph.leaders : [];
  if (!agentKey) return [];
  return leaders.filter((l) => l && l.leader === agentKey);
}

function renderManagementCardHtml(member, opts = {}) {
  const roleLabel = formatRoleLabel(member.role, false);
  const title = String(member.displayTitle || formatOwnerLabel(member.agentKey) || roleLabel).trim();
  const bizMeta = resolveMemberBusinessStatusMeta(member.businessStatus, opts.memberBusinessStatuses);
  const rtMeta = resolveMemberRuntimeStatusMeta(member.runtimeStatus, opts.memberRuntimeStatuses);
  const cardAlertCls = rtMeta.isOffline ? ' is-offline' : (bizMeta.isError ? ' is-failed' : '');
  const lastAct = formatTimelineTime(member.lastActivityAt);
  const leaderGoals = findLeaderRootTasks(member.agentKey, opts.center);
  const primaryRootId = leaderGoals[0]?.rootTaskId || '';

  return `
    <article class="pc-member-card${cardAlertCls}" data-member-group="management" data-member-agent="${esc(member.agentKey)}" data-member-role="${esc(member.role || '')}">
      <div class="pc-member-head">
        <div style="display:flex;flex-direction:column;gap:4px;min-width:0;">
          <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
            <span class="board-role-pill">${esc(roleLabel)}</span>
            <strong style="font-size:13.5px;">${esc(title)}</strong>
          </div>
          ${lastAct ? `<span class="muted" style="font-size:11px;">最近活动：${esc(lastAct)}</span>` : ''}
        </div>
      </div>
      <div>
        ${renderDualStatusBadgesHtml(member.businessStatus, member.runtimeStatus, {
          showHealthHint: true,
          businessSchema: opts.memberBusinessStatuses,
          runtimeSchema: opts.memberRuntimeStatuses,
        })}
      </div>
      <div class="pc-member-metrics">
        <span class="pc-member-metric">持有中 <strong>${Number(member.activeOwnedCount || 0)}</strong></span>
        <span class="pc-member-metric">已委派 <strong>${Number(member.delegatedCount || 0)}</strong></span>
        <span class="pc-member-metric">待验收 <strong>${Number(member.pendingAcceptanceCount || 0)}</strong></span>
      </div>
      ${leaderGoals.length > 0
        ? `<div class="muted" style="font-size:11.5px;">负责目标：${esc(leaderGoals.map((g) => g.title || g.rootTaskId).slice(0, 2).join('、'))}${leaderGoals.length > 2 ? ` 等 ${leaderGoals.length} 项` : ''}</div>`
        : ''}
      <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;padding-top:4px;border-top:1px solid rgba(255,255,255,0.06);">
        <button type="button" class="subtle-btn" data-member-open-board="${esc(primaryRootId)}" data-member-agent="${esc(member.agentKey)}">${primaryRootId ? '查看目标看板 →' : '查看项目看板 →'}</button>
        <button type="button" class="subtle-btn" data-member-open-graph="${esc(primaryRootId)}" data-member-agent="${esc(member.agentKey)}">${primaryRootId ? '查看目标依赖图 →' : '查看项目依赖图 →'}</button>
        <button type="button" class="subtle-btn" data-member-open-session="${esc(member.agentKey)}">会话</button>
      </div>
    </article>`;
}

function renderExecutionCardHtml(member, opts = {}) {
  const roleLabel = formatRoleLabel(member.role, false);
  const shortRole = formatRoleLabel(member.role, true);
  const bizMeta = resolveMemberBusinessStatusMeta(member.businessStatus, opts.memberBusinessStatuses);
  const rtMeta = resolveMemberRuntimeStatusMeta(member.runtimeStatus, opts.memberRuntimeStatuses);
  const cardAlertCls = rtMeta.isOffline ? ' is-offline' : (bizMeta.isError ? ' is-failed' : '');
  const lastAct = formatTimelineTime(member.lastActivityAt);
  const scopeList = Array.isArray(member.writeScope) ? member.writeScope : [];
  const taskTitle = String(member.taskTitle || member.taskId || '未绑定任务').trim();
  const progress = String(member.latestProgress || '').replace(/\s+/g, ' ').trim();

  return `
    <article class="pc-member-card${cardAlertCls}" data-member-group="execution" data-member-task-id="${esc(member.taskId || '')}" data-member-role="${esc(member.role || '')}">
      <div class="pc-member-head">
        <div style="display:flex;flex-direction:column;gap:4px;min-width:0;flex:1;">
          <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
            <span class="board-role-pill">${esc(shortRole)}</span>
            <span class="muted" style="font-size:11.5px;">${esc(roleLabel)}</span>
            ${lastAct ? `<span class="timeline-time-pill" style="margin-left:auto;">${esc(lastAct)}</span>` : ''}
          </div>
          ${member.taskId
            ? `<button type="button" class="subtle-btn" data-member-open-task="${esc(member.taskId)}" style="text-align:left;justify-content:flex-start;padding:5px 8px;font-weight:600;width:100%;">
                ${esc(taskTitle)}
              </button>`
            : `<strong style="font-size:13px;">${esc(taskTitle)}</strong>`}
        </div>
      </div>
      <div>
        ${renderDualStatusBadgesHtml(member.businessStatus, member.runtimeStatus, {
          showHealthHint: true,
          businessSchema: opts.memberBusinessStatuses,
          runtimeSchema: opts.memberRuntimeStatuses,
        })}
      </div>
      ${scopeList.length > 0
        ? `<div class="pc-scope-chips" aria-label="工作范围">${scopeList.slice(0, 4).map((p) => `<span class="pc-scope-chip">${esc(p)}</span>`).join('')}${scopeList.length > 4 ? `<span class="pc-scope-chip">+${scopeList.length - 4}</span>` : ''}</div>`
        : ''}
      <div class="pc-kanban-card-progress">${esc(progress || '暂无最新进展')}</div>
      ${member.taskId
        ? `<div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;padding-top:4px;border-top:1px solid rgba(255,255,255,0.06);">
            <button type="button" class="subtle-btn" data-member-open-task="${esc(member.taskId)}">查看任务详情 →</button>
            ${member.agentKey ? `<button type="button" class="subtle-btn" data-member-open-session="${esc(member.agentKey)}" data-member-task-id="${esc(member.taskId)}">查看会话</button>` : ''}
          </div>`
        : ''}
    </article>`;
}

/**
 * @table:ui object=MembersGroupTab kind=members_group_tabs module=members_view
 * Unified group tabs separating Management and Execution card grids cleanly across screen sizes.
 */
export const MEMBERS_GROUP_TAB_TABLE = [
  { id: 'all',        label: '全部成员' },
  { id: 'management', label: '项目管理' },
  { id: 'execution',  label: '执行成员' },
];

/**
 * Pure HTML builder for Project Center Members view (used by browser mount and blackbox tests).
 */
export function renderMembersViewHtml(membersData, opts = {}) {
  const management = Array.isArray(membersData?.management) ? membersData.management : [];
  const execution = Array.isArray(membersData?.execution) ? membersData.execution : [];
  const allMembers = [...management, ...execution];
  const runtimeCounts = membersInspectorChips.summarizeMemberRuntimeCountsPure(allMembers, {
    isAlive: (st) => resolveMemberRuntimeStatusMeta(st).isAlive,
    isHealthy: (biz, st) => isHealthyOnDemandRuntime(biz, st),
    isOffline: (st) => resolveMemberRuntimeStatusMeta(st).isOffline,
  });
  const runningCount = runtimeCounts.running;
  const healthyRestCount = runtimeCounts.healthyRest;
  const offlineCount = runtimeCounts.offline;
  const activeTab = MEMBERS_GROUP_TAB_TABLE.some((t) => t.id === opts.groupTab) ? opts.groupTab : 'all';

  const summaryBarHtml = `
    <div class="pc-scope-banner" data-members-summary="1">
      <div class="pc-scope-title-group">
        <span class="pc-scope-title">${esc(opts.projectName || '项目成员')}</span>
        <span class="board-count-pill">项目管理 ${management.length}</span>
        <span class="board-count-pill">执行成员 ${execution.length}</span>
      </div>
      <div class="pc-filter-pills">
        <span class="pc-status-badge pc-rt-running">运行中 ${runningCount}</span>
        <span class="pc-status-badge pc-health-ok-badge" title="等待依赖、已提交或已完成成员按需释放运行实例属于健康状态">按需休眠正常 ${healthyRestCount}</span>
        ${offlineCount > 0 ? `<span class="pc-status-badge pc-rt-offline">失联 ${offlineCount}</span>` : ''}
      </div>
    </div>`;

  const groupTabsHtml = `
    <div class="ha-tab-strip" role="tablist" aria-label="成员分组" data-members-tabs="1">
      ${MEMBERS_GROUP_TAB_TABLE.map((tab) => {
        const cnt = tab.id === 'all'
          ? (management.length + execution.length)
          : (tab.id === 'management' ? management.length : execution.length);
        const isSel = activeTab === tab.id;
        return `<button type="button" role="tab" class="ha-tab-btn${isSel ? ' active' : ''}" data-members-tab="${esc(tab.id)}" aria-selected="${isSel ? 'true' : 'false'}">
          <span>${esc(tab.label)}</span>
          <span class="pc-pill-count">${cnt}</span>
        </button>`;
      }).join('')}
    </div>`;

  const stateBannerHtml = opts.loading
    ? '<div class="muted" style="font-size:12px;">正在同步成员状态…</div>'
    : (opts.error ? `<div class="task-error" style="font-size:12px;">加载成员视图失败：${esc(opts.error)}</div>` : '');

  const showMgmt = activeTab === 'all' || activeTab === 'management';
  const showExec = activeTab === 'all' || activeTab === 'execution';

  return `
    <div class="pc-view-shell" data-pc-members-shell="1" data-members-tab-active="${esc(activeTab)}">
      ${summaryBarHtml}
      ${groupTabsHtml}
      ${stateBannerHtml}
      ${showMgmt ? `<section data-members-section="management" aria-label="项目管理">
        <div class="debug-section-title" style="margin-bottom:8px;">一、项目管理（Explicit / Implicit Leader · ${management.length}）</div>
        ${management.length > 0
          ? `<div class="pc-members-grid">${management.map((m) => renderManagementCardHtml(m, opts)).join('')}</div>`
          : '<div class="sub-card muted" style="font-size:12px;">当前项目暂无已登记的管理成员。</div>'}
      </section>` : ''}
      ${showExec ? `<section data-members-section="execution" aria-label="执行成员">
        <div class="debug-section-title" style="margin-bottom:8px;">二、执行成员（Worker / Planner / Reviewer / Patrol · ${execution.length}）</div>
        ${execution.length > 0
          ? `<div class="pc-members-grid">${execution.map((m) => renderExecutionCardHtml(m, opts)).join('')}</div>`
          : '<div class="sub-card muted" style="font-size:12px;">当前暂无活跃或近期执行的子成员（按需创建、完成后自动释放）。</div>'}
      </section>` : ''}
    </div>`;
}

/**
 * Mount Project Center Members view (`#32` contract):
 * `renderMembersView(container, data, callbacks)`
 */
export function renderMembersView(containerOrArgs, maybeData = {}, maybeCallbacks = {}) {
  const isElement = containerOrArgs && typeof containerOrArgs === 'object'
    && ('innerHTML' in containerOrArgs || typeof containerOrArgs.querySelector === 'function');
  const container = isElement ? containerOrArgs : containerOrArgs?.targetContentEl;
  const targetTitleEl = isElement ? maybeData?.targetTitleEl : containerOrArgs?.targetTitleEl;
  const data = isElement ? (maybeData || {}) : (containerOrArgs || {});
  const callbacks = isElement ? (maybeCallbacks || {}) : (containerOrArgs || {});

  if (!container) return;
  ensureProjectCenterViewStyles();

  const center = data.center || null;
  const membersData = data.members || center?.members || { management: [], execution: [] };
  const projectName = data.projectName || center?.projectName || '项目成员';
  if (targetTitleEl) {
    targetTitleEl.textContent = `Members · ${projectName}`;
  }

  const activeTab = data.groupTab || container.dataset.membersTab || 'all';
  const nextHtml = renderMembersViewHtml(membersData, {
    center,
    projectName,
    groupTab: activeTab,
    loading: Boolean(data.loading),
    error: data.error || '',
    memberBusinessStatuses: data.memberBusinessStatuses || null,
    memberRuntimeStatuses: data.memberRuntimeStatuses || null,
  });

  if (container.dataset.renderedPanelKind === 'members' && container.dataset.lastMembersHtml === nextHtml) {
    return;
  }

  withPreservedScroll(container, () => {
    container.innerHTML = nextHtml;
    container.dataset.renderedPanelKind = 'members';
    container.dataset.lastMembersHtml = nextHtml;
  });

  const openTaskDetail = callbacks.openTaskDetail || callbacks.onSelectTask;
  const openScopedBoard = callbacks.openScopedBoard || callbacks.onOpenBoard;
  const openScopedGraph = callbacks.openScopedGraph || callbacks.onOpenGraph;
  const openAgentSession = callbacks.openAgentSession || callbacks.onEnterSession;

  container._membersCtx = {
    containerOrArgs,
    maybeData,
    maybeCallbacks,
    center,
    data,
    callbacks,
    openTaskDetail,
    openScopedBoard,
    openScopedGraph,
    openAgentSession,
  };

  if (container.dataset.membersBound !== '1') {
    container.dataset.membersBound = '1';
    bindActionTable(container, [
      ['[data-members-tab]', (el, ev) => {
        ev.preventDefault();
        const nextTab = el.getAttribute('data-members-tab') || 'all';
        container.dataset.membersTab = nextTab;
        delete container.dataset.lastMembersHtml;
        const mctx = container._membersCtx;
        if (!mctx) return;
        if (mctx.containerOrArgs === container) {
          renderMembersView(container, { ...mctx.data, groupTab: nextTab }, mctx.callbacks);
        } else {
          renderMembersView({ ...mctx.data, groupTab: nextTab, targetContentEl: container });
        }
      }],
      ['[data-member-open-task]', (el, ev) => {
        ev.preventDefault();
        const tid = el.getAttribute('data-member-open-task');
        const ctx = container._membersCtx;
        if (!tid || !ctx) return;
        const taskObj = resolveTaskFromCenterOrPool(tid, ctx.center);
        if (typeof ctx.openTaskDetail === 'function') {
          ctx.openTaskDetail(tid, taskObj || { taskId: tid });
        } else {
          openTaskDetailDrawer(taskObj || tid, {
            center: ctx.center,
            projectId: ctx.data?.projectId || ctx.center?.projectId || '',
            openScopedBoard: ctx.openScopedBoard,
            openScopedGraph: ctx.openScopedGraph,
            openAgentSession: ctx.openAgentSession,
            refreshCenter: ctx.callbacks?.refreshCenter,
          });
        }
      }],
      ['[data-member-open-board]', (el, ev) => {
        ev.preventDefault();
        const rootId = el.getAttribute('data-member-open-board') || null;
        container._membersCtx?.openScopedBoard?.(rootId);
      }],
      ['[data-member-open-graph]', (el, ev) => {
        ev.preventDefault();
        const rootId = el.getAttribute('data-member-open-graph') || null;
        container._membersCtx?.openScopedGraph?.(rootId);
      }],
      ['[data-member-open-session]', (el, ev) => {
        ev.preventDefault();
        const agentKey = el.getAttribute('data-member-open-session') || '';
        const taskId = el.getAttribute('data-member-task-id') || null;
        if (agentKey) container._membersCtx?.openAgentSession?.(agentKey, taskId);
      }],
    ]);
  }
}
