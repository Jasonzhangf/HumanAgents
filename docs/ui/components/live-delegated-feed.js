/**
 * Components layer: live delegated-subtask & ticket progress feed for Explicit/CEO Session `.live-zone`.
 * Renders each subagent under an active root task as its own independent live card showing:
 *   1. Structured tool steps (action + intent + target file/object) without needing expansion.
 *   2. Milestone state (`problem` -> `active` -> `handoff` -> `completed`), summary & handoff label.
 *   3. Server-governed Option B ask/instruct actions and quick operations.
 * Excludes finished/closed root trees (clearing the entire root group once settled).
 */

import { LIVE_DELEGATED_ACTION_TABLE } from '../operators/ui-route-table.js';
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
  return isTaskActiveRun(t) || isTaskRunningBackgroundWork(t) || isTaskReadyForReview(t) || isTaskBlocked(t);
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

function resolveFallbackMilestone(task) {
  if (!task) return null;
  if (task.milestone && typeof task.milestone === 'object') {
    return task.milestone;
  }
  const hasProblem = isTaskFailed(task) || isTaskBlocked(task)
    || Boolean(task.stallDiagnosis?.suspected)
    || Boolean(task.error?.message)
    || Boolean(task.pendingApproval?.reason);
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
  const kind = hasProblem
    ? 'problem'
    : (isTaskReadyForReview(task) || task.deliveryOutcome === 'executed_pending_review' || task.deliveryOutcome === 'handed_off'
      ? 'handoff'
      : (isTaskTerminal(task) || isTaskSucceeded(task) ? 'completed' : 'active'));
  const priority = kind === 'problem' ? 0 : (kind === 'active' ? 1 : (kind === 'handoff' ? 2 : 3));
  const summary = problemReason || ckptSum || latestProse || nonMechNote || stepLabel || normalizeText(task.semanticStage || '');
  const fullResult = String(task.checkpoint?.compressed?.result || '').trim();
  const ckptId = String(task.checkpoint?.checkpointId || '').trim();
  const hasFullResult = Boolean(ckptId) && (fullResult.length > 260 || /\(truncated\)\s*$/.test(fullResult));
  return {
    kind,
    priority,
    headline: resolveTaskStatusMeta(task.status || 'running')?.label || (kind === 'completed' ? '已完成' : '执行中'),
    summary,
    handoffTo: kind === 'handoff' ? '已交接等待验收' : (kind === 'completed' ? '结果已交回上级' : ''),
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
      const phase = String(st.phase || 'ok').toLowerCase();
      const rowCls = phase === 'running' ? 'is-running' : (phase === 'failed' ? 'is-failed' : 'is-ok');
      const icon = phase === 'running' ? '⋯' : (phase === 'failed' ? '✗' : '✓');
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
  const headlineText = String(milestone?.headline || meta?.label || child.status || '').trim();
  const statusPillCls = kind === 'problem'
    ? 'badge-failed'
    : (kind === 'handoff'
      ? 'badge-waiting'
      : (kind === 'completed' ? 'badge-succeeded' : (meta?.badgeCls || 'badge-pending')));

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
          <span class="live-milestone-tag">${esc(kind === 'completed' ? '里程碑' : (kind === 'handoff' ? '交接状态' : '阶段进展'))}</span>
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
