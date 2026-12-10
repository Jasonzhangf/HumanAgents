/**
 * Components layer: sole owner of provider pool labels and pool list item rendering.
 * Exports createPoolListRenderer for the provider settings tab.
 */

function kindLabel(kind) {
  if (kind === 'codex-oauth' || kind === 'codex') return 'Codex OAuth';
  if (kind === 'agy') return 'AGY 订阅';
  return 'HTTP 接口';
}

export function createPoolListRenderer(state) {
  const {
    apiClient, esc, formatDurationMs, shared,
    modelsForProvider, renderQuotaBarHtml, formatWindowLabel,
  } = state;

  const renderProvidersBody = async (cachedData = null) => {
    const data = cachedData || await apiClient.getProviders().catch(() => null);
    const pool = Array.isArray(data?.pool) ? data.pool : [];
    const defaultProvider = data?.defaultProvider || '';
    const defaultModel = data?.defaultModel || '';
    const subDefaults = data?.subagentDefaults || {};
    const configPath = data?.configPath || '~/.humanagent/config.toml';
    const hasLocalCodexAuth = Boolean(data?.hasLocalCodexAuth);
    const enabledPool = pool.filter((p) => p.enabled !== false);

    if (!state.routingDraft) {
      const mkSlot = (k, fallbackKey = null) => {
        const src = (subDefaults[k] && (subDefaults[k].provider || subDefaults[k].model || subDefaults[k].effort))
          ? subDefaults[k]
          : (fallbackKey ? subDefaults[fallbackKey] : null);
        return {
          provider: src?.provider || '',
          model: src?.model || '',
          effort: src?.effort || '',
          fallbackProvider: src?.fallbackProvider || '',
          fallbackModel: src?.fallbackModel || '',
          failoverStrategy: src?.failoverStrategy || 'on_failure',
        };
      };
      state.routingDraft = {
        defaultProvider,
        defaultModel,
        ceo: mkSlot('ceo'),
        explicit: mkSlot('explicit'),
        implicit: mkSlot('implicit'),
        worker: mkSlot('worker'),
        planner: mkSlot('planner'),
        task_review: mkSlot('task_review', 'reviewer'),
        memory_review: mkSlot('memory_review'),
        auditor: mkSlot('auditor'),
        patrol: mkSlot('patrol'),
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
          const rowProbe = state.rowProbeResults[p.id] || null;
          state.rowProbeModels = state.rowProbeModels || {};
          const selectedProbeModel = state.rowProbeModels[p.id] || p.model || mList[0] || '';
          const probeModelSelectHtml = mList.length > 0
            ? `<select class="composer-select" data-prov-row-probe-model="${esc(p.id)}" aria-label="选择探活模型" style="max-width:155px;font-size:11px;padding:3px 6px;">${
                mList.map((m) => `<option value="${esc(m)}"${m === selectedProbeModel ? ' selected' : ''}>${esc(m)}</option>`).join('')
              }</select>`
            : '';
          const rowProbeHtml = rowProbe
            ? (rowProbe.running
              ? `<div style="margin-top:6px;padding:5px 8px;border-radius:6px;font-size:11.5px;background:rgba(59,130,246,0.12);border:1px solid rgba(59,130,246,0.35);color:#93c5fd;">⏳ 正在向 ${esc(rowProbe.model || '默认模型')} 发送最小探针请求…</div>`
              : (rowProbe.ok
                ? `<div style="margin-top:6px;padding:5px 8px;border-radius:6px;font-size:11.5px;background:rgba(34,197,94,0.12);border:1px solid rgba(74,222,128,0.4);color:#86efac;">✓ 探针验证通过 · 模型：${esc(rowProbe.model)} · 耗时 ${esc(formatDurationMs(rowProbe.latencyMs))}${rowProbe.replyPreview ? ` · 回复：${esc(rowProbe.replyPreview)}` : ''}</div>`
                : `<div style="margin-top:6px;padding:5px 8px;border-radius:6px;font-size:11.5px;background:rgba(239,68,68,0.12);border:1px solid rgba(248,113,113,0.4);color:#fca5a5;word-break:break-all;">✗ 探针验证失败（${esc(formatDurationMs(rowProbe.latencyMs || 0))}）：${esc(rowProbe.error || '未知错误')}</div>`))
            : '';
          const rowQuotaHtml = supportsQuota ? renderQuotaBarHtml(state.rowQuotaMap[p.id]) : '';
          return `<div class="acct-machine-row prov-pool-row">
            <div class="prov-pool-row-head">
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
              <span class="prov-pool-actions">
                ${supportsQuota ? `<button type="button" class="subtle-btn" data-prov-row-quota="${esc(p.id)}" ${state.rowQuotaMap[p.id]?.loading ? 'disabled' : ''}>刷新额度</button>` : ''}
                ${probeModelSelectHtml}
                <button type="button" class="subtle-btn" data-prov-row-probe="${esc(p.id)}" ${rowProbe?.running ? 'disabled' : ''}>${rowProbe?.running ? '验证中…' : '验证探针'}</button>
                <button type="button" class="subtle-btn" data-prov-edit="${esc(p.id)}">编辑</button>
                <button type="button" class="subtle-btn" data-prov-toggle="${esc(p.id)}">${p.enabled !== false ? '停用' : '启用'}</button>
                <button type="button" class="subtle-btn danger-btn" data-prov-delete="${esc(p.id)}">移除</button>
              </span>
            </div>
            <div data-prov-quota-box="${esc(p.id)}">${rowQuotaHtml}</div>
            ${rowProbeHtml}
          </div>`;
        }).join('')
      : '<div class="muted" style="font-size:12px;">配置池为空，点击右上角「+ 添加 Provider」开始配置。</div>';

    const renderProbeBanner = () => {
      if (!state.probeState) return '';
      if (state.probeState.running) {
        return `<div class="msg system" style="margin:0;padding:7px 10px;font-size:12px;">正在向 ${esc(state.probeState.model || '目标模型')} 发送最小探针请求…</div>`;
      }
      if (state.probeState.ok) {
        return `<div class="msg system" style="margin:0;padding:7px 10px;font-size:12px;border-color:rgba(74,222,128,0.4);color:#86efac;">
          ✓ 探针验证通过（模型：${esc(state.probeState.model)} · 耗时 ${esc(formatDurationMs(state.probeState.latencyMs))}${state.probeState.replyPreview ? ` · 回复：${esc(state.probeState.replyPreview)}` : ''}）
        </div>`;
      }
      return `<div class="modal-error" style="margin:0;">✗ 探针验证失败（${esc(formatDurationMs(state.probeState.latencyMs || 0))}）：${esc(state.probeState.error || '未知错误')}</div>`;
    };

    const renderModelsEditorBlock = (canDiscover) => {
      const models = Array.isArray(state.draft?.models) ? state.draft.models : [];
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
            ${canDiscover ? `<button type="button" class="subtle-btn" id="prov-discover-btn" ${state.discoverBusy ? 'disabled' : ''} style="font-size:11px;padding:3px 9px;">${state.discoverBusy ? '拉取中…' : '拉取模型列表'}</button>` : ''}
          </div>
          ${state.discoverNote ? `<div style="font-size:11.5px;color:#93c5fd;">${esc(state.discoverNote)}</div>` : ''}
          <div style="display:flex;flex-wrap:wrap;gap:6px;">${chipsHtml}</div>
          <div style="display:flex;gap:6px;">
            <input type="text" id="prov-add-model-input" class="ws-modal-input" placeholder="手动输入模型 ID，如 gpt-5.4 / claude-sonnet-4-6" style="flex:1;" />
            <button type="button" class="subtle-btn" id="prov-add-model-btn" style="font-size:11.5px;padding:4px 10px;">+ 添加模型</button>
          </div>
        </div>
      `;
    };

    const renderHeadersBlock = () => {
      const rows = Array.isArray(state.draft?.headers) ? state.draft.headers : [];
      return `
        <div style="display:flex;flex-direction:column;gap:6px;padding:8px 10px;border:1px solid rgba(255,255,255,0.08);border-radius:8px;">
          <div style="display:flex;justify-content:space-between;align-items:center;">
            <button type="button" class="subtle-btn" id="prov-toggle-headers" style="font-size:11.5px;padding:2px 8px;">
              ${state.showHeaders ? '▾ 收起自定义请求头 (Headers)' : `▸ 自定义请求头 Headers（${rows.length}）`}
            </button>
            ${state.showHeaders ? '<button type="button" class="subtle-btn" id="prov-add-header-btn" style="font-size:11px;padding:2px 8px;">+ 添加 Header</button>' : ''}
          </div>
          ${state.showHeaders ? `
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
      if (!state.cardMode || !state.draft) return '';
      const isEdit = state.cardMode === 'edit';
      const isCodex = state.draft.kind === 'codex-oauth' || state.draft.kind === 'codex';
      const isHttp = state.draft.kind === 'http';
      const isAgy = state.draft.kind === 'agy';

      const kindTabs = isEdit ? '' : `
        <div style="display:flex;gap:6px;flex-wrap:wrap;">
          <button type="button" class="subtle-btn ${isCodex ? 'active-approve' : ''}" data-wiz-kind="codex-oauth" style="font-size:11.5px;padding:4px 10px;">Codex OAuth 订阅（分步激活）</button>
          <button type="button" class="subtle-btn ${isHttp ? 'active-approve' : ''}" data-wiz-kind="http" style="font-size:11.5px;padding:4px 10px;">HTTP 兼容接口（Anthropic / Responses / RCC）</button>
          <button type="button" class="subtle-btn ${isAgy ? 'active-approve' : ''}" data-wiz-kind="agy" style="font-size:11.5px;padding:4px 10px;">AGY CLI 托管后端</button>
        </div>
      `;

      let inner = '';
      if (isCodex) {
        const liveEntry = pool.find((x) => x.id === state.draft.id);
        const auth = state.codexAuthState || liveEntry?.oauthStatus || null;
        const isAuthed = Boolean(auth?.authorized);
        const stepBadge = (n, title) => `
          <span style="font-size:11.5px;padding:3px 9px;border-radius:999px;${state.codexStep === n ? 'background:rgba(59,130,246,0.25);color:#93c5fd;border:1px solid rgba(59,130,246,0.45);' : (state.codexStep > n ? 'background:rgba(34,197,94,0.16);color:#86efac;' : 'background:rgba(255,255,255,0.05);color:#94a3b8;')}">${n}. ${title}</span>
        `;

        inner = `
          <div style="display:flex;gap:8px;flex-wrap:wrap;align-items:center;">
            ${stepBadge(1, '设置唯一 ID')}
            <span class="muted">→</span>
            ${stepBadge(2, 'OAuth 登录激活')}
            <span class="muted">→</span>
            ${stepBadge(3, '模型目录与探针确认')}
          </div>
          ${state.codexStep === 1 ? `
            <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px;">
              <label class="ws-modal-field">
                <span>唯一 Provider ID</span>
                <input type="text" id="prov-id" class="ws-modal-input" placeholder="例如：codex-oauth" value="${esc(state.draft.id)}" ${isEdit ? 'readonly' : ''} required />
              </label>
              <label class="ws-modal-field">
                <span>显示名称</span>
                <input type="text" id="prov-label" class="ws-modal-input" placeholder="例如：Codex OAuth 主订阅" value="${esc(state.draft.label)}" />
              </label>
            </div>
            <label class="ws-modal-field">
              <span>Codex Responses Base URL（默认官方地址）</span>
              <input type="text" id="prov-baseurl" class="ws-modal-input" value="${esc(state.draft.baseUrl || 'https://chatgpt.com/backend-api')}" />
            </label>
            <div class="ws-modal-footer" style="margin-top:2px;">
              <button type="button" class="send-btn" id="codex-step1-next">检查登录态并进入下一步 →</button>
            </div>
          ` : ''}
          ${state.codexStep === 2 ? `
            <div style="padding:10px 12px;border-radius:8px;border:1px solid ${isAuthed ? 'rgba(74,222,128,0.35)' : 'rgba(251,191,36,0.35)'};background:rgba(255,255,255,0.02);display:flex;flex-direction:column;gap:8px;">
              <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap;">
                <strong style="font-size:12.5px;color:${isAuthed ? '#86efac' : '#fde68a'};">
                  ${isAuthed ? `✓ Provider「${esc(state.draft.id)}」已获得 Codex OAuth 令牌` : `Provider「${esc(state.draft.id)}」尚未登录激活`}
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
          ${state.codexStep === 3 ? `
            <label class="ws-modal-field">
              <span>默认思考档位（Codex / GPT 1:1 映射，可被下方角色路由覆盖）</span>
              <select id="prov-effort" class="ws-modal-input">
                <option value="" ${!state.draft.effort ? 'selected' : ''}>（默认：按角色 / 模型默认）</option>
                <option value="off" ${state.draft.effort === 'off' ? 'selected' : ''}>off（关闭）</option>
                <option value="low" ${state.draft.effort === 'low' ? 'selected' : ''}>low</option>
                <option value="medium" ${state.draft.effort === 'medium' ? 'selected' : ''}>medium</option>
                <option value="high" ${state.draft.effort === 'high' ? 'selected' : ''}>high</option>
                <option value="xhigh" ${state.draft.effort === 'xhigh' ? 'selected' : ''}>xhigh</option>
                <option value="max" ${state.draft.effort === 'max' ? 'selected' : ''}>max（映射到 xhigh）</option>
              </select>
            </label>
            ${renderModelsEditorBlock(true)}
            ${renderHeadersBlock()}
            ${renderProbeBanner()}
            <div class="ws-modal-footer" style="margin-top:2px;justify-content:space-between;flex-wrap:wrap;gap:6px;">
              <div style="display:flex;gap:6px;align-items:center;flex-wrap:wrap;">
                <button type="button" class="subtle-btn" id="codex-step3-back">← 返回授权页</button>
                ${(state.draft.models || []).length > 0 ? `<select id="prov-probe-model" class="ws-modal-input" style="width:auto;min-width:140px;padding:4px 8px;font-size:11.5px;">${state.draft.models.map((m) => `<option value="${esc(m)}" ${(state.probeSelectedModel || state.draft.models[0]) === m ? 'selected' : ''}>${esc(m)}</option>`).join('')}</select>` : ''}
                <button type="button" class="subtle-btn" id="prov-probe-btn" ${state.probeState?.running ? 'disabled' : ''}>${state.probeState?.running ? '探针检测中…' : '最小探针验证 (Probe)'}</button>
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
              <input type="text" id="prov-id" class="ws-modal-input" placeholder="例如：rcc-anthropic / openai-prod" value="${esc(state.draft.id)}" ${isEdit ? 'readonly' : ''} required />
            </label>
            <label class="ws-modal-field">
              <span>显示名称</span>
              <input type="text" id="prov-label" class="ws-modal-input" placeholder="例如：RCC Anthropic" value="${esc(state.draft.label)}" />
            </label>
            <label class="ws-modal-field">
              <span>接口协议</span>
              <select id="prov-protocol" class="ws-modal-input">
                <option value="anthropic" ${state.draft.protocol === 'anthropic' ? 'selected' : ''}>anthropic (/v1/messages)</option>
                <option value="responses" ${state.draft.protocol !== 'anthropic' ? 'selected' : ''}>responses (/v1/responses)</option>
              </select>
            </label>
          </div>
          <div style="display:grid;grid-template-columns:1.3fr 1fr 0.8fr;gap:10px;">
            <label class="ws-modal-field">
              <span>Base URL</span>
              <input type="text" id="prov-baseurl" class="ws-modal-input" placeholder="http://127.0.0.1:4444 或 https://api.openai.com" value="${esc(state.draft.baseUrl)}" />
            </label>
            <label class="ws-modal-field">
              <span>API Key（可选，留空保持原值）</span>
              <input type="password" id="prov-apikey" class="ws-modal-input" placeholder="${state.draft.hasApiKey ? '已配置（留空不改）' : '留空免鉴权或输入 Key'}" value="${esc(state.draft.apiKey || '')}" />
            </label>
            <label class="ws-modal-field">
              <span>默认思考档位（GPT/Claude）</span>
              <select id="prov-effort" class="ws-modal-input">
                <option value="" ${!state.draft.effort ? 'selected' : ''}>（默认）</option>
                <option value="off" ${state.draft.effort === 'off' ? 'selected' : ''}>off</option>
                <option value="low" ${state.draft.effort === 'low' ? 'selected' : ''}>low</option>
                <option value="medium" ${state.draft.effort === 'medium' ? 'selected' : ''}>medium</option>
                <option value="high" ${state.draft.effort === 'high' ? 'selected' : ''}>high</option>
                <option value="xhigh" ${state.draft.effort === 'xhigh' ? 'selected' : ''}>xhigh</option>
                <option value="max" ${state.draft.effort === 'max' ? 'selected' : ''}>max</option>
              </select>
            </label>
          </div>
          ${renderHeadersBlock()}
          ${renderModelsEditorBlock(true)}
          ${renderProbeBanner()}
          <div class="ws-modal-footer" style="margin-top:2px;justify-content:space-between;flex-wrap:wrap;gap:6px;">
            <div style="display:flex;gap:6px;align-items:center;flex-wrap:wrap;">
              ${(state.draft.models || []).length > 0 ? `<select id="prov-probe-model" class="ws-modal-input" style="width:auto;min-width:140px;padding:4px 8px;font-size:11.5px;">${state.draft.models.map((m) => `<option value="${esc(m)}" ${(state.probeSelectedModel || state.draft.models[0]) === m ? 'selected' : ''}>${esc(m)}</option>`).join('')}</select>` : ''}
              <button type="button" class="subtle-btn" id="prov-probe-btn" ${state.probeState?.running ? 'disabled' : ''}>${state.probeState?.running ? '探针检测中…' : '最小探针验证 (Probe)'}</button>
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
              <input type="text" id="prov-id" class="ws-modal-input" placeholder="例如：agy-neon" value="${esc(state.draft.id)}" ${isEdit ? 'readonly' : ''} required />
            </label>
            <label class="ws-modal-field">
              <span>显示名称</span>
              <input type="text" id="prov-label" class="ws-modal-input" placeholder="例如：AGY Gemini 4" value="${esc(state.draft.label)}" />
            </label>
            <label class="ws-modal-field">
              <span>提示词与工具模式（可添加多条 AGY 配置共存）</span>
              <select id="prov-prompt-mode" class="ws-modal-input">
                <option value="humanagent" ${!state.draft.promptMode || state.draft.promptMode === 'humanagent' ? 'selected' : ''}>HumanAgent 深度客制化角色提示词 + 压缩上下文</option>
                <option value="native" ${state.draft.promptMode === 'native' ? 'selected' : ''}>AGY 原生默认提示词 + HumanAgent 内置工具桥</option>
              </select>
            </label>
            <label class="ws-modal-field">
              <span>默认推理档位</span>
              <select id="prov-effort" class="ws-modal-input">
                <option value="" ${!state.draft.effort ? 'selected' : ''}>（默认：按角色）</option>
                <option value="off" ${state.draft.effort === 'off' ? 'selected' : ''}>off</option>
                <option value="low" ${state.draft.effort === 'low' ? 'selected' : ''}>low</option>
                <option value="medium" ${state.draft.effort === 'medium' ? 'selected' : ''}>medium</option>
                <option value="high" ${state.draft.effort === 'high' ? 'selected' : ''}>high</option>
                <option value="xhigh" ${state.draft.effort === 'xhigh' ? 'selected' : ''}>xhigh</option>
                <option value="max" ${state.draft.effort === 'max' ? 'selected' : ''}>max</option>
              </select>
            </label>
          </div>
          <label class="ws-modal-field">
            <span>深度客制化提示词（可选，追加注入到该 AGY 实例的系统提示词）</span>
            <textarea id="prov-custom-system-prompt" class="ws-modal-input" rows="3" placeholder="例如：优先走最小改动路径、严格输出结构化验证证据、保持双模式共存约束…">${esc(state.draft.customSystemPrompt || '')}</textarea>
          </label>
          ${renderModelsEditorBlock(true)}
          ${renderProbeBanner()}
          <div class="ws-modal-footer" style="margin-top:2px;justify-content:space-between;flex-wrap:wrap;gap:6px;">
            <div style="display:flex;gap:6px;align-items:center;flex-wrap:wrap;">
              ${(state.draft.models || []).length > 0 ? `<select id="prov-probe-model" class="ws-modal-input" style="width:auto;min-width:140px;padding:4px 8px;font-size:11.5px;">${state.draft.models.map((m) => `<option value="${esc(m)}" ${(state.probeSelectedModel || state.draft.models[0]) === m ? 'selected' : ''}>${esc(m)}</option>`).join('')}</select>` : ''}
              <button type="button" class="subtle-btn" id="prov-probe-btn" ${state.probeState?.running ? 'disabled' : ''}>${state.probeState?.running ? '探针检测中…' : '最小探针验证 (Probe)'}</button>
            </div>
            <button type="button" class="send-btn" id="prov-save-btn">${isEdit ? '确认保存修改' : '确认添加到配置池'}</button>
          </div>
        `;
      }

      return `
        <div class="ws-modal-form" style="padding:12px;border:1px solid rgba(96,165,250,0.35);border-radius:10px;background:rgba(15,23,42,0.55);gap:10px;">
          <div style="display:flex;justify-content:space-between;align-items:center;">
            <strong style="font-size:13px;">${isEdit ? `编辑 Provider：${esc(state.editingId)}` : '添加 Provider 向导'}</strong>
            <button type="button" class="subtle-btn" id="prov-close-card" style="font-size:11px;">取消</button>
          </div>
          ${kindTabs}
          ${inner}
        </div>
      `;
    };

    const renderInlineRouteQuota = (pid) => {
      const q = state.rowQuotaMap[pid];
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
      return `<div class="prov-route-quota" style="color:${q.limitReached ? '#fca5a5' : '#86efac'};">订阅额度：${esc(parts.join(' · '))}</div>`;
    };

    const roleBuiltInEffortLabel = (slotKey) => {
      if (slotKey === 'planner' || slotKey === 'task_review' || slotKey === 'memory_review' || slotKey === 'auditor' || slotKey === 'reviewer') {
        return '默认: medium';
      }
      if (slotKey === 'worker') return '默认: high';
      return '默认';
    };

    const renderRouteRow = (slotKey, title, selectedProv, selectedModel, allowFollowDefault, slotObj = null) => {
      const effectiveProv = selectedProv || (allowFollowDefault ? state.routingDraft.defaultProvider : '');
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
      const selectedEffort = slotObj?.effort || '';
      const effortSelectHtml = allowFollowDefault && slotObj
        ? `<select class="ws-modal-input" data-route-effort="${slotKey}" title="思考强度 (Thinking Effort)，对 Codex / GPT / AGY / Claude 1:1 映射">
            <option value="" ${!selectedEffort ? 'selected' : ''}>${esc(roleBuiltInEffortLabel(slotKey))}</option>
            <option value="off" ${selectedEffort === 'off' ? 'selected' : ''}>off</option>
            <option value="low" ${selectedEffort === 'low' ? 'selected' : ''}>low</option>
            <option value="medium" ${selectedEffort === 'medium' ? 'selected' : ''}>medium</option>
            <option value="high" ${selectedEffort === 'high' ? 'selected' : ''}>high</option>
            <option value="xhigh" ${selectedEffort === 'xhigh' ? 'selected' : ''}>xhigh</option>
            <option value="max" ${selectedEffort === 'max' ? 'selected' : ''}>max</option>
          </select>`
        : '<span class="muted" style="font-size:11px;text-align:center;">按角色</span>';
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
          <div class="prov-route-fb-row">
            <span class="prov-route-fb-label">↳ 失效备用</span>
            <label class="prov-route-cell">
              <span class="prov-route-field-label">备用 Provider</span>
              <select class="ws-modal-input prov-route-select prov-route-fb-select" data-route-fb-prov="${slotKey}">${fbProvOpts}</select>
            </label>
            <label class="prov-route-cell">
              <span class="prov-route-field-label">备用模型</span>
              <select class="ws-modal-input prov-route-select prov-route-fb-select" data-route-fb-model="${slotKey}">${fbModelOpts}</select>
            </label>
            <span class="prov-route-fb-spacer"></span>
          </div>
        `;
      }
      return `
        <div class="prov-route-card">
          <div class="prov-route-main-row">
            <span class="prov-route-role-title">${esc(title)}</span>
            <label class="prov-route-cell">
              <span class="prov-route-field-label">Provider ID</span>
              <select class="ws-modal-input prov-route-select" data-route-prov="${slotKey}">${provOptions}</select>
            </label>
            <label class="prov-route-cell">
              <span class="prov-route-field-label">选用模型</span>
              <select class="ws-modal-input prov-route-select" data-route-model="${slotKey}">${modelOptions}</select>
            </label>
            <label class="prov-route-cell prov-route-effort-cell">
              <span class="prov-route-field-label">思考档位</span>
              ${effortSelectHtml}
            </label>
          </div>
          ${renderInlineRouteQuota(effectiveProv)}
          ${fbRow}
        </div>
      `;
    };

    const bodyHtml = `
      <div class="muted" style="font-size:11.5px;">配置文件真源：${esc(configPath)} · Provider 只管理连接凭据与可用模型目录，具体选用模型在下方「默认与角色路由」中配置。</div>
      ${shared.feedbackText ? `<div class="msg system" style="margin:0;padding:7px 10px;font-size:12px;">${esc(shared.feedbackText)}</div>` : ''}
      <div class="acct-section-head" style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap;">
        <span>一、Provider 配置池（${pool.length}）</span>
        ${!state.cardMode ? '<button type="button" class="send-btn" id="prov-open-add" style="font-size:11.5px;padding:4px 10px;">+ 添加 Provider</button>' : ''}
      </div>
      <div class="acct-machines-list prov-pool-list">${poolRowsHtml}</div>
      ${renderWizardCard()}
      <form id="prov-defaults-form" class="ws-modal-form prov-route-form">
        <div class="prov-route-head">
          <strong style="font-size:12.5px;">二、默认选择与子 Agent 角色路由（Provider + 模型）</strong>
          <span class="muted" style="font-size:11px;">先选 Provider ID，再从该 Provider 的模型列表选择模型</span>
        </div>
        <div class="prov-route-col-header muted">
          <span>作用域 / 角色</span>
          <span>Provider ID</span>
          <span>选用模型</span>
          <span>思考档位</span>
        </div>
        ${renderRouteRow('global', '全局默认', state.routingDraft.defaultProvider, state.routingDraft.defaultModel, false)}
        ${renderRouteRow('ceo', 'CEO 显式总控', state.routingDraft.ceo.provider, state.routingDraft.ceo.model, true, state.routingDraft.ceo)}
        ${renderRouteRow('explicit', '项目显式 Agent', state.routingDraft.explicit.provider, state.routingDraft.explicit.model, true, state.routingDraft.explicit)}
        ${renderRouteRow('implicit', '隐式编排 Agent', state.routingDraft.implicit.provider, state.routingDraft.implicit.model, true, state.routingDraft.implicit)}
        ${renderRouteRow('planner', 'Planner（框架强制）', state.routingDraft.planner.provider, state.routingDraft.planner.model, true, state.routingDraft.planner)}
        ${renderRouteRow('worker', 'Worker（框架强制）', state.routingDraft.worker.provider, state.routingDraft.worker.model, true, state.routingDraft.worker)}
        ${renderRouteRow('task_review', 'Task Review（任务审查）', state.routingDraft.task_review.provider, state.routingDraft.task_review.model, true, state.routingDraft.task_review)}
        ${renderRouteRow('memory_review', 'Memory Review（记忆审查）', state.routingDraft.memory_review.provider, state.routingDraft.memory_review.model, true, state.routingDraft.memory_review)}
        ${renderRouteRow('auditor', '深度审计 Auditor（独立模型）', state.routingDraft.auditor.provider, state.routingDraft.auditor.model, true, state.routingDraft.auditor)}
        ${renderRouteRow('patrol', '巡检 Patrol（专用模型）', state.routingDraft.patrol.provider, state.routingDraft.patrol.model, true, state.routingDraft.patrol)}
        <div class="ws-modal-footer" style="margin-top:2px;">
          <button type="submit" class="send-btn">确认保存默认路由到 config.toml</button>
        </div>
      </form>
    `;
    return { bodyHtml, data, pool };
  };
  return renderProvidersBody;
}


