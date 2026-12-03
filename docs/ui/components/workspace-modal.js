import { apiClient } from '../api/client.js';
import { esc } from '../operators/task-tree.js';

export function closeWorkspaceModal() {
  const modal = document.getElementById('ws-modal');
  if (!modal) return;
  modal.classList.add('hidden');
  modal.innerHTML = '';
}

export function openWorkspaceModal({ mode, ws = null, proj = null, wsId = null, onSaved }) {
  const modal = document.getElementById('ws-modal');
  if (!modal) return;

  const isCreateWs = mode === 'create-ws';
  const isEditWs = mode === 'edit-ws';
  const isCreateProj = mode === 'create-proj';
  const isEditProj = mode === 'edit-proj';

  const title = isCreateWs
    ? '新建 Workspace'
    : (isEditWs ? '编辑 Workspace' : (isCreateProj ? '新建项目' : '编辑项目'));
  const defaultName = isEditWs ? (ws?.name || '') : (isEditProj ? (proj?.name || '') : '');
  const defaultCwd = isEditWs ? (ws?.cwd || '') : (isEditProj ? (proj?.cwd || '') : '');
  const showCwd = isCreateWs || isEditWs || (isEditProj && proj && !proj.isGlobal);
  const cwdRequired = isCreateWs || isEditWs;

  modal.innerHTML = `
    <div class="changes-dialog" style="max-width:480px;height:auto;">
      <div class="changes-dialog-head">
        <strong>${esc(title)}</strong>
        <button type="button" class="subtle-btn" data-close-ws-modal="1">关闭</button>
      </div>
      <form id="ws-modal-form" style="padding:16px;display:flex;flex-direction:column;gap:12px;">
        <label style="display:flex;flex-direction:column;gap:4px;font-size:12.5px;">
          <span>名称</span>
          <input type="text" id="ws-modal-name" value="${esc(defaultName)}" placeholder="${isCreateWs || isEditWs ? '例如：humanagent' : '例如：前端重构'}" required style="padding:8px 10px;border-radius:6px;border:1px solid var(--border);background:var(--bg);color:var(--text);" />
        </label>
        ${showCwd ? `
        <label style="display:flex;flex-direction:column;gap:4px;font-size:12.5px;">
          <span>本地目录路径（cwd）</span>
          <input type="text" id="ws-modal-cwd" value="${esc(defaultCwd)}" placeholder="例如：/Users/name/code/my-repo" ${cwdRequired ? 'required' : ''} style="padding:8px 10px;border-radius:6px;border:1px solid var(--border);background:var(--bg);color:var(--text);font-family:monospace;" />
        </label>` : ''}
        <div id="ws-modal-error" class="muted hidden" style="color:#f87171;font-size:12px;"></div>
        <div style="display:flex;justify-content:flex-end;gap:8px;margin-top:4px;">
          <button type="button" class="subtle-btn" data-close-ws-modal="1">取消</button>
          <button type="submit" class="send-btn">保存</button>
        </div>
      </form>
    </div>
  `;
  modal.classList.remove('hidden');

  const nameInput = document.getElementById('ws-modal-name');
  nameInput?.focus();
  nameInput?.select();

  modal.querySelectorAll('[data-close-ws-modal]').forEach((btn) => {
    btn.addEventListener('click', closeWorkspaceModal);
  });

  const form = document.getElementById('ws-modal-form');
  form?.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    const errEl = document.getElementById('ws-modal-error');
    const name = (document.getElementById('ws-modal-name')?.value || '').trim();
    const cwd = (document.getElementById('ws-modal-cwd')?.value || '').trim();
    if (!name) {
      if (errEl) {
        errEl.textContent = '名称不能为空';
        errEl.classList.remove('hidden');
      }
      return;
    }
    if (cwdRequired && !cwd) {
      if (errEl) {
        errEl.textContent = '本地目录路径不能为空';
        errEl.classList.remove('hidden');
      }
      return;
    }
    try {
      let result = null;
      if (isCreateWs) result = await apiClient.createWorkspace(name, cwd);
      else if (isEditWs && ws) result = await apiClient.updateWorkspace(ws.id, { name, cwd });
      else if (isCreateProj) result = await apiClient.createProject(wsId || 'global', name);
      else if (isEditProj && proj) result = await apiClient.updateProject(proj.id, showCwd ? { name, cwd } : { name });
      closeWorkspaceModal();
      if (onSaved) await onSaved(result);
    } catch (err) {
      if (errEl) {
        errEl.textContent = err?.message || '保存失败';
        errEl.classList.remove('hidden');
      }
    }
  });
}
