/**
 * Components layer: sole owner of collapsible work and checkpoint tree markup.
 * Exports tree, checklist, edited-file, and three-layer checkpoint renderers.
 */

import { esc } from '../operators/task-tree.js';
import { projectCheckpoint3Layers, renderMarkdown } from '../operators/checkpoint-view.js';
import { isTaskLive, resolvePlanStepStatus } from '../operators/op-table.js';

export function renderWinTreeNode({ cardClass = '', dataAttr = '', foldKey = '', headHtml = '', bodyHtml = '', childrenHtml = '', open = true }) {
  const hasChildren = Boolean(childrenHtml && childrenHtml.trim());
  const foldAttr = foldKey ? ` data-fold-key="${esc(foldKey)}"` : '';
  if (hasChildren) {
    return `
      <li class="win-tree-item" ${dataAttr}>
        <div class="${cardClass}">
          <details class="win-tree-fold"${foldAttr}${open ? ' open' : ''}>
            <summary class="win-tree-summary">${headHtml}</summary>
            ${bodyHtml}
            <ul class="win-tree-children">${childrenHtml}</ul>
          </details>
        </div>
      </li>
    `;
  }
  return `
    <li class="win-tree-item" ${dataAttr}>
      <div class="${cardClass}">
        <div class="win-tree-leaf-row"><span class="win-tree-leaf-dot">·</span>${headHtml}</div>
        ${bodyHtml}
      </div>
    </li>
  `;
}

export function renderPlanChecklistHtml(planSteps, taskLiveFlag = true, taskStatus = '') {
  if (!Array.isArray(planSteps) || planSteps.length === 0) return '';
  const isTerminalTask = !taskLiveFlag || (!isTaskLive(taskStatus) && taskStatus !== 'ready_for_review' && Boolean(taskStatus));
  const renderStepRow = (s) => {
    const rawSt = s.status || 'pending';
    // When a task has already terminated, any historical open step (pending/in_progress/edited)
    // is reconciled visually as closed/skipped rather than appearing stuck open.
    const st = resolvePlanStepStatus(rawSt, isTerminalTask, false);
    const icon = st === 'done'
      ? '<span class="plan-icon done" aria-label="已完成">✓</span>'
      : (st === 'in_progress'
        ? '<span class="plan-icon spinner" aria-label="执行中"><i></i><i></i><i></i><i></i></span>'
        : (st === 'removed'
          ? '<span class="plan-icon removed" aria-label="已移除">×</span>'
          : (st === 'skipped'
            ? '<span class="plan-icon removed" aria-label="任务已结束">–</span>'
            : (st === 'failed'
              ? '<span class="plan-icon failed" aria-label="失败">!</span>'
              : '<span class="plan-icon pending" aria-label="待执行">○</span>'))));
    const badge = st === 'removed'
      ? '<span class="plan-tag removed">已移除</span>'
      : (st === 'skipped'
        ? '<span class="plan-tag removed">已结束</span>'
        : ((rawSt === 'edited' || s.previousTitle) ? `<span class="plan-tag edited" title="原步骤：${esc(s.previousTitle || '')}">已编辑</span>` : ''));
    return `<div class="plan-step-row status-${esc(st)}">
      ${icon}
      <span class="plan-step-title">${esc(s.title)}</span>
      ${badge}
    </div>`;
  };
  const removedSteps = planSteps.filter((s) => (s.status || 'pending') === 'removed');
  const activeSteps = planSteps.filter((s) => (s.status || 'pending') !== 'removed');
  const removedTopHtml = removedSteps.length > 0
    ? `<details class="plan-removed-fold" data-fold-key="plan-removed">
        <summary>历史变更 · 已移除 ${removedSteps.length} 项旧步骤</summary>
        <div class="plan-removed-list">${removedSteps.map(renderStepRow).join('')}</div>
      </details>`
    : '';
  return `<div class="task-plan-checklist">${removedTopHtml}${activeSteps.map(renderStepRow).join('')}</div>`;
}

export function renderEditedFilesCard(checkpoints) {
  const fileMap = new Map();
  for (const c of checkpoints || []) {
    const list = Array.isArray(c?.compressed?.fileChanges) ? c.compressed.fileChanges : [];
    for (const fc of list) {
      if (!fc?.path) continue;
      const prev = fileMap.get(fc.path) || { path: fc.path, added: 0, removed: 0, diff: '' };
      prev.added += Number(fc.added || 0);
      prev.removed += Number(fc.removed || 0);
      if (fc.diff) prev.diff = prev.diff ? `${prev.diff}\n${fc.diff}` : String(fc.diff);
      fileMap.set(fc.path, prev);
    }
  }
  const files = Array.from(fileMap.values());
  if (files.length === 0) return '';
  const totalAdd = files.reduce((s, f) => s + f.added, 0);
  const totalDel = files.reduce((s, f) => s + f.removed, 0);
  const payload = encodeURIComponent(JSON.stringify(files));
  const renderFileRow = (f) => `
    <div class="edited-files-row clickable" data-open-change-path="${esc(f.path)}">
      <span class="edited-file-path">${esc(f.path)}</span>
      <span class="edited-file-stats"><span class="diff-add">+${f.added}</span> <span class="diff-del">-${f.removed}</span></span>
    </div>
  `;
  const visibleFiles = files.slice(0, 3);
  const extraFiles = files.slice(3);
  const extraHtml = extraFiles.length > 0
    ? `<details class="edited-files-more">
        <summary>Show ${extraFiles.length} more files</summary>
        ${extraFiles.map(renderFileRow).join('')}
      </details>`
    : '';
  return `
    <div class="edited-files-card" data-changes-payload="${esc(payload)}">
      <div class="edited-files-head">
        <span>修改了 ${files.length} 个文件 <span class="diff-add">+${totalAdd}</span> <span class="diff-del">-${totalDel}</span></span>
        <button type="button" class="view-changes-btn" data-open-changes="1">View changes</button>
      </div>
      ${visibleFiles.map(renderFileRow).join('')}
      ${extraHtml}
    </div>
  `;
}

export function renderCheckpoint3LayerItem(taskId, c, opts = {}) {
  const openLevel2 = Boolean(opts.openLevel2);
  const extraMeta = opts.extraMeta || '';
  const {
    titleRaw,
    title50,
    tsLabel,
    purposeText,
    processBrief,
    summaryText,
    detailBase,
    detailFullMd,
  } = projectCheckpoint3Layers(c);
  const editedFilesHtml = renderEditedFilesCard([c]);
  const editBtn = `<button type="button" class="subtle-btn" data-toggle-edit-ckpt="${esc(c.checkpointId)}">编辑</button>`;
  const removeCkptBtn = `<button type="button" class="subtle-btn" data-remove-ckpt-task="${esc(taskId)}" data-remove-ckpt-id="${esc(c.checkpointId)}">移除</button>`;
  return `
    <div class="ckpt-node" data-ckpt-id="${esc(c.checkpointId)}" data-ckpt-task="${esc(taskId)}">
      <details class="ckpt-3layer" data-fold-key="ckpt:${esc(c.checkpointId)}"${openLevel2 ? ' open' : ''}>
        <summary class="ckpt-node-head">
          <span class="ckpt-title-50" title="${esc(titleRaw)}">${esc(title50)}</span>
          <span class="ckpt-head-right">
            ${tsLabel ? `<span class="muted" style="font-size:10.5px;">${esc(tsLabel)}</span>` : ''}
            ${extraMeta}
            ${editBtn}${removeCkptBtn}
          </span>
        </summary>
        <div class="ckpt-layer-summary">
          ${purposeText ? `<div class="ckpt-field"><span class="ckpt-field-label">目标</span><span>${esc(purposeText.length > 140 ? `${purposeText.slice(0, 139)}…` : purposeText)}</span></div>` : ''}
          ${processBrief ? `<div class="ckpt-field"><span class="ckpt-field-label">过程</span><span>${esc(processBrief)}</span></div>` : ''}
          <div class="ckpt-field"><span class="ckpt-field-label">总结</span><div class="md-body" style="flex:1;min-width:0;">${renderMarkdown(summaryText || '已完成')}</div></div>
          ${(detailFullMd || editedFilesHtml) ? `
            <details class="debug-ckpt-detail" data-fold-key="ckpt-detail:${esc(c.checkpointId)}" style="margin-top:4px;">
              <summary>查看详情（第 3 层）</summary>
              ${detailFullMd ? `<div class="md-body debug-ckpt-md">${renderMarkdown(detailFullMd)}</div>` : ''}
              ${editedFilesHtml}
            </details>
          ` : ''}
        </div>
        <form class="ckpt-edit-form" data-edit-ckpt-form="${esc(c.checkpointId)}" data-edit-ckpt-task="${esc(taskId)}" hidden>
          <input type="text" name="title" maxlength="50" value="${esc(titleRaw.slice(0, 50))}" placeholder="精华标题（≤50字）" class="approval-note-input" />
          <textarea name="summary" rows="2" placeholder="总结（目标/过程/结果）" class="approval-note-input">${esc(summaryText)}</textarea>
          <textarea name="detail" rows="3" placeholder="详情" class="approval-note-input">${esc(detailBase)}</textarea>
          <div style="display:flex;gap:6px;"><button type="submit" class="send-btn">保存修改</button><button type="button" class="subtle-btn" data-toggle-edit-ckpt="${esc(c.checkpointId)}">取消</button></div>
        </form>
      </details>
    </div>
  `;
}
