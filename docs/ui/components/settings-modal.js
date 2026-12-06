import { apiClient } from '../api/client.js';
import { state } from '../state/store.js';
import { esc } from '../operators/task-tree.js';
import { formatDurationMs } from '../operators/shell-tool.js';

let permPollTimer = null;
let oauthPollTimer = null;

function stopPermPolling() {
  if (permPollTimer) {
    clearInterval(permPollTimer);
    permPollTimer = null;
  }
}

function stopOAuthPolling() {
  if (oauthPollTimer) {
    clearInterval(oauthPollTimer);
    oauthPollTimer = null;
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
  let cardMode = null; // null | 'add' | 'edit'
  let editingId = null;
  let draft = null; // { id, kind, label, enabled, protocol, baseUrl, apiKey, hasApiKey, models: [], headers: [{k,v}], effort }
  let codexStep = 1; // 1: ID & 类型 -> 2: OAuth 授权激活 -> 3: 拉取模型 & 探针验证
  let codexAuthState = null; // { authorized, expired, accountId, email, source }
  let probeState = null; // { running, ok, latencyMs, model, replyPreview, error }
  let probeSelectedModel = '';
  let rowProbeResults = {}; // { [providerId]: { running, ok, latencyMs, model, replyPreview, error } }
  let rowQuotaMap = {}; // { [providerId]: { loading, ok, planType, primaryWindow, secondaryWindow, credits, error } }
  let discoverBusy = false;
  let discoverNote = '';
  let showHeaders = false;
  let feedbackText = '';
  let lastPermSig = '';
  let restarting = false;
  let routingDraft = null; // { defaultProvider, defaultModel, worker: {provider,model}, planner: {...}, reviewer: {...} }

  const makeEmptyDraft = (kind = 'codex-oauth') => ({
    id: kind === 'codex-oauth' ? 'codex-oauth' : '',
    kind,
    label: kind === 'codex-oauth' ? 'Codex OAuth 订阅' : '',
    enabled: true,
    protocol: kind === 'codex-oauth' ? 'codex-responses' : 'anthropic',
    baseUrl: kind === 'codex-oauth' ? 'https://chatgpt.com/backend-api' : 'http://127.0.0.1:4444',
    apiKey: '',
    hasApiKey: false,
    models: [],
    headers: [],
    effort: kind === 'agy' ? 'medium' : '',
    promptMode: kind === 'agy' ? 'humanagent' : '',
    customSystemPrompt: '',
  });

  const headersArrayToMap = (arr) => {
    const out = {};
    for (const row of (arr || [])) {
      const k = String(row?.k || '').trim();
      const v = String(row?.v || '').trim();
      if (k) out[k] = v;
    }
    return out;
  };

  const modelsForProvider = (pool, pid) => {
    const list = [];
    if (draft && draft.id === pid && Array.isArray(draft.models) && draft.models.length > 0) {
      for (const m of draft.models) {
        if (m && !list.includes(m)) list.push(m);
      }
    }
    const entry = pool.find((p) => p.id === pid);
    if (entry) {
      for (const m of (Array.isArray(entry.models) ? entry.models : [])) {
        if (m && !list.includes(m)) list.push(m);
      }
      if (entry.model && !list.includes(entry.model)) list.unshift(entry.model);
    }
    return list;
  };

  const formatResetAfter = (secs) => {
    const n = Number(secs);
    if (!Number.isFinite(n) || n <= 0) return '';
    const days = Math.floor(n / 86400);
    const hours = Math.floor((n % 86400) / 3600);
    const mins = Math.floor((n % 3600) / 60);
    if (days > 0) return `${days}天${hours}小时后重置`;
    if (hours > 0) return `${hours}小时${mins}分钟后重置`;
    return `${Math.max(1, mins)}分钟后重置`;
  };

  const formatWindowLabel = (secs) => {
    const n = Number(secs);
    if (!Number.isFinite(n) || n <= 0) return '额度窗口';
    if (n >= 86400 * 6) return '周额度';
    if (n >= 3600 * 4 && n <= 3600 * 6) return '5h 额度';
    if (n >= 86400) return `${Math.round(n / 86400)}天额度`;
    return `${Math.round(n / 3600)}h 额度`;
  };

  const renderQuotaBarHtml = (q) => {
    if (!q) return '';
    if (q.loading) {
      return `<div class="muted" style="margin-top:5px;font-size:11px;">正在拉取实时订阅额度…</div>`;
    }
    if (q.error) {
      return `<div style="margin-top:5px;font-size:11px;color:#fca5a5;">额度查询失败：${esc(q.error)}</div>`;
    }
    if (!q.supported) return '';
    const plan = q.planType ? String(q.planType).toUpperCase() : '';
    const wins = [q.secondaryWindow, q.primaryWindow].filter((w) => w && typeof w.usedPercent === 'number');
    const winHtml = wins.map((w) => {
      const used = Math.max(0, Math.min(100, Math.round(w.usedPercent)));
      const rem = 100 - used;
      const barColor = used >= 90 ? '#ef4444' : (used >= 70 ? '#f59e0b' : '#22c55e');
      const resetTxt = formatResetAfter(w.resetAfterSeconds);
      return `<div style="display:flex;align-items:center;gap:8px;font-size:11px;">
        <span style="min-width:54px;color:#cbd5e1;">${esc(formatWindowLabel(w.windowSeconds))}</span>
        <div style="flex:1;max-width:150px;height:6px;border-radius:999px;background:rgba(255,255,255,0.1);overflow:hidden;">
          <div style="width:${used}%;height:100%;background:${barColor};"></div>
        </div>
        <span style="color:${barColor};font-weight:600;">已用 ${used}%（剩余 ${rem}%）</span>
        ${resetTxt ? `<span class="muted">${esc(resetTxt)}</span>` : ''}
      </div>`;
    }).join('');
    let creditsTxt = '';
    if (q.credits?.unlimited) {
      creditsTxt = 'Credits：无限制';
    } else if (q.credits?.hasCredits && q.credits?.balance) {
      const num = Number(q.credits.balance);
      creditsTxt = `Credits 余额：${Number.isFinite(num) ? num.toFixed(2) : q.credits.balance}`;
    }
    return `<div style="margin-top:6px;padding:6px 8px;border-radius:6px;background:rgba(255,255,255,0.03);border:1px solid rgba(255,255,255,0.07);display:flex;flex-direction:column;gap:4px;">
      <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;font-size:11px;">
        ${plan ? `<span style="padding:0 5px;border-radius:4px;background:rgba(99,102,241,0.22);color:#c7d2fe;font-weight:600;">${esc(plan)}</span>` : ''}
        ${q.limitReached ? '<span style="color:#f87171;font-weight:600;">已触及限额</span>' : '<span style="color:#86efac;">额度可用</span>'}
        ${creditsTxt ? `<span class="muted">· ${esc(creditsTxt)}</span>` : ''}
      </div>
      ${winHtml}
    </div>`;
  };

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
    const defaultModel = data?.defaultModel || '';
    const subDefaults = data?.subagentDefaults || {};
    const configPath = data?.configPath || '~/.humanagent/config.toml';
    const hasLocalCodexAuth = Boolean(data?.hasLocalCodexAuth);
    const enabledPool = pool.filter((p) => p.enabled !== false);

    if (!routingDraft) {
      const mkSlot = (k) => ({
        provider: subDefaults[k]?.provider || '',
        model: subDefaults[k]?.model || '',
        fallbackProvider: subDefaults[k]?.fallbackProvider || '',
        fallbackModel: subDefaults[k]?.fallbackModel || '',
        failoverStrategy: subDefaults[k]?.failoverStrategy || 'on_failure',
      });
      routingDraft = {
        defaultProvider,
        defaultModel,
        ceo: mkSlot('ceo'),
        explicit: mkSlot('explicit'),
        implicit: mkSlot('implicit'),
        worker: mkSlot('worker'),
        planner: mkSlot('planner'),
        reviewer: mkSlot('reviewer'),
      };
    }

    const poolRowsHtml = pool.length > 0
      ? pool.map((p) => {
          const isDef = defaultProvider === p.id;
          const isCodexOAuth = p.kind === 'codex-oauth' || p.kind === 'codex';
          const oauth = p.oauthStatus || null;
          const mList = modelsForProvider(pool, p.id);
          const oauthBadge = isCodexOAuth
            ? (oauth?.authorized
              ? (oauth.expired
                ? '<span class="subtle-btn" style="font-size:10px;padding:0 5px;color:#fbbf24;">令牌待刷新</span>'
                : '<span class="subtle-btn" style="font-size:10px;padding:0 5px;color:#4ade80;">OAuth 已授权</span>')
              : '<span class="subtle-btn" style="font-size:10px;padding:0 5px;color:#f87171;">未授权</span>')
            : '';
          const isAgyRow = p.kind === 'agy';
          const supportsQuota = (isCodexOAuth && oauth?.authorized) || isAgyRow;
          const details = isCodexOAuth
            ? [
                p.protocol || 'codex-responses',
                `${mList.length} 个模型`,
                oauth?.email || (oauth?.accountId ? `acct:${oauth.accountId.slice(0, 8)}…` : ''),
                p.baseUrl || 'https://chatgpt.com/backend-api',
              ].filter(Boolean).join(' · ')
            : (isAgyRow
              ? [
                  p.promptMode === 'native' ? 'AGY 原生默认模式 + 内置工具桥' : 'HumanAgent 深度客制化提示词',
                  p.customSystemPrompt ? '已配自定义提示词' : '',
                  p.effort ? `档位 ${p.effort}` : '',
                  `${mList.length} 个模型`,
                ].filter(Boolean).join(' · ')
              : [p.protocol || 'responses', `${mList.length} 个模型`, p.baseUrl || ''].filter(Boolean).join(' · '));
          const rowProbe = rowProbeResults[p.id] || null;
          const rowProbeHtml = rowProbe
            ? (rowProbe.running
              ? `<div style="margin-top:6px;padding:5px 8px;border-radius:6px;font-size:11.5px;background:rgba(59,130,246,0.12);border:1px solid rgba(59,130,246,0.35);color:#93c5fd;">⏳ 正在向 ${esc(rowProbe.model || '默认模型')} 发送最小探针请求…</div>`
              : (rowProbe.ok
                ? `<div style="margin-top:6px;padding:5px 8px;border-radius:6px;font-size:11.5px;background:rgba(34,197,94,0.12);border:1px solid rgba(74,222,128,0.4);color:#86efac;">✓ 探针验证通过 · 模型：${esc(rowProbe.model)} · 耗时 ${esc(formatDurationMs(rowProbe.latencyMs))}${rowProbe.replyPreview ? ` · 回复：${esc(rowProbe.replyPreview)}` : ''}</div>`
                : `<div style="margin-top:6px;padding:5px 8px;border-radius:6px;font-size:11.5px;background:rgba(239,68,68,0.12);border:1px solid rgba(248,113,113,0.4);color:#fca5a5;word-break:break-all;">✗ 探针验证失败（${esc(formatDurationMs(rowProbe.latencyMs || 0))}）：${esc(rowProbe.error || '未知错误')}</div>`))
            : '';
          const rowQuotaHtml = supportsQuota ? renderQuotaBarHtml(rowQuotaMap[p.id]) : '';
          return `<div class="acct-machine-row" style="flex-direction:column;align-items:stretch;gap:0;padding:9px 11px;">
            <div style="display:flex;align-items:center;gap:8px;">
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
                ${supportsQuota ? `<button type="button" class="subtle-btn" data-prov-row-quota="${esc(p.id)}" ${rowQuotaMap[p.id]?.loading ? 'disabled' : ''} style="font-size:11px;padding:2px 7px;">刷新额度</button>` : ''}
                <button type="button" class="subtle-btn" data-prov-row-probe="${esc(p.id)}" ${rowProbe?.running ? 'disabled' : ''} style="font-size:11px;padding:2px 7px;">${rowProbe?.running ? '验证中…' : '验证探针'}</button>
                <button type="button" class="subtle-btn" data-prov-edit="${esc(p.id)}" style="font-size:11px;padding:2px 7px;">编辑</button>
                <button type="button" class="subtle-btn" data-prov-toggle="${esc(p.id)}" style="font-size:11px;padding:2px 7px;">${p.enabled !== false ? '停用' : '启用'}</button>
                <button type="button" class="subtle-btn danger-btn" data-prov-delete="${esc(p.id)}" style="font-size:11px;padding:2px 7px;">移除</button>
              </span>
            </div>
            ${rowQuotaHtml}
            ${rowProbeHtml}
          </div>`;
        }).join('')
      : '<div class="muted" style="font-size:12px;">配置池为空，点击右上角「+ 添加 Provider」开始配置。</div>';

    const renderProbeBanner = () => {
      if (!probeState) return '';
      if (probeState.running) {
        return `<div class="msg system" style="margin:0;padding:7px 10px;font-size:12px;">正在向 ${esc(probeState.model || '目标模型')} 发送最小探针请求…</div>`;
      }
      if (probeState.ok) {
        return `<div class="msg system" style="margin:0;padding:7px 10px;font-size:12px;border-color:rgba(74,222,128,0.4);color:#86efac;">
          ✓ 探针验证通过（模型：${esc(probeState.model)} · 耗时 ${esc(formatDurationMs(probeState.latencyMs))}${probeState.replyPreview ? ` · 回复：${esc(probeState.replyPreview)}` : ''}）
        </div>`;
      }
      return `<div class="modal-error" style="margin:0;">✗ 探针验证失败（${esc(formatDurationMs(probeState.latencyMs || 0))}）：${esc(probeState.error || '未知错误')}</div>`;
    };

    const renderModelsEditorBlock = (canDiscover) => {
      const models = Array.isArray(draft?.models) ? draft.models : [];
      const chipsHtml = models.length > 0
        ? models.map((m) => `
            <span style="display:inline-flex;align-items:center;gap:4px;padding:2px 8px;border-radius:999px;background:rgba(255,255,255,0.08);font-size:11.5px;">
              <span>${esc(m)}</span>
              <button type="button" data-prov-remove-model="${esc(m)}" style="background:none;border:none;color:#94a3b8;cursor:pointer;padding:0 2px;font-size:12px;">×</button>
            </span>
          `).join('')
        : '<span class="muted" style="font-size:11.5px;">暂无模型，请点击右侧「拉取模型列表」或手动添加。</span>';
      return `
        <div style="display:flex;flex-direction:column;gap:6px;padding:9px 10px;border:1px solid rgba(255,255,255,0.08);border-radius:8px;background:rgba(255,255,255,0.02);">
          <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap;">
            <span style="font-size:12px;font-weight:600;">可用模型列表（${models.length}）<span class="muted" style="font-weight:400;font-size:11px;"> · 仅声明该 Provider 支持的模型，具体选用在下方默认路由中指定</span></span>
            ${canDiscover ? `<button type="button" class="subtle-btn" id="prov-discover-btn" ${discoverBusy ? 'disabled' : ''} style="font-size:11px;padding:3px 9px;">${discoverBusy ? '拉取中…' : '拉取模型列表'}</button>` : ''}
          </div>
          ${discoverNote ? `<div style="font-size:11.5px;color:#93c5fd;">${esc(discoverNote)}</div>` : ''}
          <div style="display:flex;flex-wrap:wrap;gap:6px;">${chipsHtml}</div>
          <div style="display:flex;gap:6px;">
            <input type="text" id="prov-add-model-input" class="ws-modal-input" placeholder="手动输入模型 ID，如 gpt-5.4 / claude-sonnet-4-6" style="flex:1;" />
            <button type="button" class="subtle-btn" id="prov-add-model-btn" style="font-size:11.5px;padding:4px 10px;">+ 添加模型</button>
          </div>
        </div>
      `;
    };

    const renderHeadersBlock = () => {
      const rows = Array.isArray(draft?.headers) ? draft.headers : [];
      return `
        <div style="display:flex;flex-direction:column;gap:6px;padding:8px 10px;border:1px solid rgba(255,255,255,0.08);border-radius:8px;">
          <div style="display:flex;justify-content:space-between;align-items:center;">
            <button type="button" class="subtle-btn" id="prov-toggle-headers" style="font-size:11.5px;padding:2px 8px;">
              ${showHeaders ? '▾ 收起自定义请求头 (Headers)' : `▸ 自定义请求头 Headers（${rows.length}）`}
            </button>
            ${showHeaders ? '<button type="button" class="subtle-btn" id="prov-add-header-btn" style="font-size:11px;padding:2px 8px;">+ 添加 Header</button>' : ''}
          </div>
          ${showHeaders ? `
            <div style="display:flex;flex-direction:column;gap:6px;">
              ${rows.length === 0 ? '<div class="muted" style="font-size:11px;">暂无自定义 Header（例如网关路由头 X-Tenant-Id / HTTP-Referer）。</div>' : rows.map((h, idx) => `
                <div style="display:grid;grid-template-columns:1fr 1.4fr auto;gap:6px;align-items:center;">
                  <input type="text" class="ws-modal-input" data-hdr-k="${idx}" placeholder="Header Key" value="${esc(h.k || '')}" />
                  <input type="text" class="ws-modal-input" data-hdr-v="${idx}" placeholder="Header Value" value="${esc(h.v || '')}" />
                  <button type="button" class="subtle-btn danger-btn" data-hdr-del="${idx}" style="font-size:11px;padding:4px 8px;">删除</button>
                </div>
              `).join('')}
            </div>
          ` : ''}
        </div>
      `;
    };

    const renderWizardCard = () => {
      if (!cardMode || !draft) return '';
      const isEdit = cardMode === 'edit';
      const isCodex = draft.kind === 'codex-oauth' || draft.kind === 'codex';
      const isHttp = draft.kind === 'http';
      const isAgy = draft.kind === 'agy';

      const kindTabs = isEdit ? '' : `
        <div style="display:flex;gap:6px;flex-wrap:wrap;">
          <button type="button" class="subtle-btn ${isCodex ? 'active-approve' : ''}" data-wiz-kind="codex-oauth" style="font-size:11.5px;padding:4px 10px;">Codex OAuth 订阅（分步激活）</button>
          <button type="button" class="subtle-btn ${isHttp ? 'active-approve' : ''}" data-wiz-kind="http" style="font-size:11.5px;padding:4px 10px;">HTTP 兼容接口（Anthropic / Responses / RCC）</button>
          <button type="button" class="subtle-btn ${isAgy ? 'active-approve' : ''}" data-wiz-kind="agy" style="font-size:11.5px;padding:4px 10px;">AGY CLI 托管后端</button>
        </div>
      `;

      let inner = '';
      if (isCodex) {
        const liveEntry = pool.find((x) => x.id === draft.id);
        const auth = codexAuthState || liveEntry?.oauthStatus || null;
        const isAuthed = Boolean(auth?.authorized);
        const stepBadge = (n, title) => `
          <span style="font-size:11.5px;padding:3px 9px;border-radius:999px;${codexStep === n ? 'background:rgba(59,130,246,0.25);color:#93c5fd;border:1px solid rgba(59,130,246,0.45);' : (codexStep > n ? 'background:rgba(34,197,94,0.16);color:#86efac;' : 'background:rgba(255,255,255,0.05);color:#94a3b8;')}">${n}. ${title}</span>
        `;

        inner = `
          <div style="display:flex;gap:8px;flex-wrap:wrap;align-items:center;">
            ${stepBadge(1, '设置唯一 ID')}
            <span class="muted">→</span>
            ${stepBadge(2, 'OAuth 登录激活')}
            <span class="muted">→</span>
            ${stepBadge(3, '模型目录与探针确认')}
          </div>
          ${codexStep === 1 ? `
            <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px;">
              <label class="ws-modal-field">
                <span>唯一 Provider ID</span>
                <input type="text" id="prov-id" class="ws-modal-input" placeholder="例如：codex-oauth" value="${esc(draft.id)}" ${isEdit ? 'readonly' : ''} required />
              </label>
              <label class="ws-modal-field">
                <span>显示名称</span>
                <input type="text" id="prov-label" class="ws-modal-input" placeholder="例如：Codex OAuth 主订阅" value="${esc(draft.label)}" />
              </label>
            </div>
            <label class="ws-modal-field">
              <span>Codex Responses Base URL（默认官方地址）</span>
              <input type="text" id="prov-baseurl" class="ws-modal-input" value="${esc(draft.baseUrl || 'https://chatgpt.com/backend-api')}" />
            </label>
            <div class="ws-modal-footer" style="margin-top:2px;">
              <button type="button" class="send-btn" id="codex-step1-next">检查登录态并进入下一步 →</button>
            </div>
          ` : ''}
          ${codexStep === 2 ? `
            <div style="padding:10px 12px;border-radius:8px;border:1px solid ${isAuthed ? 'rgba(74,222,128,0.35)' : 'rgba(251,191,36,0.35)'};background:rgba(255,255,255,0.02);display:flex;flex-direction:column;gap:8px;">
              <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap;">
                <strong style="font-size:12.5px;color:${isAuthed ? '#86efac' : '#fde68a'};">
                  ${isAuthed ? `✓ Provider「${esc(draft.id)}」已获得 Codex OAuth 令牌` : `Provider「${esc(draft.id)}」尚未登录激活`}
                </strong>
                ${isAuthed ? `<span class="muted" style="font-size:11px;">${esc(auth.email || auth.accountId || '已授权')}</span>` : ''}
              </div>
              <div class="muted" style="font-size:11.5px;">
                ${isAuthed
                  ? '令牌已安全保存在 ~/.humanagent/oauth/（0600 权限），到期前自动刷新。可直接进入下一步拉取模型列表并做最小探针验证。'
                  : '请通过下方 OpenAI OAuth 登录获取订阅令牌（本地回调端口 1455），或一键导入本机 ~/.codex/auth.json 登录态。'}
              </div>
              <div style="display:flex;gap:8px;flex-wrap:wrap;">
                <button type="button" class="send-btn" id="codex-oauth-browser-btn">${isAuthed ? '重新浏览器 OAuth 登录' : '启动浏览器 OAuth 登录'}</button>
                ${hasLocalCodexAuth ? `<button type="button" class="subtle-btn" id="codex-oauth-import-btn" style="padding:6px 12px;">一键导入本机 ~/.codex 登录态</button>` : ''}
                ${isAuthed ? `<button type="button" class="subtle-btn danger-btn" id="codex-oauth-revoke-btn" style="padding:6px 10px;">撤销本地令牌</button>` : ''}
              </div>
            </div>
            <div class="ws-modal-footer" style="margin-top:2px;justify-content:space-between;">
              <button type="button" class="subtle-btn" id="codex-step2-back">← 上一步</button>
              <button type="button" class="send-btn" id="codex-step2-next" ${isAuthed ? '' : 'disabled'}>下一步：获取模型列表 →</button>
            </div>
          ` : ''}
          ${codexStep === 3 ? `
            ${renderModelsEditorBlock(true)}
            ${renderHeadersBlock()}
            ${renderProbeBanner()}
            <div class="ws-modal-footer" style="margin-top:2px;justify-content:space-between;flex-wrap:wrap;gap:6px;">
              <div style="display:flex;gap:6px;align-items:center;flex-wrap:wrap;">
                <button type="button" class="subtle-btn" id="codex-step3-back">← 返回授权页</button>
                ${(draft.models || []).length > 0 ? `<select id="prov-probe-model" class="ws-modal-input" style="width:auto;min-width:140px;padding:4px 8px;font-size:11.5px;">${draft.models.map((m) => `<option value="${esc(m)}" ${(probeSelectedModel || draft.models[0]) === m ? 'selected' : ''}>${esc(m)}</option>`).join('')}</select>` : ''}
                <button type="button" class="subtle-btn" id="prov-probe-btn" ${probeState?.running ? 'disabled' : ''}>${probeState?.running ? '探针检测中…' : '最小探针验证 (Probe)'}</button>
              </div>
              <button type="button" class="send-btn" id="prov-save-btn">${isEdit ? '确认保存修改' : '确认添加到配置池'}</button>
            </div>
          ` : ''}
        `;
      } else if (isHttp) {
        inner = `
          <div style="display:grid;grid-template-columns:1fr 1fr 1fr;gap:10px;">
            <label class="ws-modal-field">
              <span>唯一 Provider ID</span>
              <input type="text" id="prov-id" class="ws-modal-input" placeholder="例如：rcc-anthropic / openai-prod" value="${esc(draft.id)}" ${isEdit ? 'readonly' : ''} required />
            </label>
            <label class="ws-modal-field">
              <span>显示名称</span>
              <input type="text" id="prov-label" class="ws-modal-input" placeholder="例如：RCC Anthropic" value="${esc(draft.label)}" />
            </label>
            <label class="ws-modal-field">
              <span>接口协议</span>
              <select id="prov-protocol" class="ws-modal-input">
                <option value="anthropic" ${draft.protocol === 'anthropic' ? 'selected' : ''}>anthropic (/v1/messages)</option>
                <option value="responses" ${draft.protocol !== 'anthropic' ? 'selected' : ''}>responses (/v1/responses)</option>
              </select>
            </label>
          </div>
          <div style="display:grid;grid-template-columns:1.3fr 1fr;gap:10px;">
            <label class="ws-modal-field">
              <span>Base URL</span>
              <input type="text" id="prov-baseurl" class="ws-modal-input" placeholder="http://127.0.0.1:4444 或 https://api.openai.com" value="${esc(draft.baseUrl)}" />
            </label>
            <label class="ws-modal-field">
              <span>API Key（可选，留空保持原值）</span>
              <input type="password" id="prov-apikey" class="ws-modal-input" placeholder="${draft.hasApiKey ? '已配置（留空不改）' : '留空免鉴权或输入 Key'}" value="${esc(draft.apiKey || '')}" />
            </label>
          </div>
          ${renderHeadersBlock()}
          ${renderModelsEditorBlock(true)}
          ${renderProbeBanner()}
          <div class="ws-modal-footer" style="margin-top:2px;justify-content:space-between;flex-wrap:wrap;gap:6px;">
            <div style="display:flex;gap:6px;align-items:center;flex-wrap:wrap;">
              ${(draft.models || []).length > 0 ? `<select id="prov-probe-model" class="ws-modal-input" style="width:auto;min-width:140px;padding:4px 8px;font-size:11.5px;">${draft.models.map((m) => `<option value="${esc(m)}" ${(probeSelectedModel || draft.models[0]) === m ? 'selected' : ''}>${esc(m)}</option>`).join('')}</select>` : ''}
              <button type="button" class="subtle-btn" id="prov-probe-btn" ${probeState?.running ? 'disabled' : ''}>${probeState?.running ? '探针检测中…' : '最小探针验证 (Probe)'}</button>
            </div>
            <button type="button" class="send-btn" id="prov-save-btn">${isEdit ? '确认保存修改' : '确认添加到配置池'}</button>
          </div>
        `;
      } else {
        inner = `
          <div class="muted" style="font-size:12px;">每轮 Live Run 启动独立 AGY 会话（结束后由 HumanAgent 压缩 Checkpoint 并丢弃旧上下文）；支持切换 HumanAgent 角色提示词或 AGY 默认提示词 + 内置编排工具桥。</div>
          <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px;">
            <label class="ws-modal-field">
              <span>唯一 Provider ID</span>
              <input type="text" id="prov-id" class="ws-modal-input" placeholder="例如：agy-neon" value="${esc(draft.id)}" ${isEdit ? 'readonly' : ''} required />
            </label>
            <label class="ws-modal-field">
              <span>显示名称</span>
              <input type="text" id="prov-label" class="ws-modal-input" placeholder="例如：AGY Gemini 4" value="${esc(draft.label)}" />
            </label>
            <label class="ws-modal-field">
              <span>提示词与工具模式（可添加多条 AGY 配置共存）</span>
              <select id="prov-prompt-mode" class="ws-modal-input">
                <option value="humanagent" ${!draft.promptMode || draft.promptMode === 'humanagent' ? 'selected' : ''}>HumanAgent 深度客制化角色提示词 + 压缩上下文</option>
                <option value="native" ${draft.promptMode === 'native' ? 'selected' : ''}>AGY 原生默认提示词 + HumanAgent 内置工具桥</option>
              </select>
            </label>
            <label class="ws-modal-field">
              <span>默认推理档位</span>
              <select id="prov-effort" class="ws-modal-input">
                <option value="low" ${draft.effort === 'low' ? 'selected' : ''}>low</option>
                <option value="medium" ${!draft.effort || draft.effort === 'medium' ? 'selected' : ''}>medium</option>
                <option value="high" ${draft.effort === 'high' ? 'selected' : ''}>high</option>
                <option value="xhigh" ${draft.effort === 'xhigh' ? 'selected' : ''}>xhigh</option>
              </select>
            </label>
          </div>
          <label class="ws-modal-field">
            <span>深度客制化提示词（可选，追加注入到该 AGY 实例的系统提示词）</span>
            <textarea id="prov-custom-system-prompt" class="ws-modal-input" rows="3" placeholder="例如：优先走最小改动路径、严格输出结构化验证证据、保持双模式共存约束…">${esc(draft.customSystemPrompt || '')}</textarea>
          </label>
          ${renderModelsEditorBlock(true)}
          ${renderProbeBanner()}
          <div class="ws-modal-footer" style="margin-top:2px;justify-content:space-between;flex-wrap:wrap;gap:6px;">
            <div style="display:flex;gap:6px;align-items:center;flex-wrap:wrap;">
              ${(draft.models || []).length > 0 ? `<select id="prov-probe-model" class="ws-modal-input" style="width:auto;min-width:140px;padding:4px 8px;font-size:11.5px;">${draft.models.map((m) => `<option value="${esc(m)}" ${(probeSelectedModel || draft.models[0]) === m ? 'selected' : ''}>${esc(m)}</option>`).join('')}</select>` : ''}
              <button type="button" class="subtle-btn" id="prov-probe-btn" ${probeState?.running ? 'disabled' : ''}>${probeState?.running ? '探针检测中…' : '最小探针验证 (Probe)'}</button>
            </div>
            <button type="button" class="send-btn" id="prov-save-btn">${isEdit ? '确认保存修改' : '确认添加到配置池'}</button>
          </div>
        `;
      }

      return `
        <div class="ws-modal-form" style="padding:12px;border:1px solid rgba(96,165,250,0.35);border-radius:10px;background:rgba(15,23,42,0.55);gap:10px;">
          <div style="display:flex;justify-content:space-between;align-items:center;">
            <strong style="font-size:13px;">${isEdit ? `编辑 Provider：${esc(editingId)}` : '添加 Provider 向导'}</strong>
            <button type="button" class="subtle-btn" id="prov-close-card" style="font-size:11px;">取消</button>
          </div>
          ${kindTabs}
          ${inner}
        </div>
      `;
    };

    const renderInlineRouteQuota = (pid) => {
      const q = rowQuotaMap[pid];
      if (!q || !q.supported) return '';
      const w = q.secondaryWindow && typeof q.secondaryWindow.usedPercent === 'number'
        ? q.secondaryWindow
        : (q.primaryWindow && typeof q.primaryWindow.usedPercent === 'number' ? q.primaryWindow : null);
      const parts = [];
      if (q.planType) parts.push(String(q.planType).toUpperCase());
      if (w) {
        const rem = Math.max(0, Math.min(100, Math.round(100 - w.usedPercent)));
        parts.push(`${formatWindowLabel(w.windowSeconds)}剩余 ${rem}%`);
      }
      if (q.credits?.hasCredits && q.credits?.balance) {
        const num = Number(q.credits.balance);
        if (Number.isFinite(num)) parts.push(`Credits ${num >= 1000 ? `${(num / 1000).toFixed(1)}K` : num.toFixed(0)}`);
      }
      if (parts.length === 0) return '';
      return `<div style="grid-column:2 / 4;font-size:11px;color:${q.limitReached ? '#fca5a5' : '#86efac'};margin-top:-3px;">订阅额度：${esc(parts.join(' · '))}</div>`;
    };

    const renderRouteRow = (slotKey, title, selectedProv, selectedModel, allowFollowDefault, slotObj = null) => {
      const effectiveProv = selectedProv || (allowFollowDefault ? routingDraft.defaultProvider : '');
      const availModels = modelsForProvider(pool, effectiveProv);
      const modelOptions = [
        `<option value="">${availModels.length > 0 ? `（默认：${esc(availModels[0])}）` : '（跟随默认）'}</option>`,
        ...availModels.map((m) => `<option value="${esc(m)}" ${selectedModel === m ? 'selected' : ''}>${esc(m)}</option>`),
        ...(selectedModel && !availModels.includes(selectedModel)
          ? [`<option value="${esc(selectedModel)}" selected>${esc(selectedModel)} (自定义)</option>`]
          : []),
      ].join('');
      const provOptions = [
        ...(allowFollowDefault ? [`<option value="">（跟随全局默认）</option>`] : []),
        ...enabledPool.map((p) => `<option value="${esc(p.id)}" ${selectedProv === p.id ? 'selected' : ''}>[${esc(p.id)}] ${esc(p.label || p.id)}</option>`),
      ].join('');
      let fbRow = '';
      if (allowFollowDefault && slotObj) {
        const fbProv = slotObj.fallbackProvider || '';
        const fbModel = slotObj.fallbackModel || '';
        const fbModels = modelsForProvider(pool, fbProv);
        const fbProvOpts = [
          '<option value="">（无备用）</option>',
          ...enabledPool.map((p) => `<option value="${esc(p.id)}" ${fbProv === p.id ? 'selected' : ''}>[${esc(p.id)}] ${esc(p.label || p.id)}</option>`),
        ].join('');
        const fbModelOpts = [
          `<option value="">${fbModels.length > 0 ? `（默认：${esc(fbModels[0])}）` : '（自动）'}</option>`,
          ...fbModels.map((m) => `<option value="${esc(m)}" ${fbModel === m ? 'selected' : ''}>${esc(m)}</option>`),
          ...(fbModel && !fbModels.includes(fbModel) ? [`<option value="${esc(fbModel)}" selected>${esc(fbModel)}</option>`] : []),
        ].join('');
        fbRow = `
          <span style="font-size:11px;color:var(--muted);padding-left:10px;">↳ 失效备用</span>
          <select class="ws-modal-input" data-route-fb-prov="${slotKey}" style="font-size:11.5px;opacity:0.88;">${fbProvOpts}</select>
          <select class="ws-modal-input" data-route-fb-model="${slotKey}" style="font-size:11.5px;opacity:0.88;">${fbModelOpts}</select>
        `;
      }
      return `
        <div style="display:grid;grid-template-columns:140px 1fr 1fr;gap:6px 8px;align-items:center;padding-bottom:6px;border-bottom:1px solid rgba(255,255,255,0.05);">
          <span style="font-size:12px;color:#cbd5e1;">${esc(title)}</span>
          <select class="ws-modal-input" data-route-prov="${slotKey}">${provOptions}</select>
          <select class="ws-modal-input" data-route-model="${slotKey}">${modelOptions}</select>
          ${renderInlineRouteQuota(effectiveProv)}
          ${fbRow}
        </div>
      `;
    };

    const bodyHtml = `
      <div class="muted" style="font-size:11.5px;">配置文件真源：${esc(configPath)} · Provider 只管理连接凭据与可用模型目录，具体选用模型在下方「默认与角色路由」中配置。</div>
      ${feedbackText ? `<div class="msg system" style="margin:0;padding:7px 10px;font-size:12px;">${esc(feedbackText)}</div>` : ''}
      <div class="acct-section-head" style="display:flex;justify-content:space-between;align-items:center;">
        <span>一、Provider 配置池（${pool.length}）</span>
        ${!cardMode ? '<button type="button" class="send-btn" id="prov-open-add" style="font-size:11.5px;padding:4px 10px;">+ 添加 Provider</button>' : ''}
      </div>
      <div class="acct-machines-list" style="max-height:200px;overflow-y:auto;">${poolRowsHtml}</div>
      ${renderWizardCard()}
      <form id="prov-defaults-form" class="ws-modal-form" style="padding:11px;border:1px solid rgba(255,255,255,0.1);border-radius:8px;gap:8px;">
        <div style="display:flex;justify-content:space-between;align-items:center;">
          <strong style="font-size:12.5px;">二、默认选择与子 Agent 角色路由（Provider + 模型）</strong>
          <span class="muted" style="font-size:11px;">先选 Provider ID，再从该 Provider 的模型列表选择模型</span>
        </div>
        <div style="display:grid;grid-template-columns:140px 1fr 1fr;gap:8px;font-size:11px;" class="muted">
          <span>作用域 / 角色</span>
          <span>Provider ID</span>
          <span>选用模型</span>
        </div>
        ${renderRouteRow('global', '全局默认', routingDraft.defaultProvider, routingDraft.defaultModel, false)}
        ${renderRouteRow('ceo', 'CEO 显式总控', routingDraft.ceo.provider, routingDraft.ceo.model, true, routingDraft.ceo)}
        ${renderRouteRow('explicit', '项目显式 Agent', routingDraft.explicit.provider, routingDraft.explicit.model, true, routingDraft.explicit)}
        ${renderRouteRow('implicit', '隐式编排 Agent', routingDraft.implicit.provider, routingDraft.implicit.model, true, routingDraft.implicit)}
        ${renderRouteRow('planner', 'Planner（框架强制）', routingDraft.planner.provider, routingDraft.planner.model, true, routingDraft.planner)}
        ${renderRouteRow('worker', 'Worker（框架强制）', routingDraft.worker.provider, routingDraft.worker.model, true, routingDraft.worker)}
        ${renderRouteRow('reviewer', 'Reviewer（框架强制）', routingDraft.reviewer.provider, routingDraft.reviewer.model, true, routingDraft.reviewer)}
        <div class="ws-modal-footer" style="margin-top:2px;">
          <button type="submit" class="send-btn">确认保存默认路由到 config.toml</button>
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
    const machines = (Array.isArray(machinesRes?.machines) ? machinesRes.machines : []).filter((m) => m.hasHumanAgent);
    const roleLabel = clusterRes?.role === 'local_president' ? '本地节点' : '全局主节点';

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

  const renderQqbotBody = async () => {
    const st = await apiClient.getQqbotStatus().catch((e) => ({ ok: false, error: e?.message || String(e) }));
    const qr = st?.qrSession || null;
    const qrWaiting = qr?.status === 'waiting_scan' && qr?.qrDataUrl;
    const bots = Array.isArray(st?.bots) ? st.bots : [];
    const activeBotLabel = st?.botName
      ? `${st.botName} (${st.appIdMasked || ''})`
      : (st?.hasCredentials ? `已配对 (${st.appIdMasked || ''})` : '未配对');
    const avatarHtml = st?.botAvatar
      ? `<img src="${esc(st.botAvatar)}" alt="" style="width:20px;height:20px;border-radius:50%;vertical-align:middle;margin-right:6px;" />`
      : '';
    const botSelectorHtml = bots.length > 0
      ? `
        <div class="acct-machine-row" style="gap:8px;flex-wrap:wrap;">
          <span>选择绑定机器人（共 ${bots.length} 个）</span>
          <span style="display:inline-flex;align-items:center;gap:6px;">
            <select id="qqbot-bot-select" class="ws-input" style="min-width:210px;padding:4px 8px;font-size:12px;">
              ${bots.map((b) => `<option value="${esc(b.appId)}" ${b.isActive ? 'selected' : ''}>${esc(b.botName)} (${esc(b.appIdMasked)})${b.isActive ? ' · 当前' : ''}</option>`).join('')}
            </select>
            <button type="button" class="subtle-btn" id="qqbot-bot-switch-btn">切换绑定</button>
            <button type="button" class="subtle-btn" id="qqbot-bot-remove-btn" style="color:#f87171;">移除</button>
          </span>
        </div>
      `
      : '';
    const bodyHtml = `
      <div class="muted" style="font-size:12px;line-height:1.5;">
        原生集成官方 QQ Bot 双向通道（无需 Collab）：支持手机 QQ 扫码绑定多个机器人并自由切换、配对码绑定、30 秒文字/图片合并收发，消息直达全局 CEO。
      </div>
      ${feedbackText ? `<div class="perm-feedback-box" style="padding:8px 10px;border-radius:8px;background:rgba(56,189,248,0.12);font-size:12px;">${esc(feedbackText)}</div>` : ''}
      <div class="acct-machines-list">
        <div class="acct-machine-row"><span>官方 SDK 状态</span><strong>${st?.sdkInstalled ? '已就绪' : '未安装'}</strong></div>
        <div class="acct-machine-row"><span>当前机器人</span><strong style="display:inline-flex;align-items:center;">${avatarHtml}${esc(activeBotLabel)}</strong></div>
        ${botSelectorHtml}
        <div class="acct-machine-row"><span>绑定 QQ 对象</span><strong>${st?.targetBound ? `已绑定 (${esc(st.targetMasked || '')})` : '未绑定'}</strong></div>
        <div class="acct-machine-row"><span>网关实时状态</span><strong style="color:${st?.gatewayConnected ? '#34d399' : '#fbbf24'};">${st?.gatewayConnected ? `在线 (PID ${esc(st.gatewayPid)})` : esc(st?.gatewayEvent || '未连接')}</strong></div>
      </div>
      <div style="display:flex;gap:8px;flex-wrap:wrap;margin-top:6px;">
        <button type="button" class="send-btn" id="qqbot-qr-start-btn">${qrWaiting ? '刷新扫码二维码' : (bots.length > 0 ? '扫码新增/绑定机器人' : '手机 QQ 扫码配对')}</button>
        ${qrWaiting ? '<button type="button" class="subtle-btn" id="qqbot-qr-cancel-btn">取消扫码</button>' : ''}
        <button type="button" class="subtle-btn" id="qqbot-pair-code-btn">生成配对码</button>
        <button type="button" class="subtle-btn" id="qqbot-gw-start-btn">${st?.gatewayConnected ? '重启网关' : '启动网关'}</button>
        ${st?.gatewayConnected ? '<button type="button" class="subtle-btn" id="qqbot-gw-stop-btn">停止网关</button>' : ''}
      </div>
      ${st?.pairingActive && st?.pairingCode ? `
        <div style="padding:10px 12px;border:1px solid rgba(56,189,248,0.35);border-radius:8px;background:rgba(56,189,248,0.08);font-size:12.5px;">
          当前配对码：<strong>${esc(st.pairingCode)}</strong>（请在手机 QQ 私聊机器人发送此配对码完成绑定）
        </div>
      ` : ''}
      ${qrWaiting ? `
        <div style="display:flex;flex-direction:column;align-items:center;gap:8px;padding:12px;border:1px solid rgba(255,255,255,0.12);border-radius:10px;background:rgba(0,0,0,0.22);">
          <img src="${esc(qr.qrDataUrl)}" alt="QQ Bot QR" style="width:220px;height:220px;border-radius:8px;background:#fff;padding:6px;" />
          <div class="muted" style="font-size:12px;">请使用手机 QQ 扫描上方二维码完成机器人绑定，扫码成功后将自动保存凭据并启动网关。</div>
        </div>
      ` : ''}
      ${st?.hasCredentials && st?.targetBound ? `
        <div style="display:flex;gap:8px;margin-top:6px;">
          <input id="qqbot-test-input" class="ws-input" style="flex:1;" placeholder="输入测试消息发送到已绑定 QQ（自动带 [CEO] 前缀）..." />
          <button type="button" class="subtle-btn" id="qqbot-test-send-btn">发送测试</button>
        </div>
      ` : ''}
    `;
    return { bodyHtml, qqStatus: st };
  };

  const renderModal = async (cachedData = null) => {
    stopPermPolling();
    let result = { bodyHtml: '' };
    if (activeTab === 'providers') result = await renderProvidersBody(cachedData);
    else if (activeTab === 'account') result = await renderAccountBody();
    else if (activeTab === 'qqbot') result = await renderQqbotBody();
    else if (activeTab === 'permissions') result = await renderPermissionsBody(cachedData);
    else result = await renderRuntimeBody();

    modal.innerHTML = `
      <div class="changes-modal-backdrop" data-close-settings-modal="1"></div>
      <div class="ws-modal-dialog" style="width:min(94vw, 840px);max-width:840px;">
        <div class="changes-modal-header">
          <strong>系统设置</strong>
          <button type="button" class="subtle-btn" data-close-settings-modal="1">关闭</button>
        </div>
        ${renderTabBar()}
        <div class="ws-modal-form" style="gap:10px;max-height:78vh;overflow-y:auto;">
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
      const syncDraftFromDom = () => {
        if (!draft) return;
        const idEl = document.getElementById('prov-id');
        if (idEl && !idEl.readOnly) draft.id = idEl.value.trim();
        const lblEl = document.getElementById('prov-label');
        if (lblEl) draft.label = lblEl.value.trim();
        const protoEl = document.getElementById('prov-protocol');
        if (protoEl) draft.protocol = protoEl.value;
        const urlEl = document.getElementById('prov-baseurl');
        if (urlEl) draft.baseUrl = urlEl.value.trim();
        const keyEl = document.getElementById('prov-apikey');
        if (keyEl) draft.apiKey = keyEl.value.trim();
        const effEl = document.getElementById('prov-effort');
        if (effEl) draft.effort = effEl.value;
        const pmEl = document.getElementById('prov-prompt-mode');
        if (pmEl) draft.promptMode = pmEl.value;
        const cspEl = document.getElementById('prov-custom-system-prompt');
        if (cspEl) draft.customSystemPrompt = cspEl.value;
        modal.querySelectorAll('[data-hdr-k]').forEach((el) => {
          const idx = Number(el.getAttribute('data-hdr-k'));
          if (draft.headers[idx]) draft.headers[idx].k = el.value;
        });
        modal.querySelectorAll('[data-hdr-v]').forEach((el) => {
          const idx = Number(el.getAttribute('data-hdr-v'));
          if (draft.headers[idx]) draft.headers[idx].v = el.value;
        });
      };

      const runDiscoverForDraft = async (silent = false) => {
        if (!draft) return;
        syncDraftFromDom();
        discoverBusy = true;
        discoverNote = '正在拉取真实可用模型列表…';
        if (!silent) await renderModal(result.data);
        try {
          const res = await apiClient.discoverProviderModels({
            id: draft.id || undefined,
            kind: draft.kind,
            protocol: draft.protocol || undefined,
            baseUrl: draft.baseUrl || undefined,
            apiKey: draft.apiKey || undefined,
            headers: headersArrayToMap(draft.headers),
          });
          if (Array.isArray(res?.models) && res.models.length > 0) {
            draft.models = [...res.models];
            probeSelectedModel = draft.models[0] || '';
            const srcLabel = res.source === 'codex-live'
              ? `OpenAI Codex 实时账号目录${res.clientVersion ? ` (v${res.clientVersion})` : ''}`
              : (res.source === 'endpoint' ? '接口 /v1/models' : '默认目录');
            discoverNote = `✓ 已从${srcLabel}拉取 ${res.models.length} 个可用模型。`;
            if (!silent) feedbackText = discoverNote;
          } else {
            discoverNote = res?.note || '未拉取到模型，请检查授权 / Base URL 或手动添加模型。';
            if (!silent) feedbackText = discoverNote;
          }
          if (res?.oauthStatus) codexAuthState = res.oauthStatus;
        } catch (err) {
          discoverNote = `✗ 拉取模型列表失败：${err?.message || err}`;
          if (!silent) feedbackText = discoverNote;
        } finally {
          discoverBusy = false;
        }
      };

      document.getElementById('prov-open-add')?.addEventListener('click', () => {
        stopOAuthPolling();
        cardMode = 'add';
        editingId = null;
        draft = makeEmptyDraft('codex-oauth');
        codexStep = 1;
        codexAuthState = null;
        probeState = null;
        showHeaders = false;
        feedbackText = '';
        void renderModal(result.data);
      });

      document.getElementById('prov-close-card')?.addEventListener('click', () => {
        stopOAuthPolling();
        cardMode = null;
        editingId = null;
        draft = null;
        probeState = null;
        void renderModal(result.data);
      });

      modal.querySelectorAll('[data-wiz-kind]').forEach((btn) => {
        btn.addEventListener('click', () => {
          stopOAuthPolling();
          const k = btn.getAttribute('data-wiz-kind') || 'codex-oauth';
          draft = makeEmptyDraft(k);
          codexStep = 1;
          codexAuthState = null;
          probeState = null;
          showHeaders = false;
          feedbackText = '';
          void renderModal(result.data);
        });
      });

      // Codex 3-step wizard handlers
      document.getElementById('codex-step1-next')?.addEventListener('click', async () => {
        syncDraftFromDom();
        if (!draft?.id) {
          feedbackText = '请先填写唯一的 Provider ID（例如 codex-oauth）。';
          await renderModal(result.data);
          return;
        }
        try {
          const res = await apiClient.discoverProviderModels({ id: draft.id, kind: 'codex-oauth' });
          codexAuthState = res?.oauthStatus || null;
          if (Array.isArray(res?.models) && draft.models.length === 0) {
            draft.models = res.models;
          }
        } catch { /* ignore */ }
        codexStep = 2;
        feedbackText = '';
        await renderModal(result.data);
      });

      document.getElementById('codex-step2-back')?.addEventListener('click', () => {
        stopOAuthPolling();
        codexStep = 1;
        void renderModal(result.data);
      });

      document.getElementById('codex-step2-next')?.addEventListener('click', async () => {
        stopOAuthPolling();
        codexStep = 3;
        await runDiscoverForDraft(false);
        await renderModal(result.data);
      });

      document.getElementById('codex-step3-back')?.addEventListener('click', () => {
        codexStep = 2;
        void renderModal(result.data);
      });

      document.getElementById('codex-oauth-browser-btn')?.addEventListener('click', async () => {
        if (!draft?.id) return;
        try {
          const res = await apiClient.startProviderOAuth(draft.id);
          if (res?.authorizeUrl) {
            window.open(res.authorizeUrl, '_blank', 'noopener,noreferrer');
          }
          feedbackText = `已启动「${draft.id}」OpenAI 浏览器 OAuth 登录（监听回调 127.0.0.1:1455），完成授权后将自动检测并进入下一步…`;
          stopOAuthPolling();
          const targetId = draft.id;
          oauthPollTimer = setInterval(async () => {
            if (!draft || draft.id !== targetId || activeTab !== 'providers') {
              stopOAuthPolling();
              return;
            }
            const chk = await apiClient.discoverProviderModels({ id: targetId, kind: 'codex-oauth' }).catch(() => null);
            if (chk?.oauthStatus?.authorized) {
              stopOAuthPolling();
              codexAuthState = chk.oauthStatus;
              if (Array.isArray(chk.models) && chk.models.length > 0) {
                draft.models = [...chk.models];
                probeSelectedModel = draft.models[0] || '';
              }
              codexStep = 3;
              discoverNote = `✓ OAuth 授权成功，已从 OpenAI Codex 实时拉取 ${draft.models.length} 个可用模型。`;
              feedbackText = discoverNote;
              await renderModal(null);
            }
          }, 1500);
          await renderModal(result.data);
        } catch (err) {
          feedbackText = `启动浏览器 OAuth 登录失败：${err?.message || err}`;
          await renderModal(result.data);
        }
      });

      document.getElementById('codex-oauth-import-btn')?.addEventListener('click', async () => {
        if (!draft?.id) return;
        try {
          const next = await apiClient.importLocalCodexOAuth(draft.id);
          const chk = await apiClient.discoverProviderModels({ id: draft.id, kind: 'codex-oauth' }).catch(() => null);
          codexAuthState = chk?.oauthStatus || { authorized: true };
          if (Array.isArray(chk?.models) && chk.models.length > 0) {
            draft.models = [...chk.models];
            probeSelectedModel = draft.models[0] || '';
          }
          codexStep = 3;
          discoverNote = `✓ 已导入本机 ~/.codex 登录态，并实时拉取 ${draft.models.length} 个可用模型。`;
          feedbackText = discoverNote;
          await renderModal(next);
          if (onChanged) await onChanged();
        } catch (err) {
          feedbackText = `导入本机 Codex 登录态失败：${err?.message || err}`;
          await renderModal(result.data);
        }
      });

      document.getElementById('codex-oauth-revoke-btn')?.addEventListener('click', async () => {
        if (!draft?.id) return;
        try {
          const next = await apiClient.disconnectProviderOAuth(draft.id);
          codexAuthState = { authorized: false };
          feedbackText = `已撤销「${draft.id}」的本地 OAuth 令牌。`;
          await renderModal(next);
          if (onChanged) await onChanged();
        } catch (err) {
          feedbackText = `撤销失败：${err?.message || err}`;
          await renderModal(result.data);
        }
      });

      // Model list & Headers editors
      document.getElementById('prov-discover-btn')?.addEventListener('click', async () => {
        await runDiscoverForDraft(false);
        await renderModal(result.data);
      });

      document.getElementById('prov-add-model-btn')?.addEventListener('click', () => {
        syncDraftFromDom();
        const inp = document.getElementById('prov-add-model-input');
        const val = (inp?.value || '').trim();
        if (val && draft && !draft.models.includes(val)) {
          draft.models.push(val);
        }
        void renderModal(result.data);
      });

      modal.querySelectorAll('[data-prov-remove-model]').forEach((btn) => {
        btn.addEventListener('click', () => {
          syncDraftFromDom();
          const m = btn.getAttribute('data-prov-remove-model');
          if (draft) draft.models = draft.models.filter((x) => x !== m);
          void renderModal(result.data);
        });
      });

      document.getElementById('prov-toggle-headers')?.addEventListener('click', () => {
        syncDraftFromDom();
        showHeaders = !showHeaders;
        void renderModal(result.data);
      });

      document.getElementById('prov-add-header-btn')?.addEventListener('click', () => {
        syncDraftFromDom();
        if (draft) draft.headers.push({ k: '', v: '' });
        void renderModal(result.data);
      });

      modal.querySelectorAll('[data-hdr-del]').forEach((btn) => {
        btn.addEventListener('click', () => {
          syncDraftFromDom();
          const idx = Number(btn.getAttribute('data-hdr-del'));
          if (draft && Number.isInteger(idx)) draft.headers.splice(idx, 1);
          void renderModal(result.data);
        });
      });

      document.getElementById('prov-probe-model')?.addEventListener('change', (ev) => {
        probeSelectedModel = ev.target.value;
      });

      // Minimal live probe inside wizard
      document.getElementById('prov-probe-btn')?.addEventListener('click', async () => {
        if (!draft) return;
        syncDraftFromDom();
        const selEl = document.getElementById('prov-probe-model');
        const testModel = (selEl?.value || probeSelectedModel || draft.models[0] || '').trim();
        probeSelectedModel = testModel;
        probeState = { running: true, model: testModel };
        await renderModal(result.data);
        try {
          const res = await apiClient.probeProvider({
            id: draft.id || undefined,
            kind: draft.kind,
            protocol: draft.protocol || undefined,
            baseUrl: draft.baseUrl || undefined,
            apiKey: draft.apiKey || undefined,
            model: testModel || undefined,
            headers: headersArrayToMap(draft.headers),
          });
          probeState = { running: false, ...res };
        } catch (err) {
          probeState = { running: false, ok: false, error: err?.message || String(err) };
        }
        await renderModal(result.data);
      });

      // Save provider into config.toml
      document.getElementById('prov-save-btn')?.addEventListener('click', async () => {
        if (!draft) return;
        syncDraftFromDom();
        if (!draft.id) {
          feedbackText = '请填写唯一的 Provider ID。';
          await renderModal(result.data);
          return;
        }
        const payload = {
          id: draft.id,
          kind: draft.kind,
          label: draft.label || undefined,
          enabled: draft.enabled !== false,
          protocol: draft.kind === 'codex-oauth' ? 'codex-responses' : (draft.protocol || undefined),
          baseUrl: draft.baseUrl || undefined,
          apiKey: draft.apiKey || undefined,
          model: draft.models[0] || undefined,
          models: draft.models,
          headers: headersArrayToMap(draft.headers),
          effort: draft.effort || undefined,
          promptMode: draft.kind === 'agy' ? (draft.promptMode || 'humanagent') : undefined,
          customSystemPrompt: draft.kind === 'agy' ? (String(draft.customSystemPrompt || '').trim() || undefined) : undefined,
        };
        try {
          const next = await apiClient.upsertProvider(payload);
          stopOAuthPolling();
          cardMode = null;
          editingId = null;
          draft = null;
          probeState = null;
          routingDraft = null;
          feedbackText = `✓ 已将 Provider「${payload.id}」保存到配置池并写入 config.toml。`;
          await renderModal(next);
          if (onChanged) await onChanged();
        } catch (err) {
          feedbackText = `保存失败：${err?.message || err}`;
          await renderModal(result.data);
        }
      });

      // Auto-load real-time quota for authorized Codex OAuth providers (once per modal open)
      const fetchRowQuota = async (pid, forceRefresh = false) => {
        rowQuotaMap[pid] = { loading: true };
        await renderModal(result.data);
        try {
          const q = await apiClient.getProviderQuota(pid, forceRefresh);
          rowQuotaMap[pid] = { loading: false, ...q };
        } catch (err) {
          rowQuotaMap[pid] = { loading: false, error: err?.message || String(err) };
        }
        await renderModal(result.data);
      };
      for (const p of pool) {
        const canFetchQuota = ((p.kind === 'codex-oauth' || p.kind === 'codex') && p.oauthStatus?.authorized)
          || p.kind === 'agy';
        if (canFetchQuota && !rowQuotaMap[p.id]) {
          void fetchRowQuota(p.id, false);
        }
      }
      modal.querySelectorAll('[data-prov-row-quota]').forEach((btn) => {
        btn.addEventListener('click', () => {
          const id = btn.getAttribute('data-prov-row-quota');
          if (id) void fetchRowQuota(id, true);
        });
      });

      // Existing pool row actions
      modal.querySelectorAll('[data-prov-row-probe]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          const id = btn.getAttribute('data-prov-row-probe');
          const target = pool.find((x) => x.id === id);
          if (!target) return;
          const mList = modelsForProvider(pool, id);
          const testModel = mList[0] || '';
          rowProbeResults[id] = { running: true, model: testModel };
          await renderModal(result.data);
          try {
            const res = await apiClient.probeProvider({
              id: target.id,
              kind: target.kind,
              protocol: target.protocol || undefined,
              baseUrl: target.baseUrl || undefined,
              model: testModel || undefined,
            });
            rowProbeResults[id] = { running: false, ...res };
            feedbackText = res?.ok
              ? `✓ 「${id}」最小探针验证通过（模型：${res.model} · ${formatDurationMs(res.latencyMs)} · 回复：${res.replyPreview || 'OK'}）`
              : `✗ 「${id}」探针验证失败（${formatDurationMs(res?.latencyMs || 0)}）：${res?.error || '未知错误'}`;
          } catch (err) {
            rowProbeResults[id] = { running: false, ok: false, latencyMs: 0, error: err?.message || String(err) };
            feedbackText = `✗ 「${id}」探针验证失败：${err?.message || err}`;
          }
          await renderModal(result.data);
        });
      });

      modal.querySelectorAll('[data-prov-edit]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          stopOAuthPolling();
          const id = btn.getAttribute('data-prov-edit');
          const target = pool.find((x) => x.id === id);
          if (!target) return;
          cardMode = 'edit';
          editingId = id;
          draft = {
            id: target.id,
            kind: target.kind,
            label: target.label || '',
            enabled: target.enabled !== false,
            protocol: target.protocol || (target.kind === 'codex-oauth' ? 'codex-responses' : 'responses'),
            baseUrl: target.baseUrl || '',
            apiKey: '',
            hasApiKey: Boolean(target.hasApiKey),
            models: modelsForProvider(pool, id),
            headers: Object.entries(target.headers || {}).map(([k, v]) => ({ k, v })),
            effort: target.effort || '',
            promptMode: target.promptMode || (target.kind === 'agy' ? 'humanagent' : ''),
            customSystemPrompt: target.customSystemPrompt || '',
          };
          codexAuthState = target.oauthStatus || null;
          codexStep = target.oauthStatus?.authorized ? 3 : 2;
          probeSelectedModel = draft.models[0] || '';
          probeState = null;
          discoverNote = '';
          showHeaders = draft.headers.length > 0;
          feedbackText = '';
          await renderModal(result.data);
          if ((target.kind === 'codex-oauth' || target.kind === 'codex') && target.oauthStatus?.authorized) {
            await runDiscoverForDraft(false);
            await renderModal(result.data);
          }
        });
      });

      modal.querySelectorAll('[data-prov-toggle]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          const id = btn.getAttribute('data-prov-toggle');
          const target = pool.find((x) => x.id === id);
          if (!target) return;
          try {
            const next = await apiClient.upsertProvider({ ...target, enabled: target.enabled === false });
            routingDraft = null;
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
            if (editingId === id) { cardMode = null; editingId = null; draft = null; }
            routingDraft = null;
            feedbackText = `已移除 ${id}。`;
            await renderModal(next);
            if (onChanged) await onChanged();
          } catch (err) {
            feedbackText = `移除失败：${err?.message || err}`;
            await renderModal(null);
          }
        });
      });

      // Linked Provider + Model routing selectors
      modal.querySelectorAll('[data-route-prov]').forEach((sel) => {
        sel.addEventListener('change', () => {
          const slot = sel.getAttribute('data-route-prov');
          const val = sel.value;
          if (!routingDraft) return;
          if (slot === 'global') {
            routingDraft.defaultProvider = val;
            const avail = modelsForProvider(pool, val);
            routingDraft.defaultModel = avail[0] || '';
          } else if (routingDraft[slot]) {
            routingDraft[slot].provider = val;
            const avail = modelsForProvider(pool, val || routingDraft.defaultProvider);
            routingDraft[slot].model = avail[0] || '';
          }
          void renderModal(result.data);
        });
      });
      modal.querySelectorAll('[data-route-model]').forEach((sel) => {
        sel.addEventListener('change', () => {
          const slot = sel.getAttribute('data-route-model');
          const val = sel.value;
          if (!routingDraft) return;
          if (slot === 'global') routingDraft.defaultModel = val;
          else if (routingDraft[slot]) routingDraft[slot].model = val;
        });
      });
      modal.querySelectorAll('[data-route-fb-prov]').forEach((sel) => {
        sel.addEventListener('change', () => {
          const slot = sel.getAttribute('data-route-fb-prov');
          const val = sel.value;
          if (!routingDraft || !routingDraft[slot]) return;
          routingDraft[slot].fallbackProvider = val;
          routingDraft[slot].fallbackModel = '';
          void renderModal(result.data);
        });
      });
      modal.querySelectorAll('[data-route-fb-model]').forEach((sel) => {
        sel.addEventListener('change', () => {
          const slot = sel.getAttribute('data-route-fb-model');
          const val = sel.value;
          if (!routingDraft || !routingDraft[slot]) return;
          routingDraft[slot].fallbackModel = val;
        });
      });

      document.getElementById('prov-defaults-form')?.addEventListener('submit', async (ev) => {
        ev.preventDefault();
        if (!routingDraft) return;
        const cleanSlot = (s) => {
          const out = {};
          if (s?.provider) out.provider = s.provider;
          if (s?.model) out.model = s.model;
          if (s?.fallbackProvider) {
            out.fallbackProvider = s.fallbackProvider;
            out.failoverStrategy = s.failoverStrategy || 'on_failure';
          }
          if (s?.fallbackModel) out.fallbackModel = s.fallbackModel;
          return out;
        };
        try {
          const next = await apiClient.updateProviderDefaults({
            defaultProvider: routingDraft.defaultProvider || '',
            defaultModel: routingDraft.defaultModel || '',
            subagentDefaults: {
              ceo: cleanSlot(routingDraft.ceo),
              explicit: cleanSlot(routingDraft.explicit),
              implicit: cleanSlot(routingDraft.implicit),
              worker: cleanSlot(routingDraft.worker),
              planner: cleanSlot(routingDraft.planner),
              reviewer: cleanSlot(routingDraft.reviewer),
            },
          });
          routingDraft = null;
          feedbackText = '✓ 已保存全局默认与子 Agent 角色路由（Provider + 模型）到 config.toml。';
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
    } else if (activeTab === 'qqbot') {
      document.getElementById('qqbot-bot-switch-btn')?.addEventListener('click', async () => {
        const sel = document.getElementById('qqbot-bot-select');
        const appId = sel?.value;
        if (!appId) return;
        feedbackText = '正在切换绑定机器人并重启网关...';
        await renderModal(null);
        try {
          const res = await apiClient.selectQqbot(appId);
          const name = res?.selected?.botName || res?.status?.botName || appId;
          feedbackText = res?.ok ? `已切换到机器人：${name}` : `切换失败：${res?.error || ''}`;
        } catch (err) {
          feedbackText = `切换失败：${err?.message || err}`;
        }
        await renderModal(null);
      });
      document.getElementById('qqbot-bot-remove-btn')?.addEventListener('click', async () => {
        const sel = document.getElementById('qqbot-bot-select');
        const appId = sel?.value;
        if (!appId) return;
        if (!window.confirm('确认移除所选 QQ 机器人凭据？')) return;
        try {
          const res = await apiClient.removeQqbot(appId);
          feedbackText = res?.ok ? '已移除所选机器人。' : `移除失败：${res?.error || ''}`;
        } catch (err) {
          feedbackText = `移除失败：${err?.message || err}`;
        }
        await renderModal(null);
      });
      document.getElementById('qqbot-qr-start-btn')?.addEventListener('click', async () => {
        feedbackText = '正在向腾讯官方接口申请配对二维码...';
        await renderModal(null);
        try {
          const res = await apiClient.startQqbotQr();
          feedbackText = res?.ok ? '二维码已生成，请使用手机 QQ 扫码。' : `生成失败：${res?.error || '未知错误'}`;
        } catch (err) {
          feedbackText = `扫码配对启动失败：${err?.message || err}`;
        }
        await renderModal(null);
      });
      document.getElementById('qqbot-qr-cancel-btn')?.addEventListener('click', async () => {
        await apiClient.cancelQqbotQr().catch(() => null);
        feedbackText = '已取消扫码配对。';
        await renderModal(null);
      });
      document.getElementById('qqbot-pair-code-btn')?.addEventListener('click', async () => {
        try {
          const res = await apiClient.generateQqbotPairCode();
          feedbackText = res?.ok ? `配对码已生成：${res.code}（请在 QQ 私聊发送给机器人）` : `生成失败：${res?.error || ''}`;
        } catch (err) {
          feedbackText = `生成配对码失败：${err?.message || err}`;
        }
        await renderModal(null);
      });
      document.getElementById('qqbot-gw-start-btn')?.addEventListener('click', async () => {
        feedbackText = '正在启动 QQ Bot 网关...';
        await renderModal(null);
        try {
          const res = await apiClient.startQqbotGateway();
          feedbackText = res?.ok ? 'QQ Bot 网关已启动并尝试连接。' : `启动失败：${res?.error || ''}`;
        } catch (err) {
          feedbackText = `启动网关失败：${err?.message || err}`;
        }
        await renderModal(null);
      });
      document.getElementById('qqbot-gw-stop-btn')?.addEventListener('click', async () => {
        await apiClient.stopQqbotGateway().catch(() => null);
        feedbackText = 'QQ Bot 网关已停止。';
        await renderModal(null);
      });
      document.getElementById('qqbot-test-send-btn')?.addEventListener('click', async () => {
        const inp = document.getElementById('qqbot-test-input');
        const txt = (inp?.value || '').trim() || 'HumanAgent CEO QQ Bot 通道连通性测试成功。';
        try {
          const res = await apiClient.sendQqbotMessage({ text: txt.startsWith('[CEO]') ? txt : `[CEO] ${txt}` });
          feedbackText = res?.ok ? `发送成功（messageId=${res.messageId || 'ok'}）` : `发送失败：${res?.error || ''}`;
        } catch (err) {
          feedbackText = `发送失败：${err?.message || err}`;
        }
        await renderModal(null);
      });
      if (result?.qqStatus?.qrSession?.status === 'waiting_scan' || result?.qqStatus?.qrSession?.status === 'starting') {
        permPollTimer = setInterval(async () => {
          if (activeTab !== 'qqbot') return;
          const fresh = await apiClient.getQqbotStatus().catch(() => null);
          if (fresh?.qrSession?.status === 'scanned') {
            feedbackText = '手机 QQ 扫码配对成功！正在自动启动网关...';
            await apiClient.startQqbotGateway().catch(() => null);
            await renderModal(null);
          } else if (fresh?.qrSession?.status === 'error') {
            feedbackText = `扫码失败：${fresh.qrSession.error || '未知错误'}`;
            await renderModal(null);
          }
        }, 2500);
      }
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
