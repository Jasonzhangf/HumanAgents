/**
 * Views layer: thin DOM/HTML shell for session navigation, task pills, event cards, and channel metadata.
 * Pure decision and partitioning circuits live in `../../operators/session-stream-chips.js`.
 */

import { abortInFlightNavigationReads, setActiveRouteBaseUrl } from '../../api/client.js';
import { MAIN_TAB_PANELS, state, findCurrentSelection } from '../../state/store.js';
import { resolveSessionRoleUiPolicy } from '../../operators/session-role-policy-chips.js';
import { isHumanApprovalRequired } from '../../operators/status-selector.js';
import { esc, renderRoleChipHtml } from '../../operators/task-tree.js';
import { formatElapsed, renderMarkdown } from '../../operators/checkpoint-view.js';
import {
  renderLastActivitySpanHtml,
  renderStallBadgeHtml,
} from '../../operators/task-activity.js';
import { captureFoldState, restoreFoldState } from '../../operators/fold-state.js';
import { captureScrollState, restoreScrollState } from '../../operators/scroll-preserve.js';
import { captureWaitingInputFocus, restoreWaitingInputFocus } from './composer-bar.js';
import {
  isTaskRunning,
  isTaskRuntimeBusy,
  isTaskSucceeded,
  isTaskBlocked,
  isTaskFailed,
  resolveTaskStatusMeta,
} from '../../operators/op-table.js';
import {
  applyUiNavTransition,
  deriveNavLabel,
  isSidebarDrawerViewport,
  resolveProjectCenterTabBar,
  resolveSessionSurface,
  resolveUiViewShell,
  TOP_DOCK_TAB_TABLE,
} from '../../operators/ui-route-table.js';
import {
  UiSessionChannelAndDispatchChip,
  UiTaskPillAndTopDockChip,
} from '../../operators/session-stream-chips.js';

export function currentNavLabel() {
  return deriveNavLabel(state);
}

export function restoreNavSnapshot(targetIndex, { closePanel, refreshAll }) {
  if (!Array.isArray(state.navStack) || state.navStack.length === 0) return;
  abortInFlightNavigationReads();
  const prevNodeId = state.activeNodeId || null;
  applyUiNavTransition(
    state,
    'restore_snapshot',
    typeof targetIndex === 'number' ? { popIndex: targetIndex } : { popTop: true },
  );
  if (!state.activeNodeId && prevNodeId) {
    setActiveRouteBaseUrl('');
  }
  const chatFeedEl = document.getElementById('chat-feed');
  if (chatFeedEl) delete chatFeedEl.dataset.lastHtml;
  if (state.activePanel) {
    document.getElementById('side-panel')?.classList.add('hidden');
  } else {
    closePanel();
  }
  void refreshAll();
}

export function renderNavBreadcrumbBar() {
  if (!Array.isArray(state.navStack) || state.navStack.length === 0) return '';
  const prev = state.navStack[state.navStack.length - 1];
  const backLabel = `← 返回（${prev.label}）`;
  const crumbsHtml = state.navStack.map((item, idx) =>
    `<button type="button" class="nav-crumb" data-nav-index="${idx}">${esc(item.label)}</button><span class="nav-sep">›</span>`,
  ).join('');

  return `<div class="nav-breadcrumb-bar is-sticky">
    <button type="button" class="nav-back-btn" data-nav-back="1">${esc(backLabel)}</button>
    <div class="nav-crumb-trail">${crumbsHtml}<span class="nav-crumb current">${esc(currentNavLabel())}</span></div>
  </div>`;
}

export function renderEventCardHtml(m, focusClass, attrs) {
  const plan = UiSessionChannelAndDispatchChip.evaluate({
    message: m,
    allTasks: state.allTasks || [],
    fallbackProjectId: state.projId || '',
  });
  const ec = plan.eventCard;
  const projectPill = ec.liveInProj > 0
    ? `<span class="event-card-proj-pill is-running"><span class="pulse-dot"></span>推进中 · ${ec.liveInProj} 个任务</span>`
    : `<span class="event-card-proj-pill ${ec.projectDone ? 'is-done' : 'is-open'}">${ec.projectDone ? '项目已收口' : '项目进行中'}</span>`;
  const taskLinkHtml = ec.taskId
    ? `<button type="button" class="event-card-task-link" data-enter-task="${esc(ec.taskId)}" data-proj-id="${esc(ec.projId)}">${esc(ec.taskTitle)} ›</button>`
    : (ec.taskTitle ? `<span class="event-card-task-title">${esc(ec.taskTitle)}</span>` : '');
  const bodyHtml = ec.items.length > 0
    ? `<div class="event-card-items">${ec.items.map((it) => `<div class="event-card-item">
          <div class="event-card-item-head">
            <span class="event-card-dot ${it.isFailed ? 'is-failed' : 'is-succeeded'}"></span>
            <button type="button" class="event-card-task-link" data-enter-task="${esc(it.taskId)}" data-agent-key="${esc(it.agentKey)}" data-proj-id="${esc(ec.projId)}">${esc(it.title)} ›</button>
            ${it.ownerLabel ? `<span class="event-card-meta">${esc(it.ownerLabel)}</span>` : ''}
          </div>
          ${it.summary ? `<div class="event-card-item-summary md-body">${renderMarkdown(it.summary)}</div>` : ''}
        </div>`).join('')}</div>`
    : `<div class="event-card-summary md-body">${renderMarkdown(ec.summaryFallback)}</div>`;
  return `<div class="msg event-card-msg ${ec.statusCls}${focusClass}"${attrs}>
    <div class="event-card-head">
      <div class="event-card-head-left">
        <span class="event-card-status ${ec.statusCls}">${ec.statusLabel}</span>
        ${ec.sourceLabel ? `<span class="event-card-meta">来自 ${esc(ec.sourceLabel)}</span>` : ''}
        ${taskLinkHtml}
        ${ec.cardTimeLabel ? `<span class="msg-channel-time" title="${esc(ec.rawCardTs)}">${esc(ec.cardTimeLabel)}</span>` : ''}
      </div>
      ${projectPill}
    </div>
    ${bodyHtml}
  </div>`;
}

export function resolveSourceMeta(rawSender) {
  return UiSessionChannelAndDispatchChip.resolveSourceMeta(rawSender, {
    globalProjects: state.globalProjects || [],
    workspaces: state.workspaces || [],
  });
}

function renderTaskStatusDotHtml(t) {
  if (isTaskRuntimeBusy(t)) return '<span class="pulse-dot"></span>';
  if (isTaskSucceeded(t)) return '<span class="step-dot done"></span>';
  if (isTaskBlocked(t) || isTaskFailed(t)) return '<span class="step-dot fail"></span>';
  return '<span class="step-dot"></span>';
}

export function renderTaskPills(taskPillBarEl) {
  if (!taskPillBarEl) return;
  const { proj, agent } = findCurrentSelection();
  const surface = resolveSessionSurface({
    agentRole: agent?.role,
    hasFocusedTask: Boolean(state.selectedTaskId),
  });
  if (!surface.showTopTaskPillBar && !surface.showTopDockBar) {
    if (taskPillBarEl.dataset.lastPillHtml !== '') {
      taskPillBarEl.dataset.lastPillHtml = '';
      taskPillBarEl.innerHTML = '';
    }
    return;
  }
  if (surface.showTopDockBar && !surface.showTopTaskPillBar) {
    const dockPlan = UiTaskPillAndTopDockChip.evaluateTopDock({
      agent,
      proj,
      tasks: state.tasks || [],
      allTasks: state.allTasks || [],
      globalProjects: state.globalProjects || [],
      workspaces: state.workspaces || [],
      authoritativeProjection: state.authoritativeProjection,
      openTopDockTab: state.openTopDockTab,
      tabTable: TOP_DOCK_TAB_TABLE,
    });
    const renderDockRow = (t) => {
      const stage = t.semanticStage || resolveTaskStatusMeta(t.status)?.headerText || t.status;
      const lastAct = isTaskRuntimeBusy(t)
        ? renderLastActivitySpanHtml(t, state.allTasks || dockPlan.scopedList, { prefix: '最近执行 ', compact: true })
        : '';
      const dot = isTaskRunning(t)
        ? '<span class="pulse-dot"></span>'
        : (isHumanApprovalRequired(t) || isTaskBlocked(t) || isTaskFailed(t)
          ? '<span class="step-dot fail"></span>'
          : (isTaskSucceeded(t) ? '<span class="step-dot done"></span>' : '<span class="step-dot"></span>'));
      return `<button type="button" class="pill-task-row" data-open-drawer-task="${esc(t.taskId)}">
        <span class="pill-row-main">
          ${dot}
          ${renderRoleChipHtml(t)}
          <span class="pill-row-title">${esc(t.title || t.taskId)}</span>
        </span>
        <span class="pill-row-meta">
          ${lastAct}
          <span class="muted">${esc(stage)}</span>
          <span class="pill-row-enter">进入 ›</span>
        </span>
      </button>`;
    };
    const btnsHtml = dockPlan.tabButtons.map((tab) => `<button type="button" class="top-dock-btn${tab.isOpen ? ' is-open' : ''}${tab.hasAlert ? ' is-alert' : ''}" data-top-dock-toggle="${esc(tab.id)}">
        <span class="top-dock-label">${esc(tab.label)}</span>
        <span class="top-dock-meta">${esc(tab.metaText)}</span>
        <span class="task-pill-caret">${tab.isOpen ? '▴' : '▾'}</span>
      </button>`).join('');
    let popoverHtml = '';
    if (dockPlan.openTab === 'tasks') {
      popoverHtml = `<div class="task-pill-popover top-dock-popover" data-top-dock-popover="tasks">
        <div class="top-dock-popover-head">
          <span class="pill-popover-label">任务列表（共 ${dockPlan.scopedList.length} 项 · 点击进入对应会话）</span>
          <button type="button" class="subtle-btn" data-top-dock-close="1">收起</button>
        </div>
        <div class="pill-children-list">
          ${dockPlan.tasksRows.length > 0 ? dockPlan.tasksRows.map(renderDockRow).join('') : `<div class="muted" style="font-size:12px;padding:6px 2px;">${esc(TOP_DOCK_TAB_TABLE[0].emptyText)}</div>`}
        </div>
      </div>`;
    } else if (dockPlan.openTab === 'board') {
      popoverHtml = `<div class="task-pill-popover top-dock-popover" data-top-dock-popover="board">
        <div class="top-dock-popover-head">
          <span class="pill-popover-label">Board 概览 · 点击进入对应任务</span>
          <div style="display:flex;gap:6px;align-items:center;">
            <button type="button" class="subtle-btn" data-open-panel="board">完整看板 →</button>
            <button type="button" class="subtle-btn" data-top-dock-close="1">收起</button>
          </div>
        </div>
        ${dockPlan.boardLanes.length > 0
          ? dockPlan.boardLanes.map((lane) => `<div class="pill-children-section">
              <div class="pill-children-head">${esc(lane.title)}</div>
              <div class="pill-children-list">${lane.items.map(renderDockRow).join('')}</div>
            </div>`).join('')
          : `<div class="muted" style="font-size:12px;padding:6px 2px;">${esc(TOP_DOCK_TAB_TABLE[1].emptyText)}</div>`}
      </div>`;
    }
    const nextHtml = `<div class="top-dock-bar">${btnsHtml}</div>${popoverHtml}`;
    if (taskPillBarEl.dataset.lastPillHtml !== nextHtml) {
      taskPillBarEl.dataset.lastPillHtml = nextHtml;
      taskPillBarEl.innerHTML = nextHtml;
    }
    return;
  }

  const isCompactSpace = typeof window !== 'undefined' && (window.innerWidth <= 1120 || window.innerHeight <= 820);
  const pillPlan = UiTaskPillAndTopDockChip.evaluate({
    agent,
    proj,
    viewMode: state.viewMode,
    selectedTaskId: state.selectedTaskId,
    tasks: state.tasks || [],
    allTasks: state.allTasks || [],
    globalProjects: state.globalProjects || [],
    workspaces: state.workspaces || [],
    authoritativeProjection: state.authoritativeProjection,
    isCompactSpace,
    taskPillBarExpanded: state.taskPillBarExpanded,
    openPillTaskId: state.openPillTaskId,
  });

  if (pillPlan.mode === 'empty') {
    taskPillBarEl.innerHTML = '';
    return;
  }
  if (pillPlan.mode === 'compact_summary') {
    const summaryDotHtml = pillPlan.runningCnt > 0 ? '<span class="pulse-dot"></span>' : '<span class="step-dot"></span>';
    const summaryHtml = `<button type="button" class="task-pill task-pill-summary-btn" data-pill-bar-toggle="1" title="点击展开全部 ${pillPlan.visibleRoots.length} 条在途任务（会自动收起其他占空间面板）">${summaryDotHtml}<span>在途任务 (${pillPlan.visibleRoots.length})</span><span class="muted">${esc(pillPlan.summaryParts.join(' · '))}</span><span class="task-pill-caret">展开 ▾</span></button>`;
    if (taskPillBarEl.dataset.lastPillHtml === summaryHtml) return;
    taskPillBarEl.dataset.lastPillHtml = summaryHtml;
    taskPillBarEl.innerHTML = summaryHtml;
    return;
  }

  const collapseToggleHtml = pillPlan.showCollapseToggle
    ? '<button type="button" class="task-pill task-pill-collapse-btn" data-pill-bar-toggle="1" title="收起任务胶囊，留出更多正文阅读空间">收起 ▴</button>'
    : '';
  const allTaskList = pillPlan.allTaskList;
  const pillsHtml = pillPlan.pillItems.map((item) => {
    const dot = item.hasBusyNode
      ? '<span class="pulse-dot"></span>'
      : (item.hasBlocked ? '<span class="step-dot fail"></span>' : '<span class="step-dot"></span>');
    const timer = item.hasBusyNode && item.activeTimerAnchor
      ? `<span class="live-timer" data-started-at="${esc(item.activeTimerAnchor)}">${formatElapsed(item.activeTimerAnchor)}</span>`
      : '';
    const lastActPill = item.hasBusyNode
      ? renderLastActivitySpanHtml(item.root, allTaskList, { prefix: '最近 ', compact: true })
      : '';
    const stallPill = item.hasRunning ? renderStallBadgeHtml(item.root, allTaskList) : '';
    const childBadge = item.childBadgeText
      ? `<span class="task-pill-badge">${esc(item.childBadgeText)}</span>`
      : '';
    const caret = `<span class="task-pill-caret">${item.isOpen ? '▴' : '▾'}</span>`;
    return `<button type="button" class="task-pill ${esc(item.treeStatus.effectiveStatus)}${item.isOpen ? ' is-open' : ''}" data-pill-task="${esc(item.root.taskId)}">${dot}<span>${esc(item.roleTag)}${esc(item.shortTitle)}</span>${childBadge}<span class="muted">${esc(item.pillStageText)}</span>${stallPill}${lastActPill}${timer}${caret}</button>`;
  }).join('');

  const openTask = pillPlan.openTask;
  const prevPopover = taskPillBarEl.querySelector('.task-pill-popover');
  const isSameOpen = Boolean(openTask && prevPopover && prevPopover.getAttribute('data-popover-task') === openTask.taskId);
  const prevScrollTop = prevPopover ? prevPopover.scrollTop : 0;
  if (!isSameOpen) state.pillStickToBottom = true;

  let popoverHtml = '';
  if (openTask) {
    const descendants = pillPlan.openTaskDescendants;
    const parentRowHtml = `
      <button type="button" class="pill-task-row pill-parent-row" data-open-drawer-task="${esc(openTask.taskId)}">
        <span class="pill-row-main">
          ${renderTaskStatusDotHtml(openTask)}
          ${renderRoleChipHtml(openTask)}
          <span class="pill-row-title">${esc(openTask.title)}</span>
        </span>
        <span class="pill-row-meta">
          <span class="muted">${esc(openTask.semanticStage || openTask.status)}</span>
          <span class="pill-row-enter">进入会话 ›</span>
        </span>
      </button>`;
    const childrenListHtml = descendants.length > 0
      ? `<div class="pill-children-section">
          <div class="pill-children-head">子任务（${descendants.length}）· 点击进入对应会话</div>
          <div class="pill-children-list">
            ${descendants.map(({ task: child, depth }) => {
              const cTimer = isTaskRuntimeBusy(child)
                ? `<span class="live-timer" data-started-at="${esc(child.createdAt)}">${formatElapsed(child.createdAt)}</span>`
                : '';
              const cLastAct = isTaskRuntimeBusy(child)
                ? renderLastActivitySpanHtml(child, allTaskList, { prefix: '最近 ', compact: true })
                : '';
              const indentStyle = depth > 0
                ? ` style="margin-left:${Math.min(depth, pillPlan.maxIndentDepth) * pillPlan.indentStepPx}px"`
                : '';
              return `<button type="button" class="pill-task-row pill-child-row status-${esc(child.status)}" data-open-drawer-task="${esc(child.taskId)}"${indentStyle}>
                <span class="pill-row-main">
                  ${renderTaskStatusDotHtml(child)}
                  ${renderRoleChipHtml(child)}
                  <span class="pill-row-title">${esc(child.title)}</span>
                </span>
                <span class="pill-row-meta">
                  ${cLastAct}
                  <span class="muted">${esc(child.semanticStage || child.status)}</span>
                  ${cTimer}
                  <span class="pill-row-enter">会话 ›</span>
                </span>
              </button>`;
            }).join('')}
          </div>
        </div>`
      : '<div class="pill-empty-children muted">当前无子任务，点击上方父任务进入会话</div>';
    popoverHtml = `<div class="task-pill-popover" data-popover-task="${esc(openTask.taskId)}">
      <div class="pill-popover-label">父任务</div>
      ${parentRowHtml}
      ${childrenListHtml}
    </div>`;
  }

  const nextPillHtml = collapseToggleHtml + pillsHtml + popoverHtml;
  if (taskPillBarEl.dataset.lastPillHtml === nextPillHtml) return;
  const pillFocus = captureWaitingInputFocus(taskPillBarEl);
  const pillFolds = captureFoldState(taskPillBarEl);
  const pillScroll = captureScrollState(taskPillBarEl);
  taskPillBarEl.dataset.lastPillHtml = nextPillHtml;
  taskPillBarEl.innerHTML = nextPillHtml;
  restoreFoldState(taskPillBarEl, pillFolds);
  restoreScrollState(taskPillBarEl, pillScroll);
  restoreWaitingInputFocus(taskPillBarEl, pillFocus);
  const newPopover = taskPillBarEl.querySelector('.task-pill-popover');
  if (newPopover) {
    newPopover.scrollTop = (isSameOpen || pillFocus) ? prevScrollTop : 0;
    newPopover.addEventListener('scroll', () => {
      state.pillStickToBottom = (newPopover.scrollHeight - newPopover.scrollTop - newPopover.clientHeight) < 40;
    });
  }
}

export function isMobileSplitViewport() {
  return typeof window !== 'undefined' && isSidebarDrawerViewport(window.innerWidth);
}

let _pcTabsResizeObserver = null;
let _pcTabsResizeRaf = 0;
let _lastObservedTabsWidth = -1;

function ensureProjectCenterTabsObserved(tabsRowEl) {
  if (!tabsRowEl || typeof ResizeObserver !== 'function') return;
  if (tabsRowEl.dataset.resizeObserved === '1') return;
  tabsRowEl.dataset.resizeObserved = '1';
  if (!_pcTabsResizeObserver) {
    _pcTabsResizeObserver = new ResizeObserver(() => {
      if (_pcTabsResizeRaf) cancelAnimationFrame(_pcTabsResizeRaf);
      _pcTabsResizeRaf = requestAnimationFrame(() => {
        _pcTabsResizeRaf = 0;
        const row = document.getElementById('pc-tabs-row');
        const curW = row ? Math.floor(row.clientWidth || 0) : 0;
        if (curW > 0 && curW !== _lastObservedTabsWidth) {
          syncProjectCenterTabBar(state.activePanel);
        } else if (curW === 0) {
          _lastObservedTabsWidth = 0;
        }
      });
    });
  }
  const headerEl = document.getElementById('toolbar-row-2');
  if (headerEl) _pcTabsResizeObserver.observe(headerEl);
  _pcTabsResizeObserver.observe(tabsRowEl);
}

function measureProjectCenterTabsLayout(tabsRowEl) {
  if (!tabsRowEl || tabsRowEl.clientWidth <= 0) return null;
  const availableWidth = Math.floor(tabsRowEl.clientWidth);
  _lastObservedTabsWidth = availableWidth;
  tabsRowEl.dataset.measuring = '1';
  const tabWidths = {};
  for (const tabEl of tabsRowEl.querySelectorAll('button.tool-tab[data-panel]')) {
    const id = tabEl.dataset.panel;
    if (!id || id === 'session') continue;
    const w = Math.ceil(tabEl.getBoundingClientRect().width);
    if (w > 0) tabWidths[id] = w;
  }
  const moreBtn = document.getElementById('pc-more-btn');
  const moreRectW = moreBtn ? Math.ceil(moreBtn.getBoundingClientRect().width) : 0;
  const moreBtnWidth = moreRectW > 0 ? moreRectW : 68;
  const dividerEl = tabsRowEl.querySelector('.pc-tabs-divider');
  const dividerRectW = dividerEl ? Math.ceil(dividerEl.getBoundingClientRect().width) : 0;
  const dividerWidth = dividerRectW > 0 ? dividerRectW + 8 : 9;
  delete tabsRowEl.dataset.measuring;
  return { availableWidth, tabWidths, moreBtnWidth, dividerWidth };
}

export function syncProjectCenterTabBar(activePanel = state.activePanel) {
  if (typeof document === 'undefined') return;
  const isMobile = isMobileSplitViewport();
  const tabsRowEl = document.getElementById('pc-tabs-row');
  ensureProjectCenterTabsObserved(tabsRowEl);
  const isCeoScope = state.projId === 'global' || state.scopeType === 'global';
  const measured = measureProjectCenterTabsLayout(tabsRowEl);
  const layout = resolveProjectCenterTabBar({
    isMobile,
    activePanel,
    forceCollapseSecondary: isCeoScope,
    ...(measured || {}),
  });
  const effectivePanel = activePanel || 'session';
  for (const b of document.querySelectorAll('.tool-tab')) {
    const isAct = b.dataset.panel === effectivePanel;
    b.classList.toggle('active', isAct);
    if (b.getAttribute('role') === 'tab') {
      b.setAttribute('aria-selected', isAct ? 'true' : 'false');
    }
    if (b.dataset.panel === 'session') {
      b.setAttribute('aria-pressed', isAct ? 'true' : 'false');
    }
  }
  const visibleSet = new Set((layout.visibleTabs || []).map((t) => t.id));
  const moreSet = new Set((layout.moreTabs || []).map((t) => t.id));
  let hasPrimaryVisible = false;
  let hasSecondaryVisible = false;
  if (tabsRowEl) {
    for (const b of tabsRowEl.querySelectorAll('button.tool-tab[data-panel]')) {
      const panelId = b.dataset.panel;
      if (panelId === 'session') continue;
      const isVisible = visibleSet.has(panelId);
      b.classList.toggle('pc-tab-overflowed', !isVisible);
      if (isVisible) {
        if (b.getAttribute('data-tab-group') === 'secondary') hasSecondaryVisible = true;
        else hasPrimaryVisible = true;
      }
    }
    const secondaryWrap = document.getElementById('pc-secondary-tabs');
    if (secondaryWrap) secondaryWrap.classList.toggle('hidden', !hasSecondaryVisible);
    const dividerEl = tabsRowEl.querySelector('.pc-tabs-divider');
    if (dividerEl) dividerEl.classList.toggle('hidden', !(hasPrimaryVisible && hasSecondaryVisible));
  }
  const showMore = Boolean(layout.showMoreMenu && moreSet.size > 0);
  if (!showMore) state.mobileMoreMenuOpen = false;
  const moreWrap = document.getElementById('pc-more-wrap');
  if (moreWrap) moreWrap.classList.toggle('hidden', !showMore);
  const moreBtn = document.getElementById('pc-more-btn');
  const moreMenu = document.getElementById('pc-more-menu');
  if (moreBtn) {
    moreBtn.classList.toggle('active', layout.activeInMore);
    moreBtn.textContent = layout.activeInMore ? `${layout.activeMoreLabel} ▾` : 'More ▾';
    moreBtn.setAttribute('aria-expanded', state.mobileMoreMenuOpen ? 'true' : 'false');
  }
  if (moreMenu) {
    moreMenu.classList.toggle('hidden', !state.mobileMoreMenuOpen || !showMore);
    for (const item of moreMenu.querySelectorAll('[data-panel-more]')) {
      const pid = item.getAttribute('data-panel-more');
      item.classList.toggle('hidden', !moreSet.has(pid));
      item.classList.toggle('active', pid === effectivePanel);
    }
  }
}

export function syncSplitShellVisibility(els) {
  if (!els) return null;
  const { agent, proj } = findCurrentSelection();
  const shell = resolveUiViewShell({
    viewMode: state.viewMode,
    activePanel: state.activePanel,
    agentRole: agent?.role || '',
    isMobile: isMobileSplitViewport(),
    mobilePane: state.mobileActivePane || 'center',
    centerExpanded: true,
  });
  const workspaceSplitEl = document.getElementById('workspace-split');
  workspaceSplitEl?.classList.toggle('hidden', shell.showOverview);
  els.projectOverviewEl?.classList.toggle('hidden', !shell.showOverview);
  els.agentTabPanelEl?.classList.toggle('hidden', !shell.showTabPanel);
  els.agentTabPanelEl?.classList.toggle('is-expanded', Boolean(shell.showTabPanel));
  els.agentSessionEl?.classList.toggle('hidden', !shell.showAgentSession);
  els.chatForm?.classList.toggle('hidden', !shell.showComposer);
  if (!shell.showComposer) {
    document.getElementById('composer-paths-bar')?.classList.add('hidden');
  }
  document.getElementById('non-explicit-readonly-bar')?.classList.toggle('hidden', !shell.showReadonlyBar);
  const subheadEl = document.getElementById('pc-subhead');
  if (subheadEl) {
    subheadEl.classList.toggle('hidden', Boolean(state.activePanel && MAIN_TAB_PANELS.has(state.activePanel)));
  }
  const showSessionChrome = Boolean(shell.showAgentSession);
  document.getElementById('task-pill-bar')?.classList.toggle('hidden', !showSessionChrome);
  document.getElementById('header-cwd')?.classList.toggle('hidden', !showSessionChrome);
  document.getElementById('debug-bar')?.classList.toggle('hidden', !state.debug || !showSessionChrome);
  for (const el of document.querySelectorAll('.corner-bottom')) {
    el.classList.toggle('hidden', !showSessionChrome);
  }
  const hideDebugForTab = Boolean(shell.showTabPanel);
  const hideDebugForSideOverlay = Boolean(els.sidePanelEl && !els.sidePanelEl.classList.contains('hidden'));
  els.debugPaneEl?.classList.toggle(
    'hidden',
    shell.showOverview || !state.debug || hideDebugForTab || hideDebugForSideOverlay || state.activePanel === 'trace' || state.activePanel === 'context' || state.activePanel === 'comm',
  );
  document.getElementById('debug-resizer')?.classList.toggle(
    'hidden',
    Boolean(els.debugPaneEl?.classList.contains('hidden')),
  );
  syncProjectCenterTabBar(state.activePanel);
  return shell;
}

export function renderSessionFilterStrip(stripEl) {
  if (!stripEl) return;
  const { proj, agent } = findCurrentSelection();
  if (!agent?.key || state.selectedTaskId || state.viewMode !== 'agent') {
    stripEl.classList.add('hidden');
    if (stripEl.dataset.lastHtml !== '') {
      stripEl.dataset.lastHtml = '';
      stripEl.innerHTML = '';
    }
    return;
  }
  const sessionPolicy = resolveSessionRoleUiPolicy(agent);
  if (!sessionPolicy?.showSessionStrip) {
    stripEl.classList.add('hidden');
    if (stripEl.dataset.lastHtml !== '') {
      stripEl.dataset.lastHtml = '';
      stripEl.innerHTML = '';
    }
    return;
  }
  const rawSessions = (state.sessionsByAgent instanceof Map ? state.sessionsByAgent.get(agent.key) : null) || [];
  const sessions = rawSessions.length > 0
    ? rawSessions.filter((s) => !s.archived)
    : [{ sessionId: 'main', title: '主会话', isMain: true, isSubSession: false, hasLiveTask: false }];
  const q = String(state.sessionFilterQuery || '').trim().toLowerCase();
  const filtered = q
    ? sessions.filter((s) => String(s.title || '').toLowerCase().includes(q) || String(s.sessionId || '').toLowerCase().includes(q))
    : sessions;
  const activeSid = String(state.activeSessionId || 'main');
  const scopeType = state.scopeType || (sessionPolicy.isSingleMain ? 'global' : 'workspace');
  const projId = proj?.id || state.projId || (sessionPolicy.isSingleMain ? 'global' : '');
  const createKind = sessionPolicy.createKind;
  const createLabel = sessionPolicy.createLabel;
  const chipsHtml = filtered.slice(0, 12).map((s) => {
    const sid = String(s.sessionId || 'main');
    const isAct = sid === activeSid;
    const label = s.isMain ? (sessionPolicy.isSingleMain ? '主会话' : (s.title || '主会话')) : (s.title || sid);
    const liveDot = s.hasLiveTask ? '<span class="pulse-dot"></span>' : '';
    const canArchive = !(sessionPolicy.isSingleMain && s.isMain);
    const archiveBtn = canArchive
      ? `<button type="button" class="session-chip-archive" data-archive-session="${esc(sid)}" data-agent-key="${esc(agent.key)}" title="归档会话" aria-label="归档会话">×</button>`
      : '';
    return `<div class="session-filter-chip${isAct ? ' is-active' : ''}${s.isMain ? ' is-main' : ''}">
      <button type="button" class="session-filter-chip-btn" data-select-session="${esc(sid)}" data-agent-key="${esc(agent.key)}" data-proj-id="${esc(projId)}" data-scope-type="${esc(scopeType)}" title="${esc(s.lastMessagePreview || label)}">${liveDot}<span>${esc(label)}</span></button>${archiveBtn}
    </div>`;
  }).join('');
  const filterInputHtml = sessions.length > 5
    ? `<input type="search" class="session-filter-input" data-session-filter-input="1" placeholder="筛选会话…" value="${esc(state.sessionFilterQuery || '')}" aria-label="筛选会话" />`
    : '';
  const html = `<div class="session-filter-chips">${chipsHtml}<button type="button" class="session-filter-create-btn" data-create-session="${esc(agent.key)}" data-session-kind="${createKind}" data-proj-id="${esc(projId)}" data-scope-type="${esc(scopeType)}">${createLabel}</button></div>${filterInputHtml}`;
  stripEl.classList.remove('hidden');
  if (stripEl.dataset.lastHtml !== html) {
    const hadFocus = document.activeElement?.getAttribute?.('data-session-filter-input') === '1';
    const selStart = hadFocus ? document.activeElement.selectionStart : null;
    stripEl.dataset.lastHtml = html;
    stripEl.innerHTML = html;
    if (hadFocus) {
      const inp = stripEl.querySelector('[data-session-filter-input]');
      if (inp) {
        inp.focus();
        if (typeof selStart === 'number') inp.setSelectionRange(selStart, selStart);
      }
    }
  }
}
