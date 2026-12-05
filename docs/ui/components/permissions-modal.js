import { apiClient } from '../api/client.js';
import { esc } from '../operators/task-tree.js';

export function closePermissionsModal() {
  const modal = document.getElementById('ws-modal');
  if (!modal) return;
  modal.classList.add('hidden');
  modal.innerHTML = '';
}

export async function openPermissionsModal({ initialData = null, onCompleted = null } = {}) {
  const modal = document.getElementById('ws-modal');
  if (!modal) return;

  let feedbackText = '';

  const renderModal = async (cachedData = null) => {
    const data = cachedData || await apiClient.getDaemonPermissions().catch(() => null);
    const items = Array.isArray(data?.items) ? data.items : [];
    const sysItems = items.filter((it) => it.category === 'system_permission');
    const svcItems = items.filter((it) => it.category !== 'system_permission');
    const pendingSys = sysItems.filter((it) => it.status !== 'granted').length;
    const binPath = data?.binaryPath || '/opt/homebrew/bin/humanagent-rs';
    const isMac = data?.os === 'macos';

    const renderRow = (it) => {
      const isOk = it.status === 'granted';
      const dotCls = isOk ? 'ok' : (it.required ? 'warn' : 'off');
      const statusText = isOk ? '已就绪' : (it.status === 'unavailable' ? '未就绪' : '待激活');
      const actionBtn = it.canActivate
        ? `<button type="button" class="${isOk ? 'subtle-btn' : 'send-btn'}" data-activate-perm="${esc(it.id)}" style="padding:3px 10px;font-size:11.5px;white-space:nowrap;">${isOk ? '重新打开' : '去激活'}</button>`
        : `<span class="muted" style="font-size:11px;white-space:nowrap;">${esc(statusText)}</span>`;
      return `<div class="acct-machine-row" style="align-items:flex-start;gap:10px;padding:8px 10px;">
        <div style="flex:1;min-width:0;">
          <div class="acct-machine-main" style="gap:6px;">
            <span class="acct-dot ${dotCls}"></span>
            <strong>${esc(it.name)}</strong>
            ${it.required ? '<span class="subtle-btn" style="font-size:10px;padding:0 5px;">建议必开</span>' : '<span class="muted" style="font-size:10px;">按需</span>'}
            <span class="muted" style="font-size:11px;">· ${esc(statusText)}</span>
          </div>
          <div class="muted" style="font-size:11.5px;margin-top:3px;line-height:1.45;">${esc(it.reason)}</div>
          ${!isOk && it.actionHint ? `<div class="muted" style="font-size:11px;margin-top:2px;opacity:0.85;">${esc(it.actionHint)}</div>` : ''}
        </div>
        ${actionBtn}
      </div>`;
    };

    modal.innerHTML = `
      <div class="changes-modal-backdrop" data-close-perm-modal="1"></div>
      <div class="ws-modal-dialog" style="max-width:600px;">
        <div class="changes-modal-header">
          <strong>守护进程权限预检与激活</strong>
          <button type="button" class="subtle-btn" data-close-perm-modal="1">稍后处理</button>
        </div>
        <div class="ws-modal-form" style="gap:10px;">
          <div class="muted" style="font-size:12px;line-height:1.5;">
            安装完成后请依次激活所需系统权限，提前完成授权即可避免后台任务运行中途被权限弹窗打断。
            ${pendingSys > 0 ? `当前仍有 ${pendingSys} 项系统权限待激活。` : '所有系统权限均已就绪。'}
          </div>
          ${isMac ? `
          <div class="acct-signed-card" style="padding:8px 10px;">
            <div style="min-width:0;">
              <div style="font-size:11.5px;font-weight:600;">守护进程程序位置</div>
              <div class="muted" style="font-size:11px;word-break:break-all;margin-top:2px;">${esc(binPath)}</div>
            </div>
            <button type="button" class="subtle-btn" data-activate-perm="reveal_binary" style="white-space:nowrap;">在访达中定位</button>
          </div>` : ''}
          ${feedbackText ? `<div class="msg system" style="margin:0;padding:7px 10px;font-size:12px;">${esc(feedbackText)}</div>` : ''}
          <div class="acct-section-head">
            <span>一、系统权限清单（${sysItems.length}）</span>
            <button type="button" class="subtle-btn" id="perm-refresh-btn">重新检测状态</button>
          </div>
          <div class="acct-machines-list" style="max-height:260px;overflow-y:auto;">${sysItems.map(renderRow).join('')}</div>
          ${svcItems.length > 0 ? `
          <div class="acct-section-head" style="margin-top:4px;">
            <span>二、本地运行依赖（${svcItems.length}）</span>
          </div>
          <div class="acct-machines-list">${svcItems.map(renderRow).join('')}</div>` : ''}
          <div class="ws-modal-footer" style="margin-top:6px;">
            <button type="button" class="subtle-btn" data-close-perm-modal="1">稍后提醒</button>
            <button type="button" class="send-btn" id="perm-complete-btn">已完成激活，不再自动弹出</button>
          </div>
        </div>
      </div>
    `;
    modal.classList.remove('hidden');

    modal.querySelectorAll('[data-close-perm-modal]').forEach((b) => {
      b.addEventListener('click', closePermissionsModal);
    });
    document.getElementById('perm-refresh-btn')?.addEventListener('click', () => {
      feedbackText = '已重新检测全部权限状态。';
      void renderModal(null);
    });
    modal.querySelectorAll('[data-activate-perm]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const id = btn.getAttribute('data-activate-perm');
        if (!id) return;
        btn.disabled = true;
        try {
          const res = await apiClient.activateDaemonPermission(id);
          feedbackText = res?.message || '已打开对应系统设置。';
          await renderModal(res?.permissions || null);
        } catch (err) {
          feedbackText = `激活操作失败：${err?.message || err}`;
          await renderModal(null);
        }
      });
    });
    document.getElementById('perm-complete-btn')?.addEventListener('click', async () => {
      const btn = document.getElementById('perm-complete-btn');
      if (btn) btn.disabled = true;
      try {
        await apiClient.completeDaemonPermissionsSetup();
        if (onCompleted) await onCompleted();
      } finally {
        closePermissionsModal();
      }
    });
  };

  await renderModal(initialData);
}
