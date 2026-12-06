/**
 * Components layer: sole owner of the account management modal lifecycle and form rendering.
 * Exports openAccountModal and closeAccountModal for settings and identity actions.
 */

import { apiClient } from '../api/client.js';
import { esc } from '../operators/task-tree.js';
import { openVaultModal } from './vault-modal.js';

export function closeAccountModal() {
  const modal = document.getElementById('ws-modal');
  if (!modal) return;
  modal.classList.add('hidden');
  modal.innerHTML = '';
}

export async function openAccountModal({ onChanged } = {}) {
  const modal = document.getElementById('ws-modal');
  if (!modal) return;

  const renderModal = async () => {
    const [statusRes, machinesRes] = await Promise.all([
      apiClient.getZTermStatus().catch(() => null),
      apiClient.getZTermMachines().catch(() => null),
    ]);
    const daemonOk = Boolean(statusRes?.daemonAvailable || machinesRes?.daemonAvailable);
    const loggedIn = Boolean(machinesRes?.loggedIn || statusRes?.loggedIn);
    const username = machinesRes?.user?.username || statusRes?.auth?.user?.username || '';
    const localDeviceId = machinesRes?.localDeviceId || statusRes?.deviceId || 'local';
    const appsCount = statusRes?.health?.appsCount ?? 0;
    const machines = (Array.isArray(machinesRes?.machines) ? machinesRes.machines : []).filter((m) => m.hasHumanAgent);

    const machinesHtml = machines.length > 0
      ? machines.map((m) => {
          const stText = m.online ? '在线 · HumanAgent 已就绪' : '离线';
          const dotCls = m.online ? 'ok' : 'off';
          const projCount = Array.isArray(m.projects) ? m.projects.length : 0;
          return `<div class="acct-machine-row">
            <div class="acct-machine-main">
              <span class="acct-dot ${dotCls}"></span>
              <strong>${esc(m.deviceName || m.deviceId)}</strong>
              ${m.isLocal ? '<span class="subtle-btn" style="font-size:10px;padding:0 5px;">本机</span>' : ''}
            </div>
            <span class="muted" style="font-size:11px;">${esc(stText)}${projCount > 0 ? ` · ${projCount} 项目` : ''}</span>
          </div>`;
        }).join('')
      : '<div class="muted" style="font-size:12px;">暂无已发现机器</div>';

    const authSectionHtml = !daemonOk
      ? `<div class="modal-error">未检测到本机运行中的 zterm-daemon（~/.zterm/daemon-runtime.json 缺失）。请先启动 zterm-daemon。</div>`
      : (loggedIn
        ? `<div class="acct-signed-card">
            <div>
              <div style="font-size:13px;font-weight:600;color:#4ade80;">● 已登录账号：${esc(username || '已认证')}</div>
              <div class="muted" style="font-size:11px;margin-top:2px;">本机节点：${esc(localDeviceId)} · Daemon 注册应用数：${appsCount}</div>
            </div>
            <button type="button" class="subtle-btn" id="acct-logout-btn">退出登录</button>
          </div>`
        : `<form id="acct-login-form" class="ws-modal-form" style="padding:0;">
            <div class="muted" style="font-size:11.5px;">使用统一 ZTerm 账号登录，同账号下所有机器的 HumanAgent 将自动互通。</div>
            <label class="ws-modal-field">
              <span>Relay 地址（可选，留空使用本机 Daemon 默认配置）</span>
              <input type="text" id="acct-relay" class="ws-modal-input" placeholder="例如：https://relay.example.com" />
            </label>
            <label class="ws-modal-field">
              <span>用户名</span>
              <input type="text" id="acct-user" class="ws-modal-input" placeholder="输入 ZTerm 账号用户名" required />
            </label>
            <label class="ws-modal-field">
              <span>密码</span>
              <input type="password" id="acct-pass" class="ws-modal-input" placeholder="输入密码" required />
            </label>
            <div id="acct-error" class="modal-error hidden"></div>
            <div class="ws-modal-footer">
              <button type="submit" class="send-btn" id="acct-login-submit">登录账号</button>
            </div>
          </form>`);

    modal.innerHTML = `
      <div class="changes-modal-backdrop" data-close-acct-modal="1"></div>
      <div class="ws-modal-dialog">
        <div class="changes-modal-header">
          <strong>账号与跨机器互联（ZTerm）</strong>
          <button type="button" class="subtle-btn" data-close-acct-modal="1">关闭</button>
        </div>
        <div class="ws-modal-form">
          ${authSectionHtml}
          <div class="acct-section-head">
            <span>同账号机器列表（${machines.length}）</span>
            <div style="display:flex;gap:6px;">
              <button type="button" class="subtle-btn" id="acct-vault-btn">密码保险箱</button>
              <button type="button" class="subtle-btn" id="acct-refresh-btn">刷新</button>
            </div>
          </div>
          <div class="acct-machines-list">${machinesHtml}</div>
        </div>
      </div>
    `;
    modal.classList.remove('hidden');

    modal.querySelectorAll('[data-close-acct-modal]').forEach((b) => b.addEventListener('click', closeAccountModal));
    document.getElementById('acct-refresh-btn')?.addEventListener('click', () => { void renderModal(); });
    document.getElementById('acct-vault-btn')?.addEventListener('click', () => { void openVaultModal(); });
    document.getElementById('acct-logout-btn')?.addEventListener('click', async () => {
      try {
        await apiClient.ztermLogout();
        await renderModal();
        if (onChanged) await onChanged();
      } catch {
        // ignore
      }
    });
    document.getElementById('acct-login-form')?.addEventListener('submit', async (ev) => {
      ev.preventDefault();
      const errEl = document.getElementById('acct-error');
      const btn = document.getElementById('acct-login-submit');
      const relayBaseUrl = (document.getElementById('acct-relay')?.value || '').trim();
      const user = (document.getElementById('acct-user')?.value || '').trim();
      const pass = document.getElementById('acct-pass')?.value || '';
      if (!user || !pass) return;
      if (btn) { btn.disabled = true; btn.textContent = '登录中…'; }
      try {
        await apiClient.ztermLogin({ relayBaseUrl: relayBaseUrl || undefined, username: user, password: pass });
        await renderModal();
        if (onChanged) await onChanged();
      } catch (e) {
        if (errEl) {
          errEl.textContent = e?.message || '登录失败';
          errEl.classList.remove('hidden');
        }
        if (btn) { btn.disabled = false; btn.textContent = '登录账号'; }
      }
    });
  };

  await renderModal();
}
