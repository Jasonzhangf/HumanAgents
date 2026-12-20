/**
 * Components layer: sole owner of provider pool labels and pool list item rendering.
 * Driven by declarative PROVIDER_KIND_TABLE and PROVIDER_ROLE_SLOT_TABLE.
 */

import {
  PROVIDER_KIND_TABLE,
  PROVIDER_ROLE_SLOT_TABLE,
  IMAGE_PROTOCOL_OPTIONS,
  getProviderKindSpec,
  hydrateProviderDefaultsFromBackend,
  renderEffortOptionsHtml,
} from '../../../operators/provider-kind-table.js';

export function createPoolListRenderer(state) {
  const {
    apiClient, esc, formatDurationMs, shared,
    modelsForProvider, renderQuotaBarHtml, formatWindowLabel,
  } = state;

  return async (cachedData = null) => {
    const data = cachedData || await apiClient.getProviders().catch(() => null);
    if (data) hydrateProviderDefaultsFromBackend(data);
    const pool = Array.isArray(data?.pool) ? data.pool : [];
    const defaultProvider = data?.defaultProvider || '';
    const defaultModel = data?.defaultModel || '';
    const subDefaults = data?.subagentDefaults || {};
    const projectOverrides = data?.projectOverrides || {};
    const imageGenCfg = data?.imageGeneration || { autoDeliverToMobile: true, providerProtocols: {} };
    const projects = Array.isArray(data?.projects) ? data.projects : [];
    const resolveOverrideForScope = (sid) => {
      if (!sid || sid === 'global') return null;
      if (projectOverrides[sid]) return projectOverrides[sid];
      const pMeta = projects.find((p) => p.id === sid);
      if (pMeta?.name && projectOverrides[pMeta.name]) return projectOverrides[pMeta.name];
      const lower = String(sid).toLowerCase();
      for (const [k, v] of Object.entries(projectOverrides)) {
        if (k.toLowerCase() === lower || (pMeta?.name && k.toLowerCase() === String(pMeta.name).toLowerCase())) {
          return v;
        }
      }
      return null;
    };
    const scopeValid = state.routingScope === 'global'
      || state.routingScope === 'ceo'
      || projects.some((p) => p.id === state.routingScope)
      || Boolean(projectOverrides[state.routingScope]);
    const routingScope = (state.routingScope && scopeValid) ? state.routingScope : 'global';
    state.routingScope = routingScope;
    const isCeoScope = routingScope === 'ceo';
    const isProjectScope = routingScope !== 'global' && !isCeoScope;
    const activeProjectMeta = isProjectScope ? projects.find((p) => p.id === routingScope) : null;
    const activeProjectLabel = activeProjectMeta?.name || routingScope;
    const activeOverride = isProjectScope ? resolveOverrideForScope(routingScope) : null;
    const configPath = data?.configPath || '~/.humanagent/config.toml';
    const hasLocalCodexAuth = Boolean(data?.hasLocalCodexAuth);
    const enabledPool = pool.filter((p) => p.enabled !== false);
    const activeSection = state.activeSection === 'routing' ? 'routing' : 'pool';
    state.activeSection = activeSection;
    const routingZone = state.routingZone === 'projects' ? 'projects' : 'global';
    state.routingZone = routingZone;

    if (!state.routingDraft) {
      const srcDefaultProv = isProjectScope ? (activeOverride?.defaultProvider || '') : defaultProvider;
      const srcDefaultModel = isProjectScope ? (activeOverride?.defaultModel || '') : defaultModel;
      const srcSubMap = isProjectScope ? (activeOverride?.subagentDefaults || {}) : subDefaults;
      const draftSlots = {
        defaultProvider: srcDefaultProv,
        defaultModel: srcDefaultModel,
        imageGeneration: {
          outputDir: imageGenCfg.outputDir || '',
          autoDeliverToMobile: imageGenCfg.autoDeliverToMobile !== false,
          defaultSize: imageGenCfg.defaultSize || '',
          defaultQuality: imageGenCfg.defaultQuality || '',
          providerProtocols: { ...(imageGenCfg.providerProtocols || {}) },
        },
      };
      for (const slot of PROVIDER_ROLE_SLOT_TABLE) {
        const primary = srcSubMap[slot.key];
        const src = (primary && (primary.provider || primary.model || primary.effort || primary.fallbackProvider || primary.failoverStrategy))
          ? primary
          : (slot.fallbackKey ? srcSubMap[slot.fallbackKey] : null);
        const rawFbProv = src?.fallbackProvider || '';
        const rawStrategy = src?.failoverStrategy
          ? String(src.failoverStrategy).trim().toLowerCase()
          : (rawFbProv ? 'on_failure' : (isProjectScope ? 'disabled' : 'on_failure'));
        draftSlots[slot.key] = {
          provider: src?.provider || '',
          model: src?.model || '',
          effort: src?.effort || '',
          fallbackProvider: rawFbProv,
          fallbackModel: src?.fallbackModel || '',
          failoverStrategy: rawStrategy === 'none' ? 'disabled' : rawStrategy,
        };
      }
      state.routingDraft = draftSlots;
    }

    const poolRowsHtml = pool.length > 0
      ? pool.map((p) => {
          const spec = getProviderKindSpec(p.kind);
          const oauth = p.oauthStatus || null;
          const mList = modelsForProvider.call(state, pool, p.id);
          const oauthBadge = spec.supportsOAuth
            ? (oauth?.authorized
              ? `<span class="subtle-btn" style="font-size:10px;padding:0 5px;color:${oauth.expired ? '#fbbf24' : '#4ade80'};">${oauth.expired ? '令牌待刷新' : 'OAuth 已授权'}</span>`
              : '<span class="subtle-btn" style="font-size:10px;padding:0 5px;color:#f87171;">未授权</span>')
            : '';
          const supportsQuota = spec.supportsQuota(p);
          const details = spec.formatDetails(p, mList.length);
          const rowProbe = state.rowProbeResults[p.id] || null;
          const rowDiscBusy = Boolean(state.rowDiscoverBusy?.[p.id]);
          const rowDiscRes = state.rowDiscoverResults?.[p.id] || null;
          const rowDiscHtml = rowDiscRes
            ? (rowDiscRes.ok
              ? `<div style="margin-top:6px;padding:4px 8px;border-radius:6px;font-size:11px;background:rgba(59,130,246,0.12);border:1px solid rgba(59,130,246,0.35);color:#93c5fd;">✓ 已拉取并保存 ${esc(rowDiscRes.count)} 个支持模型${rowDiscRes.source ? `（${esc(rowDiscRes.source)}）` : ''}</div>`
              : `<div style="margin-top:6px;padding:4px 8px;border-radius:6px;font-size:11px;background:rgba(239,68,68,0.12);border:1px solid rgba(248,113,113,0.4);color:#fca5a5;word-break:break-all;">✗ 拉取模型失败：${esc(rowDiscRes.error || '未知错误')}</div>`)
            : '';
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
          return `<div class="acct-machine-row prov-pool-row">
            <div class="prov-pool-row-head">
              <div style="flex:1;min-width:0;">
                <div class="acct-machine-main" style="gap:6px;flex-wrap:wrap;">
                  <span class="acct-dot ${p.enabled !== false ? 'ok' : 'off'}"></span>
                  <code style="font-size:11.5px;padding:1px 6px;border-radius:4px;background:rgba(255,255,255,0.08);">${esc(p.id)}</code>
                  <strong>${esc(p.label || p.id)}</strong>
                  <span class="subtle-btn" style="font-size:10px;padding:0 5px;">${esc(spec.label)}</span>
                  ${oauthBadge}
                  ${defaultProvider === p.id ? '<span class="subtle-btn" style="font-size:10px;padding:0 5px;color:#4ade80;">默认</span>' : ''}
                </div>
                <div class="muted" style="font-size:11px;margin-top:3px;word-break:break-all;">${esc(details)}</div>
              </div>
              <span class="prov-pool-actions">
                ${supportsQuota ? `<button type="button" class="subtle-btn" data-prov-row-quota="${esc(p.id)}" ${state.rowQuotaMap[p.id]?.loading ? 'disabled' : ''}>刷新额度</button>` : ''}
                ${probeModelSelectHtml}
                <button type="button" class="subtle-btn" data-prov-row-probe="${esc(p.id)}" ${rowProbe?.running ? 'disabled' : ''}>${rowProbe?.running ? '验证中…' : '验证探针'}</button>
                <button type="button" class="subtle-btn" data-prov-row-discover="${esc(p.id)}" ${rowDiscBusy || state.discoverAllBusy ? 'disabled' : ''}>${rowDiscBusy ? '拉取中…' : '拉取模型'}</button>
                <button type="button" class="subtle-btn" data-prov-edit="${esc(p.id)}">编辑</button>
                <button type="button" class="subtle-btn" data-prov-toggle="${esc(p.id)}">${p.enabled !== false ? '停用' : '启用'}</button>
                <button type="button" class="subtle-btn danger-btn" data-prov-delete="${esc(p.id)}">移除</button>
              </span>
            </div>
            <div data-prov-quota-box="${esc(p.id)}">${supportsQuota ? renderQuotaBarHtml.call(state, state.rowQuotaMap[p.id]) : ''}</div>
            ${rowDiscHtml}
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

    const renderModelsEditorBlock = () => {
      const models = Array.isArray(state.draft?.models) ? state.draft.models : [];
      const chipsHtml = models.length > 0
        ? models.map((m) => `<span style="display:inline-flex;align-items:center;gap:4px;padding:2px 8px;border-radius:999px;background:rgba(255,255,255,0.08);font-size:11.5px;"><span>${esc(m)}</span><button type="button" data-prov-remove-model="${esc(m)}" style="background:none;border:none;color:#94a3b8;cursor:pointer;padding:0 2px;font-size:12px;">×</button></span>`).join('')
        : '<span class="muted" style="font-size:11.5px;">暂无模型，请点击右侧「拉取模型列表」或手动添加。</span>';
      return `<div style="display:flex;flex-direction:column;gap:6px;padding:9px 10px;border:1px solid rgba(255,255,255,0.08);border-radius:8px;background:rgba(255,255,255,0.02);">
        <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap;">
          <span style="font-size:12px;font-weight:600;">可用模型列表（${models.length}）<span class="muted" style="font-weight:400;font-size:11px;"> · 仅声明该 Provider 支持的模型，具体选用在下方默认路由中指定</span></span>
          <button type="button" class="subtle-btn" id="prov-discover-btn" ${state.discoverBusy ? 'disabled' : ''} style="font-size:11px;padding:3px 9px;">${state.discoverBusy ? '拉取中…' : '拉取模型列表'}</button>
        </div>
        ${state.discoverNote ? `<div style="font-size:11.5px;color:#93c5fd;">${esc(state.discoverNote)}</div>` : ''}
        <div style="display:flex;flex-wrap:wrap;gap:6px;">${chipsHtml}</div>
        <div style="display:flex;gap:6px;">
          <input type="text" id="prov-add-model-input" class="ws-modal-input" placeholder="手动输入模型 ID，如 gpt-5.4 / claude-sonnet-4-6" style="flex:1;" />
          <button type="button" class="subtle-btn" id="prov-add-model-btn" style="font-size:11.5px;padding:4px 10px;">+ 添加模型</button>
        </div>
      </div>`;
    };

    const renderHeadersBlock = () => {
      const rows = Array.isArray(state.draft?.headers) ? state.draft.headers : [];
      return `<div style="display:flex;flex-direction:column;gap:6px;padding:8px 10px;border:1px solid rgba(255,255,255,0.08);border-radius:8px;">
        <div style="display:flex;justify-content:space-between;align-items:center;">
          <button type="button" class="subtle-btn" id="prov-toggle-headers" style="font-size:11.5px;padding:2px 8px;">${state.showHeaders ? '▾ 收起自定义请求头 (Headers)' : `▸ 自定义请求头 Headers（${rows.length}）`}</button>
          ${state.showHeaders ? '<button type="button" class="subtle-btn" id="prov-add-header-btn" style="font-size:11px;padding:2px 8px;">+ 添加 Header</button>' : ''}
        </div>
        ${state.showHeaders ? `<div style="display:flex;flex-direction:column;gap:6px;">${rows.length === 0 ? '<div class="muted" style="font-size:11px;">暂无自定义 Header（例如网关路由头 X-Tenant-Id / HTTP-Referer）。</div>' : rows.map((h, idx) => `<div style="display:grid;grid-template-columns:1fr 1.4fr auto;gap:6px;align-items:center;"><input type="text" class="ws-modal-input" data-hdr-k="${idx}" placeholder="Header Key" value="${esc(h.k || '')}" /><input type="text" class="ws-modal-input" data-hdr-v="${idx}" placeholder="Header Value" value="${esc(h.v || '')}" /><button type="button" class="subtle-btn danger-btn" data-hdr-del="${idx}" style="font-size:11px;padding:4px 8px;">删除</button></div>`).join('')}</div>` : ''}
      </div>`;
    };

    const renderInlineFeedback = (fb) => {
      if (!fb || !fb.text) return '';
      const palette = fb.kind === 'err'
        ? 'background:rgba(239,68,68,0.12);border:1px solid rgba(248,113,113,0.45);color:#fca5a5;'
        : (fb.kind === 'warn'
          ? 'background:rgba(245,158,11,0.12);border:1px solid rgba(251,191,36,0.45);color:#fde68a;'
          : (fb.kind === 'info'
            ? 'background:rgba(59,130,246,0.12);border:1px solid rgba(59,130,246,0.38);color:#93c5fd;'
            : 'background:rgba(34,197,94,0.12);border:1px solid rgba(74,222,128,0.45);color:#86efac;'));
      return `<div data-prov-inline-feedback="1" style="margin:2px 0;padding:7px 10px;border-radius:6px;font-size:12px;word-break:break-word;${palette}">${esc(fb.text)}</div>`;
    };

    const renderProbeSaveFooter = (isEdit, backBtnHtml = '') => {
      const models = state.draft?.models || [];
      return `${renderInlineFeedback(state.saveFeedback)}<div class="ws-modal-footer" style="margin-top:2px;justify-content:space-between;flex-wrap:wrap;gap:6px;">
        <div style="display:flex;gap:6px;align-items:center;flex-wrap:wrap;">
          ${backBtnHtml}
          ${models.length > 0 ? `<select id="prov-probe-model" class="ws-modal-input" style="width:auto;min-width:140px;padding:4px 8px;font-size:11.5px;">${models.map((m) => `<option value="${esc(m)}" ${(state.probeSelectedModel || models[0]) === m ? 'selected' : ''}>${esc(m)}</option>`).join('')}</select>` : ''}
          <button type="button" class="subtle-btn" id="prov-probe-btn" ${state.probeState?.running || state.saveBusy ? 'disabled' : ''}>${state.probeState?.running ? '探针检测中…' : '最小探针验证 (Probe)'}</button>
        </div>
        <button type="button" class="send-btn" id="prov-save-btn" ${state.saveBusy ? 'disabled' : ''}>${state.saveBusy ? '保存中…' : (isEdit ? '确认保存修改' : '确认添加到配置池')}</button>
      </div>`;
    };

    const renderWizardCard = () => {
      if (!state.cardMode || !state.draft) return '';
      const isEdit = state.cardMode === 'edit';
      const spec = getProviderKindSpec(state.draft.kind);
      const kindTabs = isEdit ? '' : `<div style="display:flex;gap:6px;flex-wrap:wrap;">${
        Object.values(PROVIDER_KIND_TABLE).map((kSpec) => (
          `<button type="button" class="subtle-btn ${spec.kind === kSpec.kind ? 'active-approve' : ''}" data-wiz-kind="${kSpec.kind}" style="font-size:11.5px;padding:4px 10px;">${esc(kSpec.wizardTabLabel)}</button>`
        )).join('')
      }</div>`;

      let inner = '';
      if (spec.kind === 'codex-oauth') {
        const liveEntry = pool.find((x) => x.id === state.draft.id);
        const auth = state.codexAuthState || liveEntry?.oauthStatus || null;
        const isAuthed = Boolean(auth?.authorized);
        const stepBadge = (n, title) => `<span style="font-size:11.5px;padding:3px 9px;border-radius:999px;${state.codexStep === n ? 'background:rgba(59,130,246,0.25);color:#93c5fd;border:1px solid rgba(59,130,246,0.45);' : (state.codexStep > n ? 'background:rgba(34,197,94,0.16);color:#86efac;' : 'background:rgba(255,255,255,0.05);color:#94a3b8;')}">${n}. ${title}</span>`;
        inner = `
          <div style="display:flex;gap:8px;flex-wrap:wrap;align-items:center;">
            ${stepBadge(1, '设置唯一 ID')}<span class="muted">→</span>${stepBadge(2, 'OAuth 登录激活')}<span class="muted">→</span>${stepBadge(3, '模型目录与探针确认')}
          </div>
          ${state.codexStep === 1 ? `
            <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px;">
              <label class="ws-modal-field"><span>唯一 Provider ID</span><input type="text" id="prov-id" class="ws-modal-input" placeholder="例如：codex-oauth" value="${esc(state.draft.id)}" ${isEdit ? 'readonly' : ''} required /></label>
              <label class="ws-modal-field"><span>显示名称</span><input type="text" id="prov-label" class="ws-modal-input" placeholder="例如：Codex OAuth 主订阅" value="${esc(state.draft.label)}" /></label>
            </div>
            <label class="ws-modal-field"><span>Codex Responses Base URL（默认官方地址）</span><input type="text" id="prov-baseurl" class="ws-modal-input" value="${esc(state.draft.baseUrl || 'https://chatgpt.com/backend-api')}" /></label>
            <div class="ws-modal-footer" style="margin-top:2px;"><button type="button" class="send-btn" id="codex-step1-next">检查登录态并进入下一步 →</button></div>
          ` : ''}
          ${state.codexStep === 2 ? `
            <div style="padding:10px 12px;border-radius:8px;border:1px solid ${isAuthed ? 'rgba(74,222,128,0.35)' : 'rgba(251,191,36,0.35)'};background:rgba(255,255,255,0.02);display:flex;flex-direction:column;gap:8px;">
              <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap;">
                <strong style="font-size:12.5px;color:${isAuthed ? '#86efac' : '#fde68a'};">${isAuthed ? `✓ Provider「${esc(state.draft.id)}」已获得 Codex OAuth 令牌` : `Provider「${esc(state.draft.id)}」尚未登录激活`}</strong>
                ${isAuthed ? `<span class="muted" style="font-size:11px;">${esc(auth.email || auth.accountId || '已授权')}</span>` : ''}
              </div>
              <div class="muted" style="font-size:11.5px;">${isAuthed ? '令牌已安全保存在 ~/.humanagent/oauth/（0600 权限），到期前自动刷新。可直接进入下一步拉取模型列表并做最小探针验证。' : '请通过下方 OpenAI OAuth 登录获取订阅令牌（本地回调端口 1455），或一键导入本机 ~/.codex/auth.json 登录态。'}</div>
              <div style="display:flex;gap:8px;flex-wrap:wrap;">
                <button type="button" class="send-btn" id="codex-oauth-browser-btn">${isAuthed ? '重新浏览器 OAuth 登录' : '启动浏览器 OAuth 登录'}</button>
                ${hasLocalCodexAuth ? '<button type="button" class="subtle-btn" id="codex-oauth-import-btn" style="padding:6px 12px;">一键导入本机 ~/.codex 登录态</button>' : ''}
                ${isAuthed ? '<button type="button" class="subtle-btn danger-btn" id="codex-oauth-revoke-btn" style="padding:6px 10px;">撤销本地令牌</button>' : ''}
              </div>
            </div>
            <div class="ws-modal-footer" style="margin-top:2px;justify-content:space-between;">
              <button type="button" class="subtle-btn" id="codex-step2-back">← 上一步</button>
              <button type="button" class="send-btn" id="codex-step2-next" ${isAuthed ? '' : 'disabled'}>下一步：获取模型列表 →</button>
            </div>
          ` : ''}
          ${state.codexStep === 3 ? `
            <label class="ws-modal-field"><span>默认思考档位（Codex / GPT 1:1 映射，可被下方角色路由覆盖）</span><select id="prov-effort" class="ws-modal-input">${renderEffortOptionsHtml(esc, state.draft.effort, '（默认：按角色 / 模型默认）', true)}</select></label>
            ${renderModelsEditorBlock()}${renderHeadersBlock()}${renderProbeBanner()}
            ${renderProbeSaveFooter(isEdit, '<button type="button" class="subtle-btn" id="codex-step3-back">← 返回授权页</button>')}
          ` : ''}
        `;
      } else if (spec.kind === 'http') {
        inner = `
          <div style="display:grid;grid-template-columns:1fr 1fr 1fr;gap:10px;">
            <label class="ws-modal-field"><span>唯一 Provider ID</span><input type="text" id="prov-id" class="ws-modal-input" placeholder="例如：rcc-anthropic / openai-prod" value="${esc(state.draft.id)}" ${isEdit ? 'readonly' : ''} required /></label>
            <label class="ws-modal-field"><span>显示名称</span><input type="text" id="prov-label" class="ws-modal-input" placeholder="例如：RCC Anthropic" value="${esc(state.draft.label)}" /></label>
            <label class="ws-modal-field"><span>接口协议</span><select id="prov-protocol" class="ws-modal-input"><option value="anthropic" ${state.draft.protocol === 'anthropic' ? 'selected' : ''}>anthropic (/v1/messages)</option><option value="responses" ${state.draft.protocol !== 'anthropic' && state.draft.protocol !== 'openai-chat' ? 'selected' : ''}>responses (/v1/responses)</option><option value="openai-chat" ${state.draft.protocol === 'openai-chat' ? 'selected' : ''}>openai-chat (/v1/chat/completions)</option></select></label>
          </div>
          <div style="display:grid;grid-template-columns:1.3fr 1fr 0.8fr;gap:10px;">
            <label class="ws-modal-field"><span>Base URL</span><input type="text" id="prov-baseurl" class="ws-modal-input" placeholder="http://127.0.0.1:4444 或 https://api.openai.com" value="${esc(state.draft.baseUrl)}" /></label>
            <label class="ws-modal-field"><span>API Key（可选，留空保持原值）</span><input type="password" id="prov-apikey" class="ws-modal-input" placeholder="${state.draft.hasApiKey ? '已配置（留空不改）' : '留空免鉴权或输入 Key'}" value="${esc(state.draft.apiKey || '')}" /></label>
            <label class="ws-modal-field"><span>默认思考档位（GPT/Claude）</span><select id="prov-effort" class="ws-modal-input">${renderEffortOptionsHtml(esc, state.draft.effort, '（默认）')}</select></label>
          </div>
          ${renderHeadersBlock()}${renderModelsEditorBlock()}${renderProbeBanner()}${renderProbeSaveFooter(isEdit)}
        `;
      } else if (spec.kind === 'pi') {
        inner = `
          <div class="muted" style="font-size:12px;">支持 HumanAgent 逐轮 Checkpoint 控制模式（通过 RPC + step-controller 扩展按 HumanAgent 阈值折叠/轮转 Checkpoint 与沙箱拦截）或 Pi 原生直接执行模式 + 内置工具桥。</div>
          <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px;">
            <label class="ws-modal-field"><span>唯一 Provider ID</span><input type="text" id="prov-id" class="ws-modal-input" placeholder="例如：pi-humanagent / pi-native" value="${esc(state.draft.id)}" ${isEdit ? 'readonly' : ''} required /></label>
            <label class="ws-modal-field"><span>显示名称</span><input type="text" id="prov-label" class="ws-modal-input" placeholder="例如：Pi Checkpoint 子代理" value="${esc(state.draft.label)}" /></label>
            <label class="ws-modal-field"><span>提示词与控制模式（可添加多条 Pi 配置共存）</span><select id="prov-prompt-mode" class="ws-modal-input"><option value="humanagent" ${!state.draft.promptMode || state.draft.promptMode === 'humanagent' ? 'selected' : ''}>HumanAgent 逐轮 Checkpoint 控制模式（RPC + 压缩/安全护栏/内核工具）</option><option value="native" ${state.draft.promptMode === 'native' ? 'selected' : ''}>Pi 原生直接执行模式 + HumanAgent 内置工具桥</option></select></label>
            <label class="ws-modal-field"><span>默认思考档位</span><select id="prov-effort" class="ws-modal-input">${renderEffortOptionsHtml(esc, state.draft.effort, '（默认：按角色）')}</select></label>
          </div>
          <label class="ws-modal-field"><span>深度客制化提示词（可选，追加注入到该 Pi 实例的系统提示词）</span><textarea id="prov-custom-system-prompt" class="ws-modal-input" rows="3" placeholder="例如：优先走最小改动路径、严格输出结构化验证证据、保持双模式共存约束…">${esc(state.draft.customSystemPrompt || '')}</textarea></label>
          ${renderModelsEditorBlock()}${renderProbeBanner()}${renderProbeSaveFooter(isEdit)}
        `;
      } else {
        inner = `
          <div class="muted" style="font-size:12px;">每轮 Live Run 启动独立 AGY 会话（结束后由 HumanAgent 压缩 Checkpoint 并丢弃旧上下文）；支持切换 HumanAgent 角色提示词或 AGY 默认提示词 + 内置编排工具桥。</div>
          <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px;">
            <label class="ws-modal-field"><span>唯一 Provider ID</span><input type="text" id="prov-id" class="ws-modal-input" placeholder="例如：agy-neon" value="${esc(state.draft.id)}" ${isEdit ? 'readonly' : ''} required /></label>
            <label class="ws-modal-field"><span>显示名称</span><input type="text" id="prov-label" class="ws-modal-input" placeholder="例如：AGY Gemini 4" value="${esc(state.draft.label)}" /></label>
            <label class="ws-modal-field"><span>提示词与工具模式（可添加多条 AGY 配置共存）</span><select id="prov-prompt-mode" class="ws-modal-input"><option value="humanagent" ${!state.draft.promptMode || state.draft.promptMode === 'humanagent' ? 'selected' : ''}>HumanAgent 深度客制化角色提示词 + 压缩上下文</option><option value="native" ${state.draft.promptMode === 'native' ? 'selected' : ''}>AGY 原生默认提示词 + HumanAgent 内置工具桥</option></select></label>
            <label class="ws-modal-field"><span>默认推理档位</span><select id="prov-effort" class="ws-modal-input">${renderEffortOptionsHtml(esc, state.draft.effort, '（默认：按角色）')}</select></label>
          </div>
          <label class="ws-modal-field"><span>深度客制化提示词（可选，追加注入到该 AGY 实例的系统提示词）</span><textarea id="prov-custom-system-prompt" class="ws-modal-input" rows="3" placeholder="例如：优先走最小改动路径、严格输出结构化验证证据、保持双模式共存约束…">${esc(state.draft.customSystemPrompt || '')}</textarea></label>
          ${renderModelsEditorBlock()}${renderProbeBanner()}${renderProbeSaveFooter(isEdit)}
        `;
      }

      return `<div class="ws-modal-form" style="padding:12px;border:1px solid rgba(96,165,250,0.35);border-radius:10px;background:rgba(15,23,42,0.55);gap:10px;">
        <div style="display:flex;justify-content:space-between;align-items:center;">
          <strong style="font-size:13px;">${isEdit ? `编辑 Provider：${esc(state.editingId)}` : '添加 Provider 向导'}</strong>
          <button type="button" class="subtle-btn" id="prov-close-card" style="font-size:11px;">取消</button>
        </div>
        ${kindTabs}${inner}
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px;">
          <label class="ws-modal-field"><span>首响应超时（秒）</span><input type="number" id="prov-first-response-timeout-seconds" class="ws-modal-input" min="0" step="1" required value="${Number.isSafeInteger(state.draft.firstResponseTimeoutMs) && state.draft.firstResponseTimeoutMs >= 0 ? esc(state.draft.firstResponseTimeoutMs / 1000) : ''}" /><small class="muted">0 表示关闭计时，适用于本地模型。</small></label>
          <label class="ws-modal-field"><span>最大输出 Token（maxTokens）</span><input type="number" id="prov-max-tokens" class="ws-modal-input" min="1" step="1024" required value="${Number.isFinite(Number(state.draft.maxTokens)) && Number(state.draft.maxTokens) > 0 ? esc(Math.round(Number(state.draft.maxTokens))) : '32768'}" /><small class="muted">系统默认 32768（32k），可按 Provider 单独调整。</small></label>
        </div>
      </div>`;
    };

    const renderInlineRouteQuota = (pid) => {
      const q = state.rowQuotaMap[pid];
      if (!q?.supported) return '';
      const w = (typeof q.secondaryWindow?.usedPercent === 'number' ? q.secondaryWindow : null)
        || (typeof q.primaryWindow?.usedPercent === 'number' ? q.primaryWindow : null);
      const parts = [];
      if (q.planType) parts.push(String(q.planType).toUpperCase());
      if (w) parts.push(`${formatWindowLabel(w.windowSeconds)}剩余 ${Math.max(0, Math.min(100, Math.round(100 - w.usedPercent)))}%`);
      if (q.credits?.hasCredits && q.credits?.balance) {
        const num = Number(q.credits.balance);
        if (Number.isFinite(num)) parts.push(`Credits ${num >= 1000 ? `${(num / 1000).toFixed(1)}K` : num.toFixed(0)}`);
      }
      return parts.length > 0
        ? `<div class="prov-route-quota" style="color:${q.limitReached ? '#fca5a5' : '#86efac'};">订阅额度：${esc(parts.join(' · '))}</div>`
        : '';
    };

    const renderModelOpts = (models, selected, emptyTxt) => [
      `<option value="">${models.length > 0 ? `（默认：${esc(models[0])}）` : emptyTxt}</option>`,
      ...models.map((m) => `<option value="${esc(m)}" ${selected === m ? 'selected' : ''}>${esc(m)}</option>`),
      ...(selected && !models.includes(selected) ? [`<option value="${esc(selected)}" selected>${esc(selected)} (自定义)</option>`] : []),
    ].join('');

    const renderRouteRow = (slotKey, title, selectedProv, selectedModel, allowFollowDefault, slotObj = null, builtInEffort = '默认', allowEmptyProv = allowFollowDefault) => {
      const provFallbackChain = selectedProv
        || (allowFollowDefault ? state.routingDraft.defaultProvider : '')
        || (isProjectScope ? defaultProvider : '');
      const effectiveProv = provFallbackChain;
      const availModels = modelsForProvider.call(state, pool, effectiveProv);
      const blankLabel = isProjectScope ? '（继承全局默认）' : '（跟随全局默认）';
      const provOptions = [
        ...(allowEmptyProv ? [`<option value="">${blankLabel}</option>`] : []),
        ...enabledPool.map((p) => `<option value="${esc(p.id)}" ${selectedProv === p.id ? 'selected' : ''}>[${esc(p.id)}] ${esc(p.label || p.id)}</option>`),
      ].join('');
      const effortSelectHtml = allowFollowDefault && slotObj
        ? `<select class="ws-modal-input" data-route-effort="${slotKey}" title="思考强度 (Thinking Effort)，对 Codex / GPT / AGY / Claude 1:1 映射">${renderEffortOptionsHtml(esc, slotObj.effort || '', builtInEffort)}</select>`
        : '<span class="muted" style="font-size:11px;text-align:center;">按角色</span>';
      const fbRow = allowFollowDefault && slotObj ? (() => {
        const fbProv = slotObj.fallbackProvider || '';
        const fbStrat = (slotObj.failoverStrategy === 'disabled' || slotObj.failoverStrategy === 'none') ? 'disabled' : 'on_failure';
        const isDisabled = fbStrat === 'disabled';
        const fbModels = modelsForProvider.call(state, pool, fbProv);
        const fbProvOpts = ['<option value="">（无备用）</option>', ...enabledPool.map((p) => `<option value="${esc(p.id)}" ${fbProv === p.id ? 'selected' : ''}>[${esc(p.id)}] ${esc(p.label || p.id)}</option>`)].join('');
        return `<div class="prov-route-fb-row">
          <span class="prov-route-fb-label">↳ 回退策略</span>
          <label class="prov-route-cell"><span class="prov-route-field-label">失败回退</span><select class="ws-modal-input prov-route-select prov-route-fb-select" data-route-fb-strategy="${slotKey}"><option value="disabled" ${isDisabled ? 'selected' : ''}>禁止回退（报错即停）</option><option value="on_failure" ${!isDisabled ? 'selected' : ''}>失败时回退备用</option></select></label>
          <label class="prov-route-cell"><span class="prov-route-field-label">备用 Provider</span><select class="ws-modal-input prov-route-select prov-route-fb-select" data-route-fb-prov="${slotKey}" ${isDisabled ? 'disabled' : ''}>${fbProvOpts}</select></label>
          <label class="prov-route-cell"><span class="prov-route-field-label">备用模型</span><select class="ws-modal-input prov-route-select prov-route-fb-select" data-route-fb-model="${slotKey}" ${isDisabled ? 'disabled' : ''}>${renderModelOpts(fbModels, slotObj.fallbackModel || '', '（自动）')}</select></label>
        </div>`;
      })() : '';
      return `<div class="prov-route-card">
        <div class="prov-route-main-row">
          <span class="prov-route-role-title">${esc(title)}</span>
          <label class="prov-route-cell"><span class="prov-route-field-label">Provider ID</span><select class="ws-modal-input prov-route-select" data-route-prov="${slotKey}">${provOptions}</select></label>
          <label class="prov-route-cell"><span class="prov-route-field-label">选用模型</span><select class="ws-modal-input prov-route-select" data-route-model="${slotKey}">${renderModelOpts(availModels, selectedModel, isProjectScope ? '（继承全局/默认）' : '（跟随默认）')}</select></label>
          <label class="prov-route-cell prov-route-effort-cell"><span class="prov-route-field-label">思考档位</span>${effortSelectHtml}</label>
        </div>
        ${renderInlineRouteQuota(effectiveProv)}${fbRow}
      </div>`;
    };

    const globalRoleSlots = PROVIDER_ROLE_SLOT_TABLE.filter((s) => s.key !== 'ceo');
    const roleRowsHtml = (isProjectScope ? PROVIDER_ROLE_SLOT_TABLE.filter((s) => s.key !== 'ceo') : globalRoleSlots).map((slot) => {
      const slotObj = state.routingDraft[slot.key];
      return renderRouteRow(slot.key, slot.title, slotObj.provider, slotObj.model, true, slotObj, slot.builtInEffort, true);
    }).join('');

    const ceoSlotMeta = PROVIDER_ROLE_SLOT_TABLE.find((s) => s.key === 'ceo') || { key: 'ceo', title: 'CEO 交互总控', builtInEffort: '默认' };
    const ceoDraftObj = state.routingDraft.ceo || { provider: '', model: '', effort: '', fallbackProvider: '', fallbackModel: '', failoverStrategy: 'on_failure' };
    const ceoEffectiveCfg = subDefaults.ceo || {};
    const formatFallbackBadge = (cfg, isOverridden = false) => {
      const strat = String(cfg?.failoverStrategy || '').trim().toLowerCase();
      if (strat === 'disabled' || strat === 'none') {
        return '<span class="prov-zone-badge is-disabled">禁止回退</span>';
      }
      if (cfg?.fallbackProvider) {
        return `<span class="prov-zone-badge is-fallback">备用：${esc(cfg.fallbackProvider)}${cfg.fallbackModel ? ` / ${esc(cfg.fallbackModel)}` : ''}</span>`;
      }
      if (isOverridden) {
        return '<span class="prov-zone-badge is-disabled">禁止回退（已覆盖）</span>';
      }
      return '<span class="prov-zone-badge is-inherit">无备用</span>';
    };

    const projectEntries = (() => {
      const seenKeys = new Set();
      const rows = projects.map((p) => {
        const ov = resolveOverrideForScope(p.id);
        if (ov) {
          seenKeys.add(p.id);
          if (p.name) seenKeys.add(p.name);
        }
        return {
          id: p.id,
          label: p.name || p.id,
          override: ov,
          isOrphan: false,
        };
      });
      for (const [k, v] of Object.entries(projectOverrides)) {
        const lower = k.toLowerCase();
        const alreadyCovered = rows.some((r) => r.id.toLowerCase() === lower || r.label.toLowerCase() === lower) || seenKeys.has(k);
        if (!alreadyCovered && v) {
          rows.push({
            id: k,
            label: k,
            override: v,
            isOrphan: true,
          });
        }
      }
      return rows;
    })();
    const overriddenCount = projectEntries.filter((e) => Boolean(e.override)).length;

    const saveRoutingBtnLabel = state.routingSaveBusy
      ? '保存中…'
      : (isCeoScope
        ? '确认保存 CEO 路由到 config.toml'
        : (isProjectScope
          ? `确认保存项目「${activeProjectLabel}」覆盖路由到 config.toml`
          : '确认保存全局默认路由到 config.toml'));

    const imageGenSettingsHtml = (routingZone === 'global' && !isProjectScope && !isCeoScope)
      ? (() => {
          const ig = state.routingDraft.imageGeneration || {};
          const protoMap = ig.providerProtocols || {};
          const protoRows = pool.map((p) => {
            const cur = protoMap[p.id] || 'auto';
            const opts = IMAGE_PROTOCOL_OPTIONS.map((o) => `<option value="${esc(o.value)}" ${cur === o.value ? 'selected' : ''}>${esc(o.label)}</option>`).join('');
            return `<label class="prov-route-cell" style="min-width:190px;"><span class="prov-route-field-label">${esc(p.id)}</span><select class="ws-modal-input prov-route-select" data-imggen-proto="${esc(p.id)}">${opts}</select></label>`;
          }).join('');
          return `<div class="prov-route-card" style="display:flex;flex-direction:column;gap:8px;margin-top:4px;">
            <strong style="font-size:12px;">生图存储、手机自动推送与协议覆盖</strong>
            <div style="display:grid;grid-template-columns:1.6fr 0.7fr 0.7fr;gap:8px;align-items:end;flex-wrap:wrap;">
              <label class="prov-route-cell"><span class="prov-route-field-label">默认保存目录（留空为 ~/Downloads/humanagent-images）</span><input type="text" class="ws-modal-input" id="imggen-output-dir" value="${esc(ig.outputDir || '')}" placeholder="~/Downloads/humanagent-images" /></label>
              <label class="prov-route-cell"><span class="prov-route-field-label">默认尺寸</span><input type="text" class="ws-modal-input" id="imggen-default-size" value="${esc(ig.defaultSize || '')}" placeholder="auto / 1024x1024" /></label>
              <label class="prov-route-cell"><span class="prov-route-field-label">默认质量</span><select class="ws-modal-input" id="imggen-default-quality"><option value="" ${!ig.defaultQuality ? 'selected' : ''}>默认</option><option value="low" ${ig.defaultQuality === 'low' ? 'selected' : ''}>low</option><option value="medium" ${ig.defaultQuality === 'medium' ? 'selected' : ''}>medium</option><option value="high" ${ig.defaultQuality === 'high' ? 'selected' : ''}>high</option><option value="auto" ${ig.defaultQuality === 'auto' ? 'selected' : ''}>auto</option></select></label>
            </div>
            <label style="display:inline-flex;align-items:center;gap:6px;font-size:11.5px;cursor:pointer;">
              <input type="checkbox" id="imggen-auto-deliver" ${ig.autoDeliverToMobile !== false ? 'checked' : ''} />
              <span>生成图片后默认通过 ZTerm 自动推送到手机并在移动端展示</span>
            </label>
            ${protoRows ? `<div style="display:flex;flex-wrap:wrap;gap:8px;">${protoRows}</div>` : ''}
          </div>`;
        })()
      : '';

    const sectionTabsHtml = `<div class="prov-top-tabs" role="tablist" aria-label="Provider 设置分区">
      <button type="button" role="tab" aria-selected="${activeSection === 'pool'}" class="prov-top-tab ${activeSection === 'pool' ? 'is-active' : ''}" data-prov-section="pool">Provider 池（${pool.length}）</button>
      <button type="button" role="tab" aria-selected="${activeSection === 'routing'}" class="prov-top-tab ${activeSection === 'routing' ? 'is-active' : ''}" data-prov-section="routing">路由配置${overriddenCount > 0 ? ` · ${overriddenCount} 个项目覆盖` : ''}</button>
    </div>`;

    const poolSectionHtml = `
      <div class="acct-section-head" style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap;">
        <span>Provider 连接池（仅管理凭据、地址与可用模型目录）</span>
        <span style="display:inline-flex;gap:6px;flex-wrap:wrap;align-items:center;">
          ${pool.length > 0 ? `<button type="button" class="subtle-btn" id="prov-discover-all-btn" ${state.discoverAllBusy ? 'disabled' : ''} style="font-size:11.5px;padding:4px 10px;">${state.discoverAllBusy ? '拉取中…' : '拉取全部模型'}</button>` : ''}
          ${!state.cardMode ? '<button type="button" class="send-btn" id="prov-open-add" style="font-size:11.5px;padding:4px 10px;">+ 添加 Provider</button>' : ''}
        </span>
      </div>
      <div class="acct-machines-list prov-pool-list">${poolRowsHtml}</div>
      ${renderWizardCard()}
    `;

    const routingSubTabsHtml = `<div class="prov-zone-tabs" role="tablist" aria-label="路由分区">
      <button type="button" role="tab" aria-selected="${routingZone === 'global'}" class="prov-zone-tab ${routingZone === 'global' ? 'is-active' : ''}" data-prov-routing-zone="global">常规（全局默认）</button>
      <button type="button" role="tab" aria-selected="${routingZone === 'projects'}" class="prov-zone-tab ${routingZone === 'projects' ? 'is-active' : ''}" data-prov-routing-zone="projects">分项目（CEO 与各项目 · ${overriddenCount > 0 ? `${overriddenCount} 已覆盖` : '全继承'}）</button>
    </div>`;

    const ceoCardSummaryHtml = (() => {
      const pId = ceoEffectiveCfg.provider || defaultProvider || '未配置';
      const mId = ceoEffectiveCfg.model || defaultModel || '自动';
      const hasCustom = Boolean(ceoEffectiveCfg.provider || ceoEffectiveCfg.model || ceoEffectiveCfg.effort);
      return `<div class="prov-scope-card ${hasCustom ? 'is-overridden' : ''}">
        <div class="prov-scope-card-head">
          <div class="prov-scope-card-title">
            <strong>CEO 交互总控</strong>
            <code class="prov-scope-id">global:ceo</code>
            <span class="prov-zone-badge ${hasCustom ? 'is-override' : 'is-inherit'}">${hasCustom ? '独立配置' : '继承全局'}</span>
            ${formatFallbackBadge(ceoEffectiveCfg, false)}
          </div>
          <div class="prov-scope-card-actions">
            <button type="button" class="subtle-btn" data-open-routing-scope="ceo">编辑 CEO 路由</button>
          </div>
        </div>
        <div class="prov-scope-card-meta">主路由：<code>${esc(pId)}</code> / <code>${esc(mId)}</code>${ceoEffectiveCfg.effort ? ` · 思考档位：${esc(ceoEffectiveCfg.effort)}` : ''}</div>
      </div>`;
    })();

    const projectCardsHtml = projectEntries.length > 0
      ? projectEntries.map((entry) => {
          const ov = entry.override;
          const hasOv = Boolean(ov);
          const effP = ov?.defaultProvider || defaultProvider || '未配置';
          const effM = ov?.defaultModel || defaultModel || '自动';
          const roleCount = ov?.subagentDefaults ? Object.keys(ov.subagentDefaults).length : 0;
          const roleSummary = roleCount > 0 ? ` · ${roleCount} 个角色覆盖` : '';
          return `<div class="prov-scope-card ${hasOv ? 'is-overridden' : ''}">
            <div class="prov-scope-card-head">
              <div class="prov-scope-card-title">
                <strong>${esc(entry.label)}</strong>
                <code class="prov-scope-id">${esc(entry.id)}</code>
                <span class="prov-zone-badge ${hasOv ? 'is-override' : 'is-inherit'}">${hasOv ? (entry.isOrphan ? '已覆盖（仅配置）' : '已覆盖') : '继承全局'}</span>
                ${hasOv ? '<span class="prov-zone-badge is-disabled">覆盖项默认禁止回退</span>' : ''}
              </div>
              <div class="prov-scope-card-actions">
                <button type="button" class="subtle-btn" data-open-routing-scope="${esc(entry.id)}">${hasOv ? '编辑覆盖' : '配置覆盖'}</button>
                ${hasOv ? `<button type="button" class="subtle-btn danger-btn" data-quick-clear-scope="${esc(entry.id)}" ${state.routingSaveBusy ? 'disabled' : ''}>恢复继承</button>` : ''}
              </div>
            </div>
            <div class="prov-scope-card-meta">生效默认：<code>${esc(effP)}</code> / <code>${esc(effM)}</code>${roleSummary}</div>
          </div>`;
        }).join('')
      : '<div class="muted" style="font-size:12px;padding:8px 0;">暂无已登记项目；在项目会话中选择不同 Provider/模型后，也会自动出现在这里。</div>';

    const projectsZoneHtml = (isProjectScope || isCeoScope)
      ? `<form id="prov-defaults-form" class="ws-modal-form prov-route-form">
          <div class="prov-route-head" style="gap:8px;flex-wrap:wrap;">
            <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
              <button type="button" class="subtle-btn" id="prov-back-projects-btn" style="font-size:11px;padding:3px 9px;">← 返回分项目总览</button>
              <strong style="font-size:12.5px;">${isCeoScope ? '编辑 CEO 交互总控路由（global:ceo）' : `编辑项目覆盖路由：${esc(activeProjectLabel)}`}</strong>
            </div>
            ${isProjectScope && activeOverride ? `<button type="button" class="subtle-btn danger-btn" id="prov-clear-project-override-btn" style="font-size:11px;padding:3px 9px;" ${state.routingSaveBusy ? 'disabled' : ''}>恢复继承全局默认</button>` : ''}
          </div>
          <div class="muted" style="font-size:11px;">${isCeoScope
            ? 'CEO 为全局总控入口，独立于各项目配置；如需禁止出错时自动切换模型，请将回退策略设为「禁止回退」。'
            : (activeOverride
              ? `当前项目已启用独立覆盖。项目覆盖项优先级高于全局默认，且默认禁止继承全局回退；如需备用模型，请在对应角色中显式选择「失败时回退备用」。`
              : `当前项目未单独覆盖，修改并保存后将仅对该项目生效，并自动禁止继承全局回退。`)}</div>
          <div class="prov-route-col-header muted"><span>作用域 / 角色</span><span>Provider ID</span><span>选用模型</span><span>思考档位</span></div>
          ${isCeoScope
            ? renderRouteRow(ceoSlotMeta.key, ceoSlotMeta.title, ceoDraftObj.provider, ceoDraftObj.model, true, ceoDraftObj, ceoSlotMeta.builtInEffort, true)
            : `${renderRouteRow('global', '项目默认', state.routingDraft.defaultProvider, state.routingDraft.defaultModel, false, null, '默认', true)}${roleRowsHtml}`}
          ${renderInlineFeedback(state.routingFeedback)}
          <div class="ws-modal-footer" style="margin-top:2px;"><button type="submit" id="prov-defaults-save-btn" class="send-btn" ${state.routingSaveBusy ? 'disabled' : ''}>${esc(saveRoutingBtnLabel)}</button></div>
        </form>`
      : `<div class="prov-projects-overview">
          ${renderInlineFeedback(state.routingFeedback)}
          <div class="prov-zone-section">
            <div class="prov-zone-section-head">CEO（全局总控）</div>
            ${ceoCardSummaryHtml}
          </div>
          <div class="prov-zone-section">
            <div class="prov-zone-section-head">各项目独立路由（${projectEntries.length} 个项目 · ${overriddenCount} 个已覆盖）</div>
            <div class="prov-scope-cards-list">${projectCardsHtml}</div>
          </div>
        </div>`;

    const globalZoneHtml = `<form id="prov-defaults-form" class="ws-modal-form prov-route-form">
      <div class="prov-route-head" style="gap:8px;flex-wrap:wrap;">
        <strong style="font-size:12.5px;">常规全局默认路由（所有未单独覆盖的项目继承此配置）</strong>
        <button type="button" class="subtle-btn" data-open-routing-scope="ceo" style="font-size:11px;padding:3px 9px;">前往 CEO 路由 →</button>
      </div>
      <div class="muted" style="font-size:11px;">全局默认仅对未在「分项目」中单独覆盖的项目生效；若某角色不希望出错时自动切换模型，请将该角色回退策略设为「禁止回退」。</div>
      <div class="prov-route-col-header muted"><span>作用域 / 角色</span><span>Provider ID</span><span>选用模型</span><span>思考档位</span></div>
      ${renderRouteRow('global', '全局默认', state.routingDraft.defaultProvider, state.routingDraft.defaultModel, false, null, '默认', false)}
      ${roleRowsHtml}
      ${imageGenSettingsHtml}
      ${renderInlineFeedback(state.routingFeedback)}
      <div class="ws-modal-footer" style="margin-top:2px;"><button type="submit" id="prov-defaults-save-btn" class="send-btn" ${state.routingSaveBusy ? 'disabled' : ''}>${esc(saveRoutingBtnLabel)}</button></div>
    </form>`;

    const bodyHtml = `
      <div class="muted" style="font-size:11.5px;">配置文件真源：${esc(configPath)} · 「Provider 池」管理连接与可用模型；「路由配置」区分常规全局默认与分项目（CEO / 各项目）独立覆盖。</div>
      ${shared.feedbackText ? `<div class="msg system" style="margin:0;padding:7px 10px;font-size:12px;">${esc(shared.feedbackText)}</div>` : ''}
      ${sectionTabsHtml}
      ${activeSection === 'pool' ? poolSectionHtml : `${routingSubTabsHtml}${routingZone === 'projects' ? projectsZoneHtml : globalZoneHtml}`}
    `;
    return { bodyHtml, data, pool };
  };
}
