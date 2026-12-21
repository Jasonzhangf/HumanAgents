/**
 * Components layer: sole owner of task card, step, checkpoint, and subtask markup.
 * Exports the task card renderers used by board and session views.
 */

import { state } from '../state/store.js';
import { renderWinTreeNode } from './win-tree.js';
import { canEnterTaskFromSession, formatChildGroupBadge } from '../operators/ui-route-table.js';
import {
  esc,
  normalizeText,
  cleanTaskDisplayTitle,
  formatOwnerLabel,
  formatAttributedOwnerLabel,
  formatRoleLabel,
  formatTimelineTime,
  resolveRootTaskId,
  resolveDeliveryOutcomeMeta,
  renderDualStatusBadgesHtml,
  renderRoleChipHtml,
} from '../operators/task-tree.js';
import {
  formatElapsed,
  renderMarkdown,
  renderExpandableMd,
  extractDocPaths,
  renderInlineImageCardHtml,
} from '../operators/checkpoint-view.js';
import {
  buildTaskResultCacheKey,
  extractFullTaskResultText,
  resolveTaskResultExpandView,
} from '../operators/task-result-expand-chips.js';
import { formatTaskTrackingBadge } from './status-badge.js';
import {
  extractTaskTelemetry,
  renderTaskExecutionStatsBarHtml,
} from '../operators/task-stats-format.js';
import {
  renderPlanChecklistHtml,
  renderEditedFilesCard,
  renderCheckpoint3LayerItem,
} from './win-tree.js';
import { renderDiffLines } from './changes-modal.js';
import {
  TASK_STATUS_META,
  resolveStatusMeta,
  renderOpButtons,
  isTaskActiveRun,
  isTaskLive,
  isTaskReopenable,
  isTaskRunning,
  isTaskRuntimeBusy,
  isTaskQueued,
  isTaskWaiting,
  isTaskBlocked,
  isTaskWaitingOrBlocked,
  isTaskReadyForReview,
  isTaskFailed,
  isTaskStatus,
} from '../operators/op-table.js';
import { formatDurationMs } from '../operators/shell-tool.js';
import {
  isHumanApprovalRequired,
  resolveExecutionPhase,
  resolveReviewOwnerWaitingApproval,
} from '../operators/status-selector.js';
import {
  isTaskOpEnabled,
  renderLastActivitySpanHtml,
  renderStallBadgeHtml,
  renderStallDiagnosisBannerHtml,
} from '../operators/task-activity.js';

export function renderStepItem(s) {
  if (s.action === 'model.text') {
    return `<div class="step-narrative md-body">${renderMarkdown(s.title || '')}</div>`;
  }
  const dot = isTaskRunning(s)
    ? '<span class="pulse-dot"></span>'
    : (isTaskFailed(s) ? '<span class="step-dot fail"></span>' : '<span class="step-dot ok"></span>');
  const catIcon = s.category === 'write'
    ? '✎'
    : s.category === 'search'
      ? '⌕'
      : s.category === 'read'
        ? '📄'
        : '›';
  const stepCls = isTaskFailed(s)
    ? 'failed'
    : (s.category === 'write' && isTaskStatus(s, 'done') ? 'write-ok' : s.status);
  const timeHtml = isTaskRunning(s)
    ? `<span class="live-timer" data-started-at="${esc(s.ts)}">${formatElapsed(s.ts)}</span>`
    : (typeof s.durationMs === 'number' ? `<span>${esc(formatDurationMs(s.durationMs))}</span>` : '');
  const labelText = s.action && s.action !== s.title ? `${s.title} · ${s.action}` : s.title;
  const pathHtml = s.targetPath ? `<span class="task-step-path">${esc(s.targetPath)}</span>` : '';
  const sumHtml = s.summary
    ? `<div class="task-step-summary">${pathHtml ? `${pathHtml} · ` : ''}${esc(s.summary)}</div>`
    : (pathHtml ? `<div class="task-step-summary">${pathHtml}</div>` : '');
  const diffHtml = s.diff
    ? `<details><summary>查看变更 DIFF</summary><div class="diff-block">${renderDiffLines(s.diff)}</div></details>`
    : '';
  const previewText = s.preview || s.output;
  let generatedImageHtml = '';
  if (s.action === 'image.generate' && previewText && !isTaskFailed(s)) {
    try {
      const parsed = typeof previewText === 'string' ? JSON.parse(previewText) : previewText;
      if (parsed && parsed.ok && parsed.path) {
        generatedImageHtml = renderInlineImageCardHtml(parsed.path, {
          label: parsed.fileName || '',
          width: parsed.width,
          height: parsed.height,
          bytes: parsed.bytes,
          model: parsed.model,
          mobileDelivery: parsed.mobileDelivery,
        });
      }
    } catch {
      // Ignore non-JSON truncated previews and fall back to standard output block.
    }
  }
  const outHtml = !s.diff && previewText
    ? `<details><summary>${s.category === 'read' ? '查看读取内容' : '查看输出'}</summary><pre>${esc(previewText)}</pre></details>`
    : '';
  return `<div class="task-step ${esc(stepCls)}"><div class="task-step-row"><span style="display:flex;align-items:center;gap:6px;">${dot}<span class="step-cat-icon">${catIcon}</span><span>${esc(labelText)}</span></span>${timeHtml}</div>${sumHtml}${generatedImageHtml}${diffHtml}${outHtml}</div>`;
}

export function renderFailedBranch(taskId, f, opts = {}) {
  const readOnly = Boolean(opts.readOnly);
  const detailBtn = (!readOnly && f.detailRef?.detailId)
    ? `<button type="button" class="subtle-btn" data-detail-task="${esc(taskId)}" data-detail-id="${esc(f.detailRef.detailId)}">查看详情</button>`
    : '';
  const reason = f.abandonedReason || f.reason || '探索回退';
  const lesson = f.abandonedLesson || f.lessonLearned || f.summary;
  const purpose = f.purpose || (f.title && f.title !== lesson ? f.title : '');
  return `
    <div class="failed-branch" data-failed-ckpt="${esc(f.checkpointId)}">
      <div class="ckpt-node-head"><span>↳ 已废弃分支 · ${esc(reason)}</span>${detailBtn}</div>
      ${purpose ? `<div class="ckpt-field"><span class="ckpt-field-label">分支</span>${esc(purpose)}</div>` : ''}
      ${lesson ? `<div class="ckpt-field"><span class="ckpt-field-label">教训/结论</span>${esc(lesson)}</div>` : ''}
      ${f.detailRef?.detailId ? `<div class="ckpt-detail-box" data-detail-box="${esc(f.detailRef.detailId)}" hidden></div>` : ''}
    </div>
  `;
}

export function renderCheckpointTree(t, expandLatestSummary = false, opts = {}) {
  const readOnly = Boolean(opts.readOnly);
  const rawCheckpoints = Array.isArray(t.checkpoints) && t.checkpoints.length > 0
    ? t.checkpoints
    : (t.checkpoint && t.checkpoint.outcome !== 'rollback' ? [t.checkpoint] : []);
  const abandonedFromTree = rawCheckpoints.filter((c) => c.branchStatus === 'abandoned' || c.outcome === 'rollback');
  const legacyFailed = Array.isArray(t.failedAttempts) ? t.failedAttempts : [];
  const seenAbandoned = new Set(abandonedFromTree.map((c) => c.checkpointId));
  const abandonedNodes = [
    ...abandonedFromTree,
    ...legacyFailed.filter((f) => f?.checkpointId && !seenAbandoned.has(f.checkpointId)),
  ];
  const activeSpine = rawCheckpoints.filter((c) => c.branchStatus !== 'abandoned' && c.outcome !== 'rollback');
  if (activeSpine.length === 0 && abandonedNodes.length === 0) return '';
  const activeCursorId = t.activeCheckpointId || activeSpine[activeSpine.length - 1]?.checkpointId || null;
  const renderedFailIds = new Set();
  const nodesHtml = activeSpine.map((c) => {
    const branches = abandonedNodes.filter((f) => f.parentCheckpointId === c.checkpointId);
    for (const b of branches) renderedFailIds.add(b.checkpointId);
    const branchesHtml = branches.map((b) => renderFailedBranch(t.taskId, b, { readOnly })).join('');
    const cursorBadge = activeCursorId === c.checkpointId ? '<span class="ckpt-active-cursor" style="margin-left:6px;font-size:11px;color:#10b981;">[当前游标]</span>' : '';
    return `${renderCheckpoint3LayerItem(t.taskId, c, { openLevel2: false, readOnly })}${cursorBadge}${branchesHtml}`;
  }).join('');
  const orphanBranches = abandonedNodes
    .filter((f) => !renderedFailIds.has(f.checkpointId))
    .map((f) => renderFailedBranch(t.taskId, f, { readOnly }))
    .join('');
  const elapsedMs = Math.max(0, Date.parse(t.updatedAt || t.createdAt) - Date.parse(t.createdAt));
  const elapsedText = `${(elapsedMs / 1000).toFixed(1)}s`;
  return `
    <div class="checkpoint-tree-wrap">
      <div class="ckpt-tree-meta">已用时 ${esc(elapsedText)} · ${activeSpine.length} 个主线检查点${abandonedNodes.length > 0 ? ` · ${abandonedNodes.length} 个已废弃分支` : ''}</div>
      <div class="checkpoint-tree">${nodesHtml}${orphanBranches}</div>
    </div>
  `;
}

export function renderTaskConclusion(t, checkpoints, steps, expandState = null) {
  const understoodPurpose = [
    t.checkpoint?.compressed?.purpose,
    t.checkpoint?.title,
    t.title,
  ].find((v) => typeof v === 'string' && v.trim());
  const goal = understoodPurpose || '完成当前任务';
  const processes = [
    ...checkpoints.map((c) => c?.compressed?.process),
    t.checkpoint?.compressed?.process,
  ].filter((p, idx, arr) => p && p !== 'rust-execution' && p !== 'rust-fake-provider' && arr.indexOf(p) === idx);
  const stepNames = (Array.isArray(steps) ? steps : [])
    .filter((s) => s.title && s.title !== '发出请求等待响应')
    .map((s) => (isTaskFailed(s) ? `${s.title}(失败)` : s.title));
  const doneText = processes.length > 0
    ? processes.join(' → ')
    : (stepNames.length > 0
      ? `共 ${stepNames.length} 步：${stepNames.slice(0, 6).join(' → ')}${stepNames.length > 6 ? ' …' : ''}`
      : '已完成模型推理与状态核验');
  const rawResult = [
    t.checkpoint?.compressed?.result,
    t.checkpoint?.detail,
    t.checkpoint?.compressed?.summary,
    t.checkpoint?.summary,
    t.output,
    t.progressNote,
    t.error?.message,
  ].find((v) => typeof v === 'string' && v.trim() && v.trim() !== '已完成')
    || (stepNames.length > 0 ? `已执行 ${stepNames.length} 个步骤（可展开下方执行详情查看完整轨迹）` : (t.semanticStage || '已完成'));
  const ckptId = String(t.checkpoint?.checkpointId || '').trim();
  const key = buildTaskResultCacheKey(t.taskId, ckptId);
  const cachedFromTask = extractFullTaskResultText(t);
  const cachedFullResult = expandState?.fullCache?.get?.(key)
    || expandState?.fullCache?.get?.(t.taskId)
    || cachedFromTask
    || '';
  const isExpanded = Boolean(expandState?.expandedKeys?.has?.(key));
  const isLoading = Boolean(expandState?.loadingKeys?.has?.(key));
  const loadError = String(expandState?.errorByKey?.get?.(key) || '').trim();
  const resultView = resolveTaskResultExpandView({
    taskId: t.taskId,
    checkpointId: ckptId,
    rawResult,
    cachedFullResult,
    isExpanded,
    isLoading,
  });
  const resultExpandableAttr = (resultView.isCollapsible && !resultView.isExpandedView)
    ? ` data-result-expandable="1" data-task-id="${esc(t.taskId)}" data-checkpoint-id="${esc(ckptId)}" style="cursor:pointer;" title="点击加载并展开完整内容"`
    : '';
  const resultToggleBtnHtml = resultView.isCollapsible
    ? `<div style="margin-top:6px;display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
        <button type="button" class="subtle-btn task-result-toggle-btn" data-toggle-full-result="${esc(t.taskId)}" data-checkpoint-id="${esc(ckptId)}" style="font-size:11.5px;padding:2px 8px;"${resultView.isLoading ? ' disabled' : ''}>${esc(loadError ? '重新加载全文 ▾' : resultView.toggleLabel)}</button>
        ${loadError ? `<span class="task-error" style="font-size:11.5px;margin:0;padding:2px 6px;">${esc(loadError)}</span>` : ''}
      </div>`
    : '';
  const explicitNext = [
    t.checkpoint?.compressed?.nextStep,
    t.checkpoint?.compressed?.recommendation,
    t.blockerDiagnosis?.guidance,
  ].find((v) => typeof v === 'string' && v.trim());
  const defaultNext = isTaskReopenable(t)
    ? '建议核查失败/停止原因后点击「继续执行」，或直接输入新指令调整方案。'
    : (isTaskReadyForReview(t)
      ? '待交互 Agent / CEO 复核证据后正式验收关闭；如有补充要求可直接发送消息。'
      : '本轮交付已落盘并生成检查点，可直接下达下一步任务或展开下方检查点核对细节。');
  const nextStepText = explicitNext || defaultNext;
  return `
    <div class="task-conclusion codex-recap">
      <div class="task-conclusion-row"><span class="task-conclusion-label">目标</span><div style="flex:1;min-width:0;" class="md-body">${renderMarkdown(goal)}</div></div>
      <div class="task-conclusion-row"><span class="task-conclusion-label">过程</span><div style="flex:1;min-width:0;" class="md-body">${renderMarkdown(doneText)}</div></div>
      <div class="task-conclusion-row"><span class="task-conclusion-label">结果</span><div style="flex:1;min-width:0;"><div class="md-body"${resultExpandableAttr}>${renderMarkdown(resultView.displayText)}</div>${resultToggleBtnHtml}</div></div>
      <div class="task-conclusion-row"><span class="task-conclusion-label">下一步建议</span><div style="flex:1;min-width:0;" class="md-body">${renderMarkdown(nextStepText)}</div></div>
    </div>
  `;
}

export function getSubtasksForRoot(rootTaskId, pool = null) {
  const merged = new Map();
  for (const item of (Array.isArray(pool) ? pool : [])) merged.set(item.taskId, item);
  for (const item of (Array.isArray(state.allTasks) ? state.allTasks : [])) if (!merged.has(item.taskId)) merged.set(item.taskId, item);
  for (const item of (Array.isArray(state.tasks) ? state.tasks : [])) if (!merged.has(item.taskId)) merged.set(item.taskId, item);
  const all = Array.from(merged.values());
  return all.filter((item) => item.taskId !== rootTaskId && (item.parentTaskId === rootTaskId || resolveRootTaskId(item, merged) === rootTaskId));
}

export function renderSubtasksHtml(subtasks, opts = {}) {
  const readOnly = Boolean(opts.readOnly);
  if (!Array.isArray(subtasks) || subtasks.length === 0) return '';
  const subIds = new Set(subtasks.map((s) => s.taskId));
  const byParent = new Map();
  for (const s of subtasks) {
    const pid = (s.parentTaskId && subIds.has(s.parentTaskId)) ? s.parentTaskId : '__root__';
    const arr = byParent.get(pid) || [];
    arr.push(s);
    byParent.set(pid, arr);
  }
  const renderNode = (sub, seen = new Set()) => {
    if (seen.has(sub.taskId)) return '';
    const nextSeen = new Set(seen);
    nextSeen.add(sub.taskId);
    const roleChipHtml = renderRoleChipHtml(sub, { labelMode: 'tag' });
    const ckptTitleRaw = String(sub.checkpoint?.title || sub.checkpoint?.summary || '').replace(/\s+/g, ' ').trim();
    const ckptTitle50 = ckptTitleRaw.length > 50 ? `${ckptTitleRaw.slice(0, 49)}…` : ckptTitleRaw;
    const kids = byParent.get(sub.taskId) || [];
    const subLastAct = renderLastActivitySpanHtml(sub, state.allTasks || state.tasks || [], { prefix: '最近执行 ', compact: true });
    const headContent = `
      <span class="subtask-node-main">
        ${roleChipHtml}
        <strong class="subtask-node-title">${esc(sub.title)}</strong>
      </span>
      <span class="subtask-node-actions">
        ${subLastAct}
        ${formatTaskTrackingBadge(sub)}
        ${readOnly ? '' : `<button type="button" class="subtle-btn" data-open-callchain-task="${esc(sub.taskId)}">调用链</button>
        <button type="button" class="subtle-btn" data-ckpt-task="${esc(sub.taskId)}">Checkpoint</button>
        <button type="button" class="subtle-btn" data-open-drawer-task="${esc(sub.taskId)}">详情</button>`}
      </span>
    `;
    const bodyMeta = ckptTitle50 ? `<div class="muted" style="font-size:11px;padding-left:22px;">${esc(ckptTitle50)}</div>` : '';
    const childrenHtml = kids.map((k) => renderNode(k, nextSeen)).join('');
    return renderWinTreeNode({
      cardClass: 'board-tree-child',
      dataAttr: `data-subtask-id="${esc(sub.taskId)}"`,
      headHtml: headContent,
      bodyHtml: bodyMeta,
      childrenHtml,
      open: true,
    });
  };
  const topSubs = byParent.get('__root__') || subtasks;
  return `
    <div class="task-subtasks">
      <details class="win-tree-fold" open>
        <summary class="win-tree-summary task-subtasks-head">派发子任务树（${subtasks.length}）</summary>
        <ul class="win-tree-children">${topSubs.map((s) => renderNode(s)).join('')}</ul>
      </details>
    </div>
  `;
}

export function renderTaskCardHtml(t, hasSpokenConclusion = false, opts = {}) {
  const expandLatestSummary = Boolean(opts.expandLatestSummary);
  const allowUserAction = opts.allowUserAction !== false;
  const readOnly = !allowUserAction;
  const isRunning = isTaskActiveRun(t);
  const isActivelyRunning = isTaskRuntimeBusy(t);
  const statusMeta = resolveStatusMeta(t.status, TASK_STATUS_META);
  const borderClass = statusMeta.borderClass || '';
  const retryHtml = t.retryCount > 0 ? `<div class="task-meta">已自动退避重试 ${t.retryCount} 次</div>` : '';
  const isErrorState = isTaskBlocked(t) || isTaskFailed(t);
  const rawReason = t.error?.message
    || t.blockerDiagnosis?.diagnosis
    || t.checkpoint?.recoveryState?.lastError
    || (isErrorState ? t.checkpoint?.summary : '');
  const normalizedReason = normalizeText(rawReason);
  const guidance = t.blockerDiagnosis?.guidance ? ` · ${t.blockerDiagnosis.guidance}` : '';
  const errHtml = isErrorState
    ? `<div class="task-error">${esc(normalizedReason || '任务受阻，请点击「轨迹」查看详情')}${esc(guidance)}</div>`
    : '';
  const steps = Array.isArray(t.steps) ? t.steps : [];
  const checkpoints = Array.isArray(t.checkpoints) && t.checkpoints.length > 0
    ? t.checkpoints
    : (t.checkpoint && t.checkpoint.outcome !== 'rollback' ? [t.checkpoint] : []);
  const isWaitingTask = isTaskWaiting(t);
  const showLiveSteps = steps.length > 0 && (isRunning || isWaitingTask);
  const stepsHtml = showLiveSteps
    ? `<div class="task-steps">${steps.map((s) => renderStepItem(s)).join('')}</div>`
    : (steps.length > 0
      ? `<details class="stable-steps-fold" data-fold-key="steps:${esc(t.taskId)}">
          <summary>查看执行过程与工具调用（${steps.length} 步）</summary>
          <div class="task-steps" style="margin-top:6px;">${steps.map((s) => renderStepItem(s)).join('')}</div>
        </details>`
      : '');
  const hasCkpts = checkpoints.length > 0;
  const conclusionHtml = (!isRunning && !isWaitingTask) ? renderTaskConclusion(t, checkpoints, steps, opts.resultExpandState || null) : '';
  const editedFilesHtml = (!isRunning && !isWaitingTask) ? renderEditedFilesCard(checkpoints, { readOnly }) : '';
  const ckptTreeHtml = (!isRunning && !isWaitingTask) ? renderCheckpointTree(t, expandLatestSummary, { readOnly }) : '';
  const ownerMetaHtml = t.progressNote
    ? `<div class="task-meta">${esc(t.progressNote.slice(0, 80))}</div>`
    : '';
  const askOpts = Array.isArray(t.pendingAsk?.options) ? t.pendingAsk.options : [];
  const isMultiSelect = Boolean(t.pendingAsk?.multiSelect);
  const hasAskMenu = askOpts.length > 0;
  const multiSelSet = state.askMultiSelectedByTask?.get?.(t.taskId) || new Set();
  const savedDraft = String(state.waitingDrafts?.get?.(t.taskId) || '');
  const askOptsHtml = hasAskMenu
    ? `<div class="ask-choice-menu" role="menu" aria-label="${isMultiSelect ? '可多选操作' : '请选择操作'}">${askOpts.map((o, idx) => {
        const label = String(o.label || '');
        const isCustom = o?.kind === 'custom' || o?.isCustom || label.includes('自定义') || label.startsWith('其他');
        if (isMultiSelect && !isCustom) {
          const checked = multiSelSet.has(label);
          return `<button type="button" class="ask-choice-item${checked ? ' is-selected' : ''}" data-ask-task="${esc(t.taskId)}" data-ask-opt="${esc(label)}" data-ask-multi-toggle="true" aria-pressed="${checked ? 'true' : 'false'}">
            <span class="ask-choice-idx">${checked ? '☑' : '☐'}</span>
            <span class="ask-choice-label">${esc(label)}</span>
            <span class="ask-choice-arrow">${checked ? '✓' : '+'}</span>
          </button>`;
        }
        return `<button type="button" class="ask-choice-item${isCustom ? ' ask-choice-custom' : ''}" data-ask-task="${esc(t.taskId)}" data-ask-opt="${esc(label)}"${isCustom ? ' data-ask-custom="true"' : ''}>
          <span class="ask-choice-idx">${idx + 1}</span>
          <span class="ask-choice-label">${esc(label)}</span>
          <span class="ask-choice-arrow">${isCustom ? '✎' : '›'}</span>
        </button>`;
      }).join('')}</div>`
    : '';
  const approval = t.pendingApproval || null;
  const requiresHumanAction = isHumanApprovalRequired(t);
  const isPureProviderError = Boolean(t.error && !approval && !t.waitingQuestion && !t.pendingAsk);
  const isBlockedOrWaiting = isTaskWaitingOrBlocked(t);
  const showApprovalCard = !isPureProviderError && isBlockedOrWaiting && (isTaskBlocked(t) || (approval && approval.kind === 'permission'));
  const relayOwnerLabel = approval?.currentApprover && approval.currentApprover !== 'human'
    ? formatOwnerLabel(approval.currentApprover)
    : (approval?.originInitiator
      ? formatOwnerLabel(approval.originInitiator)
      : (t.proxyAgent ? formatOwnerLabel(t.proxyAgent) : '交互 Agent'));
  const audit = t.auditAdvice || null;
  const auditRunning = Boolean(audit && isTaskRunning(audit));
  const auditFailed = Boolean(audit && isTaskFailed(audit));
  const auditDone = audit && !auditRunning && !auditFailed && Boolean(String(audit.advice || '').trim());
  const taskAuditHtml = auditRunning
    ? `<div class="muted" style="margin:6px 0;padding:8px 10px;border-radius:8px;border:1px solid rgba(56,189,248,0.35);background:rgba(56,189,248,0.08);font-size:12px;">🔍 独立 Reviewer 正在核查代码与事实并生成裁决建议，请稍候...</div>`
    : (auditDone
      ? `<div style="margin:6px 0;padding:9px 11px;border-radius:8px;border:1px solid rgba(56,189,248,0.45);background:rgba(56,189,248,0.09);font-size:12px;">
          <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:4px;">
            <strong style="color:#7dd3fc;">🔍 独立审计建议</strong>
            <button type="button" class="subtle-btn" style="padding:2px 8px;font-size:11.5px;" data-inbox-apply-audit="${esc(t.taskId)}" data-audit-advice="${esc(encodeURIComponent(audit.advice))}">填入「其他」并打回</button>
          </div>
          <div style="white-space:pre-wrap;line-height:1.5;color:#e2e8f0;">${esc(audit.advice)}</div>
        </div>`
      : (auditFailed
        ? `<div class="muted" style="margin:6px 0;padding:8px 10px;border-radius:8px;border:1px solid rgba(248,113,113,0.4);background:rgba(248,113,113,0.08);font-size:12px;">⚠️ 独立审计未完成：${esc(audit.advice || '未知错误')}</div>`
        : ''));
  const taskAuditBtnHtml = `<button type="button" class="subtle-btn" data-inbox-audit-task="${esc(t.taskId)}"${auditRunning ? ' disabled' : ''}>${auditRunning ? '独立审计中...' : (auditDone ? '重新独立审计' : '独立审计')}</button>`;
  const approvalCardHtml = showApprovalCard
    ? (allowUserAction && requiresHumanAction
      ? `<div class="task-approval-card" data-approval-task="${esc(t.taskId)}">
          <div class="approval-head">
            <strong>${approval?.kind === 'permission' ? '待审批' : '需要确认'}</strong>
          </div>
          <div class="approval-reason md-body">${renderMarkdown(approval?.reason || normalizedReason || t.waitingQuestion || '')}</div>
          ${taskAuditHtml}
          <div class="approval-actions">
            <input type="text" class="approval-note-input" placeholder="补充说明（可选）..." />
            ${taskAuditBtnHtml}
            <button type="button" class="send-btn" data-approve-task="${esc(t.taskId)}">批准并继续</button>
            <button type="button" class="subtle-btn danger-btn" data-reject-task="${esc(t.taskId)}">拒绝并关闭</button>
          </div>
        </div>`
      : `<div class="task-approval-card readonly-relay" data-approval-task="${esc(t.taskId)}">
          <div class="approval-head"><strong>内部协调中（无需人工审批）· 由 ${esc(relayOwnerLabel)} 自动处理</strong></div>
        </div>`)
    : '';
  const referencedDocs = (showApprovalCard || isWaitingTask)
    ? extractDocPaths([
        approval?.reason,
        t.waitingQuestion,
        t.pendingAsk?.question,
        t.checkpoint?.summary,
        ...(Array.isArray(t.planSteps) ? t.planSteps.map((s) => s.title) : []),
      ].filter(Boolean).join('\n'))
    : [];
  const approvalDocsHtml = referencedDocs.length > 0
    ? `<div class="approval-doc-bar">
        <span class="approval-doc-label">待审文档</span>
        <div class="approval-doc-chips">
          ${referencedDocs.slice(0, 6).map((p) => `<button type="button" class="doc-path-chip highlight" data-open-doc-path="${esc(p)}" data-doc-cwd="${esc(t.workspaceCwd || '')}" title="点击在右侧预览完整文档">📄 ${esc(p)}</button>`).join('')}
        </div>
      </div>`
    : '';
  const waitingQuestionRaw = t.waitingQuestion || t.pendingAsk?.question || '';
  const isSpecConfirmAsk = String(waitingQuestionRaw).trimStart().startsWith('[需求规格与开工确认]');
  const waitingQuestionDisplay = isSpecConfirmAsk
    ? String(waitingQuestionRaw).trimStart().replace(/^\[需求规格与开工确认\]\s*/, '')
    : waitingQuestionRaw;
  const askHeadingLabel = isSpecConfirmAsk
    ? (isMultiSelect ? '📋 需求规格与开工确认（可多选，亦可补充修改意见）' : '📋 需求规格与开工确认')
    : (isMultiSelect ? '请确认（可多选，亦可补充自定义输入）' : '请确认');
  const waitingHtml = isWaitingTask
    ? (allowUserAction && requiresHumanAction
      ? `<div class="task-waiting" data-approval-task="${esc(t.taskId)}" data-ask-mode="${isSpecConfirmAsk ? 'spec_confirm' : 'approval_blocker'}">
          <div class="ask-question-label">${askHeadingLabel}</div>
          ${approvalDocsHtml}
          <div class="ask-question-body md-body">${renderMarkdown(waitingQuestionDisplay)}</div>
          ${taskAuditHtml}
          ${askOptsHtml}
          <form class="waiting-form" data-waiting-task="${esc(t.taskId)}" data-ask-multi="${isMultiSelect ? '1' : '0'}">
            <textarea class="waiting-reply-textarea" rows="2" placeholder="${isMultiSelect ? '可选：输入额外自定义选项或补充说明（Enter 换行，Cmd/Ctrl+Enter 或点提交）...' : (hasAskMenu ? '或直接输入自定义回复（Enter 换行，Cmd/Ctrl+Enter 或点提交）...' : '请输入补充说明（Enter 换行，Cmd/Ctrl+Enter 或点提交）...')}"${isMultiSelect ? '' : ' required'}>${esc(savedDraft)}</textarea>
            ${taskAuditBtnHtml}
            ${isMultiSelect
              ? `<button type="button" class="send-btn" data-ask-multi-submit="${esc(t.taskId)}">提交已选${multiSelSet.size > 0 ? ` (${multiSelSet.size})` : ''}</button>`
              : '<button type="submit" class="send-btn">提交</button>'}
            <button type="button" class="subtle-btn danger-btn" data-reject-task="${esc(t.taskId)}">拒绝并关闭</button>
          </form>
          <div class="waiting-submit-error" role="alert" hidden></div>
        </div>`
      : `<div class="task-waiting readonly-relay">
          <div class="ask-question-label">内部协调中（无需人工审批）· 已回传至 ${esc(relayOwnerLabel)} 自动处理</div>
        </div>`)
    : '';
  const isLiveTask = isTaskLive(t);
  const subtasks = getSubtasksForRoot(t.taskId, opts.taskPool);
  // Consume backend FSM `availableOperations` strictly via declarative op tables (`renderOpButtons`).
  const canStop = allowUserAction && isTaskOpEnabled(t, 'stop');
  const finishedOpBtnsHtml = allowUserAction ? renderSessionTaskOpButtons(t, SESSION_FINISHED_OP_TABLE) : '';
  const fallbackOpBtnsHtml = allowUserAction ? renderSessionTaskOpButtons(t, SESSION_FALLBACK_OP_TABLE) : '';
  const stageDot = isActivelyRunning ? '<span class="pulse-dot"></span>' : (statusMeta.dot === '<span class="step-dot"></span>' ? '' : statusMeta.dot);
  const stageTimer = isActivelyRunning ? `<span class="live-timer" data-started-at="${esc(t.createdAt)}" title="任务累计耗时">${formatElapsed(t.createdAt)}</span>` : '';
  const subtasksHtml = renderSubtasksHtml(subtasks, { readOnly });
  const planChecklistHtml = renderPlanChecklistHtml(t.planSteps, isLiveTask, t.status);
  const isFocus = state.selectedTaskId === t.taskId ? ' selected-focus' : '';
  const currentAgentRole = (state.agentKey || '').split(':').pop() || '';
  const canEnterDirect = allowUserAction && canEnterTaskFromSession(t, {
    selectedTaskId: state.selectedTaskId,
    currentAgentKey: state.agentKey || '',
    currentAgentRole,
  });

  const renderCompactBranchChips = () => {
    if (readOnly || subtasks.length === 0) return '';
    const chips = subtasks.slice(0, 6).map((sub) => {
      const role = sub.subagentRole || formatOwnerLabel(sub.currentOwner || sub.agentKey || '');
      const stDot = resolveStatusMeta(sub.status, TASK_STATUS_META, { dot: '<span class="step-dot"></span>' }).dot;
      const shortT = (sub.title || sub.taskId || '').slice(0, 20);
      return `<button type="button" class="codex-branch-chip" data-open-callchain-task="${esc(sub.taskId)}" title="点击展开 ${esc(sub.title || sub.taskId)} 的调用链">${stDot}<span class="codex-branch-role">${esc(role)}</span><span class="codex-branch-title">${esc(shortT)}${(sub.title || '').length > 20 ? '…' : ''}</span><span class="codex-branch-arrow">›</span></button>`;
    }).join('');
    const moreChip = subtasks.length > 6
      ? `<button type="button" class="codex-branch-chip more" data-open-callchain-task="${esc(t.taskId)}">+${subtasks.length - 6} 更多分支 ›</button>`
      : '';
    return `<div class="codex-branch-bar" aria-label="可点击分支链路"><span class="codex-branch-label">链路 (${subtasks.length})</span>${chips}${moreChip}</div>`;
  };

  // Codex-Style Clean Finished Card: when a task is no longer live (succeeded / ready_for_review /
  // stopped / failed), render clean untruncated summary (Goal / Process / Result / Next Steps),
  // directly visible Edited Files card, compact clickable branch chips, and a collapsed details footer.
  if (!isLiveTask && !showApprovalCard) {
    const ckptCount = checkpoints.length;
    const subCount = subtasks.length;
    const footerSummaryParts = [
      statusMeta.terminalLabel,
      ckptCount > 0 ? `${ckptCount} 个检查点` : null,
      subCount > 0 ? `${subCount} 个子任务` : null,
    ].filter(Boolean).join(' · ');
    const detailsBody = `${planChecklistHtml}${subtasksHtml}${ckptTreeHtml}${stepsHtml}`;
    const collapsibleFooter = detailsBody
      ? `<details class="stable-steps-fold" data-fold-key="recap:${esc(t.taskId)}" style="margin-top:8px;">
          <summary style="display:flex;align-items:center;justify-content:space-between;gap:8px;">
            <span>${esc(footerSummaryParts)} · 查看检查点与执行详情</span>
          </summary>
          <div style="margin-top:8px;">${detailsBody}</div>
        </details>`
      : '';
    const isDebug = allowUserAction && Boolean(state.debugOpen);
    const debugBtns = isDebug
      ? `<button type="button" class="subtle-btn" data-open-callchain-task="${esc(t.taskId)}">调用链</button>
          <button type="button" class="subtle-btn" data-ckpt-task="${esc(t.taskId)}">Checkpoint</button>
          <button type="button" class="subtle-btn" data-trace-task="${esc(t.taskId)}">轨迹</button>`
      : '';
    const hasActions = Boolean(debugBtns || finishedOpBtnsHtml);
    const finishedStatsBarHtml = renderTaskExecutionStatsBarHtml(t, { compact: true, showLiveTimer: false });
    const reviewOwnerWait = resolveReviewOwnerWaitingApproval(t, state.allTasks || state.tasks || []);
    const reviewOwnerWaitBannerHtml = reviewOwnerWait
      ? `<div class="sub-card" style="margin-top:8px;border-color:rgba(251,191,36,0.45);background:rgba(251,191,36,0.08);display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;">
          <span style="font-size:12px;color:#fbbf24;">验收方 ${esc(reviewOwnerWait.ownerLabel)} 正在等待你的审批决定${reviewOwnerWait.approvalId ? `（${esc(reviewOwnerWait.approvalId)}）` : ''}</span>
          <span style="display:flex;gap:6px;flex-wrap:wrap;">
            <button type="button" class="subtle-btn" data-select-agent="${esc(reviewOwnerWait.ownerKey)}" data-proj-id="${esc(reviewOwnerWait.ownerProjId)}" data-scope-type="${esc(reviewOwnerWait.ownerScopeType)}" data-nav-push="1">前往 ${esc(reviewOwnerWait.ownerLabel)} 审批 →</button>
            <button type="button" class="subtle-btn" data-open-approval-inbox="1">打开审批收件箱</button>
          </span>
        </div>`
      : '';
    return `
      <article class="task-card ${borderClass}${isFocus} codex-finished-card" data-task-id="${esc(t.taskId)}">
        <div class="task-head" ${canEnterDirect ? `data-enter-task="${esc(t.taskId)}" data-agent-key="${esc(t.agentKey || state.agentKey || '')}" data-proj-id="${esc(t.projectId || state.projId || '')}" title="点击查看任务详情"` : ''}>
          <span class="task-title">${esc(t.title)}</span>
          <span class="task-stage">${stageDot}<span>${esc(t.semanticStage || '已完成')}</span></span>
        </div>
        ${finishedStatsBarHtml}
        ${reviewOwnerWaitBannerHtml}
        ${!hasSpokenConclusion ? conclusionHtml : ''}
        ${editedFilesHtml}
        ${isDebug ? renderCompactBranchChips() : ''}
        ${errHtml}
        ${collapsibleFooter}
        ${hasActions ? `<div class="task-actions" style="margin-top:8px;">
          ${debugBtns}
          ${finishedOpBtnsHtml}
        </div>` : ''}
      </article>
    `;
  }

  // Codex-Style Compact Live Turn: when actively running or queued (and not waiting for human approval),
  // collapse by default into 1 clean icon + short goal title + running shimmer animation + clickable branch pill.
  // Clicking expands the full plan/subtasks/steps details.
  if (isRunning && !showApprovalCard && !isWaitingTask) {
    const execPhase = resolveExecutionPhase(t, state.allTasks || state.tasks || []);
    const liveStageText = isTaskQueued(t)
      ? '排队待执行'
      : (execPhase.phase !== 'executing' ? execPhase.label : (t.semanticStage || execPhase.label));
    const liveIcon = isActivelyRunning
      ? '<span class="codex-live-spinner" aria-hidden="true"></span>'
      : '<span class="codex-queued-dot" aria-hidden="true">◷</span>';
    const liveSubCount = subtasks.filter((st) => isTaskLive(st)).length;
    const subBadgeLabel = formatChildGroupBadge(subtasks, isTaskLive);
    const isDebug = allowUserAction && Boolean(state.debugOpen);
    const liveSubBadge = subtasks.length > 0
      ? (readOnly
        ? `<span class="codex-live-chain-pill">${subBadgeLabel}</span>`
        : `<button type="button" class="codex-live-chain-pill" data-open-callchain-task="${esc(t.taskId)}" title="点击查看进度（活跃 ${liveSubCount} / 累计 ${subtasks.length}）">${subBadgeLabel} ›</button>`)
      : (isDebug
        ? `<button type="button" class="codex-live-chain-pill subtle" data-open-callchain-task="${esc(t.taskId)}" title="点击查看调用链">调用链 ›</button>`
        : '');
    // Live Focus Priority: prefer the model's explicit human-language `progressNote` (`focus`)
    // over raw internal tool call titles so the user always reads plain semantics.
    const explicitFocus = t.progressNote ? String(t.progressNote).trim() : '';
    const latestStepHint = explicitFocus
      || (steps.length > 0 ? String(steps[steps.length - 1]?.title || '').trim() : '');
    const allTasksRef = state.allTasks || state.tasks || [];
    const lastActivityChip = renderLastActivitySpanHtml(t, allTasksRef, { prefix: '', showClock: true });
    const lastActivityInline = renderLastActivitySpanHtml(t, allTasksRef, { prefix: '最近执行 ', compact: true });
    const stallBadgeHtml = renderStallBadgeHtml(t, allTasksRef);
    const stallBannerHtml = renderStallDiagnosisBannerHtml(t, allTasksRef, { readOnly });
    const liveTel = extractTaskTelemetry(t);
    const liveModel = liveTel.model;
    const modelLabel = liveTel.modelLabel;
    const liveStatsBarHtml = renderTaskExecutionStatsBarHtml(t, {
      compact: !isDebug,
      showLiveTimer: true,
      showIfEmpty: isDebug,
      prefixHtml: lastActivityChip ? `<span class="task-live-stat-chip is-activity">最近执行：${lastActivityChip}</span>` : '',
    });
    const shortGoalTitle = String(t.title || t.taskId || '').trim();
    const isOpenByDefault = Boolean(state.selectedTaskId === t.taskId || liveSubCount > 0);
    const hasStepsOrBranches = Boolean(stepsHtml);
    const technicalDetailsHtml = isDebug
      ? `${liveStatsBarHtml}${ownerMetaHtml}${retryHtml}${renderCompactBranchChips()}${stepsHtml}`
      : `${liveStatsBarHtml}${retryHtml}${hasStepsOrBranches ? `<details class="stable-steps-fold" data-fold-key="tech:${esc(t.taskId)}" style="margin-top:6px;">
          <summary><span>查看执行细节</span></summary>
          <div style="margin-top:6px;">${ownerMetaHtml}${renderCompactBranchChips()}${stepsHtml}</div>
        </details>` : ''}`;
    const liveDebugBtns = isDebug
      ? `<button type="button" class="subtle-btn" data-open-task-tree="${esc(t.taskId)}" data-agent-key="${esc(t.agentKey || state.agentKey || '')}" data-proj-id="${esc(t.projectId || state.projId || '')}">任务拆解</button>
            <button type="button" class="subtle-btn" data-open-callchain-task="${esc(t.taskId)}">调用链</button>
            <button type="button" class="subtle-btn" data-trace-task="${esc(t.taskId)}">只读观测</button>
            <button type="button" class="subtle-btn" data-ckpt-task="${esc(t.taskId)}">Checkpoint</button>`
      : '';
    return `
      <details class="task-card ${borderClass}${isFocus} codex-live-card${isActivelyRunning ? ' is-shimmering' : ''}${stallBadgeHtml ? ' is-stall-suspected' : ''}" data-task-id="${esc(t.taskId)}" data-fold-key="livecard:${esc(t.taskId)}"${isOpenByDefault ? ' open' : ''}>
        <summary class="codex-live-summary">
          <span class="codex-live-left">
            ${liveIcon}
            <span class="codex-live-title" title="${esc(shortGoalTitle)}">${esc(shortGoalTitle)}</span>
            ${latestStepHint && latestStepHint !== shortGoalTitle ? `<span class="codex-live-subhint">${esc(latestStepHint.slice(0, 44))}${latestStepHint.length > 44 ? '…' : ''}</span>` : ''}
          </span>
          <span class="codex-live-right">
            ${stallBadgeHtml}
            ${liveSubBadge}
            <span class="codex-live-stage">${esc(liveStageText)}</span>
            ${lastActivityInline}
            ${stageTimer}
            ${isDebug && liveModel ? `<span class="codex-live-model-pill" title="${esc(modelLabel)}">${esc(liveModel)}</span>` : ''}
            ${canEnterDirect ? `<button type="button" class="codex-live-enter-btn" data-enter-task="${esc(t.taskId)}" data-agent-key="${esc(t.agentKey || state.agentKey || '')}" data-proj-id="${esc(t.projectId || state.projId || '')}">进入会话 →</button>` : ''}
          </span>
        </summary>
        <div class="codex-live-body">
          ${stallBannerHtml}
          ${planChecklistHtml}
          ${subtasksHtml}
          ${technicalDetailsHtml}
          ${readOnly ? '' : `<div class="task-actions">
            ${canEnterDirect ? `<button type="button" class="send-btn" data-enter-task="${esc(t.taskId)}" data-agent-key="${esc(t.agentKey || state.agentKey || '')}" data-proj-id="${esc(t.projectId || state.projId || '')}">进入会话 →</button>` : ''}
            ${liveDebugBtns}
            ${canStop ? `<button type="button" class="subtle-btn" data-stop-task="${esc(t.taskId)}">停止任务</button>` : ''}
            ${isDebug ? `<button type="button" class="subtle-btn" data-remove-task="${esc(t.taskId)}">移除</button>` : ''}
          </div>`}
        </div>
      </details>
    `;
  }

  const fallbackAllTasks = state.allTasks || state.tasks || [];
  const fallbackLastAct = isRunning ? renderLastActivitySpanHtml(t, fallbackAllTasks, { prefix: '最近 ', compact: true }) : '';
  const fallbackStallBanner = isRunning ? renderStallDiagnosisBannerHtml(t, fallbackAllTasks, { readOnly }) : '';
  const fallbackStatsBarHtml = renderTaskExecutionStatsBarHtml(t, { compact: true, showLiveTimer: isRunning });
  const isFallbackDebug = allowUserAction && Boolean(state.debugOpen);
  const hasHumanDecisionCard = allowUserAction && requiresHumanAction && (isWaitingTask || showApprovalCard);
  const footerPolicy = evaluateSessionFallbackFooterPolicy({
    hasHumanDecisionCard,
    isDebug: isFallbackDebug,
  });
  const fallbackPrimaryActionBtns = [
    canEnterDirect ? `<button type="button" class="send-btn" data-enter-task="${esc(t.taskId)}" data-agent-key="${esc(t.agentKey || state.agentKey || '')}" data-proj-id="${esc(t.projectId || state.projId || '')}">进入会话 →</button>` : '',
    footerPolicy.showLifecycleOps ? fallbackOpBtnsHtml : '',
    footerPolicy.showRemove ? `<button type="button" class="subtle-btn" data-remove-task="${esc(t.taskId)}">移除</button>` : '',
  ].filter(Boolean).join('\n        ');
  const fallbackActionsHtml = readOnly || !fallbackPrimaryActionBtns
    ? ''
    : `<div class="task-actions">
        ${fallbackPrimaryActionBtns}
      </div>`;
  const fallbackDebugFoldHtml = readOnly || !footerPolicy.showDebugFold
    ? ''
    : `<details class="stable-steps-fold task-card-debug-fold" data-fold-key="waitdebug:${esc(t.taskId)}">
        <summary>调试观测入口</summary>
        <div class="task-actions" style="margin-top:6px;">
          <button type="button" class="subtle-btn" data-open-task-tree="${esc(t.taskId)}" data-agent-key="${esc(t.agentKey || state.agentKey || '')}" data-proj-id="${esc(t.projectId || state.projId || '')}">任务拆解</button>
          <button type="button" class="subtle-btn" data-open-callchain-task="${esc(t.taskId)}">调用链</button>
          <button type="button" class="subtle-btn" data-trace-task="${esc(t.taskId)}">只读观测</button>
          <button type="button" class="subtle-btn" data-ckpt-task="${esc(t.taskId)}">Checkpoint</button>
        </div>
      </details>`;
  return `
    <article class="task-card ${borderClass}${isFocus}" data-task-id="${esc(t.taskId)}">
      <div class="task-head" ${canEnterDirect ? `data-enter-task="${esc(t.taskId)}" data-agent-key="${esc(t.agentKey || state.agentKey || '')}" data-proj-id="${esc(t.projectId || state.projId || '')}" title="点击直接进入该任务"` : ''}>
        <span class="task-title">${esc(t.title)}</span>
        <span class="task-stage">${stageDot}<span>${esc(t.semanticStage || '处理中')}</span>${fallbackLastAct}${stageTimer}${canEnterDirect && isRunning ? '<span class="enter-hint">进入 ›</span>' : ''}</span>
      </div>
      ${fallbackStallBanner}
      ${fallbackStatsBarHtml}
      ${ownerMetaHtml}
      ${retryHtml}
      ${renderCompactBranchChips()}
      ${planChecklistHtml}
      ${subtasksHtml}
      ${conclusionHtml}
      ${editedFilesHtml}
      ${stepsHtml}
      ${ckptTreeHtml}
      ${t.output && !isRunning && !isWaitingTask && !hasSpokenConclusion && !conclusionHtml && !hasCkpts ? `<div class="task-output"><div class="md-body">${renderMarkdown(t.output)}</div></div>` : ''}
      ${!showApprovalCard ? errHtml : ''}
      ${approvalCardHtml}
      ${waitingHtml}
      ${fallbackActionsHtml}
      ${fallbackDebugFoldHtml}
    </article>
  `;
}

/**
 * @table:ui object=SessionWaitingCardFooterPolicy kind=session_waiting_card_footer_policy module=task_card
 * Pure policy table controlling fallback card footer actions and diagnostic fold visibility.
 */
const SESSION_WAITING_CARD_FOOTER_POLICY_TABLE = Object.freeze([
  Object.freeze({ hasHumanDecisionCard: true,  isDebug: false, showLifecycleOps: false, showDebugFold: false, showRemove: false }),
  Object.freeze({ hasHumanDecisionCard: true,  isDebug: true,  showLifecycleOps: false, showDebugFold: true,  showRemove: false }),
  Object.freeze({ hasHumanDecisionCard: false, isDebug: false, showLifecycleOps: true,  showDebugFold: false, showRemove: false }),
  Object.freeze({ hasHumanDecisionCard: false, isDebug: true,  showLifecycleOps: true,  showDebugFold: true,  showRemove: true  }),
]);

function evaluateSessionFallbackFooterPolicy({ hasHumanDecisionCard = false, isDebug = false } = {}) {
  const row = SESSION_WAITING_CARD_FOOTER_POLICY_TABLE.find(
    (r) => r.hasHumanDecisionCard === Boolean(hasHumanDecisionCard) && r.isDebug === Boolean(isDebug),
  );
  return row || SESSION_WAITING_CARD_FOOTER_POLICY_TABLE[0];
}

const SESSION_FINISHED_OP_TABLE = [
  { op: 'close',   label: '验收关闭',     cls: 'send-btn',   attrName: 'data-close-task' },
  { op: 'resume',  label: '继续执行',     cls: 'subtle-btn', attrName: 'data-resume-task' },
  { op: 'reopen',  label: '重新打开执行', cls: 'subtle-btn', attrName: 'data-reopen-task' },
  { op: 'archive', label: '归档',         cls: 'subtle-btn', attrName: 'data-archive-task' },
];

const SESSION_FALLBACK_OP_TABLE = [
  { op: 'close',   label: '验收关闭',     cls: 'send-btn',   attrName: 'data-close-task' },
  { op: 'stop',    label: '停止任务',     cls: 'subtle-btn', attrName: 'data-stop-task' },
  { op: 'resume',  label: '继续执行',     cls: 'subtle-btn', attrName: 'data-resume-task' },
  { op: 'reopen',  label: '重新打开执行', cls: 'subtle-btn', attrName: 'data-reopen-task' },
  { op: 'archive', label: '归档',         cls: 'subtle-btn', attrName: 'data-archive-task' },
];

function renderSessionTaskOpButtons(task, table) {
  return renderOpButtons(
    task,
    table.map((spec) => ({
      op: spec.op,
      label: spec.label,
      cls: spec.cls,
      attrs: `${spec.attrName}="${esc(task.taskId)}"`,
    })),
  );
}

export const BOARD_CARD_OP_TABLE = [
  { op: 'close',   label: '验收关闭', cls: 'send-btn',            attrName: 'data-close-task' },
  { op: 'resume',  label: '继续',     cls: 'subtle-btn',          attrName: 'data-resume-task' },
  { op: 'reopen',  label: '重开',     cls: 'subtle-btn',          attrName: 'data-reopen-task' },
  { op: 'stop',    label: '停止',     cls: 'subtle-btn danger-btn', attrName: 'data-stop-task' },
  { op: 'audit',   label: 'Review',   cls: 'subtle-btn',          attrName: 'data-audit-task' },
  { op: 'archive', label: '归档',     cls: 'subtle-btn',          attrName: 'data-archive-task' },
];

function renderBoardTaskOpButtons(task, readOnly = false) {
  if (readOnly) return '';
  const specs = BOARD_CARD_OP_TABLE.map((spec) => ({
    op: spec.op,
    label: spec.label,
    cls: spec.cls,
    attrs: `${spec.attrName}="${esc(task.taskId)}" data-board-card-action="1"`,
  }));
  return renderOpButtons(task, specs);
}

const BOARD_BUSINESS_BADGE_FALLBACK = {
  executing: { label: '执行中', cls: 'pc-biz-executing' },
  waiting_dependency: { label: '等待依赖', cls: 'pc-biz-waiting' },
  waiting_human: { label: '待介入', cls: 'pc-biz-waiting' },
  pending_review: { label: '待审查', cls: 'pc-biz-review' },
  completed: { label: '已完成', cls: 'pc-biz-completed' },
  idle: { label: '已结束', cls: 'pc-biz-idle' },
  failed: { label: '失败', cls: 'pc-biz-failed' },
};

function renderBoardCardStatusHtml(task, opts = {}) {
  if (!task.businessStatus && !task.runtimeStatus) return formatTaskTrackingBadge(task);
  const rtKey = String(task.runtimeStatus || '').trim().toLowerCase();
  if (rtKey === 'running' || rtKey === 'offline') {
    return renderDualStatusBadgesHtml(task.businessStatus || 'idle', rtKey, {
      compact: true,
      businessSchema: opts.memberBusinessStatuses,
      runtimeSchema: opts.memberRuntimeStatuses,
    });
  }
  const bizKey = String(task.businessStatus || 'idle').trim().toLowerCase();
  const schemaMeta = opts.memberBusinessStatuses?.[bizKey] || BOARD_BUSINESS_BADGE_FALLBACK[bizKey];
  const label = schemaMeta?.label || bizKey;
  const cls = schemaMeta?.cls || BOARD_BUSINESS_BADGE_FALLBACK[bizKey]?.cls || 'pc-biz-idle';
  return `<span class="pc-status-badge ${esc(cls)}">${esc(label)}</span>`;
}

/**
 * Render a Project Center Board Kanban card strictly from backend projection + `availableOperations`.
 */
export function renderBoardKanbanCardHtml(task, opts = {}) {
  const readOnly = Boolean(opts.readOnly);
  const displayTitle = task.displayTitle || cleanTaskDisplayTitle(task.title || task.taskId || '');
  const hasAttributedSource = Boolean(task.sourceActorLabel || task.sourceProjectName);
  const sourceHtml = hasAttributedSource
    ? `<span class="pc-source-pill">${esc(formatAttributedOwnerLabel(task))}</span>`
    : `${renderRoleChipHtml(task, { labelMode: 'short', extraCls: 'board-role-pill' })}<span>${esc(formatOwnerLabel(task.owner || task.currentOwner || task.agentKey, task.ownerDisplayName))}</span>`;
  const progress = String(task.currentProgress || task.checkpoint?.title || task.checkpoint?.summary || task.progressNote || '').replace(/\s+/g, ' ').trim();
  const depCount = Array.isArray(task.dependsOn) ? task.dependsOn.length : 0;
  const revCount = Array.isArray(task.dependents) ? task.dependents.length : 0;
  const delivMeta = resolveDeliveryOutcomeMeta(task.deliveryOutcome);
  const hideDuplicateDeliv = task.businessStatus === 'pending_review' && task.deliveryOutcome === 'executed_pending_review';
  const updatedLabel = formatTimelineTime(task.updatedAt || task.createdAt);
  const statusHtml = renderBoardCardStatusHtml(task, opts);
  const opBtnsHtml = renderBoardTaskOpButtons(task, readOnly);
  const liveActHtml = renderLastActivitySpanHtml(task, state.allTasks || state.tasks || [], { prefix: '最近执行 ', compact: true });
  const sessionAgentKey = task.owner || task.currentOwner || task.agentKey || '';
  const sessionBtnHtml = !readOnly
    ? `<button type="button" class="subtle-btn pc-touch-btn" data-board-open-session="${esc(task.taskId)}" data-agent-key="${esc(sessionAgentKey)}" data-board-card-action="1">查看会话</button>`
    : '';
  const graphBtnHtml = (!readOnly && (opts.canFocusScope || revCount > 0))
    ? `<button type="button" class="subtle-btn pc-touch-btn" data-board-open-graph="${esc(task.taskId)}" data-board-card-action="1">拓扑图</button>`
    : '';
  const focusBtnHtml = (!readOnly && opts.canFocusScope)
    ? `<button type="button" class="subtle-btn pc-touch-btn" data-board-focus-root="${esc(task.taskId)}" data-board-card-action="1">聚焦目标</button>`
    : '';
  const hasActions = Boolean(opBtnsHtml || focusBtnHtml || graphBtnHtml || sessionBtnHtml);
  const kanbanStatsHtml = renderTaskExecutionStatsBarHtml(task, { compact: true, showLiveTimer: true });

  return `
    <article class="pc-kanban-card${task.deadProducer ? ' is-dead-producer' : ''}" data-board-open-task="${esc(task.taskId)}" data-task-id="${esc(task.taskId)}" tabindex="0" role="button" aria-label="查看任务详情：${esc(displayTitle)}">
      <div class="pc-kanban-card-meta">
        ${sourceHtml}
        ${updatedLabel ? `<span class="timeline-time-pill" style="margin-left:auto;">${esc(updatedLabel)}</span>` : ''}
      </div>
      <div class="pc-kanban-card-title" title="${esc(task.title)}">${esc(displayTitle)}</div>
      <div class="pc-kanban-card-status-row">
        ${statusHtml}
        ${liveActHtml}
        ${(!hideDuplicateDeliv && delivMeta) ? `<span class="pc-status-badge ${esc(delivMeta.badgeCls)}">${esc(delivMeta.label)}</span>` : ''}
      </div>
      ${task.deadProducer ? `<div class="pc-graph-dead-box" style="font-size:10.5px;">⚠ 上游已终止${task.recoveryOwner ? ` · ${esc(formatOwnerLabel(task.recoveryOwner))}` : ''}</div>` : ''}
      ${progress ? `<div class="pc-kanban-card-progress">${esc(progress)}</div>` : ''}
      ${kanbanStatsHtml}
      ${(depCount > 0 || revCount > 0 || task.reportPath) ? `<div class="pc-kanban-card-meta">
        ${depCount > 0 ? `<span class="pc-scope-chip" title="前置依赖数">依赖 ${depCount}</span>` : ''}
        ${revCount > 0 ? `<span class="pc-scope-chip" title="下游任务数">下游 ${revCount}</span>` : ''}
        ${task.reportPath ? '<span class="pc-scope-chip">📄 交付报告</span>' : ''}
      </div>` : ''}
      ${hasActions ? `<div class="pc-kanban-card-actions">${opBtnsHtml}${focusBtnHtml}${graphBtnHtml}${sessionBtnHtml}</div>` : ''}
    </article>`;
}

/**
 * Render a Project Center Board List table row (`工作内容 | 负责人 | 状态 | 当前进展 | 依赖 | 交付`).
 */
export function renderBoardListRowHtml(task, opts = {}) {
  const readOnly = Boolean(opts.readOnly);
  const displayTitle = task.displayTitle || cleanTaskDisplayTitle(task.title || task.taskId || '');
  const hasAttributedSource = Boolean(task.sourceActorLabel || task.sourceProjectName);
  const ownerLabel = hasAttributedSource
    ? formatAttributedOwnerLabel(task)
    : formatOwnerLabel(task.owner || task.currentOwner || task.agentKey, task.ownerDisplayName);
  const issuerLabel = task.issuer ? formatOwnerLabel(task.issuer) : '';
  const roleChipHtml = hasAttributedSource ? '' : renderRoleChipHtml(task, { labelMode: 'short', extraCls: 'board-role-pill' });
  const progress = String(task.currentProgress || task.checkpoint?.title || task.checkpoint?.summary || task.progressNote || '—').replace(/\s+/g, ' ').trim();
  const depCount = Array.isArray(task.dependsOn) ? task.dependsOn.length : 0;
  const revCount = Array.isArray(task.dependents) ? task.dependents.length : 0;
  const delivMeta = resolveDeliveryOutcomeMeta(task.deliveryOutcome);
  const updatedLabel = formatTimelineTime(task.updatedAt || task.createdAt);
  const statusHtml = renderBoardCardStatusHtml(task, opts);
  const depText = depCount > 0 || revCount > 0
    ? `${depCount > 0 ? `前置 ${depCount}` : ''}${depCount > 0 && revCount > 0 ? ' / ' : ''}${revCount > 0 ? `下游 ${revCount}` : ''}`
    : '无';
  const delivHtml = delivMeta
    ? `<span class="pc-status-badge ${esc(delivMeta.badgeCls)}">${esc(delivMeta.label)}</span>${task.reportPath ? '<div class="muted" style="font-size:10.5px;margin-top:2px;">📄 含完整报告</div>' : ''}`
    : (task.reportPath ? '<span class="pc-scope-chip">📄 交付报告</span>' : '<span class="muted">—</span>');
  const opBtnsHtml = renderBoardTaskOpButtons(task, readOnly);
  const sessionAgentKey = task.owner || task.currentOwner || task.agentKey || '';
  const sessionBtnHtml = !readOnly
    ? `<button type="button" class="subtle-btn pc-touch-btn" data-board-open-session="${esc(task.taskId)}" data-agent-key="${esc(sessionAgentKey)}" data-board-card-action="1">查看会话</button>`
    : '';
  const liveActHtml = renderLastActivitySpanHtml(task, state.allTasks || state.tasks || [], { prefix: '最近执行 ', compact: true });
  const rowStatsHtml = renderTaskExecutionStatsBarHtml(task, { compact: true, showLiveTimer: true });

  return `
    <tr class="pc-list-row" data-board-open-task="${esc(task.taskId)}" data-task-id="${esc(task.taskId)}">
      <td>
        <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
          ${roleChipHtml}
          <strong title="${esc(task.title)}">${esc(displayTitle)}</strong>
        </div>
        ${rowStatsHtml}
        ${Array.isArray(task.writeScope) && task.writeScope.length > 0 ? `<div class="muted" style="font-size:10.5px;margin-top:3px;">${esc(task.writeScope.slice(0, 2).join(', '))}${task.writeScope.length > 2 ? ` +${task.writeScope.length - 2}` : ''}</div>` : ''}
      </td>
      <td>
        <div>${esc(ownerLabel)}</div>
        ${issuerLabel ? `<div class="muted" style="font-size:10.5px;">派发：${esc(issuerLabel)}</div>` : ''}
      </td>
      <td><div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">${statusHtml}${liveActHtml}</div></td>
      <td>
        <div style="max-width:260px;line-height:1.4;">${esc(progress.length > 96 ? `${progress.slice(0, 96)}…` : progress)}</div>
        ${updatedLabel ? `<div class="muted" style="font-size:10.5px;margin-top:2px;">${esc(updatedLabel)}</div>` : ''}
      </td>
      <td>
        <div>${esc(depText)}</div>
        ${task.waitingReason ? `<div style="font-size:10.5px;color:#fcd34d;margin-top:2px;">${esc(task.waitingReason)}</div>` : ''}
      </td>
      <td>
        <div>${delivHtml}</div>
        ${(opBtnsHtml || sessionBtnHtml) ? `<div class="pc-kanban-card-actions" style="border-top:0;padding-top:4px;">${opBtnsHtml}${sessionBtnHtml}</div>` : ''}
      </td>
    </tr>`;
}
