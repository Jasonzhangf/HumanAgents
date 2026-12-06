/**
 * Components layer: sole owner of the provider OAuth interaction panel.
 * Exports createOAuthPanel; renders and binds provider authorization state inside settings.
 */

export function createOAuthPanel(state) {
  const {
    apiClient, esc, modal, renderModal, onChanged, stopOAuthPolling, shared,
    makeEmptyDraft, headersArrayToMap, modelsForProvider,
  } = state;

  const bind = (result) => {
      const pool = result.pool || [];
      const syncDraftFromDom = () => {
        if (!state.draft) return;
        const idEl = document.getElementById('prov-id');
        if (idEl && !idEl.readOnly) state.draft.id = idEl.value.trim();
        const lblEl = document.getElementById('prov-label');
        if (lblEl) state.draft.label = lblEl.value.trim();
        const protoEl = document.getElementById('prov-protocol');
        if (protoEl) state.draft.protocol = protoEl.value;
        const urlEl = document.getElementById('prov-baseurl');
        if (urlEl) state.draft.baseUrl = urlEl.value.trim();
        const keyEl = document.getElementById('prov-apikey');
        if (keyEl) state.draft.apiKey = keyEl.value.trim();
        const effEl = document.getElementById('prov-effort');
        if (effEl) state.draft.effort = effEl.value;
        const pmEl = document.getElementById('prov-prompt-mode');
        if (pmEl) state.draft.promptMode = pmEl.value;
        const cspEl = document.getElementById('prov-custom-system-prompt');
        if (cspEl) state.draft.customSystemPrompt = cspEl.value;
        modal.querySelectorAll('[data-hdr-k]').forEach((el) => {
          const idx = Number(el.getAttribute('data-hdr-k'));
          if (state.draft.headers[idx]) state.draft.headers[idx].k = el.value;
        });
        modal.querySelectorAll('[data-hdr-v]').forEach((el) => {
          const idx = Number(el.getAttribute('data-hdr-v'));
          if (state.draft.headers[idx]) state.draft.headers[idx].v = el.value;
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
            if (!silent) shared.feedbackText = state.discoverNote;
          } else {
            state.discoverNote = res?.note || '未拉取到模型，请检查授权 / Base URL 或手动添加模型。';
            if (!silent) shared.feedbackText = state.discoverNote;
          }
          if (res?.oauthStatus) state.codexAuthState = res.oauthStatus;
        } catch (err) {
          state.discoverNote = `✗ 拉取模型列表失败：${err?.message || err}`;
          if (!silent) shared.feedbackText = state.discoverNote;
        } finally {
          state.discoverBusy = false;
        }
      };
      state.runDiscoverForDraft = runDiscoverForDraft;

      document.getElementById('prov-open-add')?.addEventListener('click', () => {
        stopOAuthPolling();
        state.cardMode = 'add';
        state.editingId = null;
        state.draft = makeEmptyDraft('codex-oauth');
        state.codexStep = 1;
        state.codexAuthState = null;
        state.probeState = null;
        state.showHeaders = false;
        shared.feedbackText = '';
        void renderModal(result.data);
      });

      document.getElementById('prov-close-card')?.addEventListener('click', () => {
        stopOAuthPolling();
        state.cardMode = null;
        state.editingId = null;
        state.draft = null;
        state.probeState = null;
        void renderModal(result.data);
      });

      modal.querySelectorAll('[data-wiz-kind]').forEach((btn) => {
        btn.addEventListener('click', () => {
          stopOAuthPolling();
          const k = btn.getAttribute('data-wiz-kind') || 'codex-oauth';
          state.draft = makeEmptyDraft(k);
          state.codexStep = 1;
          state.codexAuthState = null;
          state.probeState = null;
          state.showHeaders = false;
          shared.feedbackText = '';
          void renderModal(result.data);
        });
      });

      // Codex 3-step wizard handlers
      document.getElementById('codex-step1-next')?.addEventListener('click', async () => {
        syncDraftFromDom();
        if (!state.draft?.id) {
          shared.feedbackText = '请先填写唯一的 Provider ID（例如 codex-oauth）。';
          await renderModal(result.data);
          return;
        }
        try {
          const res = await apiClient.discoverProviderModels({ id: state.draft.id, kind: 'codex-oauth' });
          state.codexAuthState = res?.oauthStatus || null;
          if (Array.isArray(res?.models) && state.draft.models.length === 0) {
            state.draft.models = res.models;
          }
        } catch { /* ignore */ }
        state.codexStep = 2;
        shared.feedbackText = '';
        await renderModal(result.data);
      });
      document.getElementById('codex-step2-back')?.addEventListener('click', () => {
        stopOAuthPolling();
        state.codexStep = 1;
        void renderModal(result.data);
      });

      document.getElementById('codex-step2-next')?.addEventListener('click', async () => {
        stopOAuthPolling();
        state.codexStep = 3;
        await runDiscoverForDraft(false);
        await renderModal(result.data);
      });
      document.getElementById('codex-step3-back')?.addEventListener('click', () => {
        state.codexStep = 2;
        void renderModal(result.data);
      });

      document.getElementById('codex-oauth-browser-btn')?.addEventListener('click', async () => {
        if (!state.draft?.id) return;
        try {
          const res = await apiClient.startProviderOAuth(state.draft.id);
          if (res?.authorizeUrl) {
            window.open(res.authorizeUrl, '_blank', 'noopener,noreferrer');
          }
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
              state.codexStep = 3;
              state.discoverNote = `✓ OAuth 授权成功，已从 OpenAI Codex 实时拉取 ${state.draft.models.length} 个可用模型。`;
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
          state.codexStep = 3;
          state.discoverNote = `✓ 已导入本机 ~/.codex 登录态，并实时拉取 ${state.draft.models.length} 个可用模型。`;
          shared.feedbackText = state.discoverNote;
          await renderModal(next);
          if (onChanged) await onChanged();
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
          if (onChanged) await onChanged();
        } catch (err) {
          shared.feedbackText = `撤销失败：${err?.message || err}`;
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
        if (val && state.draft && !state.draft.models.includes(val)) {
          state.draft.models.push(val);
        }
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

      document.getElementById('prov-toggle-headers')?.addEventListener('click', () => {
        syncDraftFromDom();
        state.showHeaders = !state.showHeaders;
        void renderModal(result.data);
      });

      document.getElementById('prov-add-header-btn')?.addEventListener('click', () => {
        syncDraftFromDom();
        if (state.draft) state.draft.headers.push({ k: '', v: '' });
        void renderModal(result.data);
      });

      modal.querySelectorAll('[data-hdr-del]').forEach((btn) => {
        btn.addEventListener('click', () => {
          syncDraftFromDom();
          const idx = Number(btn.getAttribute('data-hdr-del'));
          if (state.draft && Number.isInteger(idx)) state.draft.headers.splice(idx, 1);
          void renderModal(result.data);
        });
      });

      document.getElementById('prov-probe-model')?.addEventListener('change', (ev) => {
        state.probeSelectedModel = ev.target.value;
      });

      // Minimal live probe inside wizard
      document.getElementById('prov-probe-btn')?.addEventListener('click', async () => {
        if (!state.draft) return;
        syncDraftFromDom();
        const selEl = document.getElementById('prov-probe-model');
        const testModel = (selEl?.value || state.probeSelectedModel || state.draft.models[0] || '').trim();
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

      // Save provider into config.toml
      document.getElementById('prov-save-btn')?.addEventListener('click', async () => {
        if (!state.draft) return;
        syncDraftFromDom();
        if (!state.draft.id) {
          shared.feedbackText = '请填写唯一的 Provider ID。';
          await renderModal(result.data);
          return;
        }
        const payload = {
          id: state.draft.id,
          kind: state.draft.kind,
          label: state.draft.label || undefined,
          enabled: state.draft.enabled !== false,
          protocol: state.draft.kind === 'codex-oauth' ? 'codex-responses' : (state.draft.protocol || undefined),
          baseUrl: state.draft.baseUrl || undefined,
          apiKey: state.draft.apiKey || undefined,
          model: state.draft.models[0] || undefined,
          models: state.draft.models,
          headers: headersArrayToMap(state.draft.headers),
          effort: state.draft.effort || undefined,
          promptMode: state.draft.kind === 'agy' ? (state.draft.promptMode || 'humanagent') : undefined,
          customSystemPrompt: state.draft.kind === 'agy' ? (String(state.draft.customSystemPrompt || '').trim() || undefined) : undefined,
        };
        try {
          const next = await apiClient.upsertProvider(payload);
          stopOAuthPolling();
          state.cardMode = null;
          state.editingId = null;
          state.draft = null;
          state.probeState = null;
          state.routingDraft = null;
          shared.feedbackText = `✓ 已将 Provider「${payload.id}」保存到配置池并写入 config.toml。`;
          await renderModal(next);
          if (onChanged) await onChanged();
        } catch (err) {
          shared.feedbackText = `保存失败：${err?.message || err}`;
          await renderModal(result.data);
        }
      });
  };
  return bind;
}
