/**
 * Components layer: sole owner of the file changes modal and line diff presentation.
 * Exports open, close, file selection, content, and diff rendering helpers.
 */

import { esc } from '../operators/task-tree.js';

export function renderDiffLines(diff) {
  return String(diff).split('\n').map((line) => {
    const cls = line.startsWith('+') && !line.startsWith('+++')
      ? 'diff-add'
      : (line.startsWith('-') && !line.startsWith('---') ? 'diff-del' : 'diff-ctx');
    return `<span class="${cls}">${esc(line)}</span>`;
  }).join('');
}

export function renderDiffWithLineNumbers(diff) {
  if (!diff) return '<div class="changes-empty">暂无具体行级变更内容</div>';
  let oldLine = 1;
  let newLine = 1;
  return String(diff).split('\n').map((line) => {
    const hunkMatch = line.match(/^@@\s+-(\d+)(?:,\d+)?\s+\+(\d+)(?:,\d+)?\s+@@/);
    if (hunkMatch) {
      oldLine = Number(hunkMatch[1]);
      newLine = Number(hunkMatch[2]);
      return `<div class="changes-diff-row diff-hunk"><span class="changes-ln">…</span><span class="changes-ln">…</span><span class="changes-code">${esc(line)}</span></div>`;
    }
    if (line.startsWith('+++') || line.startsWith('---') || line.startsWith('diff ') || line.startsWith('index ')) {
      return `<div class="changes-diff-row diff-meta"><span class="changes-ln"></span><span class="changes-ln"></span><span class="changes-code">${esc(line)}</span></div>`;
    }
    if (line.startsWith('+')) {
      const ln = newLine++;
      return `<div class="changes-diff-row diff-add"><span class="changes-ln"></span><span class="changes-ln">${ln}</span><span class="changes-code">${esc(line)}</span></div>`;
    }
    if (line.startsWith('-')) {
      const ln = oldLine++;
      return `<div class="changes-diff-row diff-del"><span class="changes-ln">${ln}</span><span class="changes-ln"></span><span class="changes-code">${esc(line)}</span></div>`;
    }
    const oLn = oldLine++;
    const nLn = newLine++;
    return `<div class="changes-diff-row diff-ctx"><span class="changes-ln">${oLn}</span><span class="changes-ln">${nLn}</span><span class="changes-code">${esc(line)}</span></div>`;
  }).join('');
}

let activeChangesModalState = null;

export function renderChangesModalContent() {
  const modal = document.getElementById('changes-modal');
  if (!modal || !activeChangesModalState) return;
  const { files, selectedPath } = activeChangesModalState;
  const totalAdd = files.reduce((acc, f) => acc + Number(f.added || 0), 0);
  const totalDel = files.reduce((acc, f) => acc + Number(f.removed || 0), 0);
  const selected = files.find((f) => f.path === selectedPath) || files[0];
  const fileListHtml = files.map((f) => {
    const isActive = selected && f.path === selected.path;
    const base = f.path.split('/').pop() || f.path;
    return `
      <button type="button" class="changes-file-item ${isActive ? 'active' : ''}" data-select-change-path="${esc(f.path)}" title="${esc(f.path)}">
        <span class="changes-file-name">${esc(base)}</span>
        <span class="changes-file-path">${esc(f.path)}</span>
        <span class="changes-file-stats"><span class="stat-add">+${f.added}</span><span class="stat-del">-${f.removed}</span></span>
      </button>
    `;
  }).join('');
  modal.innerHTML = `
    <div class="changes-modal-backdrop" data-close-changes-modal></div>
    <div class="changes-modal-dialog">
      <div class="changes-modal-header">
        <div class="changes-modal-title">
          <span>文件变更详情</span>
          <span class="changes-modal-summary">${files.length} 个文件 <span class="stat-add">+${totalAdd}</span><span class="stat-del">-${totalDel}</span></span>
        </div>
        <button type="button" class="subtle-btn" data-close-changes-modal>关闭</button>
      </div>
      <div class="changes-modal-body">
        <div class="changes-file-list">${fileListHtml}</div>
        <div class="changes-diff-pane">
          <div class="changes-diff-filehead">
            <span class="changes-diff-filepath">${esc(selected?.path || '')}</span>
            <span><span class="stat-add">+${selected?.added ?? 0}</span><span class="stat-del">-${selected?.removed ?? 0}</span></span>
          </div>
          <div class="changes-diff-scroll">${renderDiffWithLineNumbers(selected?.diff || '')}</div>
        </div>
      </div>
    </div>
  `;
}

export function openChangesModal(files, selectedPath) {
  const modal = document.getElementById('changes-modal');
  if (!modal || !Array.isArray(files) || files.length === 0) return;
  activeChangesModalState = {
    files,
    selectedPath: selectedPath || files[0].path,
  };
  renderChangesModalContent();
  modal.classList.remove('hidden');
}

export function selectChangesModalFile(path) {
  if (!activeChangesModalState) return;
  activeChangesModalState.selectedPath = path;
  renderChangesModalContent();
}

export function closeChangesModal() {
  const modal = document.getElementById('changes-modal');
  if (modal) {
    modal.classList.add('hidden');
    modal.innerHTML = '';
  }
  activeChangesModalState = null;
}
