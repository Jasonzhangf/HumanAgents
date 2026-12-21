/**
 * Views layer: sole owner of the global project and agent dashboard presentation.
 * Exports renderGlobalDashboardView for the global dashboard main view.
 */

import { apiClient } from '../api/client.js';
import { state } from '../state/store.js';
import { isCeoRole, isGlobalProjectId, isProjectHubRole } from '../operators/agent-identity.js';
import { esc } from '../operators/task-tree.js';
import { renderMarkdown } from '../operators/checkpoint-view.js';
import {
  isUserFacingAgent,
  resolveClusterRoleLabel,
  resolveClusterRoleMeta,
  resolveRemoteDispatchMeta,
} from '../operators/op-table.js';
import {
  attributeTaskScope,
  computeStatusSnapshot,
  selectProjectStatus,
  selectAgentStatus,
  isLiveTaskStatus,
} from '../operators/status-selector.js';
import {
  renderLastActivitySpanHtml,
  renderStallBadgeHtml,
} from '../operators/task-activity.js';

let lastDashboardTasksVersion = null;
let lastDashboardTasks = null;
let lastDashboardPatrolJobs = null;

// @table:ui object=DashboardPatrolTone kind=dashboard_patrol_tones module=global_dashboard
const DASH_PATROL_TONE_PILL_TABLE = {
  live: 'busy',
  danger: 'warn',
  warn: 'warn',
  ok: 'ok',
  muted: 'muted',
};

export async function renderGlobalDashboardView(containerEl) {
  const alreadyMounted = Boolean(containerEl.querySelector('.global-dashboard-root'));
  if (!alreadyMounted) {
    containerEl.innerHTML = '<div class="msg system">加载全局 Dashboard...</div>';
  }
  const prevScrollTop = alreadyMounted ? containerEl.scrollTop : 0;

  const [dashRes, inboxRes, clusterRes] = await Promise.all([
    apiClient.getTasks({
      statusGroup: 'active',
      limit: 60,
      ...(Number.isFinite(lastDashboardTasksVersion) ? { sinceVersion: lastDashboardTasksVersion } : {}),
    }),
    apiClient.getApprovalInbox(),
    apiClient.getClusterStatus(),
  ]);
  if (state.viewMode !== 'global-dashboard') return;

  if (clusterRes) state.clusterStatus = clusterRes;
  const cluster = clusterRes || state.clusterStatus || null;
  if (Array.isArray(dashRes?.tasks)) {
    lastDashboardTasks = dashRes.tasks;
  }
  if (Array.isArray(dashRes?.patrolJobs)) {
    lastDashboardPatrolJobs = dashRes.patrolJobs;
  }
  if (Number.isFinite(Number(dashRes?.tasksVersion))) {
    lastDashboardTasksVersion = Number(dashRes.tasksVersion);
  }
  const allTasks = Array.isArray(dashRes?.tasks)
    ? dashRes.tasks
    : (Array.isArray(lastDashboardTasks) ? lastDashboardTasks : state.allTasks);
  const patrolJobs = Array.isArray(dashRes?.patrolJobs)
    ? dashRes.patrolJobs
    : (Array.isArray(lastDashboardPatrolJobs) ? lastDashboardPatrolJobs : []);

  // Single authoritative status projection (100% consistent with sidebar and backend)
  const snap = computeStatusSnapshot(
    allTasks,
    state.globalProjects,
    state.workspaces,
    state.authoritativeProjection,
  );
  const inboxTickets = Array.isArray(inboxRes?.tickets) ? inboxRes.tickets : [];
  const totalWaitingTickets = Number(inboxRes?.totalTickets || inboxTickets.length || 0);
  const totalWaitingItems = Number(inboxRes?.totalItems || snap.globalWaitingCount || 0);

  // Only show truly live running/queued tasks (excluding delegated explicit parents whose child is running)
  const parentsWithLiveChild = new Set(
    allTasks
      .filter((t) => t && !t.archived && isLiveTaskStatus(t.status) && t.parentTaskId)
      .map((t) => t.parentTaskId),
  );
  const liveTasks = allTasks.filter((t) => {
    if (!t || t.archived || !isLiveTaskStatus(t.status)) return false;
    if (isUserFacingAgent(t.ownerRole) && parentsWithLiveChild.has(t.taskId)) return false;
    return true;
  });

  // Block 1: Cluster & Nodes (flat rows inside one block, no nested cards)
  const isLocalActiveCeo = Boolean(resolveClusterRoleMeta(cluster)?.isActiveCeo);
  const peerList = cluster?.peers ? Object.values(cluster.peers) : [];
  const remoteTickets = cluster?.remoteTickets ? Object.values(cluster.remoteTickets) : [];
  const nodeRows = cluster
    ? [
        `<div class="dash-row">
          <div class="dash-row-main">
            <span class="dash-row-title">本机 · ${esc(cluster.localNodeId || '本机')}</span>
            <span class="dash-row-sub">${isLocalActiveCeo ? '主节点' : `主节点：${esc(cluster.activeCeoNodeId || '未知')}`}</span>
          </div>
          <div class="dash-row-right">
            <span class="dash-pill ok">${esc(resolveClusterRoleLabel(cluster, { short: true }))}</span>
            ${!isLocalActiveCeo ? '<button type="button" class="subtle-btn" data-promote-cluster-ceo="1">切为主节点</button>' : ''}
          </div>
        </div>`,
        ...peerList.map((peer) => {
          const roleText = resolveClusterRoleLabel(peer, { short: true });
          const projCount = Array.isArray(peer.projects) ? peer.projects.length : 0;
          return `<div class="dash-row">
            <div class="dash-row-main">
              <span class="dash-row-title">远端 · ${esc(peer.nodeId)}</span>
              <span class="dash-row-sub">${esc(roleText)} · ${projCount} 项目 · 运行 ${peer.liveTasks || 0} · 待审 ${peer.waitingTasks || 0}</span>
            </div>
            <span class="dash-pill ${peer.online ? 'ok' : 'muted'}">${peer.online ? '在线' : '离线'}</span>
          </div>`;
        }),
        ...remoteTickets.slice(0, 4).map((rt) => {
          const rtMeta = resolveRemoteDispatchMeta(rt);
          return `<div class="dash-row">
            <div class="dash-row-main">
              <span class="dash-row-title">跨机单 · ${esc(rt.title || rt.ticketId)}</span>
              <span class="dash-row-sub">目标 ${esc(rt.targetNodeId)} · ${esc(rt.blockReason || rt.summary || rt.directive || '')}</span>
            </div>
            <span class="dash-pill ${rtMeta.pillCls}">${esc(rtMeta.label)}</span>
          </div>`;
        }),
      ].join('')
    : '<div class="dash-empty">暂无多机节点信息</div>';

  // Block 2: Pending Approvals summary (read-only projection per owning project)
  const approvalRows = inboxTickets.length > 0
    ? inboxTickets.slice(0, 6).map((tk) => {
        const pid = String(tk.projectId || '').trim();
        const isLocalProj = pid && pid !== 'global';
        const attrs = isLocalProj
          ? `data-select-agent="${esc(`${pid}:explicit`)}" data-proj-id="${esc(pid)}" data-scope-type="workspace"`
          : 'data-open-approval-inbox="1"';
        return `
        <button type="button" class="dash-row dash-row-link" ${attrs}>
          <div class="dash-row-main">
            <span class="dash-row-title">${esc(tk.ticketTitle || tk.ticketKey)}</span>
            <span class="dash-row-sub">${esc(tk.projectName || tk.projectId)}${isLocalProj ? ' · 归属原项目' : ''}</span>
          </div>
          <span class="dash-pill warn">${tk.itemCount} 项待审 ›</span>
        </button>
      `;
      }).join('')
    : '<div class="dash-empty">当前无待审批项</div>';

  // Block 3: Live Running Tasks (flat clickable rows, symmetric back navigation)
  const liveRows = liveTasks.length > 0
    ? liveTasks.slice(0, 8).map((t) => {
        const lastActHtml = renderLastActivitySpanHtml(t, allTasks, { prefix: '最近执行 ', compact: true });
        const stallBadge = renderStallBadgeHtml(t, allTasks);
        return `
        <button type="button" class="dash-row dash-row-link" data-enter-task="${esc(t.taskId)}" data-agent-key="${esc(t.agentKey || t.currentOwner || '')}" data-proj-id="${esc(t.projectId || '')}">
          <div class="dash-row-main">
            <span class="dash-row-title">${esc(t.title || t.taskId)}</span>
            <span class="dash-row-sub">${esc(t.semanticStage || '执行中')} · ${esc(t.agentKey || '')}${lastActHtml ? ` · ${lastActHtml}` : ''}</span>
          </div>
          <span style="display:inline-flex;align-items:center;gap:6px;flex-shrink:0;">
            ${stallBadge}
            <span class="dash-pill busy"><span class="pulse-dot"></span>运行中</span>
          </span>
        </button>
      `;
      }).join('')
    : '<div class="dash-empty">当前无在线运行任务</div>';

  // Block 4: Cross-project Patrol Sentinel Overview
  const patrolAlertOrLive = patrolJobs.filter((j) => j.highlightInGlobal).length;
  const patrolRows = patrolJobs.length > 0
    ? patrolJobs.slice(0, 8).map((j) => {
        const pid = String(j.projectId || 'global');
        const scope = isGlobalProjectId(pid) ? 'global' : 'workspace';
        const fallbackAgent = (state.agents || []).find((a) => (
          isGlobalProjectId(pid) ? isCeoRole(a) : a.projectId === pid && isProjectHubRole(a)
        ))?.key || '';
        const targetAgent = j.deliverToAgentKey || fallbackAgent;
        const pillCls = DASH_PATROL_TONE_PILL_TABLE[String(j.tone || '').trim()] || 'muted';
        const stateText = j.runtimeLabel || (j.enabled ? '空闲待下次' : '已暂停');
        const pulseHtml = j.isLiveRunning ? '<span class="pulse-dot"></span>' : '';
        const deltaText = j.lastDelta || j.checkState?.lastDelta || j.lastSummary || '暂无变更';
        const schedText = j.scheduleHuman || '';
        const projLabel = j.projectName || pid;
        return `<button type="button" class="dash-row dash-row-link" data-select-agent="${esc(targetAgent)}" data-proj-id="${esc(pid)}" data-scope-type="${esc(scope)}">
          <div class="dash-row-main">
            <span class="dash-row-title">${esc(j.title || j.id)}</span>
            <span class="dash-row-sub">${esc(projLabel)}${schedText ? ` · ${esc(schedText)}` : ''} · 增量：${esc(deltaText)}</span>
          </div>
          <span class="dash-pill ${esc(pillCls)}">${pulseHtml}${esc(stateText)}</span>
        </button>`;
      }).join('')
    : '<div class="dash-empty">当前暂无周期巡检任务</div>';

  // Compact Square Project Tiles with 3-Level Progressive Disclosure (active projects first, idle folded)
  const allProjects = [
    ...state.globalProjects.map((p) => ({ scope: 'global', wsName: 'CEO 全局', p })),
    ...state.workspaces.flatMap((w) => w.projects.map((p) => ({ scope: 'workspace', wsName: w.name, p }))),
  ];
  const activeProjTiles = [];
  const idleProjTiles = [];
  for (const item of allProjects) {
    const { scope, wsName, p } = item;
    const ps = selectProjectStatus(snap, p.id);
    const pLiveTasks = liveTasks.filter((t) => attributeTaskScope(t).projectId === p.id);
    const projTickets = inboxTickets.filter((tk) => String(tk.projectId || '').trim() === p.id);
    const projWaitingCount = Math.max(ps.waitingCount, projTickets.reduce((n, tk) => n + Number(tk.itemCount || 0), 0));
    const latestTask = pLiveTasks[0] || (snap.projectTasks.get(p.id) || [])[0] || null;
    const summaryLine = latestTask
      ? String(latestTask.title || latestTask.checkpoint?.summary || '').trim()
      : (projWaitingCount > 0 ? `原项目有 ${projWaitingCount} 项待裁决` : '当前无运行任务');
    const entry = { scope, wsName, p, ps, pLiveTasks, projWaitingCount, summaryLine };
    if (projWaitingCount > 0 || ps.liveCount > 0 || pLiveTasks.length > 0) {
      activeProjTiles.push(entry);
    } else {
      idleProjTiles.push(entry);
    }
  }
  activeProjTiles.sort((a, b) => (
    (b.projWaitingCount - a.projWaitingCount)
    || (b.ps.liveCount - a.ps.liveCount)
    || String(a.p.name).localeCompare(String(b.p.name))
  ));

  const dashExpandedPid = String(state.dashExpandedProjectId || '').trim();
  const dashExpanded = activeProjTiles.find((x) => x.p.id === dashExpandedPid) || null;
  const renderDashTaskTree = (tasks) => {
    if (!tasks.length) {
      return '<div class="dash-empty">暂无实时运行任务</div>';
    }
    const byId = new Map(tasks.map((t) => [t.taskId, t]));
    const kids = new Map();
    const roots = [];
    for (const t of tasks) {
      if (t.parentTaskId && byId.has(t.parentTaskId)) {
        if (!kids.has(t.parentTaskId)) kids.set(t.parentTaskId, []);
        kids.get(t.parentTaskId).push(t);
      } else {
        roots.push(t);
      }
    }
    const renderNode = (t, depth = 0, seen = new Set()) => {
      if (!t || seen.has(t.taskId) || depth > 4) return '';
      const nextSeen = new Set(seen);
      nextSeen.add(t.taskId);
      const lastActHtml = renderLastActivitySpanHtml(t, allTasks, { prefix: '最近执行 ', compact: true });
      const stallBadge = renderStallBadgeHtml(t, allTasks);
      const childHtml = (kids.get(t.taskId) || []).length > 0
        ? `<div class="pc-ceo-task-children">${kids.get(t.taskId).map((c) => renderNode(c, depth + 1, nextSeen)).join('')}</div>`
        : '';
      return `
        <div class="pc-ceo-task-branch is-live">
          <button type="button" class="dash-row dash-row-link" data-enter-task="${esc(t.taskId)}" data-agent-key="${esc(t.agentKey || t.currentOwner || '')}" data-proj-id="${esc(t.attributedProjectId || t.projectId || '')}">
            <div class="dash-row-main">
              <span class="dash-row-title">${esc(t.title || t.taskId)}</span>
              <span class="dash-row-sub">${esc(t.semanticStage || '执行中')}${lastActHtml ? ` · ${lastActHtml}` : ''}</span>
            </div>
            <span style="display:inline-flex;align-items:center;gap:6px;flex-shrink:0;">
              ${stallBadge}
              <span class="dash-pill busy"><span class="pulse-dot"></span>运行中</span>
            </span>
          </button>
          ${childHtml}
        </div>
      `;
    };
    return `<div class="pc-ceo-task-tree">${roots.map((r) => renderNode(r, 0)).join('')}</div>`;
  };

  const dashTileBoardHtml = activeProjTiles.length > 0
    ? `
      <div class="pc-ceo-tile-grid">
        ${activeProjTiles.map(({ p, ps, projWaitingCount, summaryLine }) => {
          const isAlert = projWaitingCount > 0;
          const isOpen = dashExpanded?.p.id === p.id;
          return `
            <button type="button" class="pc-ceo-proj-tile ${isAlert ? 'is-alert' : 'is-live'}${isOpen ? ' is-expanded' : ''}" data-dash-ceo-tile="${esc(p.id)}" aria-expanded="${isOpen ? 'true' : 'false'}">
              <span class="pc-ceo-tile-head">
                <span class="pc-ceo-dot ${isAlert ? 'is-alert' : 'is-live'}" aria-hidden="true"></span>
                <span class="pc-ceo-tile-name">${esc(p.name)}</span>
              </span>
              <span class="pc-ceo-tile-summary">${esc(summaryLine)}</span>
              <span class="pc-ceo-tile-foot">
                <span class="pc-ceo-tile-pills">
                  ${isAlert ? `<span class="pc-ceo-tile-pill is-alert">${projWaitingCount} 待审</span>` : ''}
                  ${ps.liveCount > 0 ? `<span class="pc-ceo-tile-pill is-live">${ps.liveCount} 运行</span>` : ''}
                </span>
                <span class="pc-ceo-tile-caret">${isOpen ? '收起 ▴' : '展开 ▾'}</span>
              </span>
            </button>
          `;
        }).join('')}
      </div>
      ${dashExpanded ? `
        <div class="pc-ceo-tile-drawer">
          <div class="pc-ceo-tile-drawer-head">
            <span class="pc-ceo-tile-drawer-title">
              <span class="pc-ceo-dot ${dashExpanded.projWaitingCount > 0 ? 'is-alert' : 'is-live'}" aria-hidden="true"></span>
              <span>${esc(dashExpanded.p.name)}</span>
            </span>
            <span class="pc-ceo-tile-drawer-actions">
              <button type="button" class="subtle-btn" data-select-agent="${esc((dashExpanded.p.agents || [])[0]?.key || '')}" data-proj-id="${esc(dashExpanded.p.id)}" data-scope-type="${esc(dashExpanded.scope)}">进入原项目 ›</button>
              <button type="button" class="subtle-btn" data-dash-ceo-tile="${esc(dashExpanded.p.id)}">收起</button>
            </span>
          </div>
          ${dashExpanded.projWaitingCount > 0 && dashExpanded.p.id !== 'global' ? `
            <div class="pc-ceo-tile-approval-proj">
              <span>原项目有 ${dashExpanded.projWaitingCount} 项待审批（归属该项目，CEO 仅做投影）</span>
              <button type="button" class="subtle-btn" data-select-agent="${esc(`${dashExpanded.p.id}:explicit`)}" data-proj-id="${esc(dashExpanded.p.id)}" data-scope-type="${esc(dashExpanded.scope)}">前往原项目审批 ›</button>
            </div>
          ` : ''}
          ${renderDashTaskTree(dashExpanded.pLiveTasks)}
        </div>
      ` : ''}
    `
    : '<div class="dash-empty">当前无活跃项目</div>';

  const idleProjFoldHtml = idleProjTiles.length > 0
    ? `<details class="pc-deliverable-history" style="margin-top:8px;">
        <summary>空闲项目（${idleProjTiles.length} 个）</summary>
        <div class="dash-block-body" style="margin-top:6px;">
          ${idleProjTiles.map(({ scope, p }) => `
            <button type="button" class="dash-row dash-row-link" data-select-agent="${esc((p.agents || [])[0]?.key || '')}" data-proj-id="${esc(p.id)}" data-scope-type="${esc(scope)}">
              <span class="dash-row-title">${esc(p.name)}</span>
              <span class="dash-pill ok">空闲 ›</span>
            </button>
          `).join('')}
        </div>
      </details>`
    : '';

  const nextHtml = `<div class="global-dashboard-root">
    <div class="history-head">
      <div>
        <h3 style="margin:0;font-size:16px;">全局总览</h3>
        <div class="task-meta">运行中 ${snap.globalLiveCount} · 待审投影 ${totalWaitingItems}（${totalWaitingTickets} 单） · 项目 ${allProjects.length}</div>
      </div>
      <button type="button" class="subtle-btn" data-back-to-session="true">返回会话</button>
    </div>

    <section class="dash-block" style="margin-bottom:12px;">
      <div class="dash-block-head">
        <div class="dash-block-title-wrap">
          <span class="dash-block-kicker">活跃项目</span>
          <h4 class="dash-block-title">项目实时态势（点卡片展开分层任务）</h4>
        </div>
        <span class="dash-pill ${activeProjTiles.length > 0 ? 'busy' : 'ok'}">${activeProjTiles.length} 活跃</span>
      </div>
      ${dashTileBoardHtml}
      ${idleProjFoldHtml}
    </section>

    <div class="dash-grid">
      <section class="dash-block">
        <div class="dash-block-head">
          <div class="dash-block-title-wrap">
            <span class="dash-block-kicker">只读投影</span>
            <h4 class="dash-block-title">各项目待审批汇总</h4>
          </div>
          <button type="button" class="subtle-btn" data-open-approval-inbox="1">${totalWaitingTickets > 0 ? `汇总视图（${totalWaitingTickets} 单）›` : '打开收件箱 ›'}</button>
        </div>
        <div class="dash-block-body">${approvalRows}</div>
      </section>

      <section class="dash-block">
        <div class="dash-block-head">
          <div class="dash-block-title-wrap">
            <span class="dash-block-kicker">多机集群</span>
            <h4 class="dash-block-title">节点与跨机状态</h4>
          </div>
          <span class="dash-pill ok">${1 + peerList.length} 节点</span>
        </div>
        <div class="dash-block-body">${nodeRows}</div>
      </section>

      <section class="dash-block">
        <div class="dash-block-head">
          <div class="dash-block-title-wrap">
            <span class="dash-block-kicker">增量监控</span>
            <h4 class="dash-block-title">全局巡检</h4>
          </div>
          <span class="dash-pill ${patrolAlertOrLive > 0 ? 'warn' : 'ok'}">${patrolAlertOrLive > 0 ? `关注 ${patrolAlertOrLive} / ${patrolJobs.length}` : `${patrolJobs.length} 项正常`}</span>
        </div>
        <div class="dash-block-body">${patrolRows}</div>
      </section>
    </div>
  </div>`;

  if (alreadyMounted && containerEl.dataset.lastGlobalDashHtml === nextHtml) {
    return;
  }
  containerEl.innerHTML = nextHtml;
  containerEl.dataset.lastGlobalDashHtml = nextHtml;
  containerEl.querySelectorAll('[data-dash-ceo-tile]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const pid = btn.getAttribute('data-dash-ceo-tile') || '';
      state.dashExpandedProjectId = state.dashExpandedProjectId === pid ? '' : pid;
      delete containerEl.dataset.lastGlobalDashHtml;
      void renderGlobalDashboardView(containerEl);
    });
  });
  if (alreadyMounted) {
    containerEl.scrollTop = prevScrollTop;
  }
}
