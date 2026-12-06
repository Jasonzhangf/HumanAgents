/**
 * Components layer: sole owner of the local credential vault modal and save flow.
 * Exports openVaultModal and closeVaultModal for manual and event-driven access.
 */

import { apiClient } from '../api/client.js';
import { esc } from '../operators/task-tree.js';

export function closeVaultModal() {
  const modal = document.getElementById('ws-modal');
  if (!modal) return;
  modal.classList.add('hidden');
  modal.innerHTML = '';
}

/**
 * Opens the Local Machine Password Vault modal.
 * Can be opened manually to manage credentials or triggered automatically via
 * `vault.credential_required` SSE event with machine name, account, reason, and screenshot context.
 */
export async function openVaultModal({
  deviceKey = '',
  machineName = '',
  username = '',
  credentialKind = 'sudo',
  reason = '',
  screenshotDataUrl = '',
  onSaved = null,
} = {}) {
  const modal = document.getElementById('ws-modal');
  if (!modal) return;

  let currentDeviceKey = String(deviceKey || '').trim();
  let currentMachineName = String(machineName || currentDeviceKey || '').trim();
  let currentUsername = String(username || '').trim();
  let currentKind = ['sudo', 'ssh', 'login'].includes(credentialKind) ? credentialKind : 'sudo';
  let currentReason = String(reason || '').trim();
  let currentScreenshot = String(screenshotDataUrl || '').trim();
  let feedbackMsg = '';

  const renderModal = async () => {
    const [vaultRes, machinesRes] = await Promise.all([
      apiClient.getSecurityVault().catch(() => null),
      apiClient.getZTermMachines().catch(() => null),
    ]);
    const entries = Array.isArray(vaultRes?.entries) ? vaultRes.entries : [];
    const machines = Array.isArray(machinesRes?.machines) ? machinesRes.machines : [];

    if (!currentDeviceKey && machines.length > 0) {
      currentDeviceKey = machines[0].deviceId || '';
      currentMachineName = machines[0].deviceName || currentDeviceKey;
    }

    const machineOptions = machines
      .map((m) => {
        const id = m.deviceId || '';
        const name = m.deviceName || id;
        const selected = id === currentDeviceKey ? 'selected' : '';
        const tag = m.online ? '在线' : '离线';
        return `<option value="${esc(id)}" data-label="${esc(name)}" ${selected}>${esc(name)} (${esc(id)} · ${tag})</option>`;
      })
      .join('');

    const screenshotHtml = currentScreenshot && currentScreenshot.startsWith('data:image/')
      ? `<div class="vault-screenshot-box" style="margin:6px 0 10px;border:1px solid var(--border);border-radius:10px;overflow:hidden;background:#0b0f17;">
          <div style="padding:6px 10px;font-size:11px;color:var(--muted);border-bottom:1px solid var(--border);display:flex;justify-content:space-between;align-items:center;">
            <span>登录 / 终端上下文截图</span>
            <a href="${esc(currentScreenshot)}" target="_blank" rel="noopener" style="color:var(--accent);text-decoration:none;">查看大图</a>
          </div>
          <img src="${esc(currentScreenshot)}" alt="登录上下文截图" style="display:block;width:100%;max-height:220px;object-fit:contain;background:#000;" />
        </div>`
      : '';

    const contextBannerHtml = currentReason
      ? `<div style="padding:8px 10px;border-radius:8px;background:rgba(59,130,246,0.12);border:1px solid rgba(59,130,246,0.35);font-size:12px;line-height:1.5;margin-bottom:8px;">
          <div style="font-weight:600;color:#93c5fd;">需要机器凭证 · ${esc(currentMachineName || currentDeviceKey || '未指定机器')}</div>
          <div style="color:var(--text);margin-top:2px;">${esc(currentReason)}</div>
        </div>`
      : '';

    const savedRowsHtml = entries.length > 0
      ? entries.map((e) => {
          const badges = [
            e.username ? `账号: ${e.username}` : null,
            e.hasSudoPassword ? 'sudo 已存' : null,
            e.hasSshPassword ? 'ssh/登录 已存' : null,
          ].filter(Boolean).join(' · ');
          return `<div class="acct-machine-row" style="gap:8px;">
            <div class="acct-machine-main" style="min-width:0;flex:1;">
              <span class="acct-dot ok"></span>
              <strong style="white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(e.label || e.deviceKey)}</strong>
              <span class="muted" style="font-size:11px;margin-left:6px;">${esc(badges || '已登记')}</span>
            </div>
            <div style="display:flex;gap:4px;flex-shrink:0;">
              <button type="button" class="subtle-btn" data-vault-edit="${esc(e.deviceKey)}" data-vault-label="${esc(e.label || e.deviceKey)}" data-vault-user="${esc(e.username || '')}" style="font-size:11px;">编辑</button>
              <button type="button" class="subtle-btn" data-vault-del="${esc(e.deviceKey)}" style="font-size:11px;color:#f87171;">删除</button>
            </div>
          </div>`;
        }).join('')
      : '<div class="muted" style="font-size:12px;">本地保险箱暂无已保存的机器密码。</div>';

    modal.innerHTML = `
      <div class="changes-modal-backdrop" data-close-vault-modal="1"></div>
      <div class="ws-modal-dialog" style="max-width:560px;">
        <div class="changes-modal-header">
          <strong>本地机器密码保险箱</strong>
          <button type="button" class="subtle-btn" data-close-vault-modal="1">关闭</button>
        </div>
        <div class="ws-modal-form">
          <div class="muted" style="font-size:11.5px;">
            密码仅保存在本机 <code>~/.humanagent/security/machine-vault.json</code>（0600 权限），绝不回传明文或写入日志；保存后下次远端执行 / 登录将自动调用。
          </div>
          ${contextBannerHtml}
          ${screenshotHtml}
          <form id="vault-save-form" class="ws-modal-form" style="padding:0;gap:10px;">
            ${machines.length > 0 ? `
              <label class="ws-modal-field">
                <span>选择已连接机器</span>
                <select id="vault-machine-select" class="ws-modal-input">
                  <option value="">-- 自定义输入机器标识 --</option>
                  ${machineOptions}
                </select>
              </label>
            ` : ''}
            <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;">
              <label class="ws-modal-field">
                <span>机器标识（Device ID / 节点名）</span>
                <input type="text" id="vault-device-key" class="ws-modal-input" value="${esc(currentDeviceKey)}" placeholder="如 huawei-opwrt / hk-vps" required />
              </label>
              <label class="ws-modal-field">
                <span>机器显示名</span>
                <input type="text" id="vault-label" class="ws-modal-input" value="${esc(currentMachineName)}" placeholder="如 香港 VPS / 软路由" />
              </label>
            </div>
            <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;">
              <label class="ws-modal-field">
                <span>账号（Username）</span>
                <input type="text" id="vault-username" class="ws-modal-input" value="${esc(currentUsername)}" placeholder="如 root / ubuntu / fanzhang" />
              </label>
              <label class="ws-modal-field">
                <span>密码用途</span>
                <select id="vault-kind" class="ws-modal-input">
                  <option value="sudo" ${currentKind === 'sudo' ? 'selected' : ''}>sudo 提权密码</option>
                  <option value="ssh" ${currentKind === 'ssh' ? 'selected' : ''}>SSH / 远程登录密码</option>
                  <option value="login" ${currentKind === 'login' ? 'selected' : ''}>同时作为 sudo + 登录密码</option>
                </select>
              </label>
            </div>
            <label class="ws-modal-field">
              <span>密码（仅存本机保险箱，下次自动调用）</span>
              <input type="password" id="vault-password" class="ws-modal-input" placeholder="输入对应账号的密码" autocomplete="new-password" required />
            </label>
            ${feedbackMsg ? `<div style="font-size:12px;color:#4ade80;">${esc(feedbackMsg)}</div>` : ''}
            <div id="vault-error" class="modal-error hidden"></div>
            <div class="ws-modal-footer">
              <button type="button" class="subtle-btn" data-close-vault-modal="1">取消</button>
              <button type="submit" class="send-btn" id="vault-submit-btn">保存到本地保险箱</button>
            </div>
          </form>
          <div class="acct-section-head" style="margin-top:8px;">
            <span>已保存机器凭证（${entries.length}）</span>
          </div>
          <div class="acct-machines-list">${savedRowsHtml}</div>
        </div>
      </div>
    `;
    modal.classList.remove('hidden');

    modal.querySelectorAll('[data-close-vault-modal]').forEach((b) => b.addEventListener('click', closeVaultModal));

    const selectEl = document.getElementById('vault-machine-select');
    const keyInput = document.getElementById('vault-device-key');
    const labelInput = document.getElementById('vault-label');
    selectEl?.addEventListener('change', () => {
      const val = selectEl.value;
      if (!val) return;
      const opt = selectEl.options[selectEl.selectedIndex];
      const lbl = opt?.getAttribute('data-label') || val;
      if (keyInput) keyInput.value = val;
      if (labelInput) labelInput.value = lbl;
      currentDeviceKey = val;
      currentMachineName = lbl;
    });

    modal.querySelectorAll('[data-vault-edit]').forEach((btn) => {
      btn.addEventListener('click', () => {
        currentDeviceKey = btn.getAttribute('data-vault-edit') || '';
        currentMachineName = btn.getAttribute('data-vault-label') || currentDeviceKey;
        currentUsername = btn.getAttribute('data-vault-user') || '';
        feedbackMsg = '';
        void renderModal();
      });
    });

    modal.querySelectorAll('[data-vault-del]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const dk = btn.getAttribute('data-vault-del') || '';
        if (!dk) return;
        try {
          await apiClient.deleteSecurityVaultEntry(dk);
          feedbackMsg = `已删除 ${dk} 的本地凭证`;
          await renderModal();
        } catch (e) {
          const errEl = document.getElementById('vault-error');
          if (errEl) {
            errEl.textContent = e?.message || '删除失败';
            errEl.classList.remove('hidden');
          }
        }
      });
    });

    document.getElementById('vault-save-form')?.addEventListener('submit', async (ev) => {
      ev.preventDefault();
      const errEl = document.getElementById('vault-error');
      const submitBtn = document.getElementById('vault-submit-btn');
      const dk = (document.getElementById('vault-device-key')?.value || '').trim();
      const lbl = (document.getElementById('vault-label')?.value || '').trim();
      const user = (document.getElementById('vault-username')?.value || '').trim();
      const kind = document.getElementById('vault-kind')?.value || 'sudo';
      const pw = document.getElementById('vault-password')?.value || '';
      if (!dk || !pw) return;
      if (submitBtn) {
        submitBtn.disabled = true;
        submitBtn.textContent = '保存中…';
      }
      try {
        const payload = {
          label: lbl || dk,
          username: user || undefined,
          sudoPassword: (kind === 'sudo' || kind === 'login') ? pw : undefined,
          sshPassword: (kind === 'ssh' || kind === 'login') ? pw : undefined,
        };
        await apiClient.saveSecurityVaultEntry(dk, payload);
        currentDeviceKey = dk;
        currentMachineName = lbl || dk;
        currentUsername = user;
        currentKind = kind;
        feedbackMsg = `已保存 ${lbl || dk}（${user || kind}）到本地保险箱，下次将自动调用。`;
        await renderModal();
        if (onSaved) await onSaved({ deviceKey: dk, label: lbl || dk, username: user });
      } catch (e) {
        if (errEl) {
          errEl.textContent = e?.message || '保存失败';
          errEl.classList.remove('hidden');
        }
        if (submitBtn) {
          submitBtn.disabled = false;
          submitBtn.textContent = '保存到本地保险箱';
        }
      }
    });
  };

  await renderModal();
}
