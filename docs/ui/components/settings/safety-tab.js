/**
 * Components layer: sole owner of the safety settings tab and approval mode controls.
 * Exports createSafetyTab for the settings modal composition path.
 */

import { apiClient } from '../../api/client.js';
import {
  getClientBootstrap,
  openNativeEndpointPicker,
  setNativeAutoFloatOnExit,
  toggleNativeGlobalFloatingWindow,
} from '../../api/bridge.js';
import { state } from '../../state/store.js';
import { esc } from '../../operators/task-tree.js';
import {
  isSystemPermissionGranted,
  resolveSystemPermissionMeta,
} from '../../operators/op-table.js';
import { readButtonStyle, saveButtonStyle } from '../../operators/button-style.js';

function permsSignature(data) {
  if (!data || !Array.isArray(data.items)) return '';
  return JSON.stringify(data.items.map((it) => `${it.id}:${it.status}:${Boolean(it.needsRestart)}`)) + `|${data.setupCompleted}|${data.binaryPath}`;
}

export function createSafetyTab(shared, { modal, renderModal, onChanged, closeSettingsModal }) {
  let lastPermSig = '';
  let restarting = false;
  const renderPermissionsBody = async (cachedData = null) => {
    const data = cachedData || await apiClient.getDaemonPermissions().catch(() => null);
    lastPermSig = permsSignature(data);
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

    const bodyHtml = `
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
      ${shared.feedbackText ? `<div class="msg system" style="margin:0;padding:7px 10px;font-size:12px;">${esc(shared.feedbackText)}</div>` : ''}
      <div class="acct-section-head">
        <span>一、系统权限实时状态（${sysItems.length}）</span>
        <span style="display:inline-flex;gap:6px;">
          <button type="button" class="${data?.anyNeedsRestart ? 'send-btn' : 'subtle-btn'}" id="perm-restart-btn" ${restarting ? 'disabled' : ''}>${restarting ? '正在重启…' : '重启守护进程生效'}</button>
          <button type="button" class="subtle-btn" id="perm-refresh-btn">立即检测</button>
        </span>
      </div>
      <div class="acct-machines-list" style="max-height:240px;overflow-y:auto;">${sysItems.map(renderRow).join('')}</div>
      ${svcItems.length > 0 ? `
      <div class="acct-section-head" style="margin-top:4px;"><span>二、本地运行依赖（${svcItems.length}）</span></div>
      <div class="acct-machines-list">${svcItems.map(renderRow).join('')}</div>` : ''}
      <div class="ws-modal-footer" style="margin-top:6px;">
        <button type="button" class="send-btn" id="perm-complete-btn">已完成激活，不再自动弹出</button>
      </div>
    `;
    return { bodyHtml, data };
  };

  const renderRuntimeBody = async () => {
    const [rtStatus, provCfg] = await Promise.all([
      apiClient.getRuntimeStatus().catch(() => null),
      apiClient.getProviders().catch(() => null),
    ]);
    const currentMode = state.runtimeMode || 'turbo';
    const currentBusyInputMode = state.busyInputMode || rtStatus?.busyInputMode || 'steer';
    const currentMemoryAuditMode = state.memoryAuditTriggerMode || rtStatus?.memoryAuditTriggerMode || 'daily';
    const currentPlayground = rtStatus?.playgroundDir || '';
    const currentButtonStyle = readButtonStyle();
    let currentUiDensity = 'normal';
    try {
      const savedDensity = localStorage.getItem('ha.uiDensity');
      if (savedDensity === 'compact' || savedDensity === 'tablet') currentUiDensity = savedDensity;
    } catch {}
    const bootstrap = getClientBootstrap();
    let autoFloatOnExit = bootstrap.preferences?.autoFloatOnExit !== false;
    try {
      const savedAutoFloat = localStorage.getItem('ha.autoFloatOnExit');
      if (savedAutoFloat === 'true') autoFloatOnExit = true;
      else if (savedAutoFloat === 'false') autoFloatOnExit = false;
    } catch {}
    const activeEndpointText = bootstrap.activeEndpoint || (typeof window !== 'undefined' ? window.location?.origin || '' : '');
    const clientFloatRowHtml = bootstrap.capabilities.supportsGlobalFloatingWindow
      ? `
        <div class="acct-machine-row">
          <span>退出应用后自动变为悬浮球</span>
          <span style="display:inline-flex;gap:6px;flex-wrap:wrap;">
            <button type="button" class="subtle-btn ${autoFloatOnExit ? 'active-approve' : ''}" data-set-auto-float-on-exit="true" aria-pressed="${autoFloatOnExit}">开启</button>
            <button type="button" class="subtle-btn ${!autoFloatOnExit ? 'active-approve' : ''}" data-set-auto-float-on-exit="false" aria-pressed="${!autoFloatOnExit}">关闭</button>
            <button type="button" class="subtle-btn" id="rt-trigger-global-float-btn">立即悬浮</button>
          </span>
        </div>`
      : '';
    const clientEndpointRowHtml = (bootstrap.capabilities.supportsEndpointSwitcher && bootstrap.capabilities.remoteUiOnly)
      ? `
        <div class="acct-machine-row">
          <div style="min-width:0;">
            <div>客户端节点 IP 配置</div>
            <div class="muted" style="font-size:11px;margin-top:2px;word-break:break-all;">当前：${esc(activeEndpointText)} · 预设/已保存 ${esc(bootstrap.endpoints.length)} 个候选</div>
          </div>
          <button type="button" class="subtle-btn" id="rt-open-node-picker-btn" style="white-space:nowrap;">配置 / 切换节点 IP</button>
        </div>`
      : '';
    const bodyHtml = `
      <div class="muted" style="font-size:12px;">配置文件路径：${esc(provCfg?.configPath || '~/.humanagent/config.toml')}</div>
      ${shared.feedbackText ? `<div class="msg system" style="margin:0;padding:7px 10px;font-size:12px;">${esc(shared.feedbackText)}</div>` : ''}
      <div class="acct-machines-list">
        <div class="acct-machine-row"><span>全局最大并发任务数</span><strong>${esc(rtStatus?.maxConcurrentTasks ?? 32)}</strong></div>
        <div class="acct-machine-row"><span>上下文窗口上限</span><strong>${esc(Math.round((rtStatus?.contextWindowTokens || 262144) / 1024))}K Tokens</strong></div>
        <div class="acct-machine-row"><span>沙箱策略</span><strong>${esc(rtStatus?.sandboxMode || 'turbo')}</strong></div>
        <div class="acct-machine-row">
          <span>默认执行确认模式</span>
          <span style="display:inline-flex;gap:6px;flex-wrap:wrap;">
            <button type="button" class="subtle-btn ${currentMode === 'turbo' ? 'active-approve' : ''}" data-set-rt-mode="turbo">Turbo 自动</button>
            <button type="button" class="subtle-btn ${currentMode === 're-auto' ? 'active-approve' : ''}" data-set-rt-mode="re-auto">Re-Auto 安全审批</button>
            <button type="button" class="subtle-btn ${currentMode === 'workspace-write' ? 'active-approve' : ''}" data-set-rt-mode="workspace-write">工作区审批</button>
          </span>
        </div>
        <div class="acct-machine-row">
          <span>忙碌时默认输入模式</span>
          <span style="display:inline-flex;gap:6px;flex-wrap:wrap;">
            <button type="button" class="subtle-btn ${currentBusyInputMode === 'steer' ? 'active-approve' : ''}" data-set-busy-input-mode="steer">直转 Steer（默认）</button>
            <button type="button" class="subtle-btn ${currentBusyInputMode === 'queue' ? 'active-approve' : ''}" data-set-busy-input-mode="queue">排队等待 Queue</button>
          </span>
        </div>
        <div class="acct-machine-row">
          <span>记忆审计触发方式</span>
          <span style="display:inline-flex;gap:6px;flex-wrap:wrap;">
            <button type="button" class="subtle-btn ${currentMemoryAuditMode === 'daily' ? 'active-approve' : ''}" data-set-memory-audit-mode="daily">每天全局单并发串行审计（默认）</button>
            <button type="button" class="subtle-btn ${currentMemoryAuditMode === 'per_task' ? 'active-approve' : ''}" data-set-memory-audit-mode="per_task">每任务完成后入全局单并发队列</button>
          </span>
        </div>
        <div class="acct-machine-row">
          <span>按钮外观</span>
          <span style="display:inline-flex;gap:6px;flex-wrap:wrap;">
            <button type="button" class="subtle-btn ${currentButtonStyle === 'flat' ? 'active-approve' : ''}" data-set-button-style="flat" aria-pressed="${currentButtonStyle === 'flat'}">平面</button>
            <button type="button" class="subtle-btn ${currentButtonStyle === 'raised' ? 'active-approve' : ''}" data-set-button-style="raised" aria-pressed="${currentButtonStyle === 'raised'}">立体</button>
          </span>
        </div>
        <div class="acct-machine-row">
          <span>界面字号与密度</span>
          <span style="display:inline-flex;gap:6px;flex-wrap:wrap;">
            <button type="button" class="subtle-btn ${currentUiDensity === 'normal' ? 'active-approve' : ''}" data-set-ui-density="normal" aria-pressed="${currentUiDensity === 'normal'}">标准</button>
            <button type="button" class="subtle-btn ${currentUiDensity === 'compact' ? 'active-approve' : ''}" data-set-ui-density="compact" aria-pressed="${currentUiDensity === 'compact'}">紧凑</button>
            <button type="button" class="subtle-btn ${currentUiDensity === 'tablet' ? 'active-approve' : ''}" data-set-ui-density="tablet" aria-pressed="${currentUiDensity === 'tablet'}">极小</button>
          </span>
        </div>
        ${clientFloatRowHtml}
        ${clientEndpointRowHtml}
        <div class="acct-machine-row" style="flex-direction:column;align-items:stretch;gap:6px;">
          <div style="display:flex;justify-content:space-between;align-items:center;">
            <span>Playground 临时工作目录（默认免审批可写，建议设到扩展盘）</span>
          </div>
          <div style="display:flex;gap:6px;align-items:center;">
            <input id="rt-playground-dir-input" type="text" value="${esc(currentPlayground)}" placeholder="请输入绝对路径（例如 /path/to/playground）" style="flex:1;min-width:0;padding:5px 8px;border-radius:6px;border:1px solid var(--border);background:var(--bg);color:var(--text);font-size:12px;" />
            <button type="button" class="send-btn" id="rt-playground-save-btn" style="white-space:nowrap;padding:5px 10px;font-size:12px;">保存并生效</button>
          </div>
          <div class="muted" style="font-size:11px;">所有 Agent 的 worktree、编译缓存、工具溢写与浏览器截图均落在此目录，24 小时自动清理临时溢写。</div>
        </div>
      </div>
    `;
    return { bodyHtml };
  };


  const bindPermissions = (result) => {
      document.getElementById('perm-refresh-btn')?.addEventListener('click', () => {
        shared.feedbackText = '已立即向系统重新查询真实权限状态。';
        void renderModal(null);
      });
      document.getElementById('perm-restart-btn')?.addEventListener('click', async () => {
        restarting = true;
        shared.feedbackText = '正在重启守护进程以应用最新 macOS 系统权限，约 3 秒后自动恢复检测…';
        await renderModal(result.data);
        try { await apiClient.restartDaemon(); } catch { /* expected */ }
        setTimeout(() => {
          restarting = false;
          shared.feedbackText = '守护进程已重启，正在重新核对系统真实权限状态。';
          void renderModal(null);
        }, 3500);
      });
      modal.querySelectorAll('[data-activate-perm]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          const id = btn.getAttribute('data-activate-perm');
          if (!id) return;
          btn.disabled = true;
          try {
            const res = await apiClient.activateDaemonPermission(id);
            shared.feedbackText = res?.message || '已触发系统授权并打开对应设置。';
            await renderModal(res?.permissions || null);
          } catch (err) {
            shared.feedbackText = `激活操作失败：${err?.message || err}`;
            await renderModal(null);
          }
        });
      });
      document.getElementById('perm-complete-btn')?.addEventListener('click', async () => {
        try {
          await apiClient.completeDaemonPermissionsSetup();
          if (onChanged) await onChanged();
        } finally {
          closeSettingsModal();
        }
      });
      shared.permPollTimer = setInterval(async () => {
        if (restarting || shared.activeTab !== 'permissions') return;
        const ae = document.activeElement;
        if (document.querySelector('.ha-select-sheet-overlay') || (ae && modal.contains(ae) && ['INPUT', 'TEXTAREA', 'SELECT'].includes(ae.tagName))) {
          return;
        }
        const fresh = await apiClient.getDaemonPermissions().catch(() => null);
        if (fresh && permsSignature(fresh) !== lastPermSig) {
          await renderModal(fresh);
        }
      }, 2000);
  };
  const bindRuntime = (result) => {
      modal.querySelectorAll('[data-set-button-style]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          const style = btn.getAttribute('data-set-button-style');
          try {
            saveButtonStyle(style);
            shared.feedbackText = `已切换为${style === 'raised' ? '立体' : '平面'}按钮。`;
          } catch (err) {
            shared.feedbackText = `保存按钮外观失败：${err?.message || err}`;
          }
          await renderModal(null);
        });
      });
      modal.querySelectorAll('[data-set-ui-density]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          const density = btn.getAttribute('data-set-ui-density');
          const valid = density === 'compact' || density === 'tablet' ? density : 'normal';
          if (valid === 'normal') document.documentElement.removeAttribute('data-ui-density');
          else document.documentElement.setAttribute('data-ui-density', valid);
          try { localStorage.setItem('ha.uiDensity', valid); } catch {}
          shared.feedbackText = `已切换为${valid === 'tablet' ? '极小' : (valid === 'compact' ? '紧凑' : '标准')}界面密度。`;
          await renderModal(null);
        });
      });
      modal.querySelectorAll('[data-set-auto-float-on-exit]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          const enabled = btn.getAttribute('data-set-auto-float-on-exit') === 'true';
          try { localStorage.setItem('ha.autoFloatOnExit', String(enabled)); } catch {}
          setNativeAutoFloatOnExit(enabled);
          shared.feedbackText = enabled ? '已开启退出应用后自动变为悬浮球。' : '已关闭退出应用后自动变为悬浮球。';
          await renderModal(null);
        });
      });
      document.getElementById('rt-trigger-global-float-btn')?.addEventListener('click', () => {
        toggleNativeGlobalFloatingWindow(true);
      });
      document.getElementById('rt-open-node-picker-btn')?.addEventListener('click', () => {
        openNativeEndpointPicker();
      });
      modal.querySelectorAll('[data-set-rt-mode]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          const mode = btn.getAttribute('data-set-rt-mode');
          if (!mode) return;
          await apiClient.setRuntimeMode(mode);
          state.runtimeMode = mode;
          if (onChanged) await onChanged();
          await renderModal(null);
        });
      });
      modal.querySelectorAll('[data-set-busy-input-mode]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          const mode = btn.getAttribute('data-set-busy-input-mode');
          if (!mode) return;
          await apiClient.setBusyInputMode(mode);
          state.busyInputMode = mode;
          if (onChanged) await onChanged();
          await renderModal(null);
        });
      });
      modal.querySelectorAll('[data-set-memory-audit-mode]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          const mode = btn.getAttribute('data-set-memory-audit-mode');
          if (!mode) return;
          await apiClient.setMemoryAuditTriggerMode(mode);
          state.memoryAuditTriggerMode = mode;
          if (onChanged) await onChanged();
          await renderModal(null);
        });
      });
      document.getElementById('rt-playground-save-btn')?.addEventListener('click', async () => {
        const inp = document.getElementById('rt-playground-dir-input');
        const val = String(inp?.value || '').trim();
        if (!val) {
          shared.feedbackText = '请填写 Playground 绝对路径（例如 /path/to/playground）。';
          await renderModal(null);
          return;
        }
        try {
          const res = await apiClient.setPlaygroundDir(val);
          if (res?.ok) {
            shared.feedbackText = `已保存 Playground 目录并自动赋权：${res.playgroundDir}`;
          } else {
            shared.feedbackText = `保存失败：${res?.error || '未知错误'}`;
          }
        } catch (err) {
          shared.feedbackText = `保存失败：${err?.message || err}`;
        }
        await renderModal(null);
      });
  };
  return { renderPermissionsBody, renderRuntimeBody, bindPermissions, bindRuntime };
}
