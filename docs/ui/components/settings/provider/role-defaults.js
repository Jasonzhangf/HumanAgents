/**
 * Components layer: sole owner of provider role default binding and update controls.
 * Exports createRoleDefaultsBinder for provider settings role configuration.
 */

export function createRoleDefaultsBinder(state) {
  const { apiClient, modal, renderModal, onChanged, stopOAuthPolling, shared, modelsForProvider } = state;

  const bind = (result) => {
    const pool = result.pool || [];

    const patchRowQuotaDom = (pid) => {
      const box = modal.querySelector(`[data-prov-quota-box="${CSS.escape(pid)}"]`);
      if (box) {
        box.innerHTML = state.renderQuotaBarHtml(state.rowQuotaMap[pid]);
      }
      const btn = modal.querySelector(`[data-prov-row-quota="${CSS.escape(pid)}"]`);
      if (btn) {
        btn.disabled = Boolean(state.rowQuotaMap[pid]?.loading);
      }
    };

    const fetchRowQuota = async (pid, forceRefresh = false) => {
      state.rowQuotaMap[pid] = { loading: true };
      patchRowQuotaDom(pid);
      try {
        const q = await apiClient.getProviderQuota(pid, forceRefresh);
        state.rowQuotaMap[pid] = { loading: false, ...q };
      } catch (err) {
        state.rowQuotaMap[pid] = { loading: false, error: err?.message || String(err) };
      }
      patchRowQuotaDom(pid);
    };

    for (const p of pool) {
      const canFetchQuota = ((p.kind === 'codex-oauth' || p.kind === 'codex') && p.oauthStatus?.authorized)
        || p.kind === 'agy';
      if (canFetchQuota && !state.rowQuotaMap[p.id]) void fetchRowQuota(p.id, false);
    }

    modal.querySelectorAll('[data-prov-row-quota]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const id = btn.getAttribute('data-prov-row-quota');
        if (id) void fetchRowQuota(id, true);
      });
    });

    state.rowProbeModels = state.rowProbeModels || {};
    modal.querySelectorAll('[data-prov-row-probe-model]').forEach((sel) => {
      sel.addEventListener('change', () => {
        const id = sel.getAttribute('data-prov-row-probe-model');
        if (id) state.rowProbeModels[id] = sel.value;
      });
    });

    modal.querySelectorAll('[data-prov-row-probe]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const id = btn.getAttribute('data-prov-row-probe');
        const target = pool.find((x) => x.id === id);
        if (!target) return;
        const sel = modal.querySelector(`[data-prov-row-probe-model="${CSS.escape(id)}"]`);
        const testModel = sel?.value || state.rowProbeModels[id] || target.model || modelsForProvider(pool, id)[0] || '';
        state.rowProbeModels[id] = testModel;
        state.rowProbeResults[id] = { running: true, model: testModel };
        await renderModal(result.data);
        try {
          const res = await apiClient.probeProvider({
            id: target.id,
            kind: target.kind,
            protocol: target.protocol || undefined,
            baseUrl: target.baseUrl || undefined,
            model: testModel || undefined,
          });
          state.rowProbeResults[id] = { running: false, ...res };
          shared.feedbackText = res?.ok
            ? `✓ 「${id}」最小探针验证通过（模型：${res.model} · ${state.formatDurationMs(res.latencyMs)} · 回复：${res.replyPreview || 'OK'}）`
            : `✗ 「${id}」探针验证失败（${state.formatDurationMs(res?.latencyMs || 0)}）：${res?.error || '未知错误'}`;
        } catch (err) {
          state.rowProbeResults[id] = { running: false, ok: false, latencyMs: 0, error: err?.message || String(err) };
          shared.feedbackText = `✗ 「${id}」探针验证失败：${err?.message || err}`;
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
        state.cardMode = 'edit';
        state.editingId = id;
        state.draft = {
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
        state.codexAuthState = target.oauthStatus || null;
        state.codexStep = target.oauthStatus?.authorized ? 3 : 2;
        state.probeSelectedModel = state.draft.models[0] || '';
        state.probeState = null;
        state.discoverNote = '';
        state.showHeaders = state.draft.headers.length > 0;
        shared.feedbackText = '';
        await renderModal(result.data);
        if ((target.kind === 'codex-oauth' || target.kind === 'codex') && target.oauthStatus?.authorized) {
          await state.runDiscoverForDraft?.(false);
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
          state.routingDraft = null;
          shared.feedbackText = `已${target.enabled === false ? '启用' : '停用'} ${id} 并写入 config.toml。`;
          await renderModal(next);
          if (onChanged) await onChanged();
        } catch (err) {
          shared.feedbackText = `更新失败：${err?.message || err}`;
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
          if (state.editingId === id) {
            state.cardMode = null;
            state.editingId = null;
            state.draft = null;
          }
          state.routingDraft = null;
          shared.feedbackText = `已移除 ${id}。`;
          await renderModal(next);
          if (onChanged) await onChanged();
        } catch (err) {
          shared.feedbackText = `移除失败：${err?.message || err}`;
          await renderModal(null);
        }
      });
    });

    const rebuildModelSelectInPlace = (selEl, availModels, selectedModel, emptyFallback) => {
      if (!selEl) return;
      const opts = [
        `<option value="">${availModels.length > 0 ? `（默认：${state.esc(availModels[0])}）` : emptyFallback}</option>`,
        ...availModels.map((m) => `<option value="${state.esc(m)}" ${selectedModel === m ? 'selected' : ''}>${state.esc(m)}</option>`),
        ...(selectedModel && !availModels.includes(selectedModel)
          ? [`<option value="${state.esc(selectedModel)}" selected>${state.esc(selectedModel)} (自定义)</option>`]
          : []),
      ].join('');
      selEl.innerHTML = opts;
      selEl.value = selectedModel || '';
    };

    modal.querySelectorAll('[data-route-prov]').forEach((sel) => {
      sel.addEventListener('change', () => {
        const slot = sel.getAttribute('data-route-prov');
        const val = sel.value;
        if (!state.routingDraft) return;
        if (slot === 'global') {
          state.routingDraft.defaultProvider = val;
          const avail = modelsForProvider(pool, val);
          state.routingDraft.defaultModel = avail[0] || '';
          rebuildModelSelectInPlace(
            modal.querySelector('select[data-route-model="global"]'),
            avail,
            state.routingDraft.defaultModel,
            '（跟随默认）',
          );
          // Also refresh any role slots that follow global default provider
          for (const roleSlot of ['ceo', 'explicit', 'implicit', 'planner', 'worker', 'task_review', 'memory_review', 'auditor', 'patrol']) {
            if (state.routingDraft[roleSlot] && !state.routingDraft[roleSlot].provider) {
              rebuildModelSelectInPlace(
                modal.querySelector(`select[data-route-model="${roleSlot}"]`),
                avail,
                state.routingDraft[roleSlot].model || '',
                '（跟随默认）',
              );
            }
          }
        } else if (state.routingDraft[slot]) {
          state.routingDraft[slot].provider = val;
          const effectiveProv = val || state.routingDraft.defaultProvider;
          const avail = modelsForProvider(pool, effectiveProv);
          state.routingDraft[slot].model = avail[0] || '';
          rebuildModelSelectInPlace(
            modal.querySelector(`select[data-route-model="${slot}"]`),
            avail,
            state.routingDraft[slot].model,
            '（跟随默认）',
          );
        }
      });
    });

    modal.querySelectorAll('[data-route-model]').forEach((sel) => {
      sel.addEventListener('change', () => {
        const slot = sel.getAttribute('data-route-model');
        if (!state.routingDraft) return;
        if (slot === 'global') state.routingDraft.defaultModel = sel.value;
        else if (state.routingDraft[slot]) state.routingDraft[slot].model = sel.value;
      });
    });

    modal.querySelectorAll('[data-route-effort]').forEach((sel) => {
      sel.addEventListener('change', () => {
        const slot = sel.getAttribute('data-route-effort');
        if (!state.routingDraft || !state.routingDraft[slot]) return;
        state.routingDraft[slot].effort = sel.value;
      });
    });

    modal.querySelectorAll('[data-route-fb-prov]').forEach((sel) => {
      sel.addEventListener('change', () => {
        const slot = sel.getAttribute('data-route-fb-prov');
        if (!state.routingDraft || !state.routingDraft[slot]) return;
        state.routingDraft[slot].fallbackProvider = sel.value;
        state.routingDraft[slot].fallbackModel = '';
        const fbModels = modelsForProvider(pool, sel.value);
        rebuildModelSelectInPlace(
          modal.querySelector(`select[data-route-fb-model="${slot}"]`),
          fbModels,
          '',
          '（自动）',
        );
      });
    });

    modal.querySelectorAll('[data-route-fb-model]').forEach((sel) => {
      sel.addEventListener('change', () => {
        const slot = sel.getAttribute('data-route-fb-model');
        if (!state.routingDraft || !state.routingDraft[slot]) return;
        state.routingDraft[slot].fallbackModel = sel.value;
      });
    });

    document.getElementById('prov-defaults-form')?.addEventListener('submit', async (ev) => {
      ev.preventDefault();
      if (!state.routingDraft) return;
      const cleanSlot = (slot) => {
        const out = {};
        if (slot?.provider) out.provider = slot.provider;
        if (slot?.model) out.model = slot.model;
        if (slot?.effort) out.effort = slot.effort;
        if (slot?.fallbackProvider) {
          out.fallbackProvider = slot.fallbackProvider;
          out.failoverStrategy = slot.failoverStrategy || 'on_failure';
        }
        if (slot?.fallbackModel) out.fallbackModel = slot.fallbackModel;
        return out;
      };
      try {
        const next = await apiClient.updateProviderDefaults({
          defaultProvider: state.routingDraft.defaultProvider || '',
          defaultModel: state.routingDraft.defaultModel || '',
          subagentDefaults: {
            ceo: cleanSlot(state.routingDraft.ceo),
            explicit: cleanSlot(state.routingDraft.explicit),
            implicit: cleanSlot(state.routingDraft.implicit),
            worker: cleanSlot(state.routingDraft.worker),
            planner: cleanSlot(state.routingDraft.planner),
            task_review: cleanSlot(state.routingDraft.task_review),
            memory_review: cleanSlot(state.routingDraft.memory_review),
            auditor: cleanSlot(state.routingDraft.auditor),
            patrol: cleanSlot(state.routingDraft.patrol),
          },
        });
        state.routingDraft = null;
        shared.feedbackText = '✓ 已保存全局默认与子 Agent 角色路由（Provider + 模型）到 config.toml。';
        await renderModal(next);
        if (onChanged) await onChanged();
      } catch (err) {
        shared.feedbackText = `保存路由失败：${err?.message || err}`;
        await renderModal(null);
      }
    });
  };

  return bind;
}
