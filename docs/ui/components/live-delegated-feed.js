/**
 * Components layer: live delegated-subtask & ticket progress feed for Explicit/CEO Session `.live-zone`.
 * Projects live subtask updates directly without waking the Explicit Agent or polluting `chat.jsonl`,
 * provides Option B ask/instruct actions, and renders server-governed quick-action menus.
 */

import { LIVE_DELEGATED_ACTION_TABLE } from '../operators/ui-route-table.js';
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
  isTaskReadyForReview,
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
  resolveOwnTaskLastActivityAt,
  resolveTaskLastActivityAt,
} from '../operators/task-activity.js';

function isLiveDelegatedCandidate(t) {
  if (!t || !t.taskId || t.archived) return false;
  if (t.stage === 'closed') return false;
  if (isDesignMemberTask(t) || isMemoryBackgroundTask(t)) return false;
  if (isTaskTerminal(t)) return false;
  return isTaskActiveRun(t) || isTaskReadyForReview(t) || isTaskBlocked(t);
}

function resolveLatestCheckpointSummary(task) {
  if (!task) return '';
  const stepLabel = normalizeText(task.liveStats?.lastStepLabel || '');
  const planStep = Array.isArray(task.planSteps)
    ? task.planSteps.find((s) => s && String(s.status || '').toLowerCase() === 'in_progress')
    : null;
  const planTitle = normalizeText(planStep?.title || '');
  const progressNote = normalizeText(task.progressNote || '');
  const ckptSum = normalizeText(
    task.checkpoint?.summary
    || task.checkpoint?.compressed?.result
    || task.checkpoint?.compressed?.process
    || '',
  );
  const raw = progressNote || ckptSum || planTitle || stepLabel || normalizeText(task.semanticStage || '');
  if (!raw) return '';
  return raw.length > 180 ? `${raw.slice(0, 180)}…` : raw;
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

function renderChildRowHtml(child, rootId, fallbackProjId) {
  const cleanTitle = cleanTaskDisplayTitle(child.title || child.taskId || '子任务');
  const busy = isTaskRuntimeBusy(child);
  const meta = resolveTaskStatusMeta(child.status || 'queued');
  const dotHtml = busy
    ? '<span class="pulse-dot"></span>'
    : `<span class="step-dot${isTaskBlocked(child.status) ? ' fail' : ''}"></span>`;
  const roleChip = renderRoleChipHtml(child, { compact: true });
  const ownerLabel = formatOwnerLabel(child.currentOwner || child.agentKey || '');
  const activityIso = resolveOwnTaskLastActivityAt(child);
  const timerHtml = activityIso
    ? renderLastActivityIsoSpanHtml(activityIso, {
        taskId: child.taskId,
        prefix: '最近执行 ',
        compact: true,
        liveGreen: true,
        waitingOnTimer: Boolean(child.waitingOnTimer),
      })
    : '';
  const summary = resolveLatestCheckpointSummary(child);
  const ticketBadge = child.ticketId
    ? `<span class="live-delegated-ticket-pill" title="关联跨项目 Ticket ${esc(child.ticketId)}">Ticket ${esc(child.ticketId)}</span>`
    : '';
  return `<div class="live-delegated-child${busy ? ' is-live-running' : ''}" data-live-delegated-task="${esc(child.taskId)}">
    <div class="live-delegated-row-head">
      <div class="live-delegated-row-main">
        ${dotHtml}
        ${roleChip}
        <span class="live-delegated-title" title="${esc(child.title || child.taskId)}">${esc(cleanTitle)}</span>
        <span class="badge ${esc(meta?.badgeCls || 'badge-pending')}">${esc(meta?.label || child.status || '')}</span>
        ${ticketBadge}
      </div>
      <div class="live-delegated-row-meta">
        ${ownerLabel ? `<span class="live-delegated-owner">${esc(ownerLabel)}</span>` : ''}
        ${timerHtml}
      </div>
    </div>
    ${summary ? `<div class="live-delegated-summary">${esc(summary)}</div>` : ''}
    ${buildItemActionsHtml(child, rootId, fallbackProjId)}
  </div>`;
}

/**
 * Pure renderer for delegated subagent & cross-project ticket progress inside
 * Explicit/CEO Session `.live-zone`. Excludes finished/closed root trees.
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

  // Also include any live descendants in `pool` belonging to already-picked groups
  // so root + active subagents always stay synchronized under one group.
  const childrenByRoot = new Map();
  for (const t of pool.values()) {
    if (!t?.taskId) continue;
    const rid = resolveRootTaskId(t, pool) || t.taskId;
    if (!childrenByRoot.has(rid)) childrenByRoot.set(rid, []);
    if (t.taskId !== rid) childrenByRoot.get(rid).push(t);
  }

  const orderedGroups = Array.from(groupsByRoot.entries())
    .map(([rid, grp]) => {
      const allDescendants = childrenByRoot.get(rid) || [];
      const childMap = new Map();
      for (const c of grp.liveChildren) childMap.set(c.taskId, c);
      for (const c of allDescendants) {
        if (isLiveDelegatedCandidate(c) && !childMap.has(c.taskId)) {
          childMap.set(c.taskId, c);
        }
      }
      const activeChildren = Array.from(childMap.values()).sort((a, b) => {
        const aBusy = isTaskRuntimeBusy(a) ? 0 : 1;
        const bBusy = isTaskRuntimeBusy(b) ? 0 : 1;
        if (aBusy !== bBusy) return aBusy - bBusy;
        return String(b.updatedAt || b.createdAt || '').localeCompare(String(a.updatedAt || a.createdAt || ''));
      });
      const rootLive = isLiveDelegatedCandidate(grp.root);
      return {
        rootId: rid,
        root: grp.root,
        rootLive,
        activeChildren,
        allDescendants,
      };
    })
    .filter((g) => g.rootLive || g.activeChildren.length > 0)
    .sort((a, b) => {
      const ta = resolveTaskLastActivityAt(a.root, allTasks) || a.root.updatedAt || '';
      const tb = resolveTaskLastActivityAt(b.root, allTasks) || b.root.updatedAt || '';
      return String(tb).localeCompare(String(ta));
    });

  if (orderedGroups.length === 0) return '';

  const groupHtmlList = orderedGroups.map((g) => {
    const root = g.root;
    const cleanTitle = cleanTaskDisplayTitle(root.title || root.taskId || '在途任务');
    const anyBusy = isTaskRuntimeBusy(root) || g.activeChildren.some((c) => isTaskRuntimeBusy(c));
    const dotHtml = anyBusy
      ? '<span class="pulse-dot"></span>'
      : '<span class="step-dot"></span>';
    const roleChip = renderRoleChipHtml(root, { compact: true });
    const totalSub = g.allDescendants.length;
    const doneSub = g.allDescendants.filter((d) => isTaskSucceeded(d)).length;
    const activeCount = g.activeChildren.length;
    const waveText = totalSub > 0
      ? `进行中 ${activeCount} · 已结 ${doneSub}/${totalSub}`
      : (resolveTaskStatusMeta(root.status || 'running')?.label || '推进中');
    const activityIso = resolveTaskLastActivityAt(root, allTasks) || resolveOwnTaskLastActivityAt(root);
    const timerHtml = activityIso
      ? renderLastActivityIsoSpanHtml(activityIso, {
          taskId: root.taskId,
          prefix: '最近执行 ',
          compact: true,
          liveGreen: true,
          waitingOnTimer: Boolean(root.waitingOnTimer),
        })
      : '';
    const summary = resolveLatestCheckpointSummary(root);
    const ticketBadge = root.ticketId
      ? `<span class="live-delegated-ticket-pill" title="关联跨项目 Ticket ${esc(root.ticketId)}">Ticket ${esc(root.ticketId)}</span>`
      : '';
    const childrenHtml = g.activeChildren.length > 0
      ? `<div class="live-delegated-children">${g.activeChildren.map((c) => renderChildRowHtml(c, g.rootId, fallbackProjId)).join('')}</div>`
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
      ${summary ? `<div class="live-delegated-summary">${esc(summary)}</div>` : ''}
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
