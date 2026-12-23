/**
 * Components layer: live delegated-subtask & ticket progress feed for Explicit/CEO Session `.live-zone`.
 * Renders each subagent under an active root task as its own independent live card showing:
 *   1. Structured tool steps (action + intent + target file/object) without needing expansion.
 *   2. Milestone state (`problem` -> `active` -> `handoff` -> `completed`), summary & handoff label.
 *   3. Server-governed Option B ask/instruct actions and quick operations.
 * Excludes finished/closed root trees (clearing the entire root group once settled).
 */

import { LIVE_DELEGATED_ACTION_TABLE } from '../operators/ui-route-table.js';
import { parseAgentKeyIdentity } from '../operators/agent-identity.js';
import { renderTaskExecutionStatsBarHtml } from '../operators/task-stats-format.js';
import { formatDurationMs } from '../operators/task-tree.js';
import {
  cleanTaskDisplayTitle,
  esc,
  formatOwnerLabel,
  normalizeText,
  renderRoleChipHtml,
  resolveRootTaskId,
} from '../operators/task-tree.js';
import {
  isTaskActiveRun,
  isTaskBlocked,
  isTaskFailed,
  isTaskReadyForReview,
  isTaskRunningBackgroundWork,
  isTaskRuntimeBusy,
  isTaskSucceeded,
  isTaskTerminal,
  renderOpButtons,
  resolveTaskStatusMeta,
} from '../operators/op-table.js';
import {
  isDesignMemberTask,
  isMemoryBackgroundTask,
} from '../operators/status-selector.js';
import {
  renderLastActivityIsoSpanHtml,
  resolveActivityTimerMode,
  resolveOwnTaskLastActivityAt,
  resolveTaskLastActivityAt,
} from '../operators/task-activity.js';

const COMPLETED_INLINE_LIMIT = 3;

function isLiveDelegatedCandidate(t) {
  if (!t || !t.taskId || t.archived) return false;
  if (t.stage === 'closed') return false;
  if (isDesignMemberTask(t) || isMemoryBackgroundTask(t)) return false;
  if (isTaskTerminal(t)) return false;
  return isTaskActiveRun(t) || isTaskRunningBackgroundWork(t) || isTaskReadyForReview(t) || isTaskBlocked(t)
    || Number(t.treeLiveDescendantCount || 0) > 0
    || String(t.treeEffectiveStatus || '').toLowerCase() === 'running'
    || Boolean(t.error?.message);
}

function isMechanicalProgressText(raw) {
  const s = String(raw || '').trim();
  if (!s) return true;
  return s.startsWith('子任务 task-')
    || s.startsWith('完成工具：')
    || s.startsWith('完成工具:')
    || s.startsWith('执行工具：')
    || s.startsWith('执行工具:')
    || s.startsWith('等待模型推理');
}

// @table:ui object=LiveToolPhase kind=live_tool_phase_meta module=live_delegated_feed
export const LIVE_TOOL_PHASE_TABLE = [
  { id: 'running', rowCls: 'is-running', icon: '⋯' },
  { id: 'failed', rowCls: 'is-failed', icon: '✗' },
  { id: 'ok', rowCls: 'is-ok', icon: '✓' },
];

export function resolveLiveToolPhaseMeta(phase) {
  const key = String(phase || 'ok').trim().toLowerCase();
  return LIVE_TOOL_PHASE_TABLE.find((row) => row.id === key)
    || LIVE_TOOL_PHASE_TABLE.find((row) => row.id === 'ok');
}

// @table:ui object=LiveMilestoneKind kind=live_milestone_kind_meta module=live_delegated_feed
export const LIVE_MILESTONE_KIND_TABLE = [
  {
    id: 'problem',
    priority: 0,
    badgeCls: 'badge-failed',
    tagLabel: '阶段进展',
    handoffTo: '',
    headlineFallback: '执行中',
  },
  {
    id: 'active',
    priority: 1,
    badgeCls: 'badge-pending',
    tagLabel: '阶段进展',
    handoffTo: '',
    headlineFallback: '执行中',
  },
  {
    id: 'handoff',
    priority: 2,
    badgeCls: 'badge-waiting',
    tagLabel: '交接状态',
    handoffTo: '已交接等待验收',
    headlineFallback: '执行中',
  },
  {
    id: 'completed',
    priority: 3,
    badgeCls: 'badge-succeeded',
    tagLabel: '里程碑',
    handoffTo: '结果已交回上级',
    headlineFallback: '已完成',
  },
];

// @table:ui object=LiveMilestoneKindSelect kind=live_milestone_kind_select module=live_delegated_feed
export const LIVE_MILESTONE_KIND_SELECT_TABLE = [
  {
    id: 'problem',
    when: ({ hasProblem }) => Boolean(hasProblem),
  },
  {
    id: 'handoff',
    when: ({ readyForReview, deliveryOutcome }) => Boolean(readyForReview)
      || deliveryOutcome === 'executed_pending_review'
      || deliveryOutcome === 'handed_off',
  },
  {
    id: 'completed',
    when: ({ terminal, succeeded }) => Boolean(terminal || succeeded),
  },
  {
    id: 'active',
    when: () => true,
  },
];

export function resolveLiveMilestoneKindMeta(kind) {
  const key = String(kind || 'active').trim().toLowerCase();
  return LIVE_MILESTONE_KIND_TABLE.find((row) => row.id === key)
    || LIVE_MILESTONE_KIND_TABLE.find((row) => row.id === 'active');
}

function resolveFallbackMilestone(task) {
  if (!task) return null;
  if (task.milestone && typeof task.milestone === 'object') {
    return task.milestone;
  }
  const hasProblem = isTaskFailed(task) || isTaskBlocked(task)
    || Boolean(task.stallDiagnosis?.suspected)
    || Boolean(task.error?.message)
    || Boolean(task.pendingApproval?.reason)
    || Boolean(task.pendingAsk?.question)
    || Boolean(task.waitingQuestion)
    || task.stage === 'waiting_user';
  const ckptSum = normalizeText(
    task.checkpoint?.summary
    || task.checkpoint?.compressed?.result
    || task.checkpoint?.compressed?.process
    || '',
  );
  const rawNote = normalizeText(task.progressNote || '');
  const nonMechNote = !isMechanicalProgressText(rawNote) ? rawNote : '';
  const problemReason = hasProblem
    ? normalizeText(
        task.pendingApproval?.reason
        || task.managerRejectionReason
        || task.error?.message
        || task.waitingQuestion
        || task.stallDiagnosis?.stuckStep
        || '',
      )
    : '';
  const proseArr = Array.isArray(task.proseUpdates) ? task.proseUpdates : [];
  const latestProse = proseArr.length > 0 ? normalizeText(proseArr[proseArr.length - 1]?.text || '') : '';
  const stepLabel = normalizeText(task.liveStats?.lastStepLabel || '');
  const kindFacts = {
    hasProblem,
    readyForReview: isTaskReadyForReview(task),
    deliveryOutcome: task.deliveryOutcome,
    terminal: isTaskTerminal(task),
    succeeded: isTaskSucceeded(task),
  };
  const kind = LIVE_MILESTONE_KIND_SELECT_TABLE.find((row) => row.when(kindFacts))?.id || 'active';
  const kindMeta = resolveLiveMilestoneKindMeta(kind);
  const priority = kindMeta.priority;
  const summary = problemReason || ckptSum || latestProse || nonMechNote || stepLabel || normalizeText(task.semanticStage || '');
  const fullResult = String(task.checkpoint?.compressed?.result || '').trim();
  const ckptId = String(task.checkpoint?.checkpointId || '').trim();
  const hasFullResult = Boolean(ckptId) && (fullResult.length > 260 || /\(truncated\)\s*$/.test(fullResult));
  return {
    kind,
    priority,
    headline: resolveTaskStatusMeta(task.status || 'running')?.label || kindMeta.headlineFallback,
    summary,
    handoffTo: kindMeta.handoffTo,
    problemReason,
    latestProse: latestProse && latestProse !== summary ? latestProse : '',
    hasFullResult,
    updatedAt: task.updatedAt || task.createdAt || '',
  };
}

function renderLiveToolTrailHtml(task, milestoneKind) {
  if (milestoneKind === 'problem') return '';
  const ls = task?.liveStats || {};
  const steps = [];
  if (ls.currentTool && typeof ls.currentTool === 'object') {
    steps.push(ls.currentTool);
  }
  const recent = Array.isArray(ls.recentTools) ? ls.recentTools : [];
  for (let i = recent.length - 1; i >= 0 && steps.length < 3; i -= 1) {
    if (recent[i]) steps.push(recent[i]);
  }
  if (steps.length > 0) {
    const rowsHtml = steps.map((st) => {
      const phaseMeta = resolveLiveToolPhaseMeta(st.phase || 'ok');
      const rowCls = phaseMeta.rowCls;
      const icon = phaseMeta.icon;
      const badge = String(st.tool || st.rawTool || '工具').trim();
      const intent = String(st.intent || '').trim();
      const target = String(st.target || '').trim();
      const delta = String(st.fileDelta || '').trim();
      const dur = formatDurationMs(st.durationMs);
      const metaParts = [delta, dur].filter(Boolean).join(' · ');
      return `<div class="live-tool-step-row ${rowCls}" data-live-tool-row="1">
        <span class="live-tool-status-icon">${icon}</span>
        <span class="live-tool-badge">${esc(badge)}</span>
        ${intent ? `<span class="live-tool-intent" title="${esc(intent)}">${esc(intent)}</span>` : ''}
        ${target ? `<span class="live-tool-target" title="${esc(target)}">${esc(target)}</span>` : ''}
        ${metaParts ? `<span class="live-tool-meta">${esc(metaParts)}</span>` : ''}
      </div>`;
    }).join('');
    return `<div class="live-tool-trail">${rowsHtml}</div>`;
  }
  const fallbackLabel = normalizeText(ls.lastStepLabel || '');
  if (!fallbackLabel || fallbackLabel.startsWith('完成工具') || fallbackLabel.startsWith('执行工具')) {
    return '';
  }
  return `<div class="live-tool-trail"><div class="live-tool-step-row is-ok"><span class="live-tool-status-icon">•</span><span class="live-tool-intent">${esc(fallbackLabel)}</span></div></div>`;
}

function buildItemActionsHtml(task, rootId, fallbackProjId) {
  const cleanTitle = cleanTaskDisplayTitle(task.title || task.taskId || '任务');
  const targetAgentKey = task.currentOwner || task.agentKey || '';
  const targetProjId = task.projectId || fallbackProjId || '';
  const ticketId = task.ticketId || '';

  const primaryHtml = LIVE_DELEGATED_ACTION_TABLE.primary
    .map((spec) => {
      if (spec.id === 'ask_explicit') {
        return `<button type="button" class="${esc(spec.cls)}" data-live-ask-explicit="${esc(task.taskId)}" data-task-title="${esc(cleanTitle)}" data-ticket-id="${esc(ticketId)}" data-agent-key="${esc(targetAgentKey)}" data-root-task-id="${esc(rootId)}">${esc(spec.label)}</button>`;
      }
      if (spec.id === 'instruct_explicit') {
        return `<button type="button" class="${esc(spec.cls)}" data-live-instruct-explicit="${esc(task.taskId)}" data-task-title="${esc(cleanTitle)}" data-ticket-id="${esc(ticketId)}" data-agent-key="${esc(targetAgentKey)}" data-root-task-id="${esc(rootId)}">${esc(spec.label)}</button>`;
      }
      if (spec.id === 'enter_session') {
        return `<button type="button" class="${esc(spec.cls)}" data-enter-task="${esc(task.taskId)}" data-agent-key="${esc(targetAgentKey)}" data-proj-id="${esc(targetProjId)}">${esc(spec.label)}</button>`;
      }
      return '';
    })
    .join('');

  const navMenuHtml = LIVE_DELEGATED_ACTION_TABLE.menuNav
    .map((spec) => {
      if (spec.id === 'open_graph') {
        return `<button type="button" class="${esc(spec.cls)}" data-live-open-graph="${esc(task.taskId)}" data-root-task-id="${esc(rootId)}" data-proj-id="${esc(targetProjId)}">${esc(spec.label)}</button>`;
      }
      if (spec.id === 'open_detail') {
        return `<button type="button" class="${esc(spec.cls)}" data-open-task-detail="${esc(task.taskId)}">${esc(spec.label)}</button>`;
      }
      return '';
    })
    .join('');

  const opSpecs = LIVE_DELEGATED_ACTION_TABLE.taskOps.map((spec) => ({
    op: spec.op,
    label: spec.label,
    cls: spec.cls,
    attrs: `${spec.attrName}="${esc(task.taskId)}"`,
  }));
  const serverOpsHtml = renderOpButtons(task, opSpecs);

  return `<div class="live-delegated-actions">
    ${primaryHtml}
    <details class="live-delegated-menu" data-fold-key="live-menu:${esc(task.taskId)}">
      <summary class="subtle-btn live-delegated-menu-trigger">快捷处理 ▾</summary>
      <div class="live-delegated-menu-popover">
        ${navMenuHtml}
        ${serverOpsHtml ? `<div class="live-delegated-menu-divider"></div>${serverOpsHtml}` : ''}
      </div>
    </details>
  </div>`;
}

function renderChildCardHtml(child, rootId, fallbackProjId) {
  const cleanTitle = cleanTaskDisplayTitle(child.title || child.taskId || '子任务');
  const busy = isTaskRuntimeBusy(child);
  const milestone = resolveFallbackMilestone(child);
  const kind = String(milestone?.kind || 'active');
  const meta = resolveTaskStatusMeta(child.status || 'queued');
  const dotHtml = busy
    ? '<span class="pulse-dot"></span>'
    : `<span class="step-dot${kind === 'problem' ? ' fail' : (kind === 'completed' ? ' ok' : '')}"></span>`;
  const roleChip = renderRoleChipHtml(child, { compact: true });
  const ownerLabel = formatOwnerLabel(child.currentOwner || child.agentKey || '');
  const activityIso = resolveOwnTaskLastActivityAt(child);
  const timerMode = resolveActivityTimerMode(child, { milestoneKind: kind });
  const timerHtml = activityIso
    ? renderLastActivityIsoSpanHtml(activityIso, {
        taskId: child.taskId,
        mode: timerMode,
        compact: true,
        liveGreen: timerMode === 'executing',
        waitingOnTimer: Boolean(child.waitingOnTimer || child.waitingOnManagedExec),
      })
    : '';
  const ticketBadge = child.ticketId
    ? `<span class="live-delegated-ticket-pill" title="关联跨项目 Ticket ${esc(child.ticketId)}">Ticket ${esc(child.ticketId)}</span>`
    : '';
  const milestoneKindMeta = resolveLiveMilestoneKindMeta(kind);
  const headlineText = String(milestone?.headline || meta?.label || child.status || '').trim();
  const statusPillCls = kind === 'active'
    ? (meta?.badgeCls || milestoneKindMeta.badgeCls)
    : milestoneKindMeta.badgeCls;

  const toolTrailHtml = renderLiveToolTrailHtml(child, kind);
  const problemBannerHtml = (kind === 'problem' && milestone?.problemReason)
    ? `<div class="live-milestone-problem" data-live-problem="1">⚠ ${esc(milestone.problemReason)}</div>`
    : '';

  const handoffPillHtml = milestone?.handoffTo
    ? `<span class="live-milestone-handoff-pill">${esc(milestone.handoffTo)}</span>`
    : '';
  const summaryText = String(milestone?.summary || '').trim();
  const proseText = String(milestone?.latestProse || '').trim();
  const showProseInline = Boolean(proseText && proseText !== summaryText && kind === 'active');
  const ckptId = String(child.checkpoint?.checkpointId || '').trim();
  const expandBtnHtml = milestone?.hasFullResult
    ? `<button type="button" class="subtle-btn live-milestone-expand-btn" data-toggle-full-result="${esc(child.taskId)}" data-checkpoint-id="${esc(ckptId)}">展开全文 ▾</button>`
    : '';
  const showMilestoneBox = Boolean(summaryText || handoffPillHtml || showProseInline)
    && !(kind === 'problem' && summaryText === milestone?.problemReason && !handoffPillHtml);
  const milestoneBoxHtml = showMilestoneBox
    ? `<div class="live-milestone-box is-${esc(kind)}" data-live-milestone="${esc(kind)}">
        <div class="live-milestone-head">
          <span class="live-milestone-tag">${esc(milestoneKindMeta.tagLabel)}</span>
          ${handoffPillHtml}
          ${expandBtnHtml}
        </div>
        ${summaryText ? `<div class="live-milestone-summary">${esc(summaryText)}</div>` : ''}
        ${showProseInline ? `<div class="live-milestone-prose">${esc(proseText)}</div>` : ''}
      </div>`
    : '';

  const cardVariantCls = `is-${kind}${busy ? ' is-live-running' : ''}`;
  const delegatedStatsHtml = renderTaskExecutionStatsBarHtml(child, { compact: true, showLiveTimer: true });
  return `<div class="live-delegated-child live-subagent-card ${cardVariantCls}" data-live-delegated-task="${esc(child.taskId)}" data-milestone-kind="${esc(kind)}">
    <div class="live-delegated-row-head">
      <div class="live-delegated-row-main">
        ${dotHtml}
        ${roleChip}
        <span class="live-delegated-title" title="${esc(child.title || child.taskId)}">${esc(cleanTitle)}</span>
        <span class="badge ${esc(statusPillCls)}">${esc(headlineText)}</span>
        ${ticketBadge}
      </div>
      <div class="live-delegated-row-meta">
        ${ownerLabel ? `<span class="live-delegated-owner">${esc(ownerLabel)}</span>` : ''}
        ${timerHtml}
      </div>
    </div>
    ${delegatedStatsHtml}
    ${problemBannerHtml}
    ${toolTrailHtml}
    ${milestoneBoxHtml}
    ${buildItemActionsHtml(child, rootId, fallbackProjId)}
  </div>`;
}

/**
 * Pure renderer for delegated subagent & cross-project ticket progress inside
 * Explicit/CEO Session `.live-zone`.
 * Keeps active root trees visible along with ALL their child milestones (`problem`, `active`,
 * `handoff`, `completed`), clearing the entire root group once the root itself closes.
 */
export function renderLiveDelegatedFeedHtml(delegatedTasks = [], allTasks = [], { proj = null } = {}) {
  const pool = new Map();
  for (const t of allTasks || []) {
    if (t?.taskId) pool.set(t.taskId, t);
  }
  for (const t of delegatedTasks || []) {
    if (t?.taskId) pool.set(t.taskId, t);
  }

  const liveNodes = [];
  const seen = new Set();
  for (const t of delegatedTasks || []) {
    if (!t?.taskId || seen.has(t.taskId)) continue;
    if (!isLiveDelegatedCandidate(t)) continue;
    seen.add(t.taskId);
    liveNodes.push(t);
  }
  if (liveNodes.length === 0) return '';

  const fallbackProjId = proj?.id || '';
  const groupsByRoot = new Map();
  for (const node of liveNodes) {
    const rid = resolveRootTaskId(node, pool) || node.taskId;
    if (!groupsByRoot.has(rid)) {
      groupsByRoot.set(rid, {
        root: pool.get(rid) || node,
        liveChildren: [],
      });
    }
    const grp = groupsByRoot.get(rid);
    if (node.taskId !== rid) {
      grp.liveChildren.push(node);
    }
  }

  const childrenByRoot = new Map();
  for (const t of pool.values()) {
    if (!t?.taskId) continue;
    const rid = resolveRootTaskId(t, pool) || t.taskId;
    if (!childrenByRoot.has(rid)) childrenByRoot.set(rid, []);
    if (t.taskId !== rid) childrenByRoot.get(rid).push(t);
  }

  const orderedGroups = Array.from(groupsByRoot.entries())
    .map(([rid, grp]) => {
      const allDescendants = (childrenByRoot.get(rid) || []).filter(
        (c) => c && !c.archived && !isDesignMemberTask(c) && !isMemoryBackgroundTask(c),
      );
      const childMap = new Map();
      for (const c of grp.liveChildren) childMap.set(c.taskId, c);
      for (const c of allDescendants) {
        if (!childMap.has(c.taskId)) {
          childMap.set(c.taskId, c);
        }
      }
      const rootLive = isLiveDelegatedCandidate(grp.root);
      const anyLiveChild = Array.from(childMap.values()).some((c) => isLiveDelegatedCandidate(c));
      const sortedChildren = (rootLive || anyLiveChild)
        ? Array.from(childMap.values()).sort((a, b) => {
            const ma = resolveFallbackMilestone(a);
            const mb = resolveFallbackMilestone(b);
            const pa = Number.isFinite(ma?.priority) ? ma.priority : 9;
            const pb = Number.isFinite(mb?.priority) ? mb.priority : 9;
            if (pa !== pb) return pa - pb;
            return String(b.updatedAt || b.createdAt || '').localeCompare(String(a.updatedAt || a.createdAt || ''));
          })
        : [];
      const activeCount = sortedChildren.filter((c) => isLiveDelegatedCandidate(c)).length;
      return {
        rootId: rid,
        root: grp.root,
        rootLive,
        activeCount,
        sortedChildren,
        allDescendants,
      };
    })
    .filter((g) => g.rootLive || g.activeCount > 0)
    .sort((a, b) => {
      const ta = resolveTaskLastActivityAt(a.root, allTasks) || a.root.updatedAt || '';
      const tb = resolveTaskLastActivityAt(b.root, allTasks) || b.root.updatedAt || '';
      return String(tb).localeCompare(String(ta));
    });

  if (orderedGroups.length === 0) return '';

  const groupHtmlList = orderedGroups.map((g) => {
    const root = g.root;
    const cleanTitle = cleanTaskDisplayTitle(root.title || root.taskId || '在途任务');
    const anyBusy = isTaskRuntimeBusy(root) || g.sortedChildren.some((c) => isTaskRuntimeBusy(c));
    const dotHtml = anyBusy
      ? '<span class="pulse-dot"></span>'
      : '<span class="step-dot"></span>';
    const roleChip = renderRoleChipHtml(root, { compact: true });
    const totalSub = g.allDescendants.length;
    const doneSub = g.allDescendants.filter((d) => isTaskSucceeded(d)).length;
    const waveText = totalSub > 0
      ? `进行中 ${g.activeCount} · 已结 ${doneSub}/${totalSub}`
      : (resolveTaskStatusMeta(root.status || 'running')?.label || '推进中');
    const activityIso = resolveTaskLastActivityAt(root, allTasks) || resolveOwnTaskLastActivityAt(root);
    const rootMilestone = resolveFallbackMilestone(root);
    const rootTimerMode = resolveActivityTimerMode(root, { milestoneKind: rootMilestone?.kind || '', forceBusy: anyBusy });
    const timerHtml = activityIso
      ? renderLastActivityIsoSpanHtml(activityIso, {
          taskId: root.taskId,
          mode: rootTimerMode,
          compact: true,
          liveGreen: rootTimerMode === 'executing',
          waitingOnTimer: Boolean(root.waitingOnTimer || root.waitingOnManagedExec),
        })
      : '';
    const rootSummary = rootMilestone?.summary || '';
    const rootToolsHtml = renderLiveToolTrailHtml(root, rootMilestone?.kind || 'active');
    const ticketBadge = root.ticketId
      ? `<span class="live-delegated-ticket-pill" title="关联跨项目 Ticket ${esc(root.ticketId)}">Ticket ${esc(root.ticketId)}</span>`
      : '';

    const primaryCards = [];
    const completedCards = [];
    for (const c of g.sortedChildren) {
      const m = resolveFallbackMilestone(c);
      if (m?.kind === 'completed') completedCards.push(c);
      else primaryCards.push(c);
    }
    const visibleCompleted = completedCards.slice(0, COMPLETED_INLINE_LIMIT);
    const foldedCompleted = completedCards.slice(COMPLETED_INLINE_LIMIT);
    const visibleCardsHtml = [...primaryCards, ...visibleCompleted]
      .map((c) => renderChildCardHtml(c, g.rootId, fallbackProjId))
      .join('');
    const foldedHtml = foldedCompleted.length > 0
      ? `<details class="live-delegated-completed-more" data-fold-key="live-done-more:${esc(g.rootId)}">
          <summary>其余 ${foldedCompleted.length} 个已完成里程碑（点击展开）</summary>
          <div class="live-delegated-completed-more-list">${foldedCompleted.map((c) => renderChildCardHtml(c, g.rootId, fallbackProjId)).join('')}</div>
        </details>`
      : '';
    const childrenHtml = (visibleCardsHtml || foldedHtml)
      ? `<div class="live-delegated-children">${visibleCardsHtml}${foldedHtml}</div>`
      : '';

    return `<div class="live-delegated-root${anyBusy ? ' is-live-running' : ''}" data-live-delegated-root="${esc(g.rootId)}" data-live-delegated-task="${esc(root.taskId)}">
      <div class="live-delegated-row-head">
        <div class="live-delegated-row-main">
          ${dotHtml}
          ${roleChip}
          <span class="live-delegated-title" title="${esc(root.title || root.taskId)}">${esc(cleanTitle)}</span>
          <span class="live-delegated-wave-pill">${esc(waveText)}</span>
          ${ticketBadge}
        </div>
        <div class="live-delegated-row-meta">
          ${timerHtml}
        </div>
      </div>
      ${rootToolsHtml}
      ${rootSummary ? `<div class="live-delegated-summary">${esc(rootSummary)}</div>` : ''}
      ${buildItemActionsHtml(root, g.rootId, fallbackProjId)}
      ${childrenHtml}
    </div>`;
  });

  return `<div class="live-delegated-feed" data-live-delegated-feed="1" aria-label="委派任务实时进度">
    <div class="live-delegated-feed-head">
      <span>后台委派推进（实时）</span>
      <span class="muted">${orderedGroups.length} 条主线 · 完成后自动移出（历史可在 Board / Graph 查看）</span>
    </div>
    ${groupHtmlList.join('')}
  </div>`;
}

// @table:ui object=CompactTaskCartoonRole kind=cartoon_role_avatar module=live_delegated_feed
export const COMPACT_TASK_CARTOON_ROLE_TABLE = {
  lead: {
    key: 'lead',
    label: 'Lead',
    cssMod: 'is-lead',
    svg: '<svg width="20" height="20" viewBox="0 0 20 20" fill="none" aria-hidden="true"><path d="M5.4 5.8L7.2 3l2.8 1.9L12.8 3l1.8 2.8" fill="#d4d4d4" stroke="#ffffff" stroke-width="1.15" stroke-linejoin="round"/><rect x="3.5" y="6.2" width="13" height="10.4" rx="4.4" fill="#262626" stroke="#ffffff" stroke-width="1.45"/><rect x="5.7" y="8.6" width="8.6" height="5.4" rx="2.5" fill="#141414" stroke="#9e9e9e" stroke-width="0.9"/><circle cx="8" cy="11.1" r="1.15" fill="#ffffff"/><circle cx="12" cy="11.1" r="1.15" fill="#ffffff"/><path d="M8.5 13.1c.9.7 2.1.7 3 0" stroke="#d4d4d4" stroke-width="1.05" stroke-linecap="round"/></svg>',
  },
  worker: {
    key: 'worker',
    label: 'Worker',
    cssMod: 'is-worker',
    svg: '<svg width="20" height="20" viewBox="0 0 20 20" fill="none" aria-hidden="true"><path d="M4.2 8.2a5.8 5.2 0 0 1 11.6 0H4.2z" fill="#d4d4d4" stroke="#ffffff" stroke-width="1.2" stroke-linejoin="round"/><rect x="3.1" y="7.8" width="13.8" height="1.7" rx="0.85" fill="#ffffff"/><circle cx="10" cy="5.2" r="1.15" fill="#262626" stroke="#ffffff" stroke-width="0.9"/><rect x="4" y="9.4" width="12" height="7.6" rx="3.4" fill="#262626" stroke="#ffffff" stroke-width="1.35"/><circle cx="2.5" cy="13.2" r="1.1" fill="#9e9e9e"/><circle cx="17.5" cy="13.2" r="1.1" fill="#9e9e9e"/><circle cx="7.9" cy="12.7" r="1.1" fill="#ffffff"/><circle cx="12.1" cy="12.7" r="1.1" fill="#ffffff"/><path d="M8.2 14.9h3.6" stroke="#d4d4d4" stroke-width="1.15" stroke-linecap="round"/></svg>',
  },
  reviewer: {
    key: 'reviewer',
    label: '审查',
    cssMod: 'is-reviewer',
    svg: '<svg width="20" height="20" viewBox="0 0 20 20" fill="none" aria-hidden="true"><path d="M4.5 6.4L3.8 3.6l2.9 1.6M15.5 6.4l.7-2.8-2.9 1.6" stroke="#d4d4d4" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/><rect x="3.4" y="5.6" width="13.2" height="11.2" rx="4.6" fill="#262626" stroke="#ffffff" stroke-width="1.4"/><circle cx="7.5" cy="10.8" r="2.35" fill="#141414" stroke="#ffffff" stroke-width="1.2"/><circle cx="12.5" cy="10.8" r="2.35" fill="#141414" stroke="#ffffff" stroke-width="1.2"/><path d="M9.8 10.8h.4" stroke="#ffffff" stroke-width="1.2"/><circle cx="7.5" cy="10.8" r="0.85" fill="#ffffff"/><circle cx="12.5" cy="10.8" r="0.85" fill="#ffffff"/><path d="M9 14.2l1 .9 1-.9" stroke="#d4d4d4" stroke-width="1.15" stroke-linecap="round" stroke-linejoin="round"/></svg>',
  },
  tech_master: {
    key: 'tech_master',
    label: '大师',
    cssMod: 'is-lead',
    svg: '<svg width="20" height="20" viewBox="0 0 20 20" fill="none" aria-hidden="true"><path d="M10 2.4l1.1 2.2 2.2 1.1-2.2 1.1L10 9l-1.1-2.2L6.7 5.7l2.2-1.1L10 2.4z" fill="#ffffff"/><rect x="3.6" y="7.6" width="12.8" height="9.4" rx="4" fill="#262626" stroke="#ffffff" stroke-width="1.4"/><rect x="5.8" y="10.4" width="8.4" height="3.2" rx="1.6" fill="#141414" stroke="#cccccc" stroke-width="1"/><circle cx="8.1" cy="12" r="0.95" fill="#ffffff"/><circle cx="11.9" cy="12" r="0.95" fill="#ffffff"/><path d="M8.5 15.2h3" stroke="#9e9e9e" stroke-width="1.1" stroke-linecap="round"/></svg>',
  },
};

function evalSingleMatchTable(tableName, table, facts) {
  const matched = table.filter((row) => row.when(facts));
  if (matched.length !== 1) {
    throw new Error(`${tableName} partition violation (matches=${matched.length})`);
  }
  return matched[0];
}

// @table:ui object=CompactTaskSlotPolicy kind=compact_task_slot_policy module=live_delegated_feed
export const COMPACT_TASK_SLOT_POLICY_TABLE = {
  maxCards: 2,
  scrollMinChars: 16,
  preferDistinctWorkerSlot: true,
};

// @table:ui object=CompactTaskCartoonRoleRule kind=compact_task_role_rule module=live_delegated_feed
export const COMPACT_TASK_CARTOON_ROLE_RULE_TABLE = [
  {
    id: 'worker',
    roleKey: 'worker',
    roleRank: 1,
    isWorkerSlotCandidate: true,
    when: ({ role }) => role === 'worker',
  },
  {
    id: 'reviewer',
    roleKey: 'reviewer',
    roleRank: 1,
    isWorkerSlotCandidate: true,
    when: ({ role }) => role === 'reviewer' || role === 'auditor',
  },
  {
    id: 'tech_master',
    roleKey: 'tech_master',
    roleRank: 0,
    isWorkerSlotCandidate: false,
    when: ({ role, isTechMasterAgent }) =>
      role === 'tech_master' || (role !== 'worker' && role !== 'reviewer' && role !== 'auditor' && Boolean(isTechMasterAgent)),
  },
  {
    id: 'lead',
    roleKey: 'lead',
    roleRank: 0,
    isWorkerSlotCandidate: false,
    when: ({ role, isTechMasterAgent }) =>
      role !== 'worker' && role !== 'reviewer' && role !== 'auditor' && role !== 'tech_master' && !isTechMasterAgent,
  },
];

// @table:ui object=CompactTaskCardStatus kind=compact_task_status_visual module=live_delegated_feed
export const COMPACT_TASK_CARD_STATUS_TABLE = [
  {
    id: 'problem_active',
    priority: 0,
    stateMod: ' is-alert is-live',
    dotHtml: '<span class="pulse-dot is-alert-pulse"></span>',
    statusLabel: '异常处理中',
    edgeClass: 'edge-alert',
    alwaysScroll: true,
    when: ({ isProblem, isBusy }) => Boolean(isProblem) && Boolean(isBusy),
  },
  {
    id: 'problem_stalled',
    priority: 0,
    stateMod: ' is-alert',
    dotHtml: '<span class="step-dot fail"></span>',
    statusLabel: '异常 · 未处理',
    edgeClass: 'edge-alert',
    alwaysScroll: false,
    when: ({ isProblem, isBusy }) => Boolean(isProblem) && !isBusy,
  },
  {
    id: 'live',
    priority: 1,
    stateMod: ' is-live',
    dotHtml: '<span class="pulse-dot"></span>',
    statusLabel: '运行中',
    edgeClass: 'edge-live',
    alwaysScroll: true,
    when: ({ isProblem, isBusy }) => !isProblem && Boolean(isBusy),
  },
  {
    id: 'waiting',
    priority: 2,
    stateMod: '',
    dotHtml: '<span class="step-dot"></span>',
    statusLabel: '等待中',
    edgeClass: 'edge-wait',
    alwaysScroll: false,
    when: ({ isProblem, isBusy }) => !isProblem && !isBusy,
  },
];

// @table:ui object=CompactTaskTickerClass kind=compact_task_ticker_class module=live_delegated_feed
export const COMPACT_TASK_TICKER_CLASS_TABLE = [
  { id: 'scrolling', cssMod: ' is-scrolling', when: ({ scrolling }) => Boolean(scrolling) },
  { id: 'static', cssMod: '', when: ({ scrolling }) => !scrolling },
];

// @table:ui object=CompactTaskChildBadge kind=compact_task_child_badge module=live_delegated_feed
export const COMPACT_TASK_CHILD_BADGE_TABLE = [
  {
    id: 'hidden',
    format: () => '',
    when: ({ hasChildren }) => !hasChildren,
  },
  {
    id: 'dispatched_running',
    format: ({ total, running }) => `派发 ${total} · 运行 ${running}`,
    when: ({ hasChildren, hasRunningChildren }) => Boolean(hasChildren) && Boolean(hasRunningChildren),
  },
  {
    id: 'dispatched_idle',
    format: ({ total }) => `派发 ${total}`,
    when: ({ hasChildren, hasRunningChildren }) => Boolean(hasChildren) && !hasRunningChildren,
  },
];

// @table:ui object=CompactTaskTreeNode kind=compact_task_tree_node module=live_delegated_feed
export const COMPACT_TASK_TREE_NODE_TABLE = [
  {
    id: 'root_with_children',
    depth: 0,
    nodeClass: 'v1-task-tree-node is-root has-children',
    when: ({ isChild, hasVisibleChildren }) => !isChild && Boolean(hasVisibleChildren),
  },
  {
    id: 'root_leaf',
    depth: 0,
    nodeClass: 'v1-task-tree-node is-root',
    when: ({ isChild, hasVisibleChildren }) => !isChild && !hasVisibleChildren,
  },
  {
    id: 'child_last',
    depth: 1,
    nodeClass: 'v1-task-tree-branch is-child is-last',
    when: ({ isChild, isLastBranch }) => Boolean(isChild) && Boolean(isLastBranch),
  },
  {
    id: 'child_mid',
    depth: 1,
    nodeClass: 'v1-task-tree-branch is-child',
    when: ({ isChild, isLastBranch }) => Boolean(isChild) && !isLastBranch,
  },
];

function isCompactTaskDescendant(candidateId, ancestorId, parentMap) {
  let cur = parentMap.get(candidateId) || '';
  let steps = 0;
  while (cur) {
    if (cur === ancestorId) return true;
    steps += 1;
    if (steps > 16) return false;
    cur = parentMap.get(cur) || '';
  }
  return false;
}

// @table:ui object=CompactTaskCompanionRule kind=compact_task_companion_rule module=live_delegated_feed
export const COMPACT_TASK_COMPANION_RULE_TABLE = [
  {
    id: 'direct_child_of_first',
    parentFirst: false,
    matches: (first, cand) => Boolean(cand?.parentTaskId) && cand.parentTaskId === first.taskId,
  },
  {
    id: 'descendant_of_first',
    parentFirst: false,
    matches: (first, cand, parentMap) => isCompactTaskDescendant(cand.taskId, first.taskId, parentMap),
  },
  {
    id: 'parent_of_first',
    parentFirst: true,
    matches: (first, cand, parentMap) => isCompactTaskDescendant(first.taskId, cand.taskId, parentMap),
  },
  {
    id: 'distinct_worker_slot',
    parentFirst: false,
    matches: (_first, cand) => resolveCompactTaskCartoonRoleRule(cand).isWorkerSlotCandidate,
  },
  {
    id: 'next_ranked',
    parentFirst: false,
    matches: () => true,
  },
];

function formatToolEntryLine(obj) {
  if (!obj || typeof obj !== 'object') return '';
  return [String(obj.tool || obj.rawTool || '').trim(), String(obj.intent || obj.target || '').trim()]
    .filter(Boolean)
    .join(' · ');
}

// @table:ui object=CompactTaskProgressSource kind=compact_task_progress_source module=live_delegated_feed
export const COMPACT_TASK_PROGRESS_SOURCE_TABLE = [
  {
    id: 'current_tool',
    extract: (task) => formatToolEntryLine(task?.liveStats?.currentTool),
  },
  {
    id: 'recent_tool',
    extract: (task) => {
      const recent = Array.isArray(task?.liveStats?.recentTools) ? task.liveStats.recentTools : [];
      return formatToolEntryLine(recent.at(-1));
    },
  },
  {
    id: 'last_step_label',
    extract: (task) => normalizeText(task?.liveStats?.lastStepLabel || ''),
  },
  {
    id: 'milestone_summary',
    extract: (task) => resolveFallbackMilestone(task)?.summary || '',
  },
  {
    id: 'progress_note',
    extract: (task) => String(task?.progressNote || ''),
  },
  {
    id: 'semantic_stage',
    extract: (task) => String(task?.semanticStage || ''),
  },
  {
    id: 'waiting_question',
    extract: (task) => String(task?.waitingQuestion || ''),
  },
  {
    id: 'fallback_status',
    extract: (_task, fallbackLabel) => String(fallbackLabel || ''),
  },
];

function resolveCompactTaskCartoonRoleRule(task) {
  const role = String(task?.subagentRole || '').trim().toLowerCase();
  const isTechMasterAgent = parseAgentKeyIdentity(task?.agentKey || '').canonicalRole === 'tech_master';
  return evalSingleMatchTable(
    'COMPACT_TASK_CARTOON_ROLE_RULE_TABLE',
    COMPACT_TASK_CARTOON_ROLE_RULE_TABLE,
    { role, isTechMasterAgent },
  );
}

function resolveCompactTaskCartoonRole(task) {
  const rule = resolveCompactTaskCartoonRoleRule(task);
  return COMPACT_TASK_CARTOON_ROLE_TABLE[rule.roleKey];
}

function resolveCompactTaskStatusVisual(task) {
  const m = resolveFallbackMilestone(task);
  const isProblem = m?.kind === 'problem';
  const isBusy = isTaskRuntimeBusy(task)
    || isTaskRunningBackgroundWork(task)
    || Number(task?.treeLiveDescendantCount || 0) > 0
    || String(task?.treeEffectiveStatus || '').toLowerCase() === 'running';
  return evalSingleMatchTable(
    'COMPACT_TASK_CARD_STATUS_TABLE',
    COMPACT_TASK_CARD_STATUS_TABLE,
    { isProblem, isBusy },
  );
}

function compactSingleLineText(raw) {
  return String(raw || '').replace(/[\r\n]+/g, ' ').replace(/\s+/g, ' ').trim();
}

function resolveCompactCardProgressLine(task, fallbackLabel) {
  const hit = COMPACT_TASK_PROGRESS_SOURCE_TABLE.find((row) =>
    Boolean(compactSingleLineText(row.extract(task, fallbackLabel))),
  );
  return compactSingleLineText(hit ? hit.extract(task, fallbackLabel) : fallbackLabel);
}

function buildCompactParentMap(tasks) {
  const map = new Map();
  for (const t of tasks || []) {
    if (t?.taskId) map.set(t.taskId, t.parentTaskId || '');
  }
  return map;
}

function computeCompactDescendantCounts(parentId, candidates, parentMap) {
  let total = 0;
  let running = 0;
  for (const t of candidates) {
    if (t.taskId === parentId) continue;
    if (isCompactTaskDescendant(t.taskId, parentId, parentMap)) {
      total += 1;
      const sid = resolveCompactTaskStatusVisual(t).id;
      if (sid === 'live' || sid === 'problem_active') {
        running += 1;
      }
    }
  }
  return { total, running };
}

function pickCompactCompanion(first, rest, parentMap) {
  const matchedRule = COMPACT_TASK_COMPANION_RULE_TABLE.find((rule) =>
    rest.some((cand) => rule.matches(first, cand, parentMap)),
  );
  if (!matchedRule) return null;
  const picked = rest.find((cand) => matchedRule.matches(first, cand, parentMap));
  if (!picked) return null;
  return { task: picked, parentFirst: matchedRule.parentFirst };
}

function renderSingleCompactCardHtml(task, {
  treeDepth,
  parentTaskId = '',
  dispatchedTotal = 0,
  dispatchedRunning = 0,
  pool,
  fallbackProjId,
}) {
  const role = resolveCompactTaskCartoonRole(task);
  const visual = resolveCompactTaskStatusVisual(task);
  const cleanTitle = compactSingleLineText(cleanTaskDisplayTitle(task.title || task.taskId || '任务'));
  const progressLine = resolveCompactCardProgressLine(task, visual.statusLabel);
  const scrolling = visual.alwaysScroll || progressLine.length > COMPACT_TASK_SLOT_POLICY_TABLE.scrollMinChars;
  const tickerClass = evalSingleMatchTable(
    'COMPACT_TASK_TICKER_CLASS_TABLE',
    COMPACT_TASK_TICKER_CLASS_TABLE,
    { scrolling },
  ).cssMod;
  const badgeRule = evalSingleMatchTable(
    'COMPACT_TASK_CHILD_BADGE_TABLE',
    COMPACT_TASK_CHILD_BADGE_TABLE,
    { hasChildren: dispatchedTotal > 0, hasRunningChildren: dispatchedRunning > 0 },
  );
  const badgeText = badgeRule.format({ total: dispatchedTotal, running: dispatchedRunning });
  const childBadgeHtml = badgeText
    ? `<span class="v1-task-child-count">${esc(badgeText)}</span>`
    : '';
  const childAttrs = dispatchedTotal > 0
    ? ` data-dispatched-children="${dispatchedTotal}" data-running-children="${dispatchedRunning}"`
    : '';
  const parentAttr = parentTaskId ? ` data-parent-task-id="${esc(parentTaskId)}"` : '';
  const targetAgentKey = task.currentOwner || task.agentKey || '';
  const targetProjId = task.projectId || fallbackProjId || '';
  const rootId = resolveRootTaskId(task, pool) || task.taskId;
  const html = `<button type="button" class="v1-task-mini-card ${esc(role.cssMod)}${visual.stateMod}" data-enter-task="${esc(task.taskId)}" data-compact-task-card="${esc(task.taskId)}" data-tree-depth="${treeDepth}"${parentAttr}${childAttrs} data-root-task-id="${esc(rootId)}" data-agent-key="${esc(targetAgentKey)}" data-proj-id="${esc(targetProjId)}" title="点击前往 Board 查看任务详情">
      <span class="v1-task-avatar ${esc(role.cssMod)}" data-cartoon-role="${esc(role.key)}" aria-hidden="true">${role.svg}</span>
      <span class="v1-task-mini-body">
        <span class="v1-task-mini-top">
          <span class="v1-task-role-chip ${esc(role.cssMod)}">${esc(role.label)}</span>
          <span class="v1-task-mini-title">${esc(cleanTitle)}</span>
          ${childBadgeHtml}
          <span class="v1-task-mini-status${visual.stateMod}">${visual.dotHtml}<span>${esc(visual.statusLabel)}</span></span>
        </span>
        <span class="v1-task-ticker${tickerClass}"><span class="v1-task-ticker-track">${esc(progressLine)}</span></span>
      </span>
    </button>`;
  return { html, edgeClass: visual.edgeClass };
}

/**
 * Compact 2-card registry-tree entry dock for Session streams.
 * Caps visible cards at 2 (`COMPACT_TASK_SLOT_POLICY_TABLE.maxCards`), renders parent-child
 * relationships with registry-style indentation and L-arm connector lines, and displays
 * dispatched child worker counts on parent cards. Clicking any card jumps to Board.
 */
export function renderCompactSessionTaskCardsHtml(delegatedTasks = [], allTasks = [], { proj = null } = {}) {
  const pool = new Map();
  for (const t of allTasks || []) {
    if (t?.taskId) pool.set(t.taskId, t);
  }
  const seen = new Set();
  const candidates = [];
  for (const t of delegatedTasks || []) {
    if (!t?.taskId || seen.has(t.taskId)) continue;
    if (!isLiveDelegatedCandidate(t)) continue;
    seen.add(t.taskId);
    candidates.push(t);
    pool.set(t.taskId, t);
  }
  if (candidates.length === 0) return '';

  candidates.sort((a, b) => {
    const rank = (t) => ({
      p0: resolveCompactTaskStatusVisual(t).priority,
      p1: resolveCompactTaskCartoonRoleRule(t).roleRank,
      ts: String(resolveOwnTaskLastActivityAt(t) || t.updatedAt || t.createdAt || ''),
    });
    const ra = rank(a);
    const rb = rank(b);
    return (ra.p0 - rb.p0) || (ra.p1 - rb.p1) || rb.ts.localeCompare(ra.ts);
  });

  const parentMap = buildCompactParentMap(candidates);
  const maxCards = COMPACT_TASK_SLOT_POLICY_TABLE.maxCards;
  const companion = candidates.length > 1
    ? pickCompactCompanion(candidates[0], candidates.slice(1), parentMap)
    : null;
  const picked = companion
    ? (companion.parentFirst ? [companion.task, candidates[0]] : [candidates[0], companion.task])
    : [candidates[0]];
  const overflow = Math.max(0, candidates.length - maxCards);

  const first = picked[0];
  const second = picked[1] || null;
  const secondIsChild = Boolean(second && isCompactTaskDescendant(second.taskId, first.taskId, parentMap));
  const overflowUnderFirst = overflow > 0 && candidates.some(
    (t) => t.taskId !== first.taskId
      && (!second || t.taskId !== second.taskId)
      && isCompactTaskDescendant(t.taskId, first.taskId, parentMap),
  );
  const hasVisibleChildren = secondIsChild || overflowUnderFirst;
  const rootNode = evalSingleMatchTable(
    'COMPACT_TASK_TREE_NODE_TABLE',
    COMPACT_TASK_TREE_NODE_TABLE,
    { isChild: false, hasVisibleChildren, isLastBranch: false },
  );

  const fallbackProjId = proj?.id || '';
  const firstCounts = computeCompactDescendantCounts(first.taskId, candidates, parentMap);
  const firstCard = renderSingleCompactCardHtml(first, {
    treeDepth: rootNode.depth,
    dispatchedTotal: firstCounts.total,
    dispatchedRunning: firstCounts.running,
    pool,
    fallbackProjId,
  });

  let childrenHtml = '';
  if (hasVisibleChildren) {
    const branches = [];
    if (secondIsChild && second) {
      const secCounts = computeCompactDescendantCounts(second.taskId, candidates, parentMap);
      const childNode = evalSingleMatchTable(
        'COMPACT_TASK_TREE_NODE_TABLE',
        COMPACT_TASK_TREE_NODE_TABLE,
        { isChild: true, hasVisibleChildren: false, isLastBranch: !overflowUnderFirst },
      );
      const secCard = renderSingleCompactCardHtml(second, {
        treeDepth: childNode.depth,
        parentTaskId: first.taskId,
        dispatchedTotal: secCounts.total,
        dispatchedRunning: secCounts.running,
        pool,
        fallbackProjId,
      });
      branches.push(`<div class="${childNode.nodeClass} ${secCard.edgeClass}">${secCard.html}</div>`);
    }
    if (overflowUnderFirst) {
      branches.push(`<div class="v1-task-tree-branch v1-task-tree-more is-last edge-wait"><button type="button" class="v1-task-mini-more-btn" data-open-panel="board">+ ${overflow} 个进行中任务 · 前往 Board 查看 ›</button></div>`);
    }
    childrenHtml = `<div class="v1-task-tree-children">${branches.join('')}</div>`;
  }

  let siblingHtml = '';
  if (second && !secondIsChild) {
    const secCounts = computeCompactDescendantCounts(second.taskId, candidates, parentMap);
    const secRootNode = evalSingleMatchTable(
      'COMPACT_TASK_TREE_NODE_TABLE',
      COMPACT_TASK_TREE_NODE_TABLE,
      { isChild: false, hasVisibleChildren: false, isLastBranch: false },
    );
    const secCard = renderSingleCompactCardHtml(second, {
      treeDepth: secRootNode.depth,
      dispatchedTotal: secCounts.total,
      dispatchedRunning: secCounts.running,
      pool,
      fallbackProjId,
    });
    siblingHtml = `<div class="${secRootNode.nodeClass}">${secCard.html}</div>`;
  }

  const overflowHtml = overflow > 0 && !overflowUnderFirst
    ? `<div class="v1-task-mini-more"><button type="button" class="v1-task-mini-more-btn" data-open-panel="board">+ ${overflow} 个进行中任务 · 前往 Board 查看 ›</button></div>`
    : '';

  return `<div class="v1-task-mini-grid v1-task-mini-tree" data-compact-session-tasks="1"><div class="${rootNode.nodeClass}">${firstCard.html}${childrenHtml}</div>${siblingHtml}</div>${overflowHtml}`;
}
