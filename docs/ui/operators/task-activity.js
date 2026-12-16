/**
 * Operator layer: single owner for live task last-activity timestamps,
 * call-chain stall diagnosis, and one-click supervisor inspection controls.
 */

import { resolveProjectAgentKey } from '../state/store.js';
import { esc, formatOwnerLabel } from './task-tree.js';
import {
  getOpDisabledReason,
  isOpEnabled,
  isPlanStepInProgress,
  isTaskActiveRun,
  isTaskQueued,
  isTaskRuntimeBusy,
  isTaskTerminal,
  resolveBoardLane,
} from './op-table.js';
export { resolveBoardLane };

export const STALL_SUSPECT_SECS = 300;

function parseTsMs(iso) {
  if (!iso) return NaN;
  const ms = Date.parse(String(iso));
  return Number.isFinite(ms) ? ms : NaN;
}

export function formatClockHHMM(iso) {
  const ms = parseTsMs(iso);
  if (!Number.isFinite(ms)) return '';
  const d = new Date(ms);
  const hh = String(d.getHours()).padStart(2, '0');
  const mm = String(d.getMinutes()).padStart(2, '0');
  return `${hh}:${mm}`;
}

export function formatIdleDuration(idleSecs) {
  const sec = Math.max(0, Math.floor(Number(idleSecs || 0)));
  if (sec < 60) return `${sec}s`;
  const m = Math.floor(sec / 60);
  const s = String(sec % 60).padStart(2, '0');
  if (m < 60) return `${m}m${s}s`;
  const h = Math.floor(m / 60);
  const rm = String(m % 60).padStart(2, '0');
  return `${h}h${rm}m`;
}

export function formatLastActivityText(iso, { prefix = '最近执行 ', showClock = false } = {}) {
  const ms = parseTsMs(iso);
  if (!Number.isFinite(ms)) return '';
  const idleSecs = Math.max(0, Math.floor((Date.now() - ms) / 1000));
  const rel = idleSecs < 5 ? '刚刚' : `${formatIdleDuration(idleSecs)}前`;
  const clock = showClock ? formatClockHHMM(iso) : '';
  return `${prefix}${rel}${clock ? ` (${clock})` : ''}`;
}

function pickLatestIso(candidates) {
  let bestMs = -1;
  let bestIso = '';
  for (const c of candidates) {
    const ms = parseTsMs(c);
    if (Number.isFinite(ms) && ms > bestMs) {
      bestMs = ms;
      bestIso = String(c);
    }
  }
  return bestIso;
}

function ownActivityIso(task) {
  return pickLatestIso([
    task?.lastActivityAt,
    task?.liveStats?.lastActivityAt,
    task?.checkpoint?.createdAt,
    task?.updatedAt,
    task?.createdAt,
  ]);
}

function ownExecutionIso(task) {
  return pickLatestIso([
    task?.lastExecutionAt,
    task?.liveStats?.lastExecutionAt,
    ownActivityIso(task),
  ]);
}

function inferStuckStep(task) {
  if (!task) return '处理中';
  if (isTaskQueued(task)) {
    if (Array.isArray(task.dependsOn) && task.dependsOn.length > 0) {
      return '等待前置 DAG 依赖完成';
    }
    return '排队等待执行槽位';
  }
  const planSteps = Array.isArray(task.planSteps) ? task.planSteps : [];
  const activeStep = planSteps.find((s) => isPlanStepInProgress(s));
  if (activeStep?.title) return `计划步骤：${String(activeStep.title).trim()}`;
  if (task.liveStats?.lastStepLabel) return String(task.liveStats.lastStepLabel).trim();
  if (task.checkpoint?.title) return `最近阶段：${String(task.checkpoint.title).trim()}`;
  return String(task.semanticStage || task.status || '执行中');
}

function resolveCallChainMaxIso(task, allTasks, ownIsoFn) {
  if (!task) return '';
  let bestIso = ownIsoFn(task);
  let bestMs = parseTsMs(bestIso);
  if (Array.isArray(allTasks) && allTasks.length > 0 && task.taskId) {
    const queue = [task.taskId];
    const seen = new Set([task.taskId]);
    while (queue.length > 0) {
      const pid = queue.shift();
      for (const c of allTasks) {
        if (!c || c.archived || c.parentTaskId !== pid || !isTaskActiveRun(c)) continue;
        if (seen.has(c.taskId)) continue;
        seen.add(c.taskId);
        queue.push(c.taskId);
        const cIso = ownIsoFn(c);
        const cMs = parseTsMs(cIso);
        if (Number.isFinite(cMs) && (!Number.isFinite(bestMs) || cMs > bestMs)) {
          bestMs = cMs;
          bestIso = cIso;
        }
      }
    }
  }
  return bestIso;
}

export function resolveOwnTaskLastActivityAt(task) {
  return ownActivityIso(task);
}

export function resolveOwnTaskLastExecutionAt(task) {
  return ownExecutionIso(task);
}

export function resolveTaskLastActivityAt(task, allTasks = []) {
  return resolveCallChainMaxIso(task, allTasks, ownActivityIso);
}

export function resolveTaskLastExecutionAt(task, allTasks = []) {
  return resolveCallChainMaxIso(task, allTasks, ownExecutionIso);
}

export function patchTaskLiveActivityInState(
  stateObj,
  taskId,
  lastActivityAt,
  liveStats = null,
  lastExecutionAt = null,
) {
  if (!stateObj || !taskId) return false;
  const incomingActMs = parseTsMs(lastActivityAt);
  const incomingExecMs = parseTsMs(lastExecutionAt);
  const displayIso = (Number.isFinite(incomingExecMs) && (!Number.isFinite(incomingActMs) || incomingExecMs >= incomingActMs))
    ? String(lastExecutionAt)
    : (Number.isFinite(incomingActMs) ? String(lastActivityAt) : '');
  const displayMs = parseTsMs(displayIso);
  let changed = false;
  const patchList = (list) => {
    if (!Array.isArray(list)) return;
    for (const t of list) {
      if (!t || t.taskId !== taskId) continue;
      if (liveStats && typeof liveStats === 'object') {
        t.liveStats = { ...(t.liveStats || {}), ...liveStats };
        changed = true;
      }
      if (lastActivityAt && Number.isFinite(incomingActMs)) {
        const curMs = parseTsMs(t.lastActivityAt);
        if (!Number.isFinite(curMs) || incomingActMs > curMs) {
          t.lastActivityAt = String(lastActivityAt);
          if (t.liveStats && typeof t.liveStats === 'object') {
            t.liveStats.lastActivityAt = String(lastActivityAt);
          }
          changed = true;
        }
        const idleSecs = Math.max(0, Math.floor((Date.now() - incomingActMs) / 1000));
        if (idleSecs < STALL_SUSPECT_SECS && t.stallDiagnosis) {
          t.stallDiagnosis = null;
          changed = true;
        }
      }
      if (lastExecutionAt && Number.isFinite(incomingExecMs)) {
        const curExecMs = parseTsMs(t.lastExecutionAt);
        if (!Number.isFinite(curExecMs) || incomingExecMs > curExecMs) {
          t.lastExecutionAt = String(lastExecutionAt);
          if (t.liveStats && typeof t.liveStats === 'object') {
            t.liveStats.lastExecutionAt = String(lastExecutionAt);
          }
          changed = true;
        }
      }
    }
  };
  patchList(stateObj.tasks);
  patchList(stateObj.allTasks);

  if (typeof document !== 'undefined' && displayIso && Number.isFinite(displayMs)) {
    for (const el of document.querySelectorAll(`.live-activity-timer[data-activity-task-id="${CSS?.escape ? CSS.escape(taskId) : taskId}"]`)) {
      const curMs = parseTsMs(el.getAttribute('data-last-activity-at'));
      if (!Number.isFinite(curMs) || displayMs > curMs) {
        el.setAttribute('data-last-activity-at', displayIso);
      }
    }
    tickLiveActivityTimers(document);
  }
  return changed;
}

export function resolveCallChainStall(task, allTasks = [], thresholdSecs = STALL_SUSPECT_SECS) {
  if (!task || !isTaskActiveRun(task) || task.waitingOnTimer) return null;
  const deps = Array.isArray(task.dependsOn) ? task.dependsOn : [];
  if (isTaskQueued(task) && deps.length > 0 && Array.isArray(allTasks) && allTasks.length > 0) {
    const hasLiveDep = deps.some((depId) => {
      const dep = allTasks.find((x) => x && x.taskId === depId);
      return dep && !dep.archived && dep.stage !== 'closed' && !isTaskTerminal(dep);
    });
    if (hasLiveDep) return null;
  }
  const lastIso = resolveTaskLastActivityAt(task, allTasks);
  const lastMs = parseTsMs(lastIso);
  const idleSecs = Number.isFinite(lastMs)
    ? Math.max(0, Math.floor((Date.now() - lastMs) / 1000))
    : null;
  // Once fresh activity resumes after unblocking (`idleSecs < thresholdSecs`), immediately clear
  // any stale `stallDiagnosis.suspected` banner so the red alert box disappears right away.
  if (idleSecs !== null && idleSecs < thresholdSecs) {
    return null;
  }
  if (task.stallDiagnosis && task.stallDiagnosis.suspected) {
    const sinceMs = parseTsMs(task.stallDiagnosis.stalledSince);
    const liveIdleSecs = Number.isFinite(sinceMs)
      ? Math.max(Number(task.stallDiagnosis.stalledIdleSecs || 0), Math.floor((Date.now() - sinceMs) / 1000))
      : Number(task.stallDiagnosis.stalledIdleSecs || 0);
    return {
      ...task.stallDiagnosis,
      stalledIdleSecs: liveIdleSecs,
    };
  }
  if (idleSecs === null || idleSecs < thresholdSecs) return null;

  const projId = String(task.projectId || '').trim();
  const explicitTarget = projId && projId !== 'global'
    ? resolveProjectAgentKey(projId, 'explicit')
    : resolveProjectAgentKey('global', 'ceo');
  const superiorTarget = (task.creatorId && task.creatorId !== 'user' && task.creatorId !== (task.currentOwner || task.agentKey))
    ? task.creatorId
    : explicitTarget;
  return {
    suspected: true,
    thresholdSecs,
    chainLastActivityAt: lastIso,
    chainIdleSecs: idleSecs,
    stalledTaskId: task.taskId,
    stalledTitle: task.title || task.taskId,
    stalledAgentKey: task.currentOwner || task.agentKey || '',
    stalledRole: task.subagentRole || null,
    stalledStatus: task.status,
    stalledSince: lastIso,
    stalledIdleSecs: idleSecs,
    stuckStep: inferStuckStep(task),
    callChainPath: [task.taskId],
    superiorTarget,
    explicitTarget,
  };
}

export function renderLastActivityIsoSpanHtml(iso, opts = {}) {
  const ms = parseTsMs(iso);
  if (!iso || !Number.isFinite(ms)) return '';
  const prefix = opts.prefix ?? '最近执行 ';
  const showClock = Boolean(opts.showClock);
  const thresholdSecs = Number(opts.thresholdSecs || STALL_SUSPECT_SECS);
  const waitingOnTimer = Boolean(opts.waitingOnTimer);
  const liveGreen = Boolean(opts.liveGreen);
  const idleSecs = Math.max(0, Math.floor((Date.now() - ms) / 1000));
  const stalled = !waitingOnTimer && idleSecs >= thresholdSecs;
  const text = formatLastActivityText(iso, { prefix, showClock });
  const clockHint = formatClockHHMM(iso);
  const titleText = `最近一次有效执行时间：${clockHint || iso}${stalled ? `（已静默 ${formatIdleDuration(idleSecs)}，疑似卡滞）` : ''}`;
  const cls = `live-activity-timer${opts.compact ? ' is-compact' : ''}${liveGreen ? ' is-live-green' : ''}${stalled ? ' is-stalled' : ''}`;
  return `<span class="${cls}" data-activity-task-id="${esc(opts.taskId || '')}" data-last-activity-at="${esc(iso)}" data-activity-prefix="${esc(prefix)}" data-show-clock="${showClock ? '1' : '0'}" data-stall-threshold="${thresholdSecs}" data-waiting-timer="${waitingOnTimer ? '1' : '0'}" title="${esc(titleText)}">${esc(text)}</span>`;
}

export function renderLastActivitySpanHtml(task, allTasks = [], opts = {}) {
  if (!task || !isTaskRuntimeBusy(task)) return '';
  const iso = resolveTaskLastExecutionAt(task, allTasks);
  if (!iso) return '';
  return renderLastActivityIsoSpanHtml(iso, {
    ...opts,
    taskId: task.taskId || '',
    waitingOnTimer: Boolean(task.waitingOnTimer),
  });
}

export function renderStallBadgeHtml(task, allTasks = []) {
  const diag = resolveCallChainStall(task, allTasks);
  if (!diag) return '';
  const idleText = formatIdleDuration(diag.stalledIdleSecs);
  const tip = `调用链疑似卡住（静默 ${idleText}）· 节点：${diag.stalledTitle} · 卡在：${diag.stuckStep}`;
  return `<span class="stall-suspect-pill" title="${esc(tip)}">⚠ 疑似卡住 ${esc(idleText)}</span>`;
}

export function renderStallDiagnosisBannerHtml(task, allTasks = [], { compact = false, readOnly = false } = {}) {
  const diag = resolveCallChainStall(task, allTasks);
  if (!diag) return '';
  const idleText = formatIdleDuration(diag.stalledIdleSecs);
  const isChildStalled = diag.stalledTaskId && diag.stalledTaskId !== task.taskId;
  const nodeLabel = isChildStalled
    ? `子任务「${diag.stalledTitle}」(${diag.stalledRole || formatOwnerLabel(diag.stalledAgentKey)})`
    : `当前任务（${diag.stalledRole || formatOwnerLabel(diag.stalledAgentKey)}）`;
  const clock = formatClockHHMM(diag.stalledSince);
  const sameTarget = !diag.superiorTarget || diag.superiorTarget === diag.explicitTarget;
  const superiorLabel = formatOwnerLabel(diag.superiorTarget || diag.explicitTarget);
  const explicitLabel = formatOwnerLabel(diag.explicitTarget || resolveProjectAgentKey('global', 'ceo'));
  const dispatchBtnsHtml = sameTarget
    ? `<button type="button" class="subtle-btn stall-dispatch-btn" data-inspect-stall-task="${esc(task.taskId)}" data-inspect-target="explicit" title="立即通知 ${esc(explicitLabel)} 检查该任务并决定纠偏/重启">一键派发 ${esc(explicitLabel)} 检查</button>`
    : `<button type="button" class="subtle-btn stall-dispatch-btn" data-inspect-stall-task="${esc(task.taskId)}" data-inspect-target="superior" title="派发给直属上级（${esc(superiorLabel)}）检查">派发上级检查</button>
       <button type="button" class="subtle-btn stall-dispatch-btn" data-inspect-stall-task="${esc(task.taskId)}" data-inspect-target="explicit" title="派发给项目显式 Agent（${esc(explicitLabel)}）检查">派发显式 Agent 检查</button>`;
  return `
    <div class="stall-diag-banner${compact ? ' is-compact' : ''}" data-stall-banner-task="${esc(task.taskId)}">
      <div class="stall-diag-main">
        <span class="stall-diag-icon" aria-hidden="true">⚠</span>
        <div class="stall-diag-text">
          <div class="stall-diag-headline">疑似停止推理（已静默 ${esc(idleText)}${clock ? ` · 最近活动 ${esc(clock)}` : ''}）</div>
          <div class="stall-diag-detail">定位节点：${esc(nodeLabel)} · 卡在：<code>${esc(diag.stuckStep || '未知步骤')}</code></div>
        </div>
      </div>
      ${readOnly ? '' : `<div class="stall-diag-actions">
        ${dispatchBtnsHtml}
        <button type="button" class="subtle-btn" data-open-callchain-task="${esc(diag.stalledTaskId || task.taskId)}">查看调用链</button>
      </div>`}
    </div>
  `;
}

export function tickLiveActivityTimers(root = document) {
  if (!root || typeof root.querySelectorAll !== 'function') return;
  for (const el of root.querySelectorAll('.live-activity-timer[data-last-activity-at]')) {
    const ts = el.getAttribute('data-last-activity-at');
    if (!ts) continue;
    const prefix = el.getAttribute('data-activity-prefix') ?? '最近执行 ';
    const showClock = el.getAttribute('data-show-clock') === '1';
    const waitingTimer = el.getAttribute('data-waiting-timer') === '1';
    const threshold = Number(el.getAttribute('data-stall-threshold') || STALL_SUSPECT_SECS);
    el.textContent = formatLastActivityText(ts, { prefix, showClock });
    const ms = parseTsMs(ts);
    if (!waitingTimer && Number.isFinite(ms)) {
      const idleSecs = Math.max(0, Math.floor((Date.now() - ms) / 1000));
      el.classList.toggle('is-stalled', idleSecs >= threshold);
    }
  }
}

/**
 * Single frontend consumer for backend FSM `availableOperations` & `boardLane`.
 * Delegates strictly to `op-table.js` (`isOpEnabled` / `getOpDisabledReason`) with Fail-Closed semantics:
 * missing or empty `availableOperations` always yields `false` (zero local status fallback).
 */
export function isTaskOpEnabled(task, opName) {
  return isOpEnabled(task, opName);
}

export function getTaskOpDisabledReason(task, opName) {
  return getOpDisabledReason(task, opName);
}


