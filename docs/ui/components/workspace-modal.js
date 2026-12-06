/**
 * Components layer: sole owner of the workspace create/edit modal and save interaction.
 * Exports openWorkspaceModal and closeWorkspaceModal for workspace navigation actions.
 */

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

  const machineFieldHtml = isCreateWs ? `
    <label class="ws-modal-field">
      <span>目标机器（通过 ZTerm 跨机器互联）</span>
      <select id="ws-modal-machine" class="ws-modal-input">
        <option value="local">本机（local）</option>
      </select>
      <div id="ws-zterm-status" class="muted" style="font-size:11px;margin-top:3px;">正在读取本机 ZTerm Daemon 机器列表…</div>
    </label>
    <details id="ws-zterm-login-fold" class="debug-fold hidden" style="margin-bottom:4px;">
      <summary>登录 ZTerm 账号以发现同账号下的其他机器</summary>
      <div style="display:flex;flex-direction:column;gap:6px;margin-top:6px;">
        <input type="text" id="ws-zterm-relay" class="ws-modal-input" placeholder="Relay 地址（可选，留空使用 daemon 默认）" />
        <input type="text" id="ws-zterm-user" class="ws-modal-input" placeholder="ZTerm 账号用户名" />
        <input type="password" id="ws-zterm-pass" class="ws-modal-input" placeholder="ZTerm 账号密码" />
        <button type="button" class="subtle-btn" id="ws-zterm-login-btn">登录并刷新机器列表</button>
      </div>
    </details>` : '';

  const fieldsHtml = (isCreateWs || isEditWs)
    ? `${machineFieldHtml}${cwdFieldHtml}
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
  const machineSelect = document.getElementById('ws-modal-machine');
  const ztermStatusEl = document.getElementById('ws-zterm-status');
  const ztermLoginFold = document.getElementById('ws-zterm-login-fold');
  let nameManuallyEdited = isEditWs && Boolean(defaultName && defaultName !== basenameFromCwd(defaultCwd));

  const loadZTermMachines = async () => {
    if (!isCreateWs || !machineSelect) return;
    try {
      const res = await apiClient.getZTermMachines();
      const machines = (Array.isArray(res?.machines) ? res.machines : []).filter((m) => m.hasHumanAgent);
      const opts = [`<option value="local">本机（${esc(res?.localDeviceId || 'local')}）</option>`];
      for (const m of machines) {
        if (m.isLocal) continue;
        const st = m.online ? '在线 · HumanAgent 已就绪' : '离线';
        opts.push(`<option value="${esc(m.deviceId)}" data-machine-name="${esc(m.deviceName || m.deviceId)}">${esc(m.deviceName || m.deviceId)} [${st}]</option>`);
      }
      machineSelect.innerHTML = opts.join('');
      if (ztermStatusEl) {
        if (!res?.daemonAvailable) {
          ztermStatusEl.textContent = '本机未检测到 zterm-daemon（仅支持本机目录）';
        } else if (res?.loggedIn) {
          ztermStatusEl.textContent = `ZTerm 已登录（${res.user?.username || '当前账号'}），已发现 ${machines.length} 台机器`;
          ztermLoginFold?.classList.add('hidden');
        } else {
          ztermStatusEl.textContent = '本机 zterm-daemon 已就绪，登录 ZTerm 账号即可发现同账号下的其他机器';
          ztermLoginFold?.classList.remove('hidden');
        }
      }
    } catch {
      if (ztermStatusEl) ztermStatusEl.textContent = 'ZTerm 机器发现暂不可用（仅支持本机目录）';
    }
  };
  if (isCreateWs) {
    void loadZTermMachines();
    document.getElementById('ws-zterm-login-btn')?.addEventListener('click', async () => {
      const errEl = document.getElementById('ws-modal-error');
      const relayBaseUrl = (document.getElementById('ws-zterm-relay')?.value || '').trim();
      const username = (document.getElementById('ws-zterm-user')?.value || '').trim();
      const password = document.getElementById('ws-zterm-pass')?.value || '';
      if (!username || !password) {
        if (errEl) { errEl.textContent = '请输入 ZTerm 账号用户名和密码'; errEl.classList.remove('hidden'); }
        return;
      }
      try {
        await apiClient.ztermLogin({ relayBaseUrl: relayBaseUrl || undefined, username, password });
        errEl?.classList.add('hidden');
        await loadZTermMachines();
      } catch (e) {
        if (errEl) { errEl.textContent = e?.message || 'ZTerm 登录失败'; errEl.classList.remove('hidden'); }
      }
    });
  }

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
      if (isCreateWs) {
        const selectedMachineId = machineSelect?.value || 'local';
        const selectedOpt = machineSelect?.options?.[machineSelect.selectedIndex];
        const selectedMachineName = selectedOpt?.getAttribute('data-machine-name') || selectedMachineId;
        result = await apiClient.createWorkspace(name, cwd, selectedMachineId, selectedMachineName);
      }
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
