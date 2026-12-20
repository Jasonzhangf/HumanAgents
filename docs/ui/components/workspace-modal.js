/**
 * Components layer: sole owner of the workspace create/edit modal and save interaction.
 * Exports openWorkspaceModal and closeWorkspaceModal for workspace navigation actions.
 */

import { apiClient } from '../api/client.js';
import { esc } from '../operators/task-tree.js';
import { renderModalShellHtml } from '../operators/op-table.js';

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

  const targetSwarmProj = isEditProj ? proj : (isEditWs ? (ws?.projects?.[0] || null) : null);
  const showSwarmConcurrency = Boolean(targetSwarmProj && !targetSwarmProj.isGlobal);
  const initialMaxConc = Math.max(2, Math.round(Number(targetSwarmProj?.maxConcurrency ?? 8) || 8));
  const initialSwarmEnabled = targetSwarmProj?.highConcurrency !== false && initialMaxConc >= 3;
  const initialBerserkEnabled = initialSwarmEnabled && Boolean(targetSwarmProj?.berserkMode);
  const swarmConcurrencyFieldHtml = showSwarmConcurrency ? `
    <div class="ws-modal-field ws-modal-swarm-box">
      <span>Swarm 并发控制</span>
      <label class="ws-modal-swarm-toggle-row">
        <input type="checkbox" id="ws-modal-swarm-enabled"${initialSwarmEnabled ? ' checked' : ''} />
        <span>启用 Swarm 多路并行扇出</span>
      </label>
      <label class="ws-modal-swarm-toggle-row">
        <input type="checkbox" id="ws-modal-berserk-mode"${initialBerserkEnabled ? ' checked' : ''} />
        <span>狂暴模式（允许单需求散出多路 Lead 极致爆发，默认关）</span>
      </label>
      <div class="ws-modal-row" style="align-items:center;flex-wrap:wrap;gap:6px;">
        <div class="ws-modal-swarm-presets" role="group" aria-label="Swarm 并发预设">
          ${[2, 4, 6, 8].map((val) => `<button type="button" class="pc-swarm-pill${initialMaxConc === val ? ' is-active' : ''}" data-ws-swarm-preset="${val}">${val}</button>`).join('')}
        </div>
        <input type="number" id="ws-modal-max-concurrency" class="ws-modal-input mono" style="width:92px;" min="2" max="32" value="${esc(initialMaxConc)}" />
      </div>
      <div id="ws-modal-swarm-hint" class="muted" style="font-size:11.5px;"></div>
    </div>` : '';

  const fieldsHtml = (isCreateWs || isEditWs)
    ? `${machineFieldHtml}${cwdFieldHtml}
       <label class="ws-modal-field">
         <span>${esc(nameLabel)}</span>
         <input type="text" id="ws-modal-name" class="ws-modal-input" value="${esc(defaultName)}" placeholder="${esc(namePlaceholder)}" />
       </label>
       ${swarmConcurrencyFieldHtml}`
    : `<label class="ws-modal-field">
         <span>${esc(nameLabel)}</span>
         <input type="text" id="ws-modal-name" class="ws-modal-input" value="${esc(defaultName)}" placeholder="${esc(namePlaceholder)}" ${nameRequired} />
       </label>
       ${cwdFieldHtml}
       ${swarmConcurrencyFieldHtml}`;

  modal.innerHTML = renderModalShellHtml({
    backdropAttrs: 'data-close-ws-modal="1"',
    dialogCls: 'ws-modal-dialog',
    title,
    closeAttrs: 'data-close-ws-modal="1"',
    bodyHtml: `
      <form id="ws-modal-form" class="ws-modal-form">
        ${fieldsHtml}
        <div id="ws-modal-error" class="modal-error hidden"></div>
        <div class="ws-modal-footer"${isEditWs ? ' style="justify-content:space-between;"' : ''}>
          ${isEditWs ? '<button type="button" class="subtle-btn danger-btn" id="ws-modal-delete-btn">移除 Workspace</button>' : ''}
          <span style="display:inline-flex;gap:8px;">
            <button type="button" class="subtle-btn" data-close-ws-modal="1">取消</button>
            <button type="submit" class="send-btn">保存</button>
          </span>
        </div>
      </form>`,
  });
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

  const swarmEnabledEl = document.getElementById('ws-modal-swarm-enabled');
  const berserkModeEl = document.getElementById('ws-modal-berserk-mode');
  const maxConcurrencyEl = document.getElementById('ws-modal-max-concurrency');
  const swarmHintEl = document.getElementById('ws-modal-swarm-hint');
  const syncSwarmModalUi = () => {
    if (!maxConcurrencyEl || !swarmEnabledEl) return;
    const maxVal = Math.min(32, Math.max(2, Math.round(Number(maxConcurrencyEl.value) || 2)));
    const enabled = Boolean(swarmEnabledEl.checked) && maxVal >= 3;
    const berserk = Boolean(berserkModeEl?.checked) && enabled;
    if (berserkModeEl && !enabled) {
      berserkModeEl.checked = false;
    }
    modal.querySelectorAll('[data-ws-swarm-preset]').forEach((btn) => {
      const pv = Number(btn.getAttribute('data-ws-swarm-preset'));
      btn.classList.toggle('is-active', pv === maxVal);
    });
    if (swarmHintEl) {
      swarmHintEl.textContent = !enabled
        ? `总并发 ${maxVal}：仅交互 Agent 与隐式 Agent 串行推进，禁止多路 Worker 扇出`
        : berserk
          ? `总并发 ${maxVal}：狂暴模式已开，允许显式多路拆 Lead 极致爆发（最多 ${maxVal - 1} 路并行 Worker）`
          : `总并发 ${maxVal}：交互 Agent + 最多 ${maxVal - 1} 路并行 Worker（狂暴模式关，默认单需求交 1 个 Lead）`;
    }
  };
  if (showSwarmConcurrency && swarmEnabledEl && maxConcurrencyEl) {
    syncSwarmModalUi();
    swarmEnabledEl.addEventListener('change', () => {
      const curVal = Math.max(2, Math.round(Number(maxConcurrencyEl.value) || 2));
      if (!swarmEnabledEl.checked) {
        maxConcurrencyEl.value = '2';
        if (berserkModeEl) berserkModeEl.checked = false;
      } else if (curVal < 3) {
        maxConcurrencyEl.value = '4';
      }
      syncSwarmModalUi();
    });
    berserkModeEl?.addEventListener('change', () => {
      const curVal = Math.max(2, Math.round(Number(maxConcurrencyEl.value) || 2));
      if (berserkModeEl.checked) {
        if (curVal < 3) maxConcurrencyEl.value = '4';
        swarmEnabledEl.checked = true;
      }
      syncSwarmModalUi();
    });
    maxConcurrencyEl.addEventListener('input', () => {
      const curVal = Math.max(2, Math.round(Number(maxConcurrencyEl.value) || 2));
      swarmEnabledEl.checked = curVal >= 3;
      if (berserkModeEl && curVal < 3) berserkModeEl.checked = false;
      syncSwarmModalUi();
    });
    modal.querySelectorAll('[data-ws-swarm-preset]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const pv = Math.max(2, Math.round(Number(btn.getAttribute('data-ws-swarm-preset')) || 2));
        maxConcurrencyEl.value = String(pv);
        swarmEnabledEl.checked = pv >= 3;
        if (berserkModeEl && pv < 3) berserkModeEl.checked = false;
        syncSwarmModalUi();
      });
    });
  }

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
      const swarmPayload = (showSwarmConcurrency && maxConcurrencyEl && swarmEnabledEl)
        ? (() => {
            const maxVal = Math.min(32, Math.max(2, Math.round(Number(maxConcurrencyEl.value) || 2)));
            const enabled = Boolean(swarmEnabledEl.checked) && maxVal >= 3;
            const berserk = Boolean(berserkModeEl?.checked) && enabled;
            return { highConcurrency: enabled, maxConcurrency: maxVal, berserkMode: berserk };
          })()
        : {};
      if (isCreateWs) {
        const selectedMachineId = machineSelect?.value || 'local';
        const selectedOpt = machineSelect?.options?.[machineSelect.selectedIndex];
        const selectedMachineName = selectedOpt?.getAttribute('data-machine-name') || selectedMachineId;
        result = await apiClient.createWorkspace(name, cwd, selectedMachineId, selectedMachineName);
      } else if (isEditWs && ws) {
        result = await apiClient.updateWorkspace(ws.id, { name, cwd });
        if (targetSwarmProj?.id && Object.keys(swarmPayload).length > 0) {
          await apiClient.updateProject(targetSwarmProj.id, swarmPayload);
        }
      } else if (isCreateProj) {
        result = await apiClient.createProject(wsId || 'global', name);
      } else if (isEditProj && proj) {
        result = await apiClient.updateProject(proj.id, showCwd ? { name, cwd, ...swarmPayload } : { name, ...swarmPayload });
      }
      closeWorkspaceModal();
      if (onSaved) await onSaved(result);
    } catch (err) {
      if (errEl) {
        errEl.textContent = err?.message || '保存失败';
        errEl.classList.remove('hidden');
      }
    }
  });

  if (isEditWs && ws) {
    document.getElementById('ws-modal-delete-btn')?.addEventListener('click', () => {
      openDeleteWorkspaceModal({
        ws,
        onDeleted: onSaved,
      });
    });
  }
}

export function openDeleteWorkspaceModal({ ws, remoteNodeId = null, onDeleted = null }) {
  const modal = document.getElementById('ws-modal');
  if (!modal || !ws?.id) return;
  const wsName = ws.name || ws.id;
  const wsCwd = ws.cwd || '';
  const targetLabel = remoteNodeId ? `远端节点 @${remoteNodeId}` : '本机';

  modal.innerHTML = renderModalShellHtml({
    backdropAttrs: 'data-close-ws-modal="1"',
    dialogCls: 'ws-modal-dialog',
    title: '移除 Workspace',
    closeAttrs: 'data-close-ws-modal="1"',
    bodyHtml: `
      <div class="ws-modal-form" style="gap:10px;">
        <div style="font-size:13px;line-height:1.5;">
          确定从 <strong>${esc(targetLabel)}</strong> 移除 Workspace「<strong>${esc(wsName)}</strong>」及其下的项目列表吗？
        </div>
        ${wsCwd ? `<div class="muted mono" style="font-size:11.5px;word-break:break-all;">${esc(wsCwd)}</div>` : ''}
        <div class="muted" style="font-size:12px;">仅从 HumanAgent 列表中移除，不会删除磁盘上的任何代码或文件。</div>
        <div id="ws-modal-error" class="modal-error hidden"></div>
        <div class="ws-modal-footer" style="flex-wrap:wrap;gap:8px;justify-content:space-between;">
          <button type="button" class="subtle-btn" data-close-ws-modal="1">取消</button>
          <span style="display:inline-flex;gap:8px;flex-wrap:wrap;">
            <button type="button" class="subtle-btn danger-btn hidden" id="ws-modal-force-delete-btn">停止活跃任务并强制移除</button>
            <button type="button" class="subtle-btn danger-btn" id="ws-modal-confirm-delete-btn">确认移除</button>
          </span>
        </div>
      </div>`,
  });
  modal.classList.remove('hidden');

  const errEl = document.getElementById('ws-modal-error');
  const confirmBtn = document.getElementById('ws-modal-confirm-delete-btn');
  const forceBtn = document.getElementById('ws-modal-force-delete-btn');

  const runDelete = async (force = false) => {
    if (confirmBtn) confirmBtn.disabled = true;
    if (forceBtn) forceBtn.disabled = true;
    if (errEl) {
      errEl.textContent = '';
      errEl.classList.add('hidden');
    }
    try {
      await apiClient.deleteWorkspace(ws.id, force ? { force: true } : {});
      closeWorkspaceModal();
      if (onDeleted) await onDeleted({ deleted: true, id: ws.id, forced: force });
    } catch (err) {
      const msg = err?.message || String(err || '移除 Workspace 失败');
      if (errEl) {
        errEl.textContent = msg;
        errEl.classList.remove('hidden');
      }
      if (!force && forceBtn && /活跃|等待|任务|live/i.test(msg)) {
        forceBtn.classList.remove('hidden');
      }
      if (confirmBtn) confirmBtn.disabled = false;
      if (forceBtn) forceBtn.disabled = false;
    }
  };

  confirmBtn?.addEventListener('click', () => { void runDelete(false); });
  forceBtn?.addEventListener('click', () => { void runDelete(true); });
}
