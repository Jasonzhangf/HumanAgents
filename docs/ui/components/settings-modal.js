import { apiClient } from '../api/client.js';
import { state } from '../state/store.js';
import { esc } from '../operators/task-tree.js';

let permPollTimer = null;

function stopPermPolling() {
  if (permPollTimer) {
    clearInterval(permPollTimer);
    permPollTimer = null;
  }
}

export function closeSettingsModal() {
  stopPermPolling();
  const modal = document.getElementById('ws-modal');
  if (!modal) return;
  modal.classList.add('hidden');
  modal.innerHTML = '';
}

function kindLabel(kind) {
  if (kind === 'codex-oauth' || kind === 'codex') return 'Codex OAuth';
  if (kind === 'agy') return 'AGY 订阅';
  return 'HTTP 接口';
}

function permsSignature(data) {
  if (!data || !Array.isArray(data.items)) return '';
  return JSON.stringify(data.items.map((it) => `${it.id}:${it.status}:${Boolean(it.needsRestart)}`)) + `|${data.setupCompleted}|${data.binaryPath}`;
}

export async function openSettingsModal({ tab = 'providers', initialPerms = null, onChanged = null } = {}) {
  const modal = document.getElementById('ws-modal');
  if (!modal) return;
  stopPermPolling();

  let activeTab = tab || 'providers'; // 'providers' | 'account' | 'permissions' | 'runtime'
  let editingProvider = null;
  let formKind = 'codex-oauth';
  let feedbackText = '';
  let lastPermSig = '';
  let restarting = false;

  const renderTabBar = () => {
    const tabs = [
      { id: 'providers', label: 'Provider 配置池' },
      { id: 'account', label: '账号与跨机互联' },
      { id: 'permissions', label: '守护进程权限' },
      { id: 'runtime', label: '运行参数' },
    ];
    return `<div style="display:flex;gap:6px;padding:10px 14px 0;border-bottom:1px solid rgba(255,255,255,0.08);flex-wrap:wrap;">
      ${tabs.map((t) => `
        <button type="button" class="subtle-btn ${activeTab === t.id ? 'active-approve' : ''}" data-settings-tab="${t.id}" style="border-bottom-left-radius:0;border-bottom-right-radius:0;padding:6px 12px;font-size:12px;">
          ${esc(t.label)}
        </button>
      `).join('')}
    </div>`;
  };

  const renderProvidersBody = async (cachedData = null) => {
    const data = cachedData || await apiClient.getProviders().catch(() => null);
    const pool = Array.isArray(data?.pool) ? data.pool : [];
    const defaultProvider = data?.defaultProvider || '';
    const subDefaults = data?.subagentDefaults || {};
    const configPath = data?.configPath || '~/.humanagent/config.toml';
    const enabledPool = pool.filter((p) => p.enabled !== false);

    const poolRowsHtml = pool.length > 0
      ? pool.map((p) => {
          const isDef = defaultProvider === p.id;
          const isCodexOAuth = p.kind === 'codex-oauth' || p.kind === 'codex';
          const oauth = p.oauthStatus || null;
          const oauthBadge = isCodexOAuth
            ? (oauth?.authorized
              ? (oauth.expired
                ? '<span class="subtle-btn" style="font-size:10px;padding:0 5px;color:#fbbf24;">令牌待刷新</span>'
                : '<span class="subtle-btn" style="font-size:10px;padding:0 5px;color:#4ade80;">OAuth 已授权</span>')
              : '<span class="subtle-btn" style="font-size:10px;padding:0 5px;color:#f87171;">未授权</span>')
            : '';
          const details = isCodexOAuth
            ? [
                p.protocol || 'codex-responses',
                p.model || 'gpt-5.4',
                p.baseUrl || 'https://chatgpt.com/backend-api',
                oauth?.email || (oauth?.accountId ? `acct:${oauth.accountId.slice(0, 8)}…` : ''),
              ].filter(Boolean).join(' · ')
            : (p.kind === 'agy'
              ? [p.model || '二期接入', p.effort ? `档位 ${p.effort}` : '默认档位'].join(' · ')
              : [p.protocol || 'responses', p.model || '默认模型', p.baseUrl || ''].filter(Boolean).join(' · '));
          return `<div class="acct-machine-row" style="align-items:center;gap:8px;padding:8px 10px;">
            <div style="flex:1;min-width:0;">
              <div class="acct-machine-main" style="gap:6px;flex-wrap:wrap;">
                <span class="acct-dot ${p.enabled !== false ? 'ok' : 'off'}"></span>
                <code style="font-size:11.5px;padding:1px 6px;border-radius:4px;background:rgba(255,255,255,0.08);">${esc(p.id)}</code>
                <strong>${esc(p.label || p.id)}</strong>
                <span class="subtle-btn" style="font-size:10px;padding:0 5px;">${esc(kindLabel(p.kind))}</span>
                ${oauthBadge}
                ${isDef ? '<span class="subtle-btn" style="font-size:10px;padding:0 5px;color:#4ade80;">默认</span>' : ''}
              </div>
              <div class="muted" style="font-size:11px;margin-top:3px;word-break:break-all;">${esc(details)}</div>
            </div>
            <span style="display:inline-flex;gap:4px;flex-shrink:0;flex-wrap:wrap;justify-content:flex-end;">
              ${isCodexOAuth ? `
                <button type="button" class="subtle-btn" data-prov-oauth-start="${esc(p.id)}" style="font-size:11px;padding:2px 7px;">OAuth 登录</button>
                <button type="button" class="subtle-btn" data-prov-oauth-import="${esc(p.id)}" style="font-size:11px;padding:2px 7px;">导入 ~/.codex</button>
                ${oauth?.authorized ? `<button type="button" class="subtle-btn" data-prov-oauth-clear="${esc(p.id)}" style="font-size:11px;padding:2px 7px;">撤销授权</button>` : ''}
              ` : ''}
              <button type="button" class="subtle-btn" data-prov-toggle="${esc(p.id)}" style="font-size:11px;padding:2px 7px;">${p.enabled !== false ? '停用' : '启用'}</button>
              <button type="button" class="subtle-btn" data-prov-edit="${esc(p.id)}" style="font-size:11px;padding:2px 7px;">编辑</button>
              <button type="button" class="subtle-btn danger-btn" data-prov-delete="${esc(p.id)}" style="font-size:11px;padding:2px 7px;">移除</button>
            </span>
          </div>`;
        }).join('')
      : '<div class="muted" style="font-size:12px;">配置池为空，请在下方添加 Provider。</div>';

    const cur = editingProvider || {
      id: '',
      kind: formKind,
      label: '',
      enabled: true,
      protocol: formKind === 'codex-oauth' ? 'codex-responses' : 'anthropic',
      baseUrl: formKind === 'codex-oauth' ? 'https://chatgpt.com/backend-api' : 'http://127.0.0.1:4444',
      model: formKind === 'codex-oauth' ? 'gpt-5.4' : '',
      effort: formKind === 'agy' ? 'medium' : '',
    };
    const activeKind = editingProvider ? editingProvider.kind : formKind;
    const isCodexForm = activeKind === 'codex-oauth' || activeKind === 'codex';

    const providerSelectOptions = (selectedVal) => [
      `<option value="">（跟随默认）</option>`,
      ...enabledPool.map((p) => `<option value="${esc(p.id)}" ${selectedVal === p.id ? 'selected' : ''}>[${esc(p.id)}] ${esc(p.label || p.id)} (${esc(kindLabel(p.kind))})</option>`),
    ].join('');

    const bodyHtml = `
      <div class="muted" style="font-size:11.5px;">配置文件真源：${esc(configPath)} · 每个 Provider 拥有唯一 ID，供全局与子 Agent 角色按 ID 引用。</div>
      ${feedbackText ? `<div class="msg system" style="margin:0;padding:7px 10px;font-size:12px;">${esc(feedbackText)}</div>` : ''}
      <div class="acct-section-head"><span>一、Provider 配置池（${pool.length}）</span></div>
      <div class="acct-machines-list" style="max-height:210px;overflow-y:auto;">${poolRowsHtml}</div>
      <form id="prov-upsert-form" class="ws-modal-form" style="padding:10px;border:1px solid rgba(255,255,255,0.1);border-radius:8px;gap:8px;">
        <div style="display:flex;justify-content:space-between;align-items:center;">
          <strong style="font-size:12.5px;">${editingProvider ? `编辑 Provider：${esc(editingProvider.id)}` : '添加新 Provider 到配置池'}</strong>
          ${editingProvider ? '<button type="button" class="subtle-btn" id="prov-cancel-edit" style="font-size:11px;">取消编辑</button>' : ''}
        </div>
        <div style="display:grid;grid-template-columns:1fr 1fr 1fr;gap:8px;">
          <label class="ws-modal-field">
            <span>接入类型</span>
            <select id="prov-kind" class="ws-modal-input" ${editingProvider ? 'disabled' : ''}>
              <option value="codex-oauth" ${isCodexForm ? 'selected' : ''}>Codex OAuth 订阅（直连模型）</option>
              <option value="http" ${activeKind === 'http' ? 'selected' : ''}>HTTP 接口（RCC / OpenAI / Anthropic）</option>
              <option value="agy" ${activeKind === 'agy' ? 'selected' : ''}>AGY 订阅（二期预留）</option>
            </select>
          </label>
          <label class="ws-modal-field">
            <span>唯一 Provider ID</span>
            <input type="text" id="prov-id" class="ws-modal-input" placeholder="${isCodexForm ? '例如：codex-oauth-main' : (activeKind === 'agy' ? '例如：agy-flash' : '例如：rcc-anthropic / rcc-responses')}" value="${esc(cur.id || '')}" ${editingProvider ? 'readonly' : ''} required />
          </label>
          <label class="ws-modal-field">
            <span>显示名称</span>
            <input type="text" id="prov-label" class="ws-modal-input" placeholder="${isCodexForm ? '例如：Codex OAuth 主订阅' : '例如：RCC Anthropic'}" value="${esc(cur.label || '')}" />
          </label>
        </div>
        ${isCodexForm ? `
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;">
          <label class="ws-modal-field">
            <span>模型名称</span>
            <input type="text" id="prov-model" class="ws-modal-input" placeholder="默认：gpt-5.4" value="${esc(cur.model || 'gpt-5.4')}" />
          </label>
          <label class="ws-modal-field">
            <span>Codex Responses Base URL</span>
            <input type="text" id="prov-baseurl" class="ws-modal-input" placeholder="https://chatgpt.com/backend-api" value="${esc(cur.baseUrl || 'https://chatgpt.com/backend-api')}" />
          </label>
        </div>
        <div class="muted" style="font-size:11px;">保存后可在上方列表点击「OAuth 登录」通过浏览器完成 OpenAI PKCE 授权，或点击「导入 ~/.codex」直接复用本机登录态。</div>` : ''}
        ${activeKind === 'agy' ? `
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;">
          <label class="ws-modal-field">
            <span>AGY 模型</span>
            <input type="text" id="prov-model" class="ws-modal-input" placeholder="例如：gemini-3.8-flash" value="${esc(cur.model || '')}" />
          </label>
          <label class="ws-modal-field">
            <span>推理档位（effort）</span>
            <select id="prov-effort" class="ws-modal-input">
              <option value="low" ${cur.effort === 'low' ? 'selected' : ''}>low</option>
              <option value="medium" ${!cur.effort || cur.effort === 'medium' ? 'selected' : ''}>medium</option>
              <option value="high" ${cur.effort === 'high' ? 'selected' : ''}>high</option>
            </select>
          </label>
        </div>` : ''}
        ${activeKind === 'http' ? `
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;">
          <label class="ws-modal-field">
            <span>协议</span>
            <select id="prov-protocol" class="ws-modal-input">
              <option value="anthropic" ${cur.protocol === 'anthropic' ? 'selected' : ''}>anthropic (/v1/messages)</option>
              <option value="responses" ${cur.protocol !== 'anthropic' ? 'selected' : ''}>responses (/v1/responses)</option>
            </select>
          </label>
          <label class="ws-modal-field">
            <span>模型</span>
            <input type="text" id="prov-model" class="ws-modal-input" placeholder="例如：gpt-5.4 / claude-sonnet-4-6" value="${esc(cur.model || '')}" />
          </label>
        </div>
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;">
          <label class="ws-modal-field">
            <span>Base URL</span>
            <input type="text" id="prov-baseurl" class="ws-modal-input" placeholder="http://127.0.0.1:4444" value="${esc(cur.baseUrl || '')}" />
          </label>
          <label class="ws-modal-field">
            <span>API Key（留空保持原值或免鉴权）</span>
            <input type="password" id="prov-apikey" class="ws-modal-input" placeholder="${cur.hasApiKey ? '已配置（留空不改）' : '可选'}" />
          </label>
        </div>` : ''}
        <div class="ws-modal-footer" style="margin-top:2px;">
          <button type="submit" class="send-btn">${editingProvider ? '保存修改并写入 config.toml' : '添加到配置池并写入 config.toml'}</button>
        </div>
      </form>
      <form id="prov-defaults-form" class="ws-modal-form" style="padding:10px;border:1px solid rgba(255,255,255,0.1);border-radius:8px;gap:8px;">
        <strong style="font-size:12.5px;">二、默认选择与子 Agent 角色路由</strong>
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;">
          <label class="ws-modal-field">
            <span>全局默认 Provider</span>
            <select id="prov-def-global" class="ws-modal-input">${providerSelectOptions(defaultProvider)}</select>
          </label>
          <label class="ws-modal-field">
            <span>Worker 子 Agent 默认 Provider</span>
            <select id="prov-def-worker" class="ws-modal-input">${providerSelectOptions(subDefaults.worker?.provider || '')}</select>
          </label>
          <label class="ws-modal-field">
            <span>Planner 子 Agent 默认 Provider</span>
            <select id="prov-def-planner" class="ws-modal-input">${providerSelectOptions(subDefaults.planner?.provider || '')}</select>
          </label>
          <label class="ws-modal-field">
            <span>Reviewer 子 Agent 默认 Provider</span>
            <select id="prov-def-reviewer" class="ws-modal-input">${providerSelectOptions(subDefaults.reviewer?.provider || '')}</select>
          </label>
        </div>
        <div class="ws-modal-footer" style="margin-top:2px;">
          <button type="submit" class="send-btn">保存默认路由到 config.toml</button>
        </div>
      </form>
    `;
    return { bodyHtml, data, pool };
  };

  const renderAccountBody = async () => {
    const [statusRes, machinesRes, clusterRes] = await Promise.all([
      apiClient.getZTermStatus().catch(() => null),
      apiClient.getZTermMachines().catch(() => null),
      apiClient.getClusterStatus().catch(() => null),
    ]);
    const daemonOk = Boolean(statusRes?.daemonAvailable || machinesRes?.daemonAvailable);
    const loggedIn = Boolean(machinesRes?.loggedIn || statusRes?.loggedIn);
    const username = machinesRes?.user?.username || statusRes?.auth?.user?.username || '';
    const localDeviceId = machinesRes?.localDeviceId || statusRes?.deviceId || clusterRes?.localNodeId || 'local';
    const appsCount = statusRes?.health?.appsCount ?? 0;
    const machines = Array.isArray(machinesRes?.machines) ? machinesRes.machines : [];
    const roleLabel = clusterRes?.role === 'local_president' ? '本地节点' : '全局主节点';

    const machinesHtml = machines.length > 0
      ? machines.map((m) => {
          const stText = m.online
            ? (m.hasHumanAgent ? '在线 · HumanAgent 已就绪' : '在线 · 未启动 HumanAgent')
            : '离线';
          const dotCls = m.online ? (m.hasHumanAgent ? 'ok' : 'warn') : 'off';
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
              <div style="font-size:13px;font-weight:600;color:#4ade80;">● 已登录账号：${esc(username || '已认证')} · ${esc(roleLabel)}</div>
              <div class="muted" style="font-size:11px;margin-top:2px;">本机节点：${esc(localDeviceId)} · Daemon 注册应用数：${appsCount}</div>
            </div>
            <button type="button" class="subtle-btn" id="acct-logout-btn">退出登录</button>
          </div>`
        : `<form id="acct-login-form" class="ws-modal-form" style="padding:0;">
            <div class="muted" style="font-size:11.5px;">使用统一 ZTerm 账号登录，同账号下所有机器的 HumanAgent 将自动互通。</div>
            <label class="ws-modal-field">
              <span>Relay 地址（可选，留空使用本机默认配置）</span>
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

    return {
      bodyHtml: `
        ${authSectionHtml}
        <div class="acct-section-head">
          <span>同账号机器列表（${machines.length}）</span>
          <button type="button" class="subtle-btn" id="acct-refresh-btn">刷新</button>
        </div>
        <div class="acct-machines-list">${machinesHtml}</div>
      `,
    };
  };

  const renderPermissionsBody = async (cachedData = null) => {
    const data = cachedData || await apiClient.getDaemonPermissions().catch(() => null);
    lastPermSig = permsSignature(data);
    const items = Array.isArray(data?.items) ? data.items : [];
    const sysItems = items.filter((it) => it.category === 'system_permission');
    const svcItems = items.filter((it) => it.category !== 'system_permission');
    const pendingSys = sysItems.filter((it) => it.status !== 'granted').length;
    const binPath = data?.binaryPath || '~/Applications/HumanAgent.app';
    const isMac = data?.os === 'macos';

    const renderRow = (it) => {
      const isOk = it.status === 'granted';
      const dotCls = isOk ? 'ok' : (it.required ? 'warn' : 'off');
      const statusText = isOk
        ? (it.needsRestart ? '已授权（需重启生效）' : '已授权')
        : (it.status === 'unavailable' ? '未就绪' : '未授权');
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
        本面板每 2 秒自动向操作系统实时监测真实授权状态。
        ${pendingSys > 0 ? `当前仍有 ${pendingSys} 项系统权限未授权，请逐项点击「去激活」。` : '全部系统权限均已真实生效。'}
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
    const bodyHtml = `
      <div class="muted" style="font-size:12px;">配置文件路径：${esc(provCfg?.configPath || '~/.humanagent/config.toml')}</div>
      <div class="acct-machines-list">
        <div class="acct-machine-row"><span>全局最大并发任务数</span><strong>${esc(rtStatus?.maxConcurrentTasks ?? 32)}</strong></div>
        <div class="acct-machine-row"><span>上下文窗口上限</span><strong>${esc(Math.round((rtStatus?.contextWindowTokens || 262144) / 1024))}K Tokens</strong></div>
        <div class="acct-machine-row"><span>沙箱策略</span><strong>${esc(rtStatus?.sandboxMode || 'turbo')}</strong></div>
        <div class="acct-machine-row">
          <span>默认执行确认模式</span>
          <span style="display:inline-flex;gap:6px;">
            <button type="button" class="subtle-btn ${currentMode === 'turbo' ? 'active-approve' : ''}" data-set-rt-mode="turbo">Turbo 自动执行</button>
            <button type="button" class="subtle-btn ${currentMode !== 'turbo' ? 'active-approve' : ''}" data-set-rt-mode="manual">手动确认</button>
          </span>
        </div>
      </div>
    `;
    return { bodyHtml };
  };

  const renderModal = async (cachedData = null) => {
    stopPermPolling();
    let result = { bodyHtml: '' };
    if (activeTab === 'providers') result = await renderProvidersBody(cachedData);
    else if (activeTab === 'account') result = await renderAccountBody();
    else if (activeTab === 'permissions') result = await renderPermissionsBody(cachedData);
    else result = await renderRuntimeBody();

    modal.innerHTML = `
      <div class="changes-modal-backdrop" data-close-settings-modal="1"></div>
      <div class="ws-modal-dialog" style="max-width:700px;">
        <div class="changes-modal-header">
          <strong>系统设置</strong>
          <button type="button" class="subtle-btn" data-close-settings-modal="1">关闭</button>
        </div>
        ${renderTabBar()}
        <div class="ws-modal-form" style="gap:10px;max-height:74vh;overflow-y:auto;">
          ${result.bodyHtml}
        </div>
      </div>
    `;
    modal.classList.remove('hidden');

    modal.querySelectorAll('[data-close-settings-modal]').forEach((b) => b.addEventListener('click', closeSettingsModal));
    modal.querySelectorAll('[data-settings-tab]').forEach((b) => {
      b.addEventListener('click', () => {
        activeTab = b.getAttribute('data-settings-tab') || 'providers';
        feedbackText = '';
        void renderModal(null);
      });
    });

    if (activeTab === 'providers') {
      const pool = result.pool || [];
      document.getElementById('prov-kind')?.addEventListener('change', (ev) => {
        formKind = ev.target.value;
        void renderModal(result.data);
      });
      document.getElementById('prov-cancel-edit')?.addEventListener('click', () => {
        editingProvider = null;
        void renderModal(result.data);
      });
      modal.querySelectorAll('[data-prov-oauth-start]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          const id = btn.getAttribute('data-prov-oauth-start');
          if (!id) return;
          btn.disabled = true;
          try {
            const res = await apiClient.startProviderOAuth(id);
            if (res?.authorizeUrl) {
              window.open(res.authorizeUrl, '_blank', 'noopener,noreferrer');
            }
            feedbackText = `已启动「${id}」浏览器 OAuth 授权（回调端口 1455），请在新打开的 OpenAI 页面完成登录后点击刷新或等待自动更新。`;
            await renderModal(null);
          } catch (err) {
            feedbackText = `启动 OAuth 登录失败：${err?.message || err}`;
            await renderModal(null);
          }
        });
      });
      modal.querySelectorAll('[data-prov-oauth-import]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          const id = btn.getAttribute('data-prov-oauth-import');
          if (!id) return;
          btn.disabled = true;
          try {
            const next = await apiClient.importLocalCodexOAuth(id);
            feedbackText = `已从本机 ~/.codex/auth.json 导入「${id}」的 Codex OAuth 令牌。`;
            await renderModal(next);
            if (onChanged) await onChanged();
          } catch (err) {
            feedbackText = `导入本机 Codex 登录态失败：${err?.message || err}`;
            await renderModal(null);
          }
        });
      });
      modal.querySelectorAll('[data-prov-oauth-clear]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          const id = btn.getAttribute('data-prov-oauth-clear');
          if (!id || !window.confirm(`确认撤销「${id}」的 Codex OAuth 本地授权令牌？`)) return;
          try {
            const next = await apiClient.disconnectProviderOAuth(id);
            feedbackText = `已撤销「${id}」的 Codex OAuth 授权。`;
            await renderModal(next);
            if (onChanged) await onChanged();
          } catch (err) {
            feedbackText = `撤销授权失败：${err?.message || err}`;
            await renderModal(null);
          }
        });
      });
      modal.querySelectorAll('[data-prov-edit]').forEach((btn) => {
        btn.addEventListener('click', () => {
          const id = btn.getAttribute('data-prov-edit');
          editingProvider = pool.find((x) => x.id === id) || null;
          void renderModal(result.data);
        });
      });
      modal.querySelectorAll('[data-prov-toggle]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          const id = btn.getAttribute('data-prov-toggle');
          const target = pool.find((x) => x.id === id);
          if (!target) return;
          try {
            const next = await apiClient.upsertProvider({ ...target, enabled: target.enabled === false });
            feedbackText = `已${target.enabled === false ? '启用' : '停用'} ${id} 并写入 config.toml。`;
            await renderModal(next);
            if (onChanged) await onChanged();
          } catch (err) {
            feedbackText = `更新失败：${err?.message || err}`;
            await renderModal(null);
          }
        });
      });
      modal.querySelectorAll('[data-prov-delete]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          const id = btn.getAttribute('data-prov-delete');
          if (!id || !window.confirm(`确认从配置池与 config.toml 中移除「${id}」？`)) return;
          try {
            const next = await apiClient.deleteProvider(id);
            if (editingProvider?.id === id) editingProvider = null;
            feedbackText = `已移除 ${id}。`;
            await renderModal(next);
            if (onChanged) await onChanged();
          } catch (err) {
            feedbackText = `移除失败：${err?.message || err}`;
            await renderModal(null);
          }
        });
      });
      document.getElementById('prov-upsert-form')?.addEventListener('submit', async (ev) => {
        ev.preventDefault();
        const kind = editingProvider ? editingProvider.kind : (document.getElementById('prov-kind')?.value || 'codex-oauth');
        const id = (document.getElementById('prov-id')?.value || '').trim();
        if (!id) return;
        const payload = {
          id,
          kind,
          label: (document.getElementById('prov-label')?.value || '').trim() || undefined,
          enabled: editingProvider ? editingProvider.enabled !== false : true,
          model: (document.getElementById('prov-model')?.value || '').trim() || undefined,
          effort: (document.getElementById('prov-effort')?.value || '').trim() || undefined,
          protocol: (document.getElementById('prov-protocol')?.value || '').trim() || undefined,
          baseUrl: (document.getElementById('prov-baseurl')?.value || '').trim() || undefined,
          apiKey: (document.getElementById('prov-apikey')?.value || '').trim() || undefined,
        };
        try {
          const next = await apiClient.upsertProvider(payload);
          editingProvider = null;
          feedbackText = `已将「${id}」保存到配置池并写入 config.toml。`;
          await renderModal(next);
          if (onChanged) await onChanged();
        } catch (err) {
          feedbackText = `保存失败：${err?.message || err}`;
          await renderModal(null);
        }
      });
      document.getElementById('prov-defaults-form')?.addEventListener('submit', async (ev) => {
        ev.preventDefault();
        const defGlobal = (document.getElementById('prov-def-global')?.value || '').trim();
        const mkSub = (elId) => {
          const p = (document.getElementById(elId)?.value || '').trim();
          return p ? { provider: p } : {};
        };
        try {
          const next = await apiClient.updateProviderDefaults({
            defaultProvider: defGlobal,
            subagentDefaults: {
              worker: mkSub('prov-def-worker'),
              planner: mkSub('prov-def-planner'),
              reviewer: mkSub('prov-def-reviewer'),
            },
          });
          feedbackText = '已更新默认 Provider 与子 Agent 角色路由并写入 config.toml。';
          await renderModal(next);
          if (onChanged) await onChanged();
        } catch (err) {
          feedbackText = `保存路由失败：${err?.message || err}`;
          await renderModal(null);
        }
      });
    } else if (activeTab === 'account') {
      document.getElementById('acct-refresh-btn')?.addEventListener('click', () => { void renderModal(null); });
      document.getElementById('acct-logout-btn')?.addEventListener('click', async () => {
        try {
          await apiClient.ztermLogout();
          await renderModal(null);
          if (onChanged) await onChanged();
        } catch { /* ignore */ }
      });
      document.getElementById('acct-login-form')?.addEventListener('submit', async (ev) => {
        ev.preventDefault();
        const errEl = document.getElementById('acct-error');
        const btn = document.getElementById('acct-login-submit');
        const relayBaseUrl = (document.getElementById('acct-relay')?.value || '').trim();
        const user = (document.getElementById('acct-user')?.value || '').trim();
        const pass = (document.getElementById('acct-pass')?.value || '');
        if (!user || !pass) return;
        if (btn) { btn.disabled = true; btn.textContent = '登录中…'; }
        try {
          await apiClient.ztermLogin({ relayBaseUrl: relayBaseUrl || undefined, username: user, password: pass });
          await renderModal(null);
          if (onChanged) await onChanged();
        } catch (e) {
          if (errEl) {
            errEl.textContent = e?.message || '登录失败';
            errEl.classList.remove('hidden');
          }
          if (btn) { btn.disabled = false; btn.textContent = '登录账号'; }
        }
      });
    } else if (activeTab === 'permissions') {
      document.getElementById('perm-refresh-btn')?.addEventListener('click', () => {
        feedbackText = '已立即向系统重新查询真实权限状态。';
        void renderModal(null);
      });
      document.getElementById('perm-restart-btn')?.addEventListener('click', async () => {
        restarting = true;
        feedbackText = '正在重启守护进程以应用最新 macOS 系统权限，约 3 秒后自动恢复检测…';
        await renderModal(result.data);
        try { await apiClient.restartDaemon(); } catch { /* expected */ }
        setTimeout(() => {
          restarting = false;
          feedbackText = '守护进程已重启，正在重新核对系统真实权限状态。';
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
            feedbackText = res?.message || '已触发系统授权并打开对应设置。';
            await renderModal(res?.permissions || null);
          } catch (err) {
            feedbackText = `激活操作失败：${err?.message || err}`;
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
      permPollTimer = setInterval(async () => {
        if (restarting || activeTab !== 'permissions') return;
        const fresh = await apiClient.getDaemonPermissions().catch(() => null);
        if (fresh && permsSignature(fresh) !== lastPermSig) {
          await renderModal(fresh);
        }
      }, 2000);
    } else if (activeTab === 'runtime') {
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
    }
  };

  await renderModal(activeTab === 'permissions' ? initialPerms : null);
}
