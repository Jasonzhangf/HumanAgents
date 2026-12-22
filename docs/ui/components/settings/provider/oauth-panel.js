/**
 * Components layer: sole owner of the provider OAuth interaction panel.
 * Exports createOAuthPanel; renders and binds provider authorization state inside settings.
 */

import {
  getProviderDefaultFirstResponseTimeoutMs,
  normalizeProviderSavePayload,
} from '../../../operators/provider-kind-table.js';

const DRAFT_DOM_FIELD_TABLE = [
  ['prov-id', 'id', true, true],
  ['prov-label', 'label', true, false],
  ['prov-protocol', 'protocol', false, false],
  ['prov-baseurl', 'baseUrl', true, false],
  ['prov-apikey', 'apiKey', true, false],
  ['prov-effort', 'effort', false, false],
  ['prov-first-response-timeout-seconds', 'firstResponseTimeoutMs', false, false, 1000],
  ['prov-max-tokens', 'maxTokens', false, false, 1],
  ['prov-prompt-mode', 'promptMode', false, false],
  ['prov-custom-system-prompt', 'customSystemPrompt', false, false],
];

export function createOAuthPanel(state) {
  const {
    apiClient, modal, renderModal, onChanged, stopOAuthPolling, shared,
    makeEmptyDraft, headersArrayToMap,
  } = state;

  return (result) => {
    const syncDraftFromDom = () => {
      if (!state.draft) return;
      for (const [elId, prop, trimVal, skipReadonly, multiplier = 1] of DRAFT_DOM_FIELD_TABLE) {
        const el = document.getElementById(elId);
        if (el && (!skipReadonly || !el.readOnly)) {
          const value = trimVal ? el.value.trim() : el.value;
          state.draft[prop] = multiplier === 1
            ? value
            : (String(value).trim() === '' ? undefined : Number(value) * multiplier);
        }
      }
      modal.querySelectorAll('[data-hdr-k]').forEach((el) => {
        const row = state.draft.headers[Number(el.getAttribute('data-hdr-k'))];
        if (row) row.k = el.value;
      });
      modal.querySelectorAll('[data-hdr-v]').forEach((el) => {
        const row = state.draft.headers[Number(el.getAttribute('data-hdr-v'))];
        if (row) row.v = el.value;
      });
    };

    const runDiscoverForDraft = async (silent = false) => {
      if (!state.draft) return;
      syncDraftFromDom();
      state.discoverBusy = true;
      state.discoverNote = '正在拉取真实可用模型列表…';
      if (!silent) await renderModal(result.data);
      try {
        const res = await apiClient.discoverProviderModels({
          id: state.draft.id || undefined,
          kind: state.draft.kind,
          protocol: state.draft.protocol || undefined,
          baseUrl: state.draft.baseUrl || undefined,
          apiKey: state.draft.apiKey || undefined,
          headers: headersArrayToMap(state.draft.headers),
        });
        if (Array.isArray(res?.models) && res.models.length > 0) {
          state.draft.models = [...res.models];
          state.probeSelectedModel = state.draft.models[0] || '';
          const srcLabel = res.source === 'codex-live'
            ? `OpenAI Codex 实时账号目录${res.clientVersion ? ` (v${res.clientVersion})` : ''}`
            : (res.source === 'endpoint' ? '接口 /v1/models' : '默认目录');
          state.discoverNote = `✓ 已从${srcLabel}拉取 ${res.models.length} 个可用模型。`;
        } else {
          state.discoverNote = res?.note || '未拉取到模型，请检查授权 / Base URL 或手动添加模型。';
        }
        if (!silent) shared.feedbackText = state.discoverNote;
        if (res?.oauthStatus) state.codexAuthState = res.oauthStatus;
      } catch (err) {
        state.discoverNote = `✗ 拉取模型列表失败：${err?.message || err}`;
        if (!silent) shared.feedbackText = state.discoverNote;
      } finally {
        state.discoverBusy = false;
      }
    };
    state.runDiscoverForDraft = runDiscoverForDraft;

    const resetWizardForKind = (kind) => {
      stopOAuthPolling();
      state.draft = makeEmptyDraft(kind, result?.data || null);
      state.codexAuthState = null;
      state.probeState = null;
      state.showHeaders = false;
      state.showAdvancedEditor = false;
      shared.feedbackText = '';
      void renderModal(result.data);
    };

    document.getElementById('prov-toggle-advanced')?.addEventListener('click', () => {
      syncDraftFromDom();
      state.showAdvancedEditor = !state.showAdvancedEditor;
      void renderModal(result.data);
    });

    document.getElementById('prov-open-add')?.addEventListener('click', () => {
      state.cardMode = 'add';
      state.editingId = null;
      state.saveBusy = false;
      state.saveFeedback = null;
      resetWizardForKind('codex-oauth');
    });

    document.getElementById('prov-close-card')?.addEventListener('click', () => {
      stopOAuthPolling();
      state.cardMode = null;
      state.editingId = null;
      state.draft = null;
      state.probeState = null;
      state.saveBusy = false;
      state.saveFeedback = null;
      void renderModal(result.data);
    });

    modal.querySelectorAll('[data-wiz-kind]').forEach((btn) => {
      btn.addEventListener('click', () => resetWizardForKind(btn.getAttribute('data-wiz-kind') || 'codex-oauth'));
    });

    document.getElementById('codex-step1-next')?.addEventListener('click', async () => {
      syncDraftFromDom();
      if (!state.draft?.id) {
        shared.feedbackText = '请先填写唯一的 Provider ID（例如 codex-oauth）。';
        await renderModal(result.data);
        return;
      }
      const res = await apiClient.discoverProviderModels({ id: state.draft.id, kind: 'codex-oauth' }).catch(() => null);
      state.codexAuthState = res?.oauthStatus || null;
      if (Array.isArray(res?.models) && state.draft.models.length === 0) state.draft.models = res.models;
      state.codexStep = 2;
      shared.feedbackText = '';
      await renderModal(result.data);
    });
    document.getElementById('codex-step2-back')?.addEventListener('click', () => { stopOAuthPolling(); state.codexStep = 1; void renderModal(result.data); });
    document.getElementById('codex-step2-next')?.addEventListener('click', async () => {
      stopOAuthPolling();
      state.codexStep = 3;
      await runDiscoverForDraft(false);
      await renderModal(result.data);
    });
    document.getElementById('codex-step3-back')?.addEventListener('click', () => { state.codexStep = 2; void renderModal(result.data); });

    document.getElementById('codex-oauth-browser-btn')?.addEventListener('click', async () => {
      if (!state.draft?.id) return;
      try {
        const res = await apiClient.startProviderOAuth(state.draft.id);
        if (res?.authorizeUrl) window.open(res.authorizeUrl, '_blank', 'noopener,noreferrer');
        shared.feedbackText = `已启动「${state.draft.id}」OpenAI 浏览器 OAuth 登录（监听回调 127.0.0.1:1455），完成授权后将自动检测并进入下一步…`;
        stopOAuthPolling();
        const targetId = state.draft.id;
        shared.oauthPollTimer = setInterval(async () => {
          if (!state.draft || state.draft.id !== targetId || shared.activeTab !== 'providers') {
            stopOAuthPolling();
            return;
          }
          const chk = await apiClient.discoverProviderModels({ id: targetId, kind: 'codex-oauth' }).catch(() => null);
          if (chk?.oauthStatus?.authorized) {
            stopOAuthPolling();
            state.codexAuthState = chk.oauthStatus;
            if (Array.isArray(chk.models) && chk.models.length > 0) {
              state.draft.models = [...chk.models];
              state.probeSelectedModel = state.draft.models[0] || '';
            }
            state.discoverNote = `授权成功 · ${state.draft.models.length} 个模型`;
            shared.feedbackText = state.discoverNote;
            await renderModal(null);
          }
        }, 1500);
        await renderModal(result.data);
      } catch (err) {
        shared.feedbackText = `启动浏览器 OAuth 登录失败：${err?.message || err}`;
        await renderModal(result.data);
      }
    });

    document.getElementById('codex-oauth-import-btn')?.addEventListener('click', async () => {
      if (!state.draft?.id) return;
      try {
        const next = await apiClient.importLocalCodexOAuth(state.draft.id);
        const chk = await apiClient.discoverProviderModels({ id: state.draft.id, kind: 'codex-oauth' }).catch(() => null);
        state.codexAuthState = chk?.oauthStatus || { authorized: true };
        if (Array.isArray(chk?.models) && chk.models.length > 0) {
          state.draft.models = [...chk.models];
          state.probeSelectedModel = state.draft.models[0] || '';
        }
        state.discoverNote = `已导入本机登录态 · ${state.draft.models.length} 个模型`;
        shared.feedbackText = state.discoverNote;
        await renderModal(next);
        await onChanged?.();
      } catch (err) {
        shared.feedbackText = `导入本机 Codex 登录态失败：${err?.message || err}`;
        await renderModal(result.data);
      }
    });

    document.getElementById('codex-oauth-revoke-btn')?.addEventListener('click', async () => {
      if (!state.draft?.id) return;
      try {
        const next = await apiClient.disconnectProviderOAuth(state.draft.id);
        state.codexAuthState = { authorized: false };
        shared.feedbackText = `已撤销「${state.draft.id}」的本地 OAuth 令牌。`;
        await renderModal(next);
        await onChanged?.();
      } catch (err) {
        shared.feedbackText = `撤销失败：${err?.message || err}`;
        await renderModal(result.data);
      }
    });

    document.getElementById('prov-discover-btn')?.addEventListener('click', async () => { await runDiscoverForDraft(false); await renderModal(result.data); });
    document.getElementById('prov-add-model-btn')?.addEventListener('click', () => {
      syncDraftFromDom();
      const val = (document.getElementById('prov-add-model-input')?.value || '').trim();
      if (val && state.draft && !state.draft.models.includes(val)) state.draft.models.push(val);
      void renderModal(result.data);
    });
    modal.querySelectorAll('[data-prov-remove-model]').forEach((btn) => {
      btn.addEventListener('click', () => {
        syncDraftFromDom();
        const m = btn.getAttribute('data-prov-remove-model');
        if (state.draft) state.draft.models = state.draft.models.filter((x) => x !== m);
        void renderModal(result.data);
      });
    });
    document.getElementById('prov-toggle-headers')?.addEventListener('click', () => { syncDraftFromDom(); state.showHeaders = !state.showHeaders; void renderModal(result.data); });
    document.getElementById('prov-add-header-btn')?.addEventListener('click', () => { syncDraftFromDom(); state.draft?.headers.push({ k: '', v: '' }); void renderModal(result.data); });
    modal.querySelectorAll('[data-hdr-del]').forEach((btn) => {
      btn.addEventListener('click', () => {
        syncDraftFromDom();
        const idx = Number(btn.getAttribute('data-hdr-del'));
        if (state.draft && Number.isInteger(idx)) state.draft.headers.splice(idx, 1);
        void renderModal(result.data);
      });
    });
    document.getElementById('prov-probe-model')?.addEventListener('change', (ev) => { state.probeSelectedModel = ev.target.value; });

    document.getElementById('prov-probe-btn')?.addEventListener('click', async () => {
      if (!state.draft) return;
      syncDraftFromDom();
      const testModel = (document.getElementById('prov-probe-model')?.value || state.probeSelectedModel || state.draft.models[0] || '').trim();
      state.probeSelectedModel = testModel;
      state.probeState = { running: true, model: testModel };
      await renderModal(result.data);
      try {
        const res = await apiClient.probeProvider({
          id: state.draft.id || undefined,
          kind: state.draft.kind,
          protocol: state.draft.protocol || undefined,
          baseUrl: state.draft.baseUrl || undefined,
          apiKey: state.draft.apiKey || undefined,
          model: testModel || undefined,
          headers: headersArrayToMap(state.draft.headers),
        });
        state.probeState = { running: false, ...res };
      } catch (err) {
        state.probeState = { running: false, ok: false, error: err?.message || String(err) };
      }
      await renderModal(result.data);
    });

    document.getElementById('prov-save-btn')?.addEventListener('click', async () => {
      if (!state.draft || state.saveBusy) return;
      syncDraftFromDom();
      if (!state.draft.id) {
        const msg = '请填写唯一的 Provider ID。';
        state.saveFeedback = { kind: 'err', text: msg };
        shared.feedbackText = msg;
        await renderModal(result.data);
        return;
      }
      if (state.draft.firstResponseTimeoutMs === undefined) {
        const fallbackMs = getProviderDefaultFirstResponseTimeoutMs(result?.data);
        if (fallbackMs !== undefined) state.draft.firstResponseTimeoutMs = fallbackMs;
      }
      if (state.draft.firstResponseTimeoutMs !== undefined
          && (!Number.isSafeInteger(state.draft.firstResponseTimeoutMs)
            || state.draft.firstResponseTimeoutMs < 0
            || state.draft.firstResponseTimeoutMs % 1000 !== 0)) {
        const msg = '首响应超时请输入 0 或正整数秒数；0 表示关闭计时。';
        state.saveFeedback = { kind: 'err', text: msg };
        shared.feedbackText = msg;
        await renderModal(result.data);
        return;
      }
      const payload = normalizeProviderSavePayload(state.draft, headersArrayToMap(state.draft.headers));
      state.saveBusy = true;
      state.saveFeedback = { kind: 'info', text: `正在保存 Provider「${payload.id}」…` };
      await renderModal(result.data);
      try {
        const next = await apiClient.upsertProvider(payload);
        stopOAuthPolling();
        state.cardMode = null;
        state.editingId = null;
        state.draft = null;
        state.probeState = null;
        state.routingDraft = null;
        state.saveBusy = false;
        const okMsg = `✓ 已将 Provider「${payload.id}」保存到配置池并写入 config.toml。`;
        state.saveFeedback = { kind: 'ok', text: okMsg };
        shared.feedbackText = okMsg;
        await renderModal(next);
        await onChanged?.();
      } catch (err) {
        state.saveBusy = false;
        const errMsg = `保存失败：${err?.message || err}`;
        state.saveFeedback = { kind: 'err', text: errMsg };
        shared.feedbackText = errMsg;
        await renderModal(result.data);
      }
    });
  };
}
