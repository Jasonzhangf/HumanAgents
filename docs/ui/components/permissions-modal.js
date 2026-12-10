/**
 * Components layer: sole owner of the permissions approval modal and its response flow.
 * Exports openPermissionsModal and closePermissionsModal for permission event handlers.
 */

import { apiClient } from '../api/client.js';
import { esc } from '../operators/task-tree.js';
import {
  isSystemPermissionGranted,
  resolveSystemPermissionMeta,
} from '../operators/op-table.js';

let pollTimer = null;

function stopPermissionPolling() {
  if (pollTimer) {
    clearInterval(pollTimer);
    pollTimer = null;
  }
}

export function closePermissionsModal() {
  stopPermissionPolling();
  const modal = document.getElementById('ws-modal');
  if (!modal) return;
  modal.classList.add('hidden');
  modal.innerHTML = '';
}

function permissionsSignature(data) {
  if (!data || !Array.isArray(data.items)) return '';
  return JSON.stringify(data.items.map((it) => `${it.id}:${it.status}:${Boolean(it.needsRestart)}`)) + `|${data.setupCompleted}|${data.binaryPath}`;
}

export async function openPermissionsModal({ initialData = null, onCompleted = null } = {}) {
  const modal = document.getElementById('ws-modal');
  if (!modal) return;
  stopPermissionPolling();

  let feedbackText = '';
  let lastSig = '';
  let restarting = false;

  const renderModal = async (cachedData = null, { force = true } = {}) => {
    const data = cachedData || await apiClient.getDaemonPermissions().catch(() => null);
    if (!data) return;
    const sig = permissionsSignature(data);
    if (!force && sig === lastSig) return;
    lastSig = sig;

    const items = Array.isArray(data?.items) ? data.items : [];
    const sysItems = items.filter((it) => it.category === 'system_permission');
    const svcItems = items.filter((it) => it.category !== 'system_permission');
    const pendingSys = sysItems.filter((it) => !isSystemPermissionGranted(it)).length;
    const binPath = data?.binaryPath || '~/Applications/HumanAgent.app';
    const isMac = data?.os === 'macos';

    const renderRow = (it) => {
      const permMeta = resolveSystemPermissionMeta(it);
      const isOk = permMeta.granted;
      const dotCls = isOk ? 'ok' : (it.required ? 'warn' : 'off');
      const statusText = isOk
        ? (it.needsRestart ? '已授权（需重启生效）' : permMeta.label)
        : permMeta.label;
      const actionBtn = it.canActivate
        ? `<button type="button" class="${isOk ? 'subtle-btn' : 'send-btn'}" data-activate-perm="${esc(it.id)}" style="padding:3px 10px;font-size:11.5px;white-space:nowrap;">${isOk ? '已开启' : '去激活'}</button>`
        : `<span class="muted" style="font-size:11px;white-space:nowrap;">${esc(statusText)}</span>`;
      return `<div class="acct-machine-row" style="align-items:flex-start;gap:10px;padding:8px 10px;">
        <div style="flex:1;min-width:0;">
          <div class="acct-machine-main" style="gap:6px;">
            <span class="acct-dot ${dotCls}"></span>
            <strong>${esc(it.name)}</strong>
            ${it.required ? '<span class="subtle-btn" style="font-size:10px;padding:0 5px;">建议必开</span>' : '<span class="muted" style="font-size:10px;">按需</span>'}
            <span class="muted" style="font-size:11px;${isOk ? 'color:#4ade80;' : ''}">· ${esc(statusText)}</span>
          </div>
          <div class="muted" style="font-size:11.5px;margin-top:3px;line-height:1.45;">${esc(it.reason)}</div>
          ${!isOk && it.actionHint ? `<div class="muted" style="font-size:11px;margin-top:2px;opacity:0.85;">${esc(it.actionHint)}</div>` : ''}
        </div>
        ${actionBtn}
      </div>`;
    };

    modal.innerHTML = `
      <div class="changes-modal-backdrop" data-close-perm-modal="1"></div>
      <div class="ws-modal-dialog" style="max-width:620px;">
        <div class="changes-modal-header">
          <strong>守护进程权限审批与实时监测</strong>
          <button type="button" class="subtle-btn" data-close-perm-modal="1">稍后处理</button>
        </div>
        <div class="ws-modal-form" style="gap:10px;">
          <div class="muted" style="font-size:12px;line-height:1.5;">
            ${pendingSys > 0 ? `${pendingSys} 项系统权限未授权` : '系统权限已全部授权'}
          </div>
          ${isMac ? `
          <div class="acct-signed-card" style="padding:8px 10px;">
            <div style="min-width:0;">
              <div style="font-size:11.5px;font-weight:600;">守护进程应用位置</div>
              <div class="muted" style="font-size:11px;word-break:break-all;margin-top:2px;">${esc(binPath)}</div>
            </div>
            <button type="button" class="subtle-btn" data-activate-perm="reveal_binary" style="white-space:nowrap;">在访达中定位</button>
          </div>` : ''}
          ${feedbackText ? `<div class="msg system" style="margin:0;padding:7px 10px;font-size:12px;">${esc(feedbackText)}</div>` : ''}
          <div class="acct-section-head">
            <span>一、系统权限实时状态（${sysItems.length}）</span>
            <span style="display:inline-flex;gap:6px;">
              <button type="button" class="${data?.anyNeedsRestart ? 'send-btn' : 'subtle-btn'}" id="perm-restart-btn" ${restarting ? 'disabled' : ''}>${restarting ? '正在重启…' : '重启守护进程生效'}</button>
              <button type="button" class="subtle-btn" id="perm-refresh-btn">立即检测</button>
            </span>
          </div>
          <div class="acct-machines-list" style="max-height:270px;overflow-y:auto;">${sysItems.map(renderRow).join('')}</div>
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
      feedbackText = '已立即向系统重新查询真实权限状态。';
      void renderModal(null, { force: true });
    });
    document.getElementById('perm-restart-btn')?.addEventListener('click', async () => {
      restarting = true;
      feedbackText = '正在重启守护进程以应用最新 macOS 系统权限，约 3 秒后自动恢复检测…';
      await renderModal(data, { force: true });
      try {
        await apiClient.restartDaemon();
      } catch {
        // connection reset during self-restart is expected
      }
      setTimeout(() => {
        restarting = false;
        feedbackText = '守护进程已重启，正在重新核对系统真实权限状态。';
        void renderModal(null, { force: true });
      }, 3500);
    });
    modal.querySelectorAll('[data-activate-perm]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const id = btn.getAttribute('data-activate-perm');
        if (!id) return;
        btn.disabled = true;
        try {
          const res = await apiClient.activateDaemonPermission(id);
          feedbackText = res?.message || '已触发系统授权并打开对应设置。';
          await renderModal(res?.permissions || null, { force: true });
        } catch (err) {
          feedbackText = `激活操作失败：${err?.message || err}`;
          await renderModal(null, { force: true });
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

  await renderModal(initialData, { force: true });
  pollTimer = setInterval(() => {
    if (!restarting) {
      void renderModal(null, { force: false });
    }
  }, 2000);
}
