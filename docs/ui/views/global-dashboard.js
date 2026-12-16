/**
 * Views layer: sole owner of the global project and agent dashboard presentation.
 * Exports renderGlobalDashboardView for the global dashboard main view.
 */

import { apiClient } from '../api/client.js';
import { state } from '../state/store.js';
import { esc } from '../operators/task-tree.js';
import { renderMarkdown } from '../operators/checkpoint-view.js';
import {
  isUserFacingAgent,
  resolveClusterRoleLabel,
  resolveClusterRoleMeta,
  resolveRemoteDispatchMeta,
} from '../operators/op-table.js';
import {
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
const DASH_PATROL_TONE_PILL_TABLE = Object.freeze({
  live: 'busy',
  danger: 'warn',
  warn: 'warn',
  ok: 'ok',
  muted: 'muted',
});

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

  // Block 2: Pending Approvals summary (direct link to dedicated Approval Inbox)
  const approvalRows = inboxTickets.length > 0
    ? inboxTickets.slice(0, 6).map((tk) => `
        <button type="button" class="dash-row dash-row-link" data-open-approval-inbox="1">
          <div class="dash-row-main">
            <span class="dash-row-title">${esc(tk.ticketTitle || tk.ticketKey)}</span>
            <span class="dash-row-sub">${esc(tk.projectName || tk.projectId)} · ${esc(tk.ticketKey)}</span>
          </div>
          <span class="dash-pill warn">${tk.itemCount} 项待审</span>
        </button>
      `).join('')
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
        const scope = pid === 'global' ? 'global' : 'workspace';
        const fallbackAgent = (state.agents || []).find((a) => (
          pid === 'global' ? a.role === 'ceo' : a.projectId === pid && a.role === 'explicit'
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

  // Project Blocks: 1 uniform block per project in the same responsive grid (width > phone)
  const allProjects = [
    ...state.globalProjects.map((p) => ({ scope: 'global', wsName: 'CEO 全局', p })),
    ...state.workspaces.flatMap((w) => w.projects.map((p) => ({ scope: 'workspace', wsName: w.name, p }))),
  ];
  const projectBlocks = allProjects.map(({ scope, wsName, p }) => {
    const ps = selectProjectStatus(snap, p.id);
    const defaultAgent = (p.agents || [])[0]?.key || '';
    const statusBadge = ps.liveCount > 0 && ps.waitingCount > 0
      ? `<span class="dash-pill busy">忙碌 ${ps.liveCount} · 待审 ${ps.waitingCount}</span>`
      : (ps.liveCount > 0
        ? `<span class="dash-pill busy"><span class="pulse-dot"></span>忙碌 ${ps.liveCount}</span>`
        : (ps.waitingCount > 0
          ? `<span class="dash-pill warn">待审 ${ps.waitingCount}</span>`
          : '<span class="dash-pill ok">空闲</span>'));
    const agentRows = (p.agents || []).map((a) => {
      const as = selectAgentStatus(snap, a);
      const pillClass = as.runtimeStatus === 'offline'
        ? 'muted'
        : (as.liveCount > 0 ? 'busy' : (as.waitingCount > 0 ? 'warn' : 'ok'));
      return `<button type="button" class="dash-row dash-row-link" data-select-agent="${esc(a.key)}" data-proj-id="${esc(p.id)}" data-scope-type="${esc(scope)}">
        <span class="dash-row-title">${esc(a.name)}</span>
        <span class="dash-pill ${pillClass}">${esc(as.shortLabel)}</span>
      </button>`;
    }).join('');
    const latestTask = (snap.projectTasks.get(p.id) || [])
      .slice()
      .sort((a, b) => Date.parse(b.updatedAt || b.createdAt || '') - Date.parse(a.updatedAt || a.createdAt || ''))[0] || null;
    const latestSummaryMd = latestTask
      ? String(latestTask.checkpoint?.compressed?.result || latestTask.checkpoint?.summary || latestTask.title || '').trim()
      : '';
    const projectMdBlock = latestSummaryMd
      ? `<div class="dash-proj-md md-body">${renderMarkdown(latestSummaryMd.slice(0, 240))}</div>`
      : '';
    return `
      <section class="dash-block">
        <div class="dash-block-head">
          <div class="dash-block-title-wrap">
            <span class="dash-block-kicker">${esc(wsName)}</span>
            <h4 class="dash-block-title">${esc(p.name)}</h4>
          </div>
          ${statusBadge}
        </div>
        ${projectMdBlock}
        <div class="dash-block-body">
          ${agentRows}
        </div>
        <div class="dash-block-foot">
          <span class="dash-foot-path" title="${esc(p.cwd || '')}">${esc(p.cwd || '')}</span>
          <button type="button" class="subtle-btn" data-select-agent="${esc(defaultAgent)}" data-proj-id="${esc(p.id)}" data-scope-type="${esc(scope)}">进入 ›</button>
        </div>
      </section>
    `;
  }).join('');

  const nextHtml = `<div class="global-dashboard-root">
    <div class="history-head">
      <div>
        <h3 style="margin:0;font-size:16px;">全局总览</h3>
        <div class="task-meta">运行中 ${snap.globalLiveCount} · 待审批 ${totalWaitingItems}（${totalWaitingTickets} 单） · 项目 ${allProjects.length}</div>
      </div>
      <button type="button" class="subtle-btn" data-back-to-session="true">返回会话</button>
    </div>

    <div class="dash-grid">
      <section class="dash-block">
        <div class="dash-block-head">
          <div class="dash-block-title-wrap">
            <span class="dash-block-kicker">系统状态</span>
            <h4 class="dash-block-title">运行任务</h4>
          </div>
          <span class="dash-pill ${snap.globalLiveCount > 0 ? 'busy' : 'ok'}">${snap.globalLiveCount > 0 ? `运行 ${snap.globalLiveCount}` : '全部空闲'}</span>
        </div>
        <div class="dash-block-body">${liveRows}</div>
      </section>

      <section class="dash-block">
        <div class="dash-block-head">
          <div class="dash-block-title-wrap">
            <span class="dash-block-kicker">统一审批</span>
            <h4 class="dash-block-title">待审批收件箱</h4>
          </div>
          <button type="button" class="subtle-btn" data-open-approval-inbox="1">${totalWaitingTickets > 0 ? `前往审批（${totalWaitingTickets} 单）›` : '打开收件箱 ›'}</button>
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

      ${projectBlocks}
    </div>
  </div>`;

  if (alreadyMounted && containerEl.dataset.lastGlobalDashHtml === nextHtml) {
    return;
  }
  containerEl.innerHTML = nextHtml;
  containerEl.dataset.lastGlobalDashHtml = nextHtml;
  if (alreadyMounted) {
    containerEl.scrollTop = prevScrollTop;
  }
}
