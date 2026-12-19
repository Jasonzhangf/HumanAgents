/**
 * Components layer: sole owner of the settings modal shell and tab orchestration.
 * Exports openSettingsModal and closeSettingsModal; delegates tab bodies to settings modules.
 */

import { esc } from '../operators/task-tree.js';
import { renderModalShellHtml } from '../operators/op-table.js';
import { captureScrollState, restoreScrollState } from '../operators/scroll-preserve.js';
import { createProviderTab } from './settings/provider-tab.js';
import { createClusterTab } from './settings/cluster-tab.js';
import { createSafetyTab } from './settings/safety-tab.js';

const sharedTimers = { permPollTimer: null, oauthPollTimer: null };

function stopPermPolling() {
  if (sharedTimers.permPollTimer) {
    clearInterval(sharedTimers.permPollTimer);
    sharedTimers.permPollTimer = null;
  }
}

function stopOAuthPolling() {
  if (sharedTimers.oauthPollTimer) {
    clearInterval(sharedTimers.oauthPollTimer);
    sharedTimers.oauthPollTimer = null;
  }
}

export function closeSettingsModal() {
  stopPermPolling();
  stopOAuthPolling();
  const modal = document.getElementById('ws-modal');
  if (!modal) return;
  modal.classList.add('hidden');
  modal.innerHTML = '';
}

export async function openSettingsModal({ tab = 'providers', routingScope = null, initialPerms = null, onChanged = null } = {}) {
  const modal = document.getElementById('ws-modal');
  if (!modal) return;
  stopPermPolling();

  const shared = { ...sharedTimers, activeTab: tab || 'providers', feedbackText: '' };
  let pendingRoutingScroll = Boolean(routingScope && routingScope !== 'global');
  Object.defineProperties(shared, {
    permPollTimer: { get: () => sharedTimers.permPollTimer, set: (value) => { sharedTimers.permPollTimer = value; } },
    oauthPollTimer: { get: () => sharedTimers.oauthPollTimer, set: (value) => { sharedTimers.oauthPollTimer = value; } },
  });

  const renderTabBar = () => {
    const tabs = [
      { id: 'providers', label: 'Provider 配置池' },
      { id: 'account', label: '账号与跨机互联' },
      { id: 'qqbot', label: 'QQ Bot 通道' },
      { id: 'permissions', label: '守护进程权限' },
      { id: 'runtime', label: '运行参数' },
    ];
    return `<div style="display:flex;gap:6px;padding:10px 14px 0;border-bottom:1px solid rgba(255,255,255,0.08);flex-wrap:wrap;">
      ${tabs.map((t) => `
        <button type="button" class="subtle-btn ${shared.activeTab === t.id ? 'active-approve' : ''}" data-settings-tab="${t.id}" style="border-bottom-left-radius:0;border-bottom-right-radius:0;padding:6px 12px;font-size:12px;">
          ${esc(t.label)}
        </button>
      `).join('')}
    </div>`;
  };


  const provider = createProviderTab(shared, {
    modal,
    renderModal: (...args) => renderModal(...args),
    onChanged,
    stopOAuthPolling,
    initialRoutingScope: routingScope || 'global',
  });
  const cluster = createClusterTab(shared, { renderModal: (...args) => renderModal(...args), onChanged });
  const safety = createSafetyTab(shared, { modal, renderModal: (...args) => renderModal(...args), onChanged, closeSettingsModal });
  const { renderProvidersBody } = provider;
  const { renderAccountBody, renderQqbotBody } = cluster;
  const { renderPermissionsBody, renderRuntimeBody } = safety;

  const renderModal = async (cachedData = null) => {
    stopPermPolling();
    let result = { bodyHtml: '' };
    if (shared.activeTab === 'providers') result = await renderProvidersBody(cachedData);
    else if (shared.activeTab === 'account') result = await renderAccountBody();
    else if (shared.activeTab === 'qqbot') result = await renderQqbotBody();
    else if (shared.activeTab === 'permissions') result = await renderPermissionsBody(cachedData);
    else result = await renderRuntimeBody();

    const isAndroidBridge = typeof window !== 'undefined'
      && (Boolean(window.HumanAgentAndroid) || window.__HA_CLIENT_BOOTSTRAP__?.platform === 'android');
    const headerActionBtns = isAndroidBridge
      ? `<button type="button" class="subtle-btn" data-settings-android-cmd="checkUpdate">检查更新</button>
         <button type="button" class="subtle-btn" data-settings-android-cmd="reload">刷新</button>
         <button type="button" class="subtle-btn" data-close-settings-modal="1">关闭</button>`
      : `<button type="button" class="subtle-btn" data-close-settings-modal="1">关闭</button>`;

    const prevSettingsTab = modal.dataset.activeSettingsTab || '';
    const sameSettingsTab = !modal.classList.contains('hidden') && prevSettingsTab === shared.activeTab;
    const prevSettingsScroll = sameSettingsTab ? captureScrollState(modal) : null;
    modal.dataset.activeSettingsTab = shared.activeTab;
    modal.innerHTML = renderModalShellHtml({
      backdropAttrs: 'data-close-settings-modal="1"',
      dialogCls: 'ws-modal-dialog settings-modal-dialog',
      dialogStyle: 'width:min(94vw, 840px);max-width:840px;',
      headerStyle: 'flex-shrink:0;',
      title: '系统设置',
      headerActionsHtml: `<div style="display:flex;gap:6px;align-items:center;">${headerActionBtns}</div>`,
      bodyHtml: `
        ${renderTabBar()}
        <div class="ws-modal-form settings-modal-body" style="gap:10px;">
          ${result.bodyHtml}
        </div>`,
    });
    modal.classList.remove('hidden');
    if (prevSettingsScroll) {
      restoreScrollState(modal, prevSettingsScroll);
    }

    modal.querySelectorAll('[data-close-settings-modal]').forEach((b) => b.addEventListener('click', closeSettingsModal));
    modal.querySelectorAll('[data-settings-android-cmd]').forEach((b) => {
      b.addEventListener('click', () => {
        const cmd = b.getAttribute('data-settings-android-cmd');
        if (cmd === 'reload') {
          window.location.reload();
          return;
        }
        if (cmd === 'checkUpdate') {
          if (typeof window.HumanAgentAndroid?.postCommand === 'function') {
            window.HumanAgentAndroid.postCommand(JSON.stringify({ action: 'checkUpdate' }));
          } else if (typeof window.HumanAgentAndroid?.checkUpdate === 'function') {
            window.HumanAgentAndroid.checkUpdate();
          }
        }
      });
    });
    modal.querySelectorAll('[data-settings-tab]').forEach((b) => {
      b.addEventListener('click', () => {
        shared.activeTab = b.getAttribute('data-settings-tab') || 'providers';
        shared.feedbackText = '';
        void renderModal(null);
      });
    });

    if (shared.activeTab === 'providers') {
      provider.bind(result);
      if (pendingRoutingScroll) {
        pendingRoutingScroll = false;
        const routeForm = modal.querySelector('#prov-defaults-form');
        routeForm?.scrollIntoView?.({ behavior: 'smooth', block: 'start' });
      }
    }
    else if (shared.activeTab === 'account') cluster.bindAccount(result);
    else if (shared.activeTab === 'permissions') safety.bindPermissions(result);
    else if (shared.activeTab === 'qqbot') cluster.bindQqbot(result);
    else if (shared.activeTab === 'runtime') safety.bindRuntime(result);
  };

  await renderModal(shared.activeTab === 'permissions' ? initialPerms : null);
}
