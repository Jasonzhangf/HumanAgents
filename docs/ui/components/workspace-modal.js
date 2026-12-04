import { apiClient } from '../api/client.js';
import { esc } from '../operators/task-tree.js';

function basenameFromCwd(cwd) {
  const cleaned = String(cwd || '').trim().replace(/[\\/]+$/, '');
  if (!cleaned) return '';
  const parts = cleaned.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] || '';
}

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
    ? '新建 Workspace（选择目录）'
    : (isEditWs ? '编辑 Workspace' : (isCreateProj ? '新建项目' : '编辑项目'));
  const defaultName = isEditWs ? (ws?.name || '') : (isEditProj ? (proj?.name || '') : '');
  const defaultCwd = isEditWs ? (ws?.cwd || '') : (isEditProj ? (proj?.cwd || '') : '');
  const showCwd = isCreateWs || isEditWs || (isEditProj && proj && !proj.isGlobal);
  const cwdRequired = isCreateWs || isEditWs;

  const cwdFieldHtml = showCwd ? `
    <label class="ws-modal-field">
      <span>本地目录路径（cwd）</span>
      <div class="ws-modal-row">
        <input type="text" id="ws-modal-cwd" class="ws-modal-input mono" value="${esc(defaultCwd)}" placeholder="例如：/Users/name/code/my-repo" ${cwdRequired ? 'required' : ''} />
        <button type="button" class="subtle-btn" id="ws-browse-dir-btn">浏览目录</button>
      </div>
    </label>
    <div id="ws-dir-browser" class="ws-dir-browser hidden">
      <div class="ws-dir-bar">
        <span id="ws-dir-current" class="muted" style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;"></span>
        <button type="button" class="subtle-btn" id="ws-dir-parent-btn">↑ 上级目录</button>
      </div>
      <div id="ws-dir-list" class="ws-dir-list"></div>
    </div>` : '';

  const nameLabel = isCreateWs || isEditWs
    ? 'Workspace 名称（默认取目录名）'
    : (isCreateProj ? '项目名称（留空则按对话与 Checkpoint 自动命名）' : '项目名称（手动修改后锁定，不再自动更名）');
  const namePlaceholder = isCreateWs || isEditWs
    ? '默认使用 cwd 目录名'
    : (isCreateProj ? '留空自动命名，或输入自定义项目名' : '输入项目名称');
  const nameRequired = isEditProj ? 'required' : '';

  const fieldsHtml = (isCreateWs || isEditWs)
    ? `${cwdFieldHtml}
       <label class="ws-modal-field">
         <span>${esc(nameLabel)}</span>
         <input type="text" id="ws-modal-name" class="ws-modal-input" value="${esc(defaultName)}" placeholder="${esc(namePlaceholder)}" />
       </label>`
    : `<label class="ws-modal-field">
         <span>${esc(nameLabel)}</span>
         <input type="text" id="ws-modal-name" class="ws-modal-input" value="${esc(defaultName)}" placeholder="${esc(namePlaceholder)}" ${nameRequired} />
       </label>
       ${cwdFieldHtml}`;

  modal.innerHTML = `
    <div class="changes-modal-backdrop" data-close-ws-modal="1"></div>
    <div class="ws-modal-dialog">
      <div class="changes-modal-header">
        <strong>${esc(title)}</strong>
        <button type="button" class="subtle-btn" data-close-ws-modal="1">关闭</button>
      </div>
      <form id="ws-modal-form" class="ws-modal-form">
        ${fieldsHtml}
        <div id="ws-modal-error" class="modal-error hidden"></div>
        <div class="ws-modal-footer">
          <button type="button" class="subtle-btn" data-close-ws-modal="1">取消</button>
          <button type="submit" class="send-btn">保存</button>
        </div>
      </form>
    </div>
  `;
  modal.classList.remove('hidden');

  const cwdInput = document.getElementById('ws-modal-cwd');
  const nameInput = document.getElementById('ws-modal-name');
  let nameManuallyEdited = isEditWs && Boolean(defaultName && defaultName !== basenameFromCwd(defaultCwd));

  if ((isCreateWs || isEditWs) && cwdInput) {
    cwdInput.focus();
  } else if (nameInput) {
    nameInput.focus();
    nameInput.select();
  }

  nameInput?.addEventListener('input', () => {
    nameManuallyEdited = Boolean(nameInput.value.trim());
  });

  const syncDefaultNameFromCwd = () => {
    if (!(isCreateWs || isEditWs) || !cwdInput || !nameInput || nameManuallyEdited) return;
    const base = basenameFromCwd(cwdInput.value);
    if (base) nameInput.value = base;
  };
  cwdInput?.addEventListener('input', syncDefaultNameFromCwd);

  const dirBrowser = document.getElementById('ws-dir-browser');
  const dirCurrentEl = document.getElementById('ws-dir-current');
  const dirParentBtn = document.getElementById('ws-dir-parent-btn');
  const dirListEl = document.getElementById('ws-dir-list');
  let currentParentPath = null;

  async function loadDirBrowser(targetPath) {
    if (!dirBrowser || !dirListEl || !dirCurrentEl) return;
    dirBrowser.classList.remove('hidden');
    dirListEl.innerHTML = '<div class="muted" style="padding:10px;font-size:12px;">读取目录中...</div>';
    try {
      const data = await apiClient.listDirs(targetPath || '');
      currentParentPath = data.parent || null;
      dirCurrentEl.textContent = data.current || '';
      if (dirParentBtn) dirParentBtn.disabled = !currentParentPath;
      if (cwdInput && data.current) {
        cwdInput.value = data.current;
        syncDefaultNameFromCwd();
      }
      const dirs = Array.isArray(data.dirs) ? data.dirs : [];
      dirListEl.innerHTML = dirs.length === 0
        ? '<div class="muted" style="padding:10px;font-size:12px;">该目录下无子文件夹</div>'
        : dirs.map((d) => `<button type="button" class="ws-dir-item" data-pick-dir="${esc(d.path)}">📁 ${esc(d.name)}</button>`).join('');
    } catch (err) {
      dirListEl.innerHTML = `<div class="modal-error" style="padding:10px;">${esc(err?.message || '读取目录失败')}</div>`;
    }
  }

  document.getElementById('ws-browse-dir-btn')?.addEventListener('click', () => {
    if (!dirBrowser) return;
    if (!dirBrowser.classList.contains('hidden')) {
      dirBrowser.classList.add('hidden');
      return;
    }
    void loadDirBrowser(cwdInput?.value?.trim() || '');
  });

  dirParentBtn?.addEventListener('click', () => {
    if (currentParentPath) void loadDirBrowser(currentParentPath);
  });

  dirListEl?.addEventListener('click', (ev) => {
    const btn = ev.target.closest('button[data-pick-dir]');
    if (!btn) return;
    const picked = btn.getAttribute('data-pick-dir');
    if (picked) void loadDirBrowser(picked);
  });

  modal.querySelectorAll('[data-close-ws-modal]').forEach((btn) => {
    btn.addEventListener('click', closeWorkspaceModal);
  });

  const form = document.getElementById('ws-modal-form');
  form?.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    const errEl = document.getElementById('ws-modal-error');
    const cwd = (cwdInput?.value || '').trim();
    const rawName = (nameInput?.value || '').trim();
    const name = (isCreateWs || isEditWs) ? (rawName || basenameFromCwd(cwd)) : rawName;

    if (cwdRequired && !cwd) {
      if (errEl) {
        errEl.textContent = '本地目录路径不能为空';
        errEl.classList.remove('hidden');
      }
      return;
    }
    if (isEditProj && !name) {
      if (errEl) {
        errEl.textContent = '项目名称不能为空';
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
