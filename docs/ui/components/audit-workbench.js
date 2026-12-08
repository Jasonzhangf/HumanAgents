/**
 * Components layer: sole owner of the Deep Audit Checklist Workbench markup & interaction.
 * Lets users check/uncheck common audit dimensions, edit or add custom criteria & per-project
 * architecture notes, and one-click fill or submit structured audit prompts to the project Auditor.
 */

import { apiClient } from '../api/client.js';
import { esc } from '../operators/task-tree.js';
import {
  AUDIT_SCOPES,
  AUDIT_PRESETS,
  loadAuditItems,
  saveAuditItems,
  resetAuditItems,
  loadSelectedScope,
  saveSelectedScope,
  loadProjectArchNote,
  saveProjectArchNote,
  buildAuditPrompt,
  buildSingleAuditItemPrompt,
} from '../operators/audit-templates.js';

let editingItemId = null;
let addingCustomItem = false;

export function renderAuditWorkbenchHtml({ projectId, projectName, projectCwd }) {
  const items = loadAuditItems();
  const scopeId = loadSelectedScope();
  const archNote = loadProjectArchNote(projectId);
  const checkedCount = items.filter((it) => it.checked).length;

  const scopePillsHtml = AUDIT_SCOPES.map((s) => `
    <button type="button" class="audit-chip${s.id === scopeId ? ' is-active' : ''}" data-audit-scope="${esc(s.id)}">${esc(s.label)}</button>
  `).join('');

  const presetBtnsHtml = AUDIT_PRESETS.map((p) => `
    <button type="button" class="subtle-btn audit-preset-btn" data-audit-preset="${esc(p.id)}">${esc(p.label)}</button>
  `).join('');

  const itemsHtml = items.map((it) => {
    if (editingItemId === it.id) {
      return `
        <div class="audit-item-card is-editing" data-audit-item-id="${esc(it.id)}">
          <input type="text" class="ws-modal-input audit-edit-title" value="${esc(it.title)}" placeholder="审计项标题" />
          <textarea class="ws-modal-input audit-edit-detail" rows="2" placeholder="具体检查要求与判定标准...">${esc(it.detail || '')}</textarea>
          <div class="audit-item-edit-actions">
            <button type="button" class="send-btn audit-mini-btn" data-audit-save-item="${esc(it.id)}">保存</button>
            <button type="button" class="subtle-btn audit-mini-btn" data-audit-cancel-edit="1">取消</button>
          </div>
        </div>
      `;
    }
    return `
      <div class="audit-item-card${it.checked ? ' is-checked' : ''}" data-audit-item-id="${esc(it.id)}">
        <label class="audit-item-label">
          <input type="checkbox" class="audit-item-chk" data-audit-toggle-item="${esc(it.id)}"${it.checked ? ' checked' : ''} />
          <span class="audit-item-text">
            <span class="audit-item-title">${esc(it.title)}</span>
            ${it.detail ? `<span class="audit-item-detail">${esc(it.detail)}</span>` : ''}
          </span>
        </label>
        <div class="audit-item-ops">
          <button type="button" class="subtle-btn audit-icon-btn" data-audit-edit-item="${esc(it.id)}" title="编辑此审计项">编辑</button>
          <button type="button" class="subtle-btn audit-icon-btn danger-text" data-audit-del-item="${esc(it.id)}" title="删除此审计项">×</button>
        </div>
      </div>
    `;
  }).join('');

  const addFormHtml = addingCustomItem
    ? `
      <div class="audit-item-card is-editing" id="audit-add-form">
        <input type="text" class="ws-modal-input" id="audit-new-title" placeholder="新增审计项名称（如：鉴权与多租户隔离）" />
        <textarea class="ws-modal-input" id="audit-new-detail" rows="2" placeholder="具体检查要求（可选）..."></textarea>
        <div class="audit-item-edit-actions">
          <button type="button" class="send-btn audit-mini-btn" data-audit-confirm-add="1">添加并勾选</button>
          <button type="button" class="subtle-btn audit-mini-btn" data-audit-cancel-add="1">取消</button>
        </div>
      </div>
    `
    : `<button type="button" class="subtle-btn audit-add-btn" data-audit-open-add="1">+ 新增自定义审计项</button>`;

  return `
    <div class="audit-wb-root" data-audit-project-id="${esc(projectId || 'global')}" data-audit-project-name="${esc(projectName || '')}" data-audit-project-cwd="${esc(projectCwd || '')}">
      <div class="audit-wb-section">
        <div class="audit-wb-label">
          <span>1. 审计范围</span>
          <span class="muted">${esc(projectName || '当前项目')}</span>
        </div>
        <div class="audit-chip-row">${scopePillsHtml}</div>
      </div>

      <div class="audit-wb-section">
        <div class="audit-wb-label">
          <span>2. 审计检查清单（已选 ${checkedCount}/${items.length}）</span>
          <button type="button" class="subtle-btn audit-icon-btn" data-audit-reset-items="1" title="恢复默认审计清单">重置</button>
        </div>
        <div class="audit-preset-row">${presetBtnsHtml}</div>
        <div class="audit-items-list">${itemsHtml}</div>
        ${addFormHtml}
      </div>

      <details class="audit-wb-arch-fold" data-fold-key="audit-arch-note"${archNote.trim() ? ' open' : ''}>
        <summary>3. 本项目架构规范补充（可编辑，自动保存）</summary>
        <textarea class="ws-modal-input audit-arch-textarea" rows="3" data-audit-arch-note="${esc(projectId || 'global')}" placeholder="在此写下本项目的通用架构约定、唯一 owner 边界或本次重点关注的模块，套用时自动拼入提示词...">${esc(archNote)}</textarea>
      </details>

      <div class="audit-wb-status muted" data-audit-wb-status="1" style="font-size:11px;display:none;"></div>
      <div class="audit-wb-actions">
        <button type="button" class="subtle-btn audit-act-btn" data-audit-apply="fill" title="将已勾选项合并填入下方输入框供手动微调">合并填入</button>
        <button type="button" class="send-btn audit-act-btn" data-audit-apply="send" title="为每个已勾选维度分别启动 1 个独立并发深度审计任务（共 ${checkedCount} 个并行）">一键并发审计 (${checkedCount} 项)</button>
      </div>
    </div>
  `;
}

export function bindAuditWorkbenchEvents(containerEl, onRerender) {
  if (!containerEl || containerEl.dataset.auditWbBound === '1') return;
  containerEl.dataset.auditWbBound = '1';

  containerEl.addEventListener('change', (ev) => {
    const chk = ev.target?.closest?.('input[data-audit-toggle-item]');
    if (!chk) return;
    const id = chk.getAttribute('data-audit-toggle-item');
    const items = loadAuditItems();
    const target = items.find((it) => it.id === id);
    if (target) {
      target.checked = Boolean(chk.checked);
      saveAuditItems(items);
      onRerender?.();
    }
  });

  containerEl.addEventListener('input', (ev) => {
    const archTa = ev.target?.closest?.('textarea[data-audit-arch-note]');
    if (!archTa) return;
    const pid = archTa.getAttribute('data-audit-arch-note') || 'global';
    saveProjectArchNote(pid, archTa.value || '');
  });

  containerEl.addEventListener('click', (ev) => {
    const scopeBtn = ev.target?.closest?.('button[data-audit-scope]');
    if (scopeBtn) {
      saveSelectedScope(scopeBtn.getAttribute('data-audit-scope') || 'recent_24h');
      onRerender?.();
      return;
    }

    const presetBtn = ev.target?.closest?.('button[data-audit-preset]');
    if (presetBtn) {
      const presetId = presetBtn.getAttribute('data-audit-preset');
      const preset = AUDIT_PRESETS.find((p) => p.id === presetId);
      if (preset) {
        const items = loadAuditItems();
        for (const it of items) {
          it.checked = preset.ids === null ? true : preset.ids.includes(it.id);
        }
        saveAuditItems(items);
        onRerender?.();
      }
      return;
    }

    const editBtn = ev.target?.closest?.('button[data-audit-edit-item]');
    if (editBtn) {
      editingItemId = editBtn.getAttribute('data-audit-edit-item');
      addingCustomItem = false;
      onRerender?.();
      return;
    }

    if (ev.target?.closest?.('button[data-audit-cancel-edit]')) {
      editingItemId = null;
      onRerender?.();
      return;
    }

    const saveBtn = ev.target?.closest?.('button[data-audit-save-item]');
    if (saveBtn) {
      const id = saveBtn.getAttribute('data-audit-save-item');
      const card = saveBtn.closest('.audit-item-card');
      const title = String(card?.querySelector('.audit-edit-title')?.value || '').trim();
      const detail = String(card?.querySelector('.audit-edit-detail')?.value || '').trim();
      if (!title) return;
      const items = loadAuditItems();
      const target = items.find((it) => it.id === id);
      if (target) {
        target.title = title;
        target.detail = detail;
        saveAuditItems(items);
      }
      editingItemId = null;
      onRerender?.();
      return;
    }

    const delBtn = ev.target?.closest?.('button[data-audit-del-item]');
    if (delBtn) {
      const id = delBtn.getAttribute('data-audit-del-item');
      const items = loadAuditItems().filter((it) => it.id !== id);
      saveAuditItems(items);
      if (editingItemId === id) editingItemId = null;
      onRerender?.();
      return;
    }

    if (ev.target?.closest?.('button[data-audit-open-add]')) {
      addingCustomItem = true;
      editingItemId = null;
      onRerender?.();
      setTimeout(() => document.getElementById('audit-new-title')?.focus?.(), 20);
      return;
    }

    if (ev.target?.closest?.('button[data-audit-cancel-add]')) {
      addingCustomItem = false;
      onRerender?.();
      return;
    }

    if (ev.target?.closest?.('button[data-audit-confirm-add]')) {
      const title = String(document.getElementById('audit-new-title')?.value || '').trim();
      const detail = String(document.getElementById('audit-new-detail')?.value || '').trim();
      if (!title) return;
      const items = loadAuditItems();
      items.push({
        id: `custom_${Date.now()}`,
        title,
        detail,
        checked: true,
        builtin: false,
      });
      saveAuditItems(items);
      addingCustomItem = false;
      onRerender?.();
      return;
    }

    if (ev.target?.closest?.('button[data-audit-reset-items]')) {
      resetAuditItems();
      editingItemId = null;
      addingCustomItem = false;
      onRerender?.();
      return;
    }

    const applyBtn = ev.target?.closest?.('button[data-audit-apply]');
    if (applyBtn) {
      const mode = applyBtn.getAttribute('data-audit-apply');
      const root = applyBtn.closest('.audit-wb-root');
      const projectId = root?.getAttribute('data-audit-project-id') || 'global';
      const projectName = root?.getAttribute('data-audit-project-name') || '当前项目';
      const projectCwd = root?.getAttribute('data-audit-project-cwd') || '';
      const archTa = root?.querySelector('textarea[data-audit-arch-note]');
      const archNote = archTa ? archTa.value : loadProjectArchNote(projectId);
      const scopeId = loadSelectedScope();
      const items = loadAuditItems();
      const checkedItems = items.filter((it) => it.checked);

      if (mode === 'fill') {
        const promptText = buildAuditPrompt({ projectName, projectCwd, scopeId, items, archNote });
        const chatInput = document.getElementById('chat-input');
        if (!chatInput) return;
        chatInput.value = promptText;
        chatInput.dispatchEvent(new Event('input', { bubbles: true }));
        chatInput.focus();
        return;
      }

      if (checkedItems.length === 0) {
        const statusEl = root?.querySelector('[data-audit-wb-status]');
        if (statusEl) {
          statusEl.style.display = 'block';
          statusEl.textContent = '请至少勾选 1 项审计维度后再发起并发审计。';
        }
        return;
      }

      const dispatchItems = checkedItems.map((item) => ({
        title: item.title,
        directive: buildSingleAuditItemPrompt({ projectName, projectCwd, scopeId, item, archNote }),
      }));
      const statusEl = root?.querySelector('[data-audit-wb-status]');
      const origLabel = applyBtn.textContent;
      applyBtn.disabled = true;
      applyBtn.textContent = `并发派发中 (${dispatchItems.length})…`;
      if (statusEl) {
        statusEl.style.display = 'block';
        statusEl.textContent = `正在并行启动 ${dispatchItems.length} 个独立深度审计任务…`;
      }
      void apiClient.dispatchAuditorBatch({
        projectId,
        workspaceCwd: projectCwd || undefined,
        items: dispatchItems,
      }).then((res) => {
        if (statusEl) {
          statusEl.style.display = 'block';
          statusEl.textContent = res?.ok
            ? `已并行启动 ${res.count || dispatchItems.length} 个独立深度审计任务，可在左侧「深度审计 Auditor」下实时查看每项进度。`
            : `并发派发失败：${res?.error || '未知错误'}`;
        }
      }).catch((err) => {
        if (statusEl) {
          statusEl.style.display = 'block';
          statusEl.textContent = `并发派发失败：${err?.message || err}`;
        }
      }).finally(() => {
        applyBtn.disabled = false;
        applyBtn.textContent = origLabel;
      });
    }
  });
}
