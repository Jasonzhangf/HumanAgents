/**
 * Views layer: sole owner of session navigation, task pills, event cards, and channel metadata.
 * Exports navigation, rendering, status, and incoming message projection helpers.
 */

import { abortInFlightNavigationReads, setActiveRouteBaseUrl } from '../../api/client.js';
import { MAIN_TAB_PANELS, state, findCurrentSelection } from '../../state/store.js';
import {
  computeStatusSnapshot,
  isActiveRunningStatus,
  isAttentionTaskStatus,
  isDesignMemberTask,
  isMemoryBackgroundTask,
  isHumanApprovalRequired,
  isLiveSessionStatus,
  selectTaskTreeStatus,
} from '../../operators/status-selector.js';
import { esc, formatOwnerLabel } from '../../operators/task-tree.js';
import { formatElapsed, renderMarkdown } from '../../operators/checkpoint-view.js';
import {
  renderLastActivitySpanHtml,
  renderStallBadgeHtml,
} from '../../operators/task-activity.js';
import { captureFoldState, restoreFoldState } from '../../operators/fold-state.js';
import { captureScrollState, restoreScrollState } from '../../operators/scroll-preserve.js';
import { captureWaitingInputFocus, restoreWaitingInputFocus } from './composer-bar.js';
import {
  isTaskActiveRun,
  isTaskRunning,
  isTaskRuntimeBusy,
  isTaskWaitingOrBlocked,
  isTaskQueued,
  isTaskSucceeded,
  isTaskBlocked,
  isTaskFailed,
  resolveTaskStatusMeta,
} from '../../operators/op-table.js';
import {
  applyUiNavTransition,
  resolveProjectCenterTabBar,
  resolveSessionSurface,
  resolveUiViewShell,
  shouldShowExplicitRootCrumb,
  TOP_DOCK_TAB_TABLE,
} from '../../operators/ui-route-table.js';

export function currentNavLabel() {
  if (state.viewMode === 'global-dashboard') return '全局 Dashboard';
  if (state.viewMode === 'approval-inbox') return '审批收件箱';
  if (state.viewMode === 'memory-approvals') return '记忆中心';
  if (state.viewMode === 'history') return '任务历史';
  const { ws, proj, agent } = findCurrentSelection();
  if (state.viewMode === 'agent' && (state.activePanel === 'overview' || state.activePanel === 'board' || state.activePanel === 'members' || state.activePanel === 'graph')) {
    const scopeLabel = state.scopeType === 'global'
      ? (proj?.name || '全局总控')
      : (ws?.name || String(proj?.name || '项目').replace(/\s*项目$/, ''));
    const tabLabels = { overview: 'Overview', board: 'Board', members: 'Members', graph: 'Graph' };
    return `${scopeLabel} · ${tabLabels[state.activePanel] || state.activePanel}`;
  }
  if (state.selectedTaskId) {
    const t = state.tasks.find((x) => x.taskId === state.selectedTaskId)
      || state.allTasks.find((x) => x.taskId === state.selectedTaskId);
    if (t) return `${(t.title || t.taskId).slice(0, 16)}${(t.title || '').length > 16 ? '…' : ''}`;
  }
  if (agent) return `${proj?.name ? `${proj.name} / ` : ''}${agent.name}`;
  if (proj) return proj.name;
  return 'CEO';
}

export function pushNavSnapshot() {
  const snap = {
    label: currentNavLabel(),
    activeNodeId: state.activeNodeId || null,
    viewMode: state.viewMode,
    scopeType: state.scopeType,
    projId: state.projId,
    agentKey: state.agentKey,
    selectedTaskId: state.selectedTaskId,
    activePanel: state.activePanel || null,
    historyScope: state.historyScope,
  };
  const last = state.navStack[state.navStack.length - 1];
  if (
    last
    && (last.activeNodeId || null) === snap.activeNodeId
    && last.viewMode === snap.viewMode
    && last.agentKey === snap.agentKey
    && last.selectedTaskId === snap.selectedTaskId
    && last.projId === snap.projId
    && last.activePanel === snap.activePanel
  ) {
    return;
  }
  state.navStack.push(snap);
  if (state.navStack.length > 24) state.navStack.shift();
}

export function restoreNavSnapshot(targetIndex, { closePanel, refreshAll }) {
  abortInFlightNavigationReads();
  if (state.navStack.length === 0) {
    const { proj, agent } = findCurrentSelection();
    if (state.selectedTaskId) {
      const cur = (state.allTasks || []).find((t) => t.taskId === state.selectedTaskId)
        || (state.tasks || []).find((t) => t.taskId === state.selectedTaskId);
      if (cur?.parentTaskId) {
        const parent = (state.allTasks || []).find((t) => t.taskId === cur.parentTaskId);
        if (parent) {
          applyUiNavTransition(state, 'restore_snapshot', {
            taskId: parent.taskId,
            panelKind: null,
            ...(parent.agentKey ? { agentKey: parent.agentKey } : {}),
            ...(parent.projectId ? { projId: parent.projectId } : {}),
            keepRemoteNode: Boolean(state.activeNodeId),
          });
          closePanel();
          void refreshAll();
          return;
        }
      }
      applyUiNavTransition(state, 'restore_snapshot', {
        taskId: null,
        panelKind: null,
        keepRemoteNode: Boolean(state.activeNodeId),
      });
      closePanel();
      void refreshAll();
      return;
    }
    if (agent?.role === 'implicit' && proj) {
      const exp = (proj.agents || []).find((a) => a.role === 'explicit' || a.role === 'ceo');
      if (exp) {
        applyUiNavTransition(state, 'restore_snapshot', {
          agentKey: exp.key,
          taskId: null,
          panelKind: null,
          keepRemoteNode: Boolean(state.activeNodeId),
        });
        closePanel();
        void refreshAll();
        return;
      }
    }
    applyUiNavTransition(state, 'restore_snapshot', {
      taskId: null,
      keepRemoteNode: Boolean(state.activeNodeId),
    });
    void refreshAll();
    return;
  }
  const idx = typeof targetIndex === 'number'
    ? Math.max(0, Math.min(targetIndex, state.navStack.length - 1))
    : state.navStack.length - 1;
  const snap = state.navStack[idx];
  state.navStack = state.navStack.slice(0, idx);
  const nextNodeId = snap.activeNodeId !== undefined ? snap.activeNodeId : (state.activeNodeId || null);
  if (!nextNodeId && state.activeNodeId) {
    setActiveRouteBaseUrl('');
  }
  applyUiNavTransition(state, 'restore_snapshot', {
    nodeId: nextNodeId,
    viewMode: snap.viewMode || 'agent',
    scopeType: snap.scopeType || 'workspace',
    projId: snap.projId,
    agentKey: snap.agentKey,
    taskId: snap.selectedTaskId || null,
    panelKind: snap.activePanel || null,
    historyScope: snap.historyScope || null,
  });
  if (snap.activePanel) {
    document.getElementById('side-panel')?.classList.add('hidden');
  } else {
    closePanel();
  }
  void refreshAll();
}

export function renderNavBreadcrumbBar() {
  const { proj, agent } = findCurrentSelection();
  const isImplicit = agent?.role === 'implicit';
  if (state.navStack.length === 0 && !state.selectedTaskId && !isImplicit) return '';

  const explicitSibling = proj?.agents?.find((a) => a.role === 'explicit' || a.role === 'ceo') || null;
  const allPool = new Map();
  for (const t of (state.allTasks || [])) if (t?.taskId) allPool.set(t.taskId, t);
  for (const t of (state.tasks || [])) if (t?.taskId) allPool.set(t.taskId, t);

  const curTask = state.selectedTaskId ? allPool.get(state.selectedTaskId) : null;
  const ancestors = [];
  if (curTask) {
    const seen = new Set([curTask.taskId]);
    let walk = curTask;
    while (walk?.parentTaskId && allPool.has(walk.parentTaskId) && !seen.has(walk.parentTaskId)) {
      const p = allPool.get(walk.parentTaskId);
      ancestors.unshift(p);
      seen.add(p.taskId);
      walk = p;
    }
  }

  const prev = state.navStack[state.navStack.length - 1];
  const fallbackParent = ancestors[ancestors.length - 1] || null;
  const backLabel = prev
    ? `← 返回（${prev.label}）`
    : (fallbackParent
      ? `← 返回上级（${(fallbackParent.title || fallbackParent.taskId).slice(0, 14)}${(fallbackParent.title || '').length > 14 ? '…' : ''}）`
      : (state.selectedTaskId
        ? `← 返回 ${agent?.name || '会话列表'}`
        : `← 返回 ${explicitSibling?.name || '显式 Agent'}`));

  let crumbsHtml = '';
  if (state.navStack.length > 0) {
    crumbsHtml = state.navStack.map((item, idx) =>
      `<button type="button" class="nav-crumb" data-nav-index="${idx}">${esc(item.label)}</button><span class="nav-sep">›</span>`,
    ).join('');
  } else {
    const parts = [];
    if (shouldShowExplicitRootCrumb({
      explicitKey: explicitSibling?.key || '',
      currentAgentKey: agent?.key || '',
      currentAgentRole: agent?.role || '',
      isImplicit,
      selectedTaskId: state.selectedTaskId,
      ancestorCount: ancestors.length,
    })) {
      parts.push(`<button type="button" class="nav-crumb" data-select-agent="${esc(explicitSibling.key)}" data-proj-id="${esc(state.projId || '')}" data-scope-type="${esc(state.scopeType || 'workspace')}">${esc(explicitSibling.name)}</button>`);
    }
    if (agent && state.selectedTaskId && agent.key !== explicitSibling?.key) {
      parts.push(`<button type="button" class="nav-crumb" data-select-agent="${esc(agent.key)}" data-proj-id="${esc(state.projId || '')}" data-scope-type="${esc(state.scopeType || 'workspace')}">${esc(agent.name)}</button>`);
    }
    for (const anc of ancestors) {
      const shortT = (anc.title || anc.taskId).slice(0, 16);
      parts.push(`<button type="button" class="nav-crumb" data-jump-callchain-task="${esc(anc.taskId)}">${esc(shortT)}${(anc.title || '').length > 16 ? '…' : ''}</button>`);
    }
    crumbsHtml = parts.map((p) => `${p}<span class="nav-sep">›</span>`).join('');
  }

  const exitTaskBtn = state.selectedTaskId && explicitSibling
    ? `<button type="button" class="subtle-btn nav-home-btn" data-select-agent="${esc(explicitSibling.key)}" data-proj-id="${esc(state.projId || '')}" data-scope-type="${esc(state.scopeType || 'workspace')}">返回入口</button>`
    : '';

  return `<div class="nav-breadcrumb-bar is-sticky">
    <button type="button" class="nav-back-btn" data-nav-back="1">${esc(backLabel)}</button>
    <div class="nav-crumb-trail">${crumbsHtml}<span class="nav-crumb current">${esc(currentNavLabel())}</span></div>
    ${exitTaskBtn}
  </div>`;
}

export function renderEventCardHtml(m, focusClass, attrs) {
  const card = m.data.eventCard || {};
  const meta = resolveTaskStatusMeta(card.status || 'succeeded');
  const statusMeta = {
    cls: meta?.headerCls || 'is-succeeded',
    label: meta?.headerText || '已完成',
  };
  const sourceLabel = card.sourceAgent ? formatOwnerLabel(card.sourceAgent) : '';
  const taskId = card.taskId || m.data?.taskId || '';
  const taskTitle = card.taskTitle || taskId;
  const projId = card.projectId || state.projId || '';
  const liveInProj = projId
    ? (state.allTasks || []).filter((t) => t.projectId === projId && !isDesignMemberTask(t) && isActiveRunningStatus(t.status)).length
    : 0;
  const projectDone = Boolean(card.projectDone) && liveInProj === 0;
  const projectPill = liveInProj > 0
    ? `<span class="event-card-proj-pill is-running"><span class="pulse-dot"></span>推进中 · ${liveInProj} 个任务</span>`
    : `<span class="event-card-proj-pill ${projectDone ? 'is-done' : 'is-open'}">${projectDone ? '项目已收口' : '项目进行中'}</span>`;
  const taskLinkHtml = taskId
    ? `<button type="button" class="event-card-task-link" data-enter-task="${esc(taskId)}" data-proj-id="${esc(projId)}">${esc(taskTitle)} ›</button>`
    : (taskTitle ? `<span class="event-card-task-title">${esc(taskTitle)}</span>` : '');
  const items = Array.isArray(card.items) ? card.items : [];
  const bodyHtml = items.length > 0
    ? `<div class="event-card-items">${items.map((it) => {
        const itFail = String(it.status || '').toLowerCase() !== 'succeeded';
        const itOwner = it.agentKey ? formatOwnerLabel(it.agentKey) : '';
        return `<div class="event-card-item">
          <div class="event-card-item-head">
            <span class="event-card-dot ${itFail ? 'is-failed' : 'is-succeeded'}"></span>
            <button type="button" class="event-card-task-link" data-enter-task="${esc(it.taskId || '')}" data-agent-key="${esc(it.agentKey || '')}" data-proj-id="${esc(projId)}">${esc(it.title || it.taskId || '子任务')} ›</button>
            ${itOwner ? `<span class="event-card-meta">${esc(itOwner)}</span>` : ''}
          </div>
          ${it.summary ? `<div class="event-card-item-summary md-body">${renderMarkdown(String(it.summary))}</div>` : ''}
        </div>`;
      }).join('')}</div>`
    : `<div class="event-card-summary md-body">${renderMarkdown(String(card.summary || m.data?.content || ''))}</div>`;
  const rawCardTs = m.ts || card.ts || m.data?.createdAt || '';
  const cardTsDate = rawCardTs ? new Date(rawCardTs) : null;
  const cardTimeLabel = (cardTsDate && !Number.isNaN(cardTsDate.getTime()))
    ? `${String(cardTsDate.getMonth() + 1).padStart(2, '0')}-${String(cardTsDate.getDate()).padStart(2, '0')} ${String(cardTsDate.getHours()).padStart(2, '0')}:${String(cardTsDate.getMinutes()).padStart(2, '0')}`
    : '';
  return `<div class="msg event-card-msg ${statusMeta.cls}${focusClass}"${attrs}>
    <div class="event-card-head">
      <div class="event-card-head-left">
        <span class="event-card-status ${statusMeta.cls}">${statusMeta.label}</span>
        ${sourceLabel ? `<span class="event-card-meta">来自 ${esc(sourceLabel)}</span>` : ''}
        ${taskLinkHtml}
        ${cardTimeLabel ? `<span class="msg-channel-time" title="${esc(rawCardTs)}">${esc(cardTimeLabel)}</span>` : ''}
      </div>
      ${projectPill}
    </div>
    ${bodyHtml}
  </div>`;
}

export function resolveSourceMeta(rawSender) {
  const key = String(rawSender || '').trim();
  if (!key) return null;
  for (const gp of (state.globalProjects || [])) {
    const a = (gp.agents || []).find((x) => x.key === key);
    if (a) {
      const explicitAgent = (gp.agents || []).find((x) => x.role === 'ceo' || x.role === 'explicit') || a;
      return {
        wsName: gp.name || '全局总控处理中心',
        projId: gp.id,
        scopeType: 'global',
        agentKey: a.key,
        explicitAgentKey: explicitAgent.key,
        agentName: a.name || formatOwnerLabel(a.key),
      };
    }
  }
  for (const ws of (state.workspaces || [])) {
    for (const p of (ws.projects || [])) {
      const explicitAgent = (p.agents || []).find((x) => x.role === 'explicit' || x.role === 'ceo');
      const a = (p.agents || []).find((x) => x.key === key);
      if (a) {
        return {
          wsName: ws.name || p.name || p.id,
          projId: p.id,
          scopeType: 'workspace',
          agentKey: a.key,
          explicitAgentKey: explicitAgent?.key || a.key,
          agentName: a.name || formatOwnerLabel(a.key),
        };
      }
      if (key.startsWith(`${p.id}:`)) {
        return {
          wsName: ws.name || p.name || p.id,
          projId: p.id,
          scopeType: 'workspace',
          agentKey: key,
          explicitAgentKey: explicitAgent?.key || key,
          agentName: formatOwnerLabel(key),
        };
      }
    }
  }
  return {
    wsName: key.split(':')[0] || key,
    projId: key.includes(':') ? key.split(':')[0] : '',
    scopeType: 'workspace',
    agentKey: '',
    explicitAgentKey: '',
    agentName: formatOwnerLabel(key),
  };
}

export function parseIncomingAgentMessage(rawContent) {
  const src = String(rawContent || '').trimStart();
  if (!src.startsWith('[来自 ')) return null;
  const closeIdx = src.indexOf(']');
  if (closeIdx <= 4) return null;
  const headerInner = src.slice('[来自 '.length, closeIdx).trim();
  const body = src.slice(closeIdx + 1).trimStart();
  let rawSender = '';
  let subject = '';
  if (headerInner.includes(' · ')) {
    const [left, ...rest] = headerInner.split(' · ');
    rawSender = left.trim();
    subject = rest.join(' · ').trim();
  } else {
    const parts = headerInner.split(/\s+/);
    rawSender = (parts[0] || '').trim();
    subject = parts.slice(1).join(' ').trim();
  }
  if (!rawSender) return null;
  const meta = resolveSourceMeta(rawSender);
  return { meta, subject, body };
}

export function classifyTaskDispatchSource(t, isImplicitView = false) {
  const directive = String(t?.directive || '').trim();
  const title = String(t?.title || '').trim();
  const creator = String(t?.creatorId || '').trim();
  if (
    creator === 'auto-dispatch'
    || directive.includes('来自 Bug 中心')
    || directive.startsWith('[批量 Bug 派发清单')
    || /^\[(BUG|FEAT)-\d+\]/i.test(title)
  ) {
    return {
      label: creator === 'auto-dispatch' ? 'Bug 中心 · 自动派发' : 'Bug 中心派发',
      isBugCenter: true,
    };
  }
  if (t?.ticketId) {
    return {
      label: creator && creator !== 'user' ? `Ticket 派发 · ${formatOwnerLabel(creator)}` : 'Ticket 派发',
      isBugCenter: false,
    };
  }
  if (t?.parentTaskId) {
    return {
      label: `上级任务派发`,
      isBugCenter: false,
    };
  }
  if (creator && creator !== 'user') {
    return {
      label: isImplicitView ? `派发输入 · ${formatOwnerLabel(creator)}` : `外部派发 · ${formatOwnerLabel(creator)}`,
      isBugCenter: false,
    };
  }
  return {
    label: isImplicitView ? '派发输入 · 显式 Agent' : '人类 · 任务派发',
    isBugCenter: false,
  };
}

export function resolveMessageChannelMeta(m, role) {
  const { proj, agent } = findCurrentSelection();
  const wsName = proj?.name ? String(proj.name).replace(/\s*项目$/, '') : '';
  const selfName = agent?.name || (agent?.role === 'ceo' ? 'CEO' : '当前 Agent');
  const selfLabel = wsName && agent?.role !== 'ceo' ? `${wsName} · ${selfName}` : selfName;
  const rawChannel = String(m.data?.channel || m.data?.sourceChannel || m.data?.source || '').trim().toLowerCase();
  const content = String(m.data?.content || '');

  if (role === 'assistant') {
    return {
      side: 'left',
      channel: m.data?.isTaskConclusion ? '任务结论' : '回复',
      actor: selfLabel,
      isBugCenter: false,
    };
  }
  if (
    rawChannel.includes('bug')
    || rawChannel.includes('auto-dispatch')
    || content.startsWith('[批量 Bug 派发清单')
    || content.includes('来自 Bug 中心')
  ) {
    return {
      side: 'right',
      channel: rawChannel.includes('auto-dispatch') ? 'Bug 中心 · 自动派发' : 'Bug 中心派发',
      actor: 'Bug 中心',
      isBugCenter: true,
    };
  }
  if (role === 'user') {
    let channelLabel = '人类 · 控制台';
    if (rawChannel.includes('qq') || content.startsWith('[QQ')) {
      channelLabel = '人类 · QQ 通道';
    } else if (rawChannel.includes('remote') || rawChannel.includes('cluster')) {
      channelLabel = '人类 · 远端节点';
    } else if (rawChannel.includes('cli') || rawChannel.includes('api')) {
      channelLabel = '人类 · CLI / API';
    } else if (rawChannel.includes('patrol') || rawChannel.includes('timer')) {
      channelLabel = '定时巡检触发';
    }
    return {
      side: 'right',
      channel: channelLabel,
      actor: '外部输入',
      isBugCenter: false,
    };
  }
  if (content.startsWith('[跨项目 Ticket')) {
    return { side: 'right', channel: '跨项目 Ticket', actor: '外部回执', isBugCenter: false };
  }
  return { side: 'left', channel: '系统', actor: selfLabel, isBugCenter: false };
}

function isMemoryAgentTask(t) {
  if (!t) return false;
  if (t.taskCategory === 'memory_audit' || t.dispatchPurpose?.kind === 'memory_audit' || t.agentRole === 'memory') return true;
  const key = t.agentKey;
  if (!key) return false;
  for (const p of (state.globalProjects || [])) {
    if ((p.agents || []).some((a) => a.key === key && a.role === 'memory')) return true;
  }
  for (const w of (state.workspaces || [])) {
    for (const p of (w.projects || [])) {
      if ((p.agents || []).some((a) => a.key === key && a.role === 'memory')) return true;
    }
  }
  return false;
}

function isHumanAttentionTask(t) {
  if (!t || isMemoryAgentTask(t)) return false;
  return isHumanApprovalRequired(t);
}

export function collectUserFacingScopedTasks(agent, proj, excludeIds = new Set()) {
  const isUserFacing = Boolean(agent && (agent.role === 'explicit' || agent.role === 'ceo'));
  if (!isUserFacing) {
    return { relayedApprovals: [], delegatedLiveTasks: [], allScopedTasks: [] };
  }
  const snap = computeStatusSnapshot(
    state.allTasks,
    state.globalProjects,
    state.workspaces,
    state.authoritativeProjection,
  );
  const agentActive = snap.agentActiveTasks.get(agent.key) || [];
  const projectScoped = proj?.id ? (snap.projectTasks.get(proj.id) || []) : [];

  const relayedApprovals = [];
  const relayedIds = new Set();
  for (const t of agentActive) {
    if (!t || t.archived || excludeIds.has(t.taskId) || relayedIds.has(t.taskId)) continue;
    if (!isHumanAttentionTask(t)) continue;
    relayedIds.add(t.taskId);
    relayedApprovals.push(t);
  }

  const delegatedCandidates = [];
  const seenDelegated = new Set();
  const pushDelegated = (t) => {
    if (!t || t.archived) return;
    if (isDesignMemberTask(t) || isMemoryBackgroundTask(t)) return;
    if (excludeIds.has(t.taskId) || relayedIds.has(t.taskId) || seenDelegated.has(t.taskId)) return;
    if (!isActiveRunningStatus(t.status)) return;
    seenDelegated.add(t.taskId);
    delegatedCandidates.push(t);
  };
  for (const t of projectScoped) pushDelegated(t);
  for (const t of state.allTasks || []) {
    if (t && !t.archived && t.creatorId === agent.key && isLiveSessionStatus(t.status)) {
      pushDelegated(t);
    }
  }

  const renderedLiveIds = new Set([...excludeIds, ...relayedIds, ...seenDelegated]);
  const delegatedLiveTasks = delegatedCandidates.filter(
    (t) => !t.parentTaskId || !renderedLiveIds.has(t.parentTaskId),
  );

  const allScopedMap = new Map();
  for (const t of projectScoped) if (t?.taskId) allScopedMap.set(t.taskId, t);
  for (const t of agentActive) if (t?.taskId) allScopedMap.set(t.taskId, t);
  for (const t of delegatedCandidates) if (t?.taskId) allScopedMap.set(t.taskId, t);

  return {
    relayedApprovals,
    delegatedLiveTasks,
    allScopedTasks: Array.from(allScopedMap.values()),
  };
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
    const { relayedApprovals, delegatedLiveTasks, allScopedTasks } = proj
      ? collectUserFacingScopedTasks(agent, proj)
      : { relayedApprovals: [], delegatedLiveTasks: [], allScopedTasks: [] };
    const mergedMap = new Map();
    for (const t of state.tasks || []) if (t?.taskId && !isDesignMemberTask(t)) mergedMap.set(t.taskId, t);
    for (const t of allScopedTasks || []) if (t?.taskId && !isDesignMemberTask(t) && !mergedMap.has(t.taskId)) mergedMap.set(t.taskId, t);
    const scopedList = Array.from(mergedMap.values()).sort(
      (a, b) => (Date.parse(b.updatedAt || b.createdAt || '') || 0) - (Date.parse(a.updatedAt || a.createdAt || '') || 0),
    );
    const liveScoped = scopedList.filter((t) => isLiveSessionStatus(t.status));
    const waitingItems = relayedApprovals.length > 0
      ? relayedApprovals
      : liveScoped.filter((t) => isHumanApprovalRequired(t));
    const runningItems = liveScoped.filter((t) => !isHumanApprovalRequired(t) && isActiveRunningStatus(t.status));
    const queuedItems = liveScoped.filter((t) => !isHumanApprovalRequired(t) && isTaskQueued(t));
    const openTab = TOP_DOCK_TAB_TABLE.some((t) => t.id === state.openTopDockTab) ? state.openTopDockTab : null;
    const renderDockRow = (t) => {
      const owner = formatOwnerLabel(t.currentOwner || t.agentKey || '');
      const roleTag = t.subagentRole || owner;
      const stage = t.semanticStage || resolveTaskStatusMeta(t.status)?.headerText || t.status;
      const dot = isTaskRunning(t)
        ? '<span class="pulse-dot"></span>'
        : (isHumanApprovalRequired(t) || isTaskBlocked(t) || isTaskFailed(t)
          ? '<span class="step-dot fail"></span>'
          : (isTaskSucceeded(t) ? '<span class="step-dot done"></span>' : '<span class="step-dot"></span>'));
      return `<button type="button" class="pill-task-row" data-open-drawer-task="${esc(t.taskId)}">
        <span class="pill-row-main">
          ${dot}
          <span class="pill-role-tag">${esc(roleTag)}</span>
          <span class="pill-row-title">${esc(t.title || t.taskId)}</span>
        </span>
        <span class="pill-row-meta">
          <span class="muted">${esc(stage)}</span>
          <span class="pill-row-enter">进入 ›</span>
        </span>
      </button>`;
    };
    const tasksBtnMeta = liveScoped.length > 0 ? `进行 ${liveScoped.length}` : `${scopedList.length}`;
    const boardParts = [];
    if (runningItems.length > 0) boardParts.push(`运行 ${runningItems.length}`);
    if (waitingItems.length > 0) boardParts.push(`待审 ${waitingItems.length}`);
    if (boardParts.length === 0 && delegatedLiveTasks.length > 0) boardParts.push(`活跃 ${delegatedLiveTasks.length}`);
    const boardBtnMeta = boardParts.length > 0 ? boardParts.join(' · ') : '空闲';
    const btnsHtml = TOP_DOCK_TAB_TABLE.map((tab) => {
      const isOpen = openTab === tab.id;
      const metaText = tab.id === 'tasks' ? tasksBtnMeta : boardBtnMeta;
      const hasAlert = tab.id === 'board' && waitingItems.length > 0;
      return `<button type="button" class="top-dock-btn${isOpen ? ' is-open' : ''}${hasAlert ? ' is-alert' : ''}" data-top-dock-toggle="${esc(tab.id)}">
        <span class="top-dock-label">${esc(tab.label)}</span>
        <span class="top-dock-meta">${esc(metaText)}</span>
        <span class="task-pill-caret">${isOpen ? '▴' : '▾'}</span>
      </button>`;
    }).join('');
    let popoverHtml = '';
    if (openTab === 'tasks') {
      const rows = scopedList.slice(0, 24);
      popoverHtml = `<div class="task-pill-popover top-dock-popover" data-top-dock-popover="tasks">
        <div class="top-dock-popover-head">
          <span class="pill-popover-label">任务列表（共 ${scopedList.length} 项 · 点击进入对应会话）</span>
          <button type="button" class="subtle-btn" data-top-dock-close="1">收起</button>
        </div>
        <div class="pill-children-list">
          ${rows.length > 0 ? rows.map(renderDockRow).join('') : `<div class="muted" style="font-size:12px;padding:6px 2px;">${esc(TOP_DOCK_TAB_TABLE[0].emptyText)}</div>`}
        </div>
      </div>`;
    } else if (openTab === 'board') {
      const lanes = [
        { title: `待审批 / 阻塞 (${waitingItems.length})`, items: waitingItems },
        { title: `正在运行 (${runningItems.length})`, items: runningItems },
        { title: `排队待执行 (${queuedItems.length})`, items: queuedItems },
      ].filter((l) => l.items.length > 0);
      popoverHtml = `<div class="task-pill-popover top-dock-popover" data-top-dock-popover="board">
        <div class="top-dock-popover-head">
          <span class="pill-popover-label">Board 概览 · 点击进入对应任务</span>
          <div style="display:flex;gap:6px;align-items:center;">
            <button type="button" class="subtle-btn" data-open-panel="board">完整看板 →</button>
            <button type="button" class="subtle-btn" data-top-dock-close="1">收起</button>
          </div>
        </div>
        ${lanes.length > 0
          ? lanes.map((lane) => `<div class="pill-children-section">
              <div class="pill-children-head">${esc(lane.title)}</div>
              <div class="pill-children-list">${lane.items.slice(0, 12).map(renderDockRow).join('')}</div>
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
  const isImplicitView = Boolean(agent && agent.role === 'implicit');
  const isUserFacingAgent = Boolean(agent && (agent.role === 'explicit' || agent.role === 'ceo'));
  const isLiveStatus = isLiveSessionStatus;
  const allById = new Map();
  for (const t of state.allTasks || []) allById.set(t.taskId, t);
  for (const t of state.tasks || []) allById.set(t.taskId, t);

  let scopedTasks = (state.tasks || []).filter((t) => !isDesignMemberTask(t));
  const isTaskFocused = Boolean(state.viewMode === 'agent' && isImplicitView && state.selectedTaskId);
  if (isTaskFocused) {
    const focusSet = new Set([state.selectedTaskId]);
    let grew = true;
    while (grew) {
      grew = false;
      for (const t of allById.values()) {
        if (t.parentTaskId && focusSet.has(t.parentTaskId) && !focusSet.has(t.taskId)) {
          focusSet.add(t.taskId);
          grew = true;
        }
      }
    }
    scopedTasks = Array.from(focusSet).map((id) => allById.get(id)).filter((t) => t && !isDesignMemberTask(t));
  } else if (isUserFacingAgent && proj) {
    const { allScopedTasks } = collectUserFacingScopedTasks(agent, proj);
    const mergedMap = new Map();
    for (const t of scopedTasks) if (t?.taskId && !isDesignMemberTask(t)) mergedMap.set(t.taskId, t);
    for (const t of allScopedTasks) if (t?.taskId && !isDesignMemberTask(t) && !mergedMap.has(t.taskId)) mergedMap.set(t.taskId, t);
    scopedTasks = Array.from(mergedMap.values());
  }

  const scopedById = new Map(scopedTasks.map((t) => [t.taskId, t]));
  const childrenByParent = new Map();
  for (const t of allById.values()) {
    if (!t.parentTaskId) continue;
    if (isTaskFocused && !scopedById.has(t.taskId)) continue;
    if (!childrenByParent.has(t.parentTaskId)) childrenByParent.set(t.parentTaskId, []);
    childrenByParent.get(t.parentTaskId).push(t);
  }

  const findRootTask = (task) => {
    let cur = task;
    const seen = new Set([cur.taskId]);
    while (cur.parentTaskId && !seen.has(cur.parentTaskId)) {
      const parent = scopedById.get(cur.parentTaskId) || (!isTaskFocused ? allById.get(cur.parentTaskId) : null);
      if (!parent) break;
      seen.add(parent.taskId);
      cur = parent;
    }
    return cur;
  };

  const collectDescendants = (parentId, depth = 0, out = [], seen = new Set([parentId])) => {
    const kids = (childrenByParent.get(parentId) || []).slice().sort((a, b) => {
      const aLive = isLiveStatus(a.status) ? 0 : 1;
      const bLive = isLiveStatus(b.status) ? 0 : 1;
      if (aLive !== bLive) return aLive - bLive;
      return String(a.createdAt || '').localeCompare(String(b.createdAt || ''));
    });
    for (const child of kids) {
      if (seen.has(child.taskId)) continue;
      seen.add(child.taskId);
      out.push({ task: child, depth });
      collectDescendants(child.taskId, depth + 1, out, seen);
    }
    return out;
  };

  const liveTasks = scopedTasks.filter((t) => isLiveStatus(t.status));
  const rootOrder = [];
  const rootSeen = new Set();
  for (const t of liveTasks) {
    const root = findRootTask(t);
    if (!rootSeen.has(root.taskId)) {
      rootSeen.add(root.taskId);
      rootOrder.push(root);
    }
  }
  const visibleRoots = rootOrder.slice(0, 6);
  if (visibleRoots.length === 0) {
    taskPillBarEl.innerHTML = '';
    return;
  }

  const isCompactSpace = typeof window !== 'undefined' && (window.innerWidth <= 1120 || window.innerHeight <= 820);
  if (isCompactSpace && visibleRoots.length > 1 && !state.taskPillBarExpanded && !state.openPillTaskId) {
    let runningCnt = 0;
    let queuedCnt = 0;
    let blockedCnt = 0;
    for (const root of visibleRoots) {
      const descendants = collectDescendants(root.taskId);
      const hasBusyDescendant = descendants.some((d) => isTaskRuntimeBusy(d.task));
      if (isTaskRuntimeBusy(root) || hasBusyDescendant) runningCnt += 1;
      else if (isTaskWaitingOrBlocked(root)) blockedCnt += 1;
      else queuedCnt += 1;
    }
    const parts = [];
    if (runningCnt > 0) parts.push(`执行中 ${runningCnt}`);
    if (queuedCnt > 0) parts.push(`排队 ${queuedCnt}`);
    if (blockedCnt > 0) parts.push(`待协调 ${blockedCnt}`);
    const summaryDotHtml = runningCnt > 0 ? '<span class="pulse-dot"></span>' : '<span class="step-dot"></span>';
    const summaryHtml = `<button type="button" class="task-pill task-pill-summary-btn" data-pill-bar-toggle="1" title="点击展开全部 ${visibleRoots.length} 条在途任务（会自动收起其他占空间面板）">${summaryDotHtml}<span>在途任务 (${visibleRoots.length})</span><span class="muted">${esc(parts.join(' · '))}</span><span class="task-pill-caret">展开 ▾</span></button>`;
    if (taskPillBarEl.dataset.lastPillHtml === summaryHtml) return;
    taskPillBarEl.dataset.lastPillHtml = summaryHtml;
    taskPillBarEl.innerHTML = summaryHtml;
    return;
  }

  const collapseToggleHtml = (isCompactSpace && visibleRoots.length > 1)
    ? `<button type="button" class="task-pill task-pill-collapse-btn" data-pill-bar-toggle="1" title="收起任务胶囊，留出更多正文阅读空间">收起 ▴</button>`
    : '';

  const allTaskList = Array.from(allById.values());
  const pillsHtml = visibleRoots.map((root) => {
    const descendants = collectDescendants(root.taskId);
    const liveDescendants = descendants.filter((d) => isLiveStatus(d.task.status));
    const treeStatus = selectTaskTreeStatus(root, allTaskList);
    const hasRunning = treeStatus.isLive;
    const busyDescendant = liveDescendants.find((d) => isTaskRuntimeBusy(d.task))?.task || null;
    const hasBusyNode = isTaskRuntimeBusy(root) || Boolean(busyDescendant);
    const hasBlocked = isTaskBlocked(treeStatus.effectiveStatus);
    const dot = hasBusyNode
      ? '<span class="pulse-dot"></span>'
      : (hasBlocked ? '<span class="step-dot fail"></span>' : '<span class="step-dot"></span>');
    const activeTimerAnchor = isTaskRuntimeBusy(root)
      ? root.createdAt
      : (busyDescendant ? (busyDescendant.updatedAt || busyDescendant.createdAt) : '');
    const timer = hasBusyNode && activeTimerAnchor
      ? `<span class="live-timer" data-started-at="${esc(activeTimerAnchor)}">${formatElapsed(activeTimerAnchor)}</span>`
      : '';
    const lastActPill = hasBusyNode
      ? renderLastActivitySpanHtml(root, allTaskList, { prefix: '最近 ', compact: true })
      : '';
    const stallPill = hasRunning ? renderStallBadgeHtml(root, allTaskList) : '';
    const ownerLabel = formatOwnerLabel(root.currentOwner || root.agentKey);
    const roleTag = root.subagentRole ? `[${root.subagentRole}] ` : `[${ownerLabel}] `;
    const shortTitle = root.title.length > 16 ? `${root.title.slice(0, 16)}…` : root.title;
    const isOpen = state.openPillTaskId === root.taskId;
    const childBadge = descendants.length > 0
      ? `<span class="task-pill-badge">${liveDescendants.length > 0 && liveDescendants.length < descendants.length ? `${liveDescendants.length}/${descendants.length}` : descendants.length} 子任务</span>`
      : '';
    const caret = `<span class="task-pill-caret">${isOpen ? '▴' : '▾'}</span>`;
    const hasRunningDescendant = liveDescendants.some((d) => isTaskRunning(d.task));
    const pillStageText = hasRunning
      ? (isTaskQueued(root) && !hasRunningDescendant
        ? '排队待执行'
        : (treeStatus.executionPhase?.label || '执行中'))
      : (resolveTaskStatusMeta(treeStatus.effectiveStatus)?.headerText || root.semanticStage || root.status);
    return `<button type="button" class="task-pill ${esc(treeStatus.effectiveStatus)}${isOpen ? ' is-open' : ''}" data-pill-task="${esc(root.taskId)}">${dot}<span>${esc(roleTag)}${esc(shortTitle)}</span>${childBadge}<span class="muted">${esc(pillStageText)}</span>${stallPill}${lastActPill}${timer}${caret}</button>`;
  }).join('');

  const openTask = state.openPillTaskId
    ? (visibleRoots.find((t) => t.taskId === state.openPillTaskId) || allById.get(state.openPillTaskId) || null)
    : null;
  const prevPopover = taskPillBarEl.querySelector('.task-pill-popover');
  const isSameOpen = Boolean(openTask && prevPopover && prevPopover.getAttribute('data-popover-task') === openTask.taskId);
  const prevScrollTop = prevPopover ? prevPopover.scrollTop : 0;
  if (!isSameOpen) state.pillStickToBottom = true;

  let popoverHtml = '';
  if (openTask) {
    const descendants = collectDescendants(openTask.taskId);
    const renderStatusDot = (t) => (isTaskRuntimeBusy(t)
      ? '<span class="pulse-dot"></span>'
      : (isTaskSucceeded(t)
        ? '<span class="step-dot done"></span>'
        : ((isTaskBlocked(t) || isTaskFailed(t))
          ? '<span class="step-dot fail"></span>'
          : '<span class="step-dot"></span>')));
    const parentOwner = formatOwnerLabel(openTask.currentOwner || openTask.agentKey);
    const parentRole = openTask.subagentRole || parentOwner;
    const parentRowHtml = `
      <button type="button" class="pill-task-row pill-parent-row" data-open-drawer-task="${esc(openTask.taskId)}">
        <span class="pill-row-main">
          ${renderStatusDot(openTask)}
          <span class="pill-role-tag">${esc(parentRole)}</span>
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
              const cOwner = formatOwnerLabel(child.currentOwner || child.agentKey);
              const cRole = child.subagentRole || cOwner;
              const cTimer = isTaskRuntimeBusy(child)
                ? `<span class="live-timer" data-started-at="${esc(child.createdAt)}">${formatElapsed(child.createdAt)}</span>`
                : '';
              const cLastAct = isTaskRuntimeBusy(child)
                ? renderLastActivitySpanHtml(child, allTaskList, { prefix: '最近 ', compact: true })
                : '';
              const indentStyle = depth > 0 ? ` style="margin-left:${Math.min(depth, 3) * 14}px"` : '';
              return `<button type="button" class="pill-task-row pill-child-row status-${esc(child.status)}" data-open-drawer-task="${esc(child.taskId)}"${indentStyle}>
                <span class="pill-row-main">
                  ${renderStatusDot(child)}
                  <span class="pill-role-tag">${esc(cRole)}</span>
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
      : `<div class="pill-empty-children muted">当前无子任务，点击上方父任务进入会话</div>`;
    popoverHtml = `<div class="task-pill-popover" data-popover-task="${esc(openTask.taskId)}">
      <div class="pill-popover-label">父任务</div>
      ${parentRowHtml}
      ${childrenListHtml}
    </div>`;
  }

  const nextPillHtml = collapseToggleHtml + pillsHtml + popoverHtml;
  if (taskPillBarEl.dataset.lastPillHtml === nextPillHtml) {
    return;
  }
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
    if (isSameOpen || pillFocus) {
      newPopover.scrollTop = prevScrollTop;
    } else {
      newPopover.scrollTop = 0;
    }
    newPopover.addEventListener('scroll', () => {
      state.pillStickToBottom = (newPopover.scrollHeight - newPopover.scrollTop - newPopover.clientHeight) < 40;
    });
  }
}

export function isMobileSplitViewport() {
  return typeof window !== 'undefined' && window.innerWidth <= 960;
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
  const measured = measureProjectCenterTabsLayout(tabsRowEl);
  const layout = resolveProjectCenterTabBar({
    isMobile,
    activePanel,
    ...(measured || {}),
  });
  const effectivePanel = activePanel || 'session';
  for (const b of document.querySelectorAll('.tool-tab')) {
    const isAct = b.dataset.panel === effectivePanel;
    b.classList.toggle('active', isAct);
    if (b.getAttribute('role') === 'tab') {
      b.setAttribute('aria-selected', isAct ? 'true' : 'false');
    } else if (b.dataset.panel === 'session') {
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
  const { agent } = findCurrentSelection();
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
