/**
 * Views layer: sole owner of project and workspace sidebar presentation.
 * Exports renderSidebar, renderProjectCard, and project membership selection helpers.
 */

import { state } from '../state/store.js';
import { resolveSessionRoleUiPolicy } from '../operators/session-role-policy-chips.js';
import {
  findProjectHubAgent,
  getAgentRoleDisplayName,
  isAuditorRole,
  isGlobalProjectId,
  isImplicitRole,
  isTechMasterRole,
} from '../operators/agent-identity.js';
import { getDaemonBaseUrl } from '../api/client.js';
import { esc, formatRoleLabel, normalizeAgentDisplayName, renderRoleChipHtml } from '../operators/task-tree.js';
import {
  computeStatusSnapshot,
  isHumanApprovalRequired,
  isLiveTaskStatus,
  resolveReviewOwnerWaitingApproval,
  selectAgentStatus,
  selectProjectStatus,
} from '../operators/status-selector.js';
import {
  isAgentRuntimeBusy,
  isTaskBlocked,
  isTaskLive,
  isTaskQueued,
  isTaskRunning,
  isTaskWaitingOrBlocked,
  isTaskStopped,
  isUserFacingAgent,
  resolveClusterRoleLabel,
  resolveSidebarChildStatusLabel,
} from '../operators/op-table.js';

function getPinnedWorkspaceSet() {
  if (!state.pinnedWorkspaceIds) {
    try {
      const raw = JSON.parse(localStorage.getItem('ha.pinnedWorkspaces') || '[]');
      state.pinnedWorkspaceIds = new Set(Array.isArray(raw) ? raw : []);
    } catch {
      state.pinnedWorkspaceIds = new Set();
    }
  }
  return state.pinnedWorkspaceIds;
}

export function renderProjectCard(scopeType, p, statusSnap, wsMeta = null) {
  const isProjSel = (state.viewMode === 'project' || (state.viewMode === 'agent' && Boolean(state.activePanel))) && state.projId === p.id;
  const isGlobal = scopeType === 'global';
  if (!state.collapsedProjIds) state.collapsedProjIds = new Set();
  const pinnedSet = getPinnedWorkspaceSet();
  const pinKey = wsMeta?.id || p.id;
  const isPinned = !isGlobal && pinnedSet.has(pinKey);
  const isHistorySel = state.viewMode === 'history' && ((isGlobal && state.historyScope?.kind === 'ceo') || (!isGlobal && state.historyScope?.kind === 'project' && state.historyScope?.projId === p.id));
  const isMemSel = state.viewMode === 'memory-approvals' && ((isGlobal && state.memoryApprovalProjId === null) || (!isGlobal && state.memoryApprovalProjId === p.id));
  const snap = statusSnap || computeStatusSnapshot(state.allTasks, state.globalProjects, state.workspaces, state.authoritativeProjection);
  const projStatus = selectProjectStatus(snap, p.id);
  const targets = projStatus.reasoningTasks;
  const projLiveCount = targets.length;
  const projWaitingCount = projStatus.waitingCount;
  const isBusyProj = projLiveCount > 0 || projWaitingCount > 0;
  // Default collapsed for ALL workspaces (including busy ones) unless explicitly expanded or pinned.
  const isExpanded = isGlobal
    || state.expandedProjIds.has(p.id)
    || (isPinned && !state.collapsedProjIds.has(p.id));
  const memCount = isGlobal
    ? Number(state.pendingMemoryTotal || 0)
    : Number(state.pendingMemoryByProject?.get?.(p.id) || 0);
  const historyBtn = isGlobal
    ? `<button type="button" class="history-row ${isHistorySel ? 'active' : ''}" data-open-history="ceo" data-proj-id="${esc(p.id)}"><span>任务历史</span></button>`
    : `<button type="button" class="history-row ${isHistorySel ? 'active' : ''}" data-open-history="project" data-proj-id="${esc(p.id)}"><span>任务历史</span></button>`;
  const memBadge = memCount > 0
    ? `<span class="proj-busy-badge waiting needs-attention" title="${memCount} 条待审批记忆">${memCount}</span>`
    : '';
  const memApprovalBtn = isGlobal
    ? `<button type="button" class="history-row ${isMemSel ? 'active' : ''} ${memCount > 0 ? 'needs-attention' : ''}" data-open-memory-approvals="global"><span>记忆中心</span>${memBadge}</button>`
    : `<button type="button" class="history-row ${isMemSel ? 'active' : ''} ${memCount > 0 ? 'needs-attention' : ''}" data-open-memory-approvals="${esc(p.id)}"><span>记忆中心</span>${memBadge}</button>`;
  const canControlLocal = !state.activeNodeId;
  const pauseState = canControlLocal ? state.liveness?.pauseState || {} : {};
  const taskStopButton = (taskId) => canControlLocal
    ? `<button type="button" class="rt-stop-btn mini" data-stop-runtime-task="${esc(taskId)}" title="停止该任务及其子任务">■</button>`
    : '';
  const pausedProjectsMap = pauseState.pausedProjects || {};
  const pausedAgentsMap = pauseState.pausedAgents || {};
  const isProjPaused = Boolean(Object.prototype.hasOwnProperty.call(pausedProjectsMap, p.id) || (isGlobal && Object.prototype.hasOwnProperty.call(pausedProjectsMap, 'global')));
  const projPauseBtn = isProjPaused
    ? `<button type="button" class="icon-mini-btn proj-pause-btn is-paused" data-toggle-project-pause="${esc(p.id)}" data-next-paused="0" title="点击恢复本项目推理（保留现场继续）" aria-label="恢复本项目推理" style="color:#fbbf24;">▶</button>`
    : `<button type="button" class="icon-mini-btn proj-pause-btn long-press-pause-btn" data-toggle-project-pause="${esc(p.id)}" data-next-paused="1" data-long-press-pause="1" data-long-press-ms="700" title="${isGlobal ? '长按 0.7 秒暂停全局/CEO 推理（防误触）' : '长按 0.7 秒暂停本项目推理（防误触）'}" aria-label="${isGlobal ? '长按暂停全局/CEO 推理' : '长按暂停本项目推理'}">⏸</button>`;
  const showTargets = projLiveCount > 1 && state.liveWorkspaceProjectId === p.id;
  const targetAttrs = ({ agentKey, taskId }) => {
    const agent = p.agents.find((a) => a.key === agentKey);
    const route = taskId && !isUserFacingAgent(agent)
      ? `data-jump-implicit-runtime="${esc(taskId)}" data-agent-key="${esc(agentKey)}"`
      : `data-select-agent="${esc(agentKey)}"`;
    return `${route} data-proj-id="${esc(p.id)}" data-scope-type="${scopeType}"`;
  };
  const liveLabel = projLiveCount === 1 ? '打开正在推理的成员' : `查看 ${projLiveCount} 个正在推理的成员`;
  const liveBadge = projLiveCount
    ? `<button type="button" class="proj-busy-badge" data-workspace-live="${esc(p.id)}" ${projLiveCount === 1 ? targetAttrs(targets[0]) : `aria-expanded="${showTargets}"`} title="${liveLabel}" aria-label="${liveLabel}"><span class="pulse-dot"></span>${projLiveCount}</button>`
    : '';
  const targetList = showTargets ? `<div class="workspace-live-list">${targets.map((target) => {
    const agent = p.agents.find((a) => a.key === target.agentKey);
    const label = [target.title, formatRoleLabel(target.subagentRole || agent?.role, Boolean(target.title))].filter(Boolean).join(' · ');
    return `<button type="button" class="workspace-live-item" ${targetAttrs(target)} title="${esc(label)}">${esc(label)}</button>`;
  }).join('')}</div>` : '';
  const otherBadge = isProjPaused
    ? '<span class="proj-busy-badge waiting" title="本项目推理已暂停（现场已保留，点击 ▶ 恢复）">已暂停</span>'
    : projWaitingCount > 0 ? `<span class="proj-busy-badge waiting" title="待审批 ${esc(projWaitingCount)}">${esc(projWaitingCount)}</span>` : '';
  const projStatusPill = `<span class="proj-status-group">${liveBadge}${otherBadge}${!isBusyProj && !isProjPaused ? '<span class="idle-dot" title="空闲"></span>' : ''}${canControlLocal ? projPauseBtn : ''}</span>`;
  const displayName = isGlobal
    ? p.name
    : (wsMeta?.name || String(p.name || p.id).replace(/\s*项目$/, ''));
  const machineTag = (!isGlobal && wsMeta?.machineId)
    ? `<span class="muted" style="font-size:10px;" title="跨机器 Workspace">@${esc(wsMeta.machineName || wsMeta.machineId)}</span>`
    : '';
  const rawMaxConc = Number(p.maxConcurrency ?? 8);
  const maxConc = Number.isFinite(rawMaxConc) ? Math.max(2, Math.round(rawMaxConc)) : 8;
  const isSerialSwarm = p.highConcurrency === false || maxConc <= 2;
  const isBerserk = !isSerialSwarm && Boolean(p.berserkMode);
  const swarmTip = isSerialSwarm
    ? `总并发 ${maxConc}（仅交互+后台编排，禁多路扇出）· 点击快速配置`
    : isBerserk
      ? `狂暴模式已开 · 总并发 ${maxConc}（允许显式多路拆 Lead 极致爆发）· 点击快速配置`
      : `Swarm 并发上限 ${maxConc}（最多 ${Math.max(1, maxConc - 1)} 路 Worker · 狂暴关）· 点击快速配置`;
  const rowSerialPillHtml = (!isGlobal && canControlLocal && (isSerialSwarm || isBerserk))
    ? `<button type="button" class="proj-concurrency-pill ${isBerserk ? 'is-berserk' : 'is-serial'} is-compact" data-edit-proj="${esc(p.id)}" title="${esc(swarmTip)}" aria-label="配置项目 Swarm 并发">${isBerserk ? `狂暴${esc(maxConc)}` : `限${esc(maxConc)}`}</button>`
    : '';
  const expandedConcPillHtml = (!isGlobal && canControlLocal)
    ? `<button type="button" class="proj-concurrency-pill${isSerialSwarm ? ' is-serial' : (isBerserk ? ' is-berserk' : '')}" data-edit-proj="${esc(p.id)}" title="${esc(swarmTip)}" aria-label="配置项目 Swarm 并发">${isSerialSwarm ? `并发 ${esc(maxConc)}` : (isBerserk ? `狂暴 ${esc(maxConc)}` : `Swarm ${esc(maxConc)}`)}</button>`
    : '';
  const projActionsHtml = !isGlobal
    ? `<span class="proj-row-right">
        <span class="proj-icon-actions">
          <button type="button" class="icon-mini-btn ws-pin-btn${isPinned ? ' is-pinned' : ''}" data-pin-workspace="${esc(pinKey)}" title="${isPinned ? '取消收藏置顶' : '收藏并置顶'}" aria-label="${isPinned ? '取消收藏置顶' : '收藏并置顶'}">${isPinned ? '★' : '☆'}</button>
          ${wsMeta?.id ? `<button type="button" class="icon-mini-btn" data-edit-ws="${esc(wsMeta.id)}" title="编辑 Workspace" aria-label="编辑 Workspace">✎</button><button type="button" class="icon-mini-btn danger-icon-btn" data-delete-ws="${esc(wsMeta.id)}" title="移除 Workspace" aria-label="移除 Workspace">×</button>` : ''}
        </span>
        ${rowSerialPillHtml}
        ${projStatusPill}
      </span>`
    : `<span class="proj-row-right">${projStatusPill}</span>`;
  const rawCwd = String(wsMeta?.cwd || p.cwd || '').trim();
  const cwdHint = (!isGlobal && isExpanded && (rawCwd || expandedConcPillHtml))
    ? `<div class="ws-meta-inline"><span class="ws-cwd-inline" title="${esc(rawCwd)}">${esc(rawCwd || '本地项目')}</span>${expandedConcPillHtml}</div>`
    : '';
  const renderSidebarRoleChildRow = (rt, fallbackAgentKey, projId, scope, fallbackRole = '') => {
    const isRun = isTaskRunning(rt);
    const isQueue = isTaskQueued(rt);
    const rtAct = state.viewMode === 'agent' && state.selectedTaskId === rt.taskId;
    const dotCls = isRun ? 'rt-dot live' : (isQueue ? 'rt-dot queued' : 'rt-dot');
    const stText = resolveSidebarChildStatusLabel(rt);
    const cleanTitle = String(rt.title || rt.taskId)
      .replace(/^\[(深度审计|记忆独立审计|记忆核对)\]\s*/, '')
      .trim();
    const targetKey = rt.agentKey || fallbackAgentKey;
    const roleChipHtml = renderRoleChipHtml(rt, { fallbackRole });
    return `<div class="implicit-rt-row-wrap">
      <button type="button" class="implicit-rt-row ${rtAct ? 'active' : ''}" data-jump-implicit-runtime="${esc(rt.taskId)}" data-agent-key="${esc(targetKey)}" data-proj-id="${esc(projId)}" data-scope-type="${scope}" title="${esc(rt.title)}">
        <div class="implicit-rt-main">
          <span class="${dotCls}"></span>
          ${roleChipHtml}
          <span class="implicit-rt-title">${esc(cleanTitle.slice(0, 14))}${cleanTitle.length > 14 ? '…' : ''}</span>
          <span class="muted">${esc(stText)}</span>
        </div>
      </button>
      ${isRun || isQueue ? taskStopButton(rt.taskId) : ''}
    </div>`;
  };
  return `
    <div class="proj-node ${isProjSel ? 'selected-proj' : ''} ${isBusyProj ? 'is-busy' : ''} ${isPinned ? 'is-pinned' : ''} ${isExpanded ? 'expanded' : 'collapsed'}" data-local-project="${esc(p.id)}">
      <div class="proj-row" data-select-proj="${esc(p.id)}" data-scope-type="${scopeType}" data-is-expanded="${isExpanded ? '1' : '0'}" title="${esc(wsMeta?.cwd || p.cwd || displayName)}">
        <span class="proj-row-title">${isGlobal ? '' : `<button type="button" class="proj-caret proj-caret-btn" data-toggle-proj-expand="${esc(p.id)}" data-is-expanded="${isExpanded ? '1' : '0'}" title="${isExpanded ? '折叠项目树' : '展开项目树'}" aria-label="${isExpanded ? '折叠项目树' : '展开项目树'}">${isExpanded ? '▾' : '▸'}</button>`}<span class="proj-row-name">${esc(displayName)}</span>${machineTag}</span>
        ${projActionsHtml}
      </div>
      ${targetList}
      ${cwdHint}
      ${isExpanded ? `
      <div class="agent-stack">
        ${(() => {
          const renderedImplicitTaskIds = new Set();
          const agentRowsHtml = p.agents.map((a) => {
          const isImplicit = isImplicitRole(a);
          const isAuditor = isAuditorRole(a);
          const isTechMaster = isTechMasterRole(a);
          const agentStatus = selectAgentStatus(snap, a);
          const isExcludedAuditorRole = (rt) => rt?.subagentRole === 'auditor';
          const projAuditorTasks = isAuditor
            ? (snap.projectTasks.get(p.id) || [])
                .filter((t) => {
                  if (!t || t.archived) return false;
                  const sameProj = isGlobal
                    ? (!t.projectId || t.projectId === p.id || isGlobalProjectId(t.projectId))
                    : (t.projectId === p.id);
                  return sameProj && (t.subagentRole === 'auditor' || t.agentKey === a.key);
                })
                .sort((x, y) => Date.parse(y.updatedAt || y.createdAt || '') - Date.parse(x.updatedAt || x.createdAt || ''))
            : [];
          const projTechMasterTasks = isTechMaster
            ? (snap.projectTasks.get(p.id) || [])
                .filter((t) => {
                  if (!t || t.archived) return false;
                  const sameProj = isGlobal
                    ? (!t.projectId || t.projectId === p.id || isGlobalProjectId(t.projectId))
                    : (t.projectId === p.id);
                  // TechMaster is a single-session user-facing agent (`isSingleSession: true`).
                  // Only nest genuine child sub-tasks (e.g. dry-run shadow workers) under its row.
                  return sameProj && Boolean(t.parentTaskId) && (t.subagentRole === 'tech_master' || t.agentKey === a.key);
                })
                .sort((x, y) => Date.parse(y.updatedAt || y.createdAt || '') - Date.parse(x.updatedAt || x.createdAt || ''))
            : [];
          const liveAuditorTasks = projAuditorTasks.filter((t) => isTaskLive(t));
          const liveTechMasterTasks = projTechMasterTasks.filter((t) => isTaskLive(t));
          const liveAgentTasks = isImplicit
            ? agentStatus.activeTasks.filter((rt) => !isExcludedAuditorRole(rt))
            : (isAuditor ? liveAuditorTasks : agentStatus.activeTasks);
          const liveRtCount = (isImplicit || isAuditor) ? liveAgentTasks.length : agentStatus.liveCount;
          const alwaysVisible = isUserFacingAgent(a);
          const isAgentSelfPaused = Object.prototype.hasOwnProperty.call(pausedAgentsMap, a.key);
          const isRoleAlive = liveAgentTasks.length > 0
            || liveRtCount > 0
            || isAgentRuntimeBusy(agentStatus.runtimeStatus);
          if (!alwaysVisible && !isRoleAlive && !isAgentSelfPaused) {
            return '';
          }
          const isAct = state.viewMode === 'agent' && state.agentKey === a.key && (!(isImplicit || isAuditor) || !state.selectedTaskId);
          // Strict Inference-Only Busy Law: consume authoritative status directly from status-selector
          // without local role-specific busy overrides.
          const rtStatus = agentStatus.runtimeStatus;
          const statusLabel = agentStatus.shortLabel;
          // Implicit Orchestrator orders live tasks in parent->child tree order (cycle-guarded).
          const orderedImplicitTasks = (() => {
            if (!isImplicit || liveAgentTasks.length === 0) return liveAgentTasks;
            const byId = new Map(liveAgentTasks.map((t) => [t.taskId, t]));
            const kidsMap = new Map();
            for (const t of liveAgentTasks) {
              const pid = t.parentTaskId && t.parentTaskId !== t.taskId && byId.has(t.parentTaskId) ? t.parentTaskId : '';
              if (!pid) continue;
              if (!kidsMap.has(pid)) kidsMap.set(pid, []);
              kidsMap.get(pid).push(t);
            }
            const visited = new Set();
            const out = [];
            const visit = (t, parentId = '') => {
              if (!t || visited.has(t.taskId)) return;
              visited.add(t.taskId);
              out.push({ task: t, parentId });
              for (const k of kidsMap.get(t.taskId) || []) {
                visit(k, t.taskId);
              }
            };
            for (const t of liveAgentTasks) {
              if (!t.parentTaskId || t.parentTaskId === t.taskId || !byId.has(t.parentTaskId)) {
                visit(t, '');
              }
            }
            for (const t of liveAgentTasks) {
              visit(t, '');
            }
            return out;
          })();
          // Implicit Orchestrator and Project Auditor render concurrent runtime / audit branches under their row.
          const nestedRts = (isImplicit && orderedImplicitTasks.length > 0)
            ? `<div class="implicit-rt-list">${orderedImplicitTasks.map(({ task: rt, parentId }) => {
                const rtAct = state.viewMode === 'agent' && state.agentKey === a.key && state.selectedTaskId === rt.taskId;
                const isRunning = isTaskRunning(rt);
                const isWaiting = isTaskWaitingOrBlocked(rt);
                const reviewOwnerWait = resolveReviewOwnerWaitingApproval(rt, state.allTasks || []);
                const needsAttention = isHumanApprovalRequired(rt) || isTaskBlocked(rt) || Boolean(reviewOwnerWait);
                const dotCls = isRunning ? 'rt-dot live' : (needsAttention ? 'rt-dot waiting' : (isWaiting ? 'rt-dot standby' : 'rt-dot queued'));
                const rtStatusText = reviewOwnerWait ? reviewOwnerWait.badgeText : resolveSidebarChildStatusLabel(rt);
                if (isImplicit && rt?.taskId) renderedImplicitTaskIds.add(rt.taskId);
                const liveTool = rt.liveStats?.currentTool;
                const liveToolLine = liveTool && typeof liveTool === 'object'
                  ? [String(liveTool.tool || liveTool.rawTool || '').trim(), String(liveTool.intent || liveTool.target || '').trim()].filter(Boolean).join(' · ')
                  : '';
                const briefRaw = reviewOwnerWait
                  ? reviewOwnerWait.hintText
                  : String(
                    liveToolLine
                      || rt.liveStats?.lastStepLabel
                      || rt.progressNote
                      || rt.checkpoint?.summary
                      || rt.directive
                      || '',
                  ).replace(/\s+/g, ' ').trim();
                const briefText = briefRaw.length > 26 ? `${briefRaw.slice(0, 26)}…` : briefRaw;
                const roleChipHtml = renderRoleChipHtml(rt, { fallbackRole: 'lead' });
                const jumpApprovalBtn = reviewOwnerWait
                  ? `<button type="button" class="subtle-btn" data-select-agent="${esc(reviewOwnerWait.ownerKey)}" data-proj-id="${esc(reviewOwnerWait.ownerProjId)}" data-scope-type="${esc(reviewOwnerWait.ownerScopeType)}" title="前往 ${esc(reviewOwnerWait.ownerLabel)} 处理审批 ${esc(reviewOwnerWait.approvalId)}" style="font-size:10px;padding:1px 5px;flex-shrink:0;">去审批 ›</button>`
                  : '';
                const subCls = parentId ? ' is-subagent' : '';
                const parentAttr = parentId ? ` data-parent-task-id="${esc(parentId)}"` : '';
                return `<div class="implicit-rt-row-wrap${subCls}"${parentAttr}>
                  <button type="button" class="implicit-rt-row ${rtAct ? 'active' : ''}" data-jump-implicit-runtime="${esc(rt.taskId)}" data-agent-key="${esc(a.key)}" data-proj-id="${esc(p.id)}" data-scope-type="${scopeType}" title="${esc(rt.title)} — ${esc(briefRaw)}">
                    <div class="implicit-rt-main">
                      <span class="${dotCls}"></span>
                      ${roleChipHtml}
                      <span class="implicit-rt-title">${esc((rt.title || rt.taskId).slice(0, 14))}${(rt.title || '').length > 14 ? '…' : ''}</span>
                      <span class="muted">${esc(rtStatusText)}</span>
                    </div>
                    ${briefText ? `<div class="implicit-rt-brief">${esc(briefText)}</div>` : ''}
                  </button>
                  ${jumpApprovalBtn}
                  ${taskStopButton(rt.taskId)}
                </div>`;
              }).join('')}</div>`
            : ((isAuditor && liveAuditorTasks.length > 0)
              ? `<div class="implicit-rt-list">${liveAuditorTasks
                  .map((rt) => renderSidebarRoleChildRow(rt, a.key, p.id, scopeType, 'auditor'))
                  .join('')}</div>`
              : ((isTechMaster && liveTechMasterTasks.length > 0)
                ? `<div class="implicit-rt-list">${liveTechMasterTasks
                    .map((rt) => renderSidebarRoleChildRow(rt, a.key, p.id, scopeType, 'tech_master'))
                    .join('')}</div>`
                : ''));
          const isAgentEffectivelyPaused = isProjPaused || isAgentSelfPaused;
          const statusBadge = isAgentEffectivelyPaused
            ? '<span class="rt-badge-toggle rt-badge-waiting" style="cursor:default;pointer-events:none;color:#fbbf24;border-color:rgba(251,191,36,0.45);">已暂停</span>'
            : `<span class="rt-badge-toggle rt-badge-${esc(rtStatus)}" style="cursor:default;pointer-events:none;">${esc(statusLabel)}</span>`;
          // Per-Agent pause buttons are removed to prevent accidental misclicks; only Project
          // and Global/CEO headers expose pause controls (requiring long-press), while any
          // legacy self-paused agent retains a single-tap `▶` recovery control.
          const showAgentPauseToggle = isAgentSelfPaused;
          const agentPauseBtn = showAgentPauseToggle
            ? `<button type="button" class="icon-mini-btn is-paused" data-toggle-agent-pause="${esc(a.key)}" data-next-paused="0" title="恢复 ${esc(a.name)} 推理" style="margin-left:2px;color:#fbbf24;">▶</button>`
            : '';
          const agentStopBtn = (liveRtCount > 0 || liveAgentTasks.length > 0)
            ? `<button type="button" class="rt-stop-btn" data-stop-agent="${esc(a.key)}" title="停止 ${esc(a.name)} 及其全部子 Agent 推理">■ 停</button>`
            : '';
          const sessionPolicy = resolveSessionRoleUiPolicy(a);
          
          let sessionSubListHtml = '';
          if (sessionPolicy?.showSessionStrip) {
            const rawSess = (state.sessionsByAgent instanceof Map ? state.sessionsByAgent.get(a.key) : null) || [];
            const activeSessList = rawSess.length > 0
              ? rawSess.filter((s) => !s.archived)
              : [{ sessionId: 'main', title: '主会话', isMain: true, isSubSession: false, hasLiveTask: false }];
            const curSid = state.agentKey === a.key ? String(state.activeSessionId || 'main') : '';
            const createKind = sessionPolicy.createKind;
            const createText = sessionPolicy.createLabel;
            const rowsHtml = activeSessList.slice(0, 12).map((s) => {
              const sid = String(s.sessionId || 'main');
              const rowAct = state.viewMode === 'agent' && state.agentKey === a.key && !state.selectedTaskId && sid === curSid;
              const label = s.isMain ? (sessionPolicy.isSingleMain ? '主会话' : (s.title || '主会话')) : (s.title || sid);
              const dotCls = s.hasLiveTask ? 'rt-dot live' : 'rt-dot';
              const canArchive = !(sessionPolicy.isSingleMain && s.isMain);
              const archBtn = canArchive
                ? `<button type="button" class="sidebar-session-archive" data-archive-session="${esc(sid)}" data-agent-key="${esc(a.key)}" title="归档会话" aria-label="归档会话">×</button>`
                : '';
              return `<div class="sidebar-session-row-wrap">
                <button type="button" class="sidebar-session-row${rowAct ? ' active' : ''}" data-select-session="${esc(sid)}" data-agent-key="${esc(a.key)}" data-proj-id="${esc(p.id)}" data-scope-type="${scopeType}" title="${esc(s.lastMessagePreview || label)}">
                  <span class="${dotCls}"></span>
                  <span class="sidebar-session-title">${esc(label)}</span>
                </button>${archBtn}
              </div>`;
            }).join('');
            sessionSubListHtml = `<div class="sidebar-session-list">${rowsHtml}<button type="button" class="sidebar-session-create" data-create-session="${esc(a.key)}" data-session-kind="${createKind}" data-proj-id="${esc(p.id)}" data-scope-type="${scopeType}">${createText}</button></div>`;
          }
          return `<div class="agent-row-wrap">
            <button type="button" class="agent-row live ${isAct ? 'active' : ''}" data-select-agent="${esc(a.key)}" data-proj-id="${esc(p.id)}" data-scope-type="${scopeType}">
              <span>${esc(normalizeAgentDisplayName(a.name, a.role))}</span>
            </button>
            ${statusBadge}
            ${canControlLocal ? agentPauseBtn + agentStopBtn : ''}
          </div>${sessionSubListHtml}${nestedRts}`;
        }).join('');
          const allProjTasks = (snap.projectTasks.get(p.id) || [])
            .filter((t) => {
              if (!t || t.archived) return false;
              return isGlobal
                ? (!t.projectId || t.projectId === p.id || isGlobalProjectId(t.projectId))
                : (t.projectId === p.id);
            });
          const renderPeerRoleGroup = (roleName, displayLabel, matcher) => {
            const matched = allProjTasks
              .filter(matcher)
              .sort((a, b) => Date.parse(b.updatedAt || b.createdAt || '') - Date.parse(a.updatedAt || a.createdAt || ''));
            const liveList = matched.filter((t) => isTaskLive(t));
            if (liveList.length === 0) return '';
            const rowsHtml = liveList
              .map((rt) => renderSidebarRoleChildRow(rt, `${p.id}:${roleName}`, p.id, scopeType, roleName))
              .join('');
            const badgeCls = 'rt-badge-busy';
            const badgeText = `并发 (${liveList.length})`;
            return `<div class="agent-row-wrap">
              <div class="agent-row live" style="cursor:default;">
                <span>${esc(displayLabel)}</span>
              </div>
              <span class="rt-badge-toggle ${badgeCls}" style="pointer-events:none;">${esc(badgeText)}</span>
            </div><div class="implicit-rt-list">${rowsHtml}</div>`;
          };
          const reviewerGroup = renderPeerRoleGroup(
            'reviewer',
            getAgentRoleDisplayName('reviewer') || '独立 Reviewer',
            (t) => t.subagentRole === 'reviewer' && !renderedImplicitTaskIds.has(t.taskId),
          );
          const hasAuditorAgent = (p.agents || []).some((a) => isAuditorRole(a));
          const auditorGroup = hasAuditorAgent
            ? ''
            : renderPeerRoleGroup(
                'auditor',
                getAgentRoleDisplayName('auditor') || '深度审计 Auditor',
                (t) => t.subagentRole === 'auditor',
              );
          const hasTechMasterAgent = (p.agents || []).some((a) => isTechMasterRole(a));
          const techMasterGroup = hasTechMasterAgent
            ? ''
            : renderPeerRoleGroup(
                'tech_master',
                getAgentRoleDisplayName('tech_master') || '技术大师 TechMaster',
                (t) => t.subagentRole === 'tech_master',
              );
          return agentRowsHtml + reviewerGroup + auditorGroup + techMasterGroup;
        })()}
        ${historyBtn}
        ${memApprovalBtn}
      </div>` : ''}
    </div>
  `;
}

export function renderSidebar(globalProjListEl, workspaceTreeEl) {
  const focusedStatus = computeStatusSnapshot(state.allTasks, state.globalProjects, state.workspaces, state.authoritativeProjection);
  const statusSnap = state.activeNodeId
    ? computeStatusSnapshot(state.localSidebarSnapshot?.activeTasks, state.localGlobalProjects, state.localWorkspaces, state.localSidebarSnapshot?.projection)
    : focusedStatus;
  const globalLiveCount = statusSnap.globalLiveCount;
  const remoteNodes = (Array.isArray(state.clusterNodes) ? state.clusterNodes : [])
    .filter((n) => !n.isSelf && (n.hasHumanAgent === true || Boolean(n.daemonVersion)));
  let remoteActiveProjects = 0;
  for (const rn of remoteNodes) {
    const rProjs = Array.isArray(rn.projects) ? rn.projects : [];
    const busyProjs = rProjs.filter((rp) => Number(rp?.liveTasks || 0) > 0).length;
    if (busyProjs > 0) {
      remoteActiveProjects += busyProjs;
    } else if (Number(rn.liveTasks || 0) > 0) {
      remoteActiveProjects += 1;
    }
  }
  const activeProjectCount = statusSnap.activeProjectCount + remoteActiveProjects;
  const globalBlockedCount = focusedStatus.globalWaitingCount;
  const isDashSel = state.viewMode === 'global-dashboard';
  const isStatsSel = state.viewMode === 'usage-stats';
  const isRemoteMonSel = state.viewMode === 'remote-monitor';
  const isInboxSel = state.viewMode === 'approval-inbox';
  const inboxCard = `
    <div class="proj-node ${isInboxSel ? 'selected-proj' : ''} ${globalBlockedCount > 0 ? 'needs-attention' : ''}" style="margin-top:6px;">
      <button type="button" class="history-row ${isInboxSel ? 'active' : ''} ${globalBlockedCount > 0 ? 'needs-attention' : ''}" data-open-approval-inbox="1">
        <span><strong>审批收件箱</strong></span>
        ${globalBlockedCount > 0 ? `<span class="proj-busy-badge waiting">${globalBlockedCount}</span>` : ''}
      </button>
    </div>
  `;
  const dashCard = `
    <div class="proj-node ${isDashSel ? 'selected-proj' : ''}" style="margin-top:6px;">
      <button type="button" class="history-row ${isDashSel ? 'active' : ''}" data-open-global-dashboard="1">
        <span><strong>全局 Dashboard</strong></span>
        ${activeProjectCount > 0 ? `<span class="proj-busy-badge" title="当前有 ${activeProjectCount} 个项目正在活跃推理（共 ${globalLiveCount} 个任务）"><span class="pulse-dot"></span>${activeProjectCount}</span>` : ''}
      </button>
    </div>
    <div class="proj-node ${isStatsSel ? 'selected-proj' : ''}" style="margin-top:6px;">
      <button type="button" class="history-row ${isStatsSel ? 'active' : ''}" data-open-usage-stats="1">
        <span><strong>监控与用量</strong></span>
      </button>
    </div>
    <div class="proj-node ${isRemoteMonSel ? 'selected-proj' : ''}" style="margin-top:6px;">
      <button type="button" class="history-row ${isRemoteMonSel ? 'active' : ''}" data-open-remote-monitor="1">
        <span><strong>远程节点监控</strong></span>
      </button>
    </div>
  `;
  const zt = state.ztermInfo || null;
  const ztLoading = zt === null;
  const ztLoggedIn = Boolean(zt?.loggedIn);
  const ztMachines = (Array.isArray(zt?.machines) ? zt.machines : []).filter((m) => m.hasHumanAgent);
  const ztOnlineCnt = ztMachines.filter((m) => m.online).length;
  const clusterRoleText = resolveClusterRoleLabel(state.clusterStatus?.role, { emptyOnUnknown: true });
  const acctDotCls = ztLoggedIn ? 'ok' : ((ztLoading || zt?.daemonAvailable) ? 'warn' : 'off');
  const acctTitleText = ztLoggedIn
    ? esc(zt?.user?.username || '已登录账号')
    : (ztLoading ? '同步账号状态中…' : '账号未登录');
  const acctSubText = ztLoggedIn
    ? `跨机在线 ${ztOnlineCnt}/${ztMachines.length}`
    : (ztLoading ? '正在连接节点…' : (zt?.daemonAvailable ? '点击登录跨机互联' : 'Daemon 未连接'));
  const accountCard = `
    <div class="account-entry-card ${ztLoggedIn ? 'logged-in' : ''}">
      <div class="account-entry-info">
        <span class="acct-dot ${acctDotCls}"></span>
        <div class="account-entry-text">
          <div class="account-entry-title">${acctTitleText}${clusterRoleText ? ` · ${esc(clusterRoleText)}` : ''}</div>
          <div class="muted" style="font-size:10px;">${acctSubText}</div>
        </div>
      </div>
      <button type="button" class="subtle-btn" data-open-settings-modal="account" style="white-space:nowrap;">${ztLoggedIn ? '账号' : (ztLoading ? '账号' : '登录')}</button>
    </div>
  `;
  const globalStoppedCount = (Array.isArray(state.tasks) ? state.tasks : [])
    .filter((t) => {
      const s = t?.snapshot || {};
      return !s.archived && s.stage !== 'closed' && isTaskStopped(s);
    }).length;
  // stop_all and resume_all are operations on the focused route only.
  const reasoningProjects = [...focusedStatus.projectReasoning.values()].filter((targets) => targets.length).length;
  const canStopAll = reasoningProjects > 0 || focusedStatus.globalLiveCount > 0;
  const controlScope = state.activeNodeId ? '当前远端' : '本机';
  const brakePanel = (canStopAll || globalStoppedCount > 0)
    ? `
      <div class="agent-stop-panel ${canStopAll ? 'has-live' : ''}">
        <div class="agent-stop-panel-meta" style="gap:6px;flex-wrap:wrap;">
          <span class="agent-stop-title">${controlScope} · ${reasoningProjects > 0 ? `<span class="pulse-dot"></span>活跃推理 ${reasoningProjects} 项目` : globalStoppedCount ? `已暂停推理 ${globalStoppedCount}` : `在途任务 ${focusedStatus.globalLiveCount}`}</span>
          <div style="display:flex;align-items:center;gap:4px;">
            ${globalStoppedCount > 0 ? `<button type="button" class="subtle-btn" data-resume-all="1" title="从上次暂停位置原地恢复${controlScope}全部推理" style="font-size:11px;padding:2px 7px;color:#34d399;border-color:rgba(52,211,153,0.45);">▶ 全部恢复</button>` : ''}
            ${canStopAll ? `<button type="button" class="brake-all-btn compact hot long-press-pause-btn" data-emergency-stop-all="1" data-long-press-pause="1" data-long-press-ms="700" title="长按 0.7 秒暂停${controlScope}全部推理（防误触，保留现场可原地恢复）" aria-label="长按暂停全部推理">■ 长按全部停止</button>` : ''}
          </div>
        </div>
      </div>
    `
    : '';
  const localGlobalProjs = state.activeNodeId ? state.localGlobalProjects : state.globalProjects;
  const localWorkspaces = (state.activeNodeId && Array.isArray(state.localWorkspaces))
    ? state.localWorkspaces
    : state.workspaces;
  const activeRemoteBase = getDaemonBaseUrl();
  const activeRemoteBanner = (state.activeNodeId || activeRemoteBase)
    ? `<div class="proj-node" style="margin-top:6px;padding:5px 8px;display:flex;align-items:center;justify-content:space-between;gap:6px;">
        <span class="muted" style="font-size:10.5px;">当前焦点：${esc(state.activeNodeId || activeRemoteBase)}</span>
        <button type="button" class="subtle-btn" data-reset-daemon-node="1" style="font-size:10px;padding:1px 6px;">返回本机</button>
      </div>`
    : '';
  const nextGlobalHtml = accountCard + activeRemoteBanner + brakePanel + localGlobalProjs.map((p) => renderProjectCard('global', p, statusSnap)).join('') + inboxCard + dashCard;
  if (globalProjListEl.dataset.lastHtml !== nextGlobalHtml) {
    globalProjListEl.dataset.lastHtml = nextGlobalHtml;
    globalProjListEl.innerHTML = nextGlobalHtml;
  }
  const remoteNodeIds = new Set(remoteNodes.map((n) => n.nodeId));
  const visibleLocalWorkspaces = localWorkspaces.filter(
    (ws) => !ws.machineId || !remoteNodeIds.has(ws.machineId),
  );
  const pinnedSet = getPinnedWorkspaceSet();
  const flatWorkspaceItems = [];
  for (const ws of visibleLocalWorkspaces) {
    const projs = Array.isArray(ws.projects) ? ws.projects : [];
    for (let idx = 0; idx < projs.length; idx += 1) {
      const p = projs[idx];
      const st = selectProjectStatus(statusSnap, p.id);
      const pinKey = idx === 0 ? ws.id : p.id;
      const isPinned = pinnedSet.has(pinKey);
      const activeScore = st.reasoningTasks.length * 10 + st.waitingCount;
      const hasTasks = activeScore > 0;
      flatWorkspaceItems.push({
        ws,
        p,
        pinKey,
        isPinned,
        hasTasks,
        activeScore,
        displayName: idx === 0 ? ws.name : String(p.name || p.id).replace(/\s*项目$/, ''),
      });
    }
  }
  flatWorkspaceItems.sort((a, b) => {
    if (a.isPinned !== b.isPinned) return a.isPinned ? -1 : 1;
    if (a.hasTasks !== b.hasTasks) return a.hasTasks ? -1 : 1;
    if (a.activeScore !== b.activeScore) return b.activeScore - a.activeScore;
    return String(a.displayName || '').localeCompare(String(b.displayName || ''));
  });
  const localWsHtml = `<div class="proj-list ws-flat-list">
    ${flatWorkspaceItems.map((it) => renderProjectCard('workspace', it.p, statusSnap, {
      id: it.ws.id,
      name: it.displayName,
      cwd: it.ws.cwd,
      machineId: it.ws.machineId,
      machineName: it.ws.machineName,
    })).join('')}
  </div>`;

  if (!state.collapsedRemoteNodes) state.collapsedRemoteNodes = new Set();

  const remoteNodesHtml = remoteNodes.map((n) => {
    const snap = state.remoteNodeSnapshots?.[n.nodeId] || null;
    const snapAgents = [
      ...(Array.isArray(snap?.globalProjects) ? snap.globalProjects : []),
      ...(Array.isArray(snap?.workspaces) ? snap.workspaces.flatMap((w) => w.projects || []) : []),
    ].flatMap((p) => p.agents || []);
    const snapLiveCount = snapAgents.reduce(
      (acc, a) => acc + (isAgentRuntimeBusy(a?.runtimeStatus) ? Math.max(1, Number(a?.liveTaskCount || 1)) : 0),
      0,
    );
    const snapWaitCount = snapAgents.filter((a) => isTaskWaitingOrBlocked(a?.runtimeStatus)).length;
    const remoteLiveCount = Math.max(Number(n.liveTasks || 0), snapLiveCount);
    const remoteWaitingCount = Math.max(Number(n.waitingTasks || 0), snapWaitCount);

    // Default collapsed unless active or explicitly expanded by user
    const isExp = state.activeNodeId === n.nodeId
      || state.expandedRemoteNodes?.has(n.nodeId);
    const isActiveNode = state.activeNodeId === n.nodeId;
    const rawLabel = n.nickname || n.displayName || n.nodeId;
    const nodeLabel = String(rawLabel).split('|')[0].trim() || n.nodeId;
    const modeLabel = n.connectionMode === 'direct' ? '直连' : '隧道';
    const remoteStatusPill = !n.online
      ? '<span class="rt-badge-offline" style="font-size:10px;" title="离线">离线</span>'
      : (remoteLiveCount > 0 && remoteWaitingCount > 0
        ? `<span class="proj-busy-badge" title="运行中 ${esc(remoteLiveCount)} · 待审 ${esc(remoteWaitingCount)}"><span class="pulse-dot"></span>${esc(remoteLiveCount)} · ${esc(remoteWaitingCount)}</span>`
        : (remoteLiveCount > 0
          ? `<span class="proj-busy-badge" title="运行中 ${esc(remoteLiveCount)}"><span class="pulse-dot"></span>${esc(remoteLiveCount)}</span>`
          : (remoteWaitingCount > 0
            ? `<span class="proj-busy-badge waiting" title="待审批 ${esc(remoteWaitingCount)}">${esc(remoteWaitingCount)}</span>`
            : '<span class="rt-badge-idle" style="font-size:10px;" title="在线空闲">空闲</span>')));
    let innerHtml = '';
    if (isExp) {
      if (snap?.loading) {
        innerHtml = '<div class="muted" style="font-size:11px;padding:4px 8px;">正在加载远端目录...</div>';
      } else if (snap?.error) {
        innerHtml = `<div class="muted" style="font-size:11px;padding:4px 8px;">连接失败：${esc(snap.error)}</div>`;
      } else {
        const rGlobals = Array.isArray(snap?.globalProjects) ? snap.globalProjects : [];
        const rWs = Array.isArray(snap?.workspaces) ? snap.workspaces : [];
        const rTasks = (Array.isArray(snap?.tasks) ? snap.tasks : []).map((t) => t?.snapshot || t).filter(Boolean);
        if (!state.collapsedRemoteAgents) state.collapsedRemoteAgents = new Set();
        const liveTasksForRemoteAgent = (agentKey) => rTasks.filter((t) => {
          if (t.archived || t.stage === 'closed') return false;
          if (!isTaskLive(t)) return false;
          return t.agentKey === agentKey;
        });
        const formatRemoteAgentBadge = (a) => {
          const rawStatus = String(a?.runtimeStatus || (a?.live ? 'idle' : 'offline')).toLowerCase();
          const REMOTE_AGENT_BADGE_TABLE = {
            busy:    { cls: 'busy',    label: '忙碌' },
            waiting: { cls: 'waiting', label: '待审' },
            blocked: { cls: 'waiting', label: '待审' },
            offline: { cls: 'offline', label: '离线' },
            idle:    { cls: 'idle',    label: '空闲' },
          };
          return REMOTE_AGENT_BADGE_TABLE[rawStatus] || REMOTE_AGENT_BADGE_TABLE.idle;
        };
        const renderRemoteAgentWithTasks = (a, projId, scopeType) => {
          const agentTasks = liveTasksForRemoteAgent(a.key);
          const badge = formatRemoteAgentBadge(a);
          const toggleKey = `${n.nodeId}::${a.key}`;
          const hasChildren = agentTasks.length > 0;
          const isAgentExp = hasChildren && !state.collapsedRemoteAgents.has(toggleKey);
          const caretBtn = hasChildren
            ? `<button type="button" class="subtle-btn" data-toggle-remote-agent="${esc(toggleKey)}" title="展开/折叠任务列表" style="padding:0 4px;font-size:10px;min-width:16px;">${isAgentExp ? '▾' : '▸'}</button>`
            : '';
          const nestedHtml = isAgentExp
            ? `<div class="implicit-rt-list">${agentTasks.map((rt) => {
                const rtAct = isActiveNode && state.agentKey === a.key && state.selectedTaskId === rt.taskId;
                const isRunning = isTaskRunning(rt);
                const isWaiting = isTaskWaitingOrBlocked(rt);
                const needsAttention = isHumanApprovalRequired(rt) || isTaskBlocked(rt);
                const dotCls = isRunning ? 'rt-dot live' : (needsAttention ? 'rt-dot waiting' : (isWaiting ? 'rt-dot standby' : 'rt-dot queued'));
                const rtStatusText = resolveSidebarChildStatusLabel(rt);
                const roleChipHtml = renderRoleChipHtml(rt, { fallbackRole: a.role || '' });
                const titleText = String(rt.title || rt.taskId);
                return `<div class="implicit-rt-row-wrap">
                  <button type="button" class="implicit-rt-row ${rtAct ? 'active' : ''}" data-jump-remote-task="${esc(rt.taskId)}" data-remote-node-id="${esc(n.nodeId)}" data-agent-key="${esc(a.key)}" data-remote-proj-id="${esc(projId)}" data-scope-type="${esc(scopeType)}" title="${esc(titleText)}">
                    <div class="implicit-rt-main">
                      <span class="${dotCls}"></span>
                      ${roleChipHtml}
                      <span class="implicit-rt-title">${esc(titleText.slice(0, 14))}${titleText.length > 14 ? '…' : ''}</span>
                      <span class="muted">${esc(rtStatusText)}</span>
                    </div>
                  </button>
                </div>`;
              }).join('')}</div>`
            : '';
          return `<div class="agent-row-wrap" style="align-items:center;">
            ${caretBtn}
            <button type="button" class="agent-row live ${isActiveNode && state.agentKey === a.key && !state.selectedTaskId ? 'active' : ''}" data-select-remote-agent="${esc(a.key)}" data-remote-node-id="${esc(n.nodeId)}" data-remote-proj-id="${esc(projId)}" data-scope-type="${esc(scopeType)}" style="flex:1;">
              <span>${esc(a.name || 'CEO')}</span>
              <span class="rt-badge-${esc(badge.cls)}">${esc(badge.label)}</span>
            </button>
          </div>${nestedHtml}`;
        };
        const staleWarnHtml = snap?.staleError
          ? `<div class="muted" style="font-size:10px;padding:2px 6px;color:#fbbf24;">刷新失败（显示缓存）：${esc(snap.staleError)}</div>`
          : '';
        const ceoBtn = rGlobals.map((gp) => (gp.agents || []).map((a) => renderRemoteAgentWithTasks(a, gp.id, 'global')).join('')).join('')
          || `<button type="button" class="agent-row live" data-select-remote-agent="" data-remote-node-id="${esc(n.nodeId)}" data-remote-proj-id="" data-scope-type="global"><span>CEO / 总控</span><span class="muted" style="font-size:10px;">进入</span></button>`;
        const rWsHtml = rWs.length > 0
          ? rWs.map((w) => `
            <div style="margin-top:6px;padding-left:8px;border-left:1px solid var(--border);">
              <div class="ws-head" style="margin-bottom:2px;">
                <span class="ws-name" style="font-size:11.5px;">${esc(w.name)}</span>
                <span style="display:inline-flex;align-items:center;gap:3px;">
                  <button type="button" class="subtle-btn" data-add-remote-proj="${esc(w.id)}" data-remote-node-id="${esc(n.nodeId)}" style="font-size:10px;padding:0 5px;">+ 项目</button>
                  <button type="button" class="subtle-btn danger-btn" data-delete-remote-ws="${esc(w.id)}" data-remote-node-id="${esc(n.nodeId)}" data-remote-ws-name="${esc(w.name)}" data-remote-ws-cwd="${esc(w.cwd || '')}" title="移除该远端 Workspace" style="font-size:10px;padding:0 5px;">移除</button>
                </span>
              </div>
              <div class="ws-cwd" style="font-size:10px;">${esc(w.cwd)}</div>
              ${(w.projects || []).map((p) => `
                <div class="proj-node ${isActiveNode && state.projId === p.id && Boolean(state.activePanel) ? 'selected-proj' : ''}" style="margin-top:4px;padding:4px 6px;">
                  <button type="button" class="proj-row remote-proj-row" data-select-remote-proj="${esc(p.id)}" data-remote-node-id="${esc(n.nodeId)}" data-remote-explicit-key="${esc(findProjectHubAgent(p)?.key || '')}" style="width:100%;background:none;border:none;color:inherit;text-align:left;cursor:pointer;padding:2px 0;font-size:11.5px;font-weight:600;margin-bottom:2px;">${esc(p.name)}</button>
                  ${(p.agents || []).map((a) => renderRemoteAgentWithTasks(a, p.id, 'workspace')).join('')}
                </div>
              `).join('')}
            </div>
          `).join('')
          : '<div class="muted" style="font-size:10.5px;padding:4px 6px;">暂无远端 Workspace，点击上方 + Workspace 创建</div>';
        innerHtml = `<div style="margin-top:6px;display:flex;flex-direction:column;gap:4px;">${staleWarnHtml}${ceoBtn}${rWsHtml}</div>`;
      }
    }
    return `
      <div class="ws-block ${isActiveNode ? 'selected-proj' : ''}" style="margin-top:8px;">
        <div class="ws-head">
          <button type="button" class="subtle-btn" data-toggle-remote-node="${esc(n.nodeId)}" style="display:inline-flex;align-items:center;gap:5px;padding:1px 4px;font-weight:600;">
            <span>${isExp ? '▾' : '▸'}</span>
            <span class="acct-dot ${n.online ? 'ok' : 'off'}" style="width:6px;height:6px;"></span>
            <span>${esc(nodeLabel)}</span>
            <span class="muted" style="font-size:10px;">${esc(modeLabel)}</span>
            ${remoteStatusPill}
          </button>
          <span style="display:inline-flex;align-items:center;gap:4px;">
            <button type="button" class="subtle-btn" data-edit-node-nickname="${esc(n.nodeId)}" data-current-nickname="${esc(n.nickname || '')}" title="设置机器别名" style="font-size:10px;padding:1px 5px;">改名</button>
            <button type="button" class="subtle-btn" data-add-remote-ws="${esc(n.nodeId)}" title="在该远端机器上创建 Workspace" style="font-size:10px;padding:1px 5px;">+ Workspace</button>
          </span>
        </div>
        ${innerHtml}
      </div>
    `;
  }).join('');

  const nextWsHtml = localWsHtml + remoteNodesHtml;
  if (workspaceTreeEl.dataset.lastHtml !== nextWsHtml) {
    workspaceTreeEl.dataset.lastHtml = nextWsHtml;
    workspaceTreeEl.innerHTML = nextWsHtml;
  }
}
