/**
 * Components layer: auto-save routing table events and compact pool row menu binder.
 */

import {
  PROVIDER_ROLE_SLOT_TABLE,
  getProviderKindSpec,
  hydrateProviderEditDraft,
} from '../../../operators/provider-kind-table.js';

export function createRoleDefaultsBinder(state) {
  const { apiClient, modal, renderModal, onChanged, stopOAuthPolling, shared, modelsForProvider } = state;

  return (result) => {
    const pool = result.pool || [];

    const fetchRowQuota = async (pid, forceRefresh = false) => {
      state.rowQuotaMap[pid] = { loading: true };
      try {
        const q = await apiClient.getProviderQuota(pid, forceRefresh);
        state.rowQuotaMap[pid] = { loading: false, ...q };
      } catch (err) {
        state.rowQuotaMap[pid] = { loading: false, error: err?.message || String(err) };
      }
      if (state.activeSection === 'pool') {
        await renderModal(result.data);
      }
    };

    if (state.activeSection === 'pool') {
      for (const p of pool) {
        if (getProviderKindSpec(p.kind).supportsQuota(p) && !state.rowQuotaMap[p.id]) {
          void fetchRowQuota(p.id, false);
        }
      }
    }

    const buildCleanSlot = (slot) => {
      const out = {};
      if (slot?.provider) out.provider = slot.provider;
      if (slot?.model) out.model = slot.model;
      if (slot?.effort) out.effort = slot.effort;
      const strat = String(slot?.failoverStrategy || '').trim().toLowerCase();
      if (strat === 'disabled' || strat === 'none') {
        out.failoverStrategy = 'disabled';
      } else if (slot?.fallbackProvider) {
        out.fallbackProvider = slot.fallbackProvider;
        out.failoverStrategy = 'on_failure';
        if (slot?.fallbackModel) out.fallbackModel = slot.fallbackModel;
      }
      return out;
    };

    const commitRoutingPatch = async (slotKey, mutator, { closePopover = true, extraImageGen = null } = {}) => {
      if (!state.routingDraft) return;
      mutator(state.routingDraft);
      if (closePopover) state.activePopover = null;
      state.savingSlotKey = slotKey;
      state.slotErrors = { ...(state.slotErrors || {}) };
      delete state.slotErrors[slotKey];
      state.routingFeedback = null;
      await renderModal(result.data);

      const isCeoScope = state.routingScope === 'ceo';
      const scopedProjectId = (state.routingScope && state.routingScope !== 'global' && !isCeoScope)
        ? state.routingScope
        : undefined;
      const subagentDefaults = {};
      if (isCeoScope) {
        const existingGlobal = result.data?.subagentDefaults || {};
        for (const [k, v] of Object.entries(existingGlobal)) {
          if (k !== 'ceo' && v && typeof v === 'object') subagentDefaults[k] = { ...v };
        }
        subagentDefaults.ceo = buildCleanSlot(state.routingDraft.ceo);
      } else {
        for (const { key } of PROVIDER_ROLE_SLOT_TABLE) {
          if (key === 'ceo' && result.data?.subagentDefaults?.ceo && !scopedProjectId) {
            subagentDefaults.ceo = { ...result.data.subagentDefaults.ceo };
            continue;
          }
          subagentDefaults[key] = buildCleanSlot(state.routingDraft[key]);
        }
      }

      try {
        const next = await apiClient.updateProviderDefaults({
          ...(scopedProjectId ? { projectId: scopedProjectId } : {}),
          defaultProvider: isCeoScope ? (result.data?.defaultProvider || '') : (state.routingDraft.defaultProvider || ''),
          defaultModel: isCeoScope ? (result.data?.defaultModel || '') : (state.routingDraft.defaultModel || ''),
          defaultFallbackProvider: isCeoScope
            ? (result.data?.defaultFallbackProvider || '')
            : (state.routingDraft.defaultFallbackProvider || ''),
          defaultFallbackModel: isCeoScope
            ? (result.data?.defaultFallbackModel || '')
            : (state.routingDraft.defaultFallbackModel || ''),
          ...(scopedProjectId ? {
            defaultFailoverStrategy: state.routingDraft.defaultFailoverStrategy || '',
          } : {}),
          subagentDefaults,
          ...(extraImageGen ? { imageGeneration: extraImageGen } : {}),
        });
        state.savingSlotKey = '';
        state.routingDraft = null;
        shared.feedbackText = '';
        await renderModal(next);
        await onChanged?.();
      } catch (err) {
        const msg = `保存失败：${err?.message || err}`;
        state.savingSlotKey = '';
        state.slotErrors[slotKey] = msg;
        state.routingFeedback = { kind: 'err', text: msg };
        await renderModal(result.data);
      }
    };

    modal.querySelectorAll('[data-prov-section]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const nextSec = btn.getAttribute('data-prov-section') === 'pool' ? 'pool' : 'routing';
        if (state.activeSection === nextSec) return;
        state.activeSection = nextSec;
        state.activePopover = null;
        state.routingFeedback = null;
        await renderModal(result.data);
      });
    });

    modal.querySelectorAll('[data-prov-scope-pill]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const nextScope = btn.getAttribute('data-prov-scope-pill') || 'global';
        if (state.routingScope === nextScope) return;
        state.routingScope = nextScope;
        state.routingDraft = null;
        state.activePopover = null;
        state.routingFeedback = null;
        await renderModal(result.data);
      });
    });

    modal.querySelector('[data-toggle-more-roles]')?.addEventListener('click', async () => {
      state.showMoreRoles = !state.showMoreRoles;
      await renderModal(result.data);
    });

    modal.querySelectorAll('[data-open-route-popover]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const kind = btn.getAttribute('data-open-route-popover');
        const slotKey = btn.getAttribute('data-slot-key') || '';
        const curProv = btn.getAttribute('data-cur-prov') || '';
        if (state.activePopover?.kind === kind && state.activePopover?.slotKey === slotKey) {
          state.activePopover = null;
        } else {
          state.activePopover = {
            kind,
            slotKey,
            leftProviderId: curProv || result.data?.defaultProvider || pool[0]?.id || '',
            query: '',
          };
        }
        await renderModal(result.data);
      });
    });

    modal.querySelectorAll('[data-close-route-popover]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        state.activePopover = null;
        await renderModal(result.data);
      });
    });

    modal.querySelectorAll('[data-pick-left-provider]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const pid = btn.getAttribute('data-pick-left-provider') || '';
        if (state.activePopover) {
          state.activePopover.leftProviderId = pid;
        }
        await renderModal(result.data);
      });
    });

    modal.querySelector('[data-prov-picker-search]')?.addEventListener('input', (ev) => {
      if (!state.activePopover) return;
      state.activePopover.query = ev.target.value || '';
      const q = state.activePopover.query.trim().toLowerCase();
      modal.querySelectorAll('.prov-two-col-right .prov-pick-row').forEach((row) => {
        const txt = String(row.textContent || '').toLowerCase();
        row.style.display = (!q || txt.includes(q)) ? '' : 'none';
      });
    });

    modal.querySelectorAll('[data-pick-route-model]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const slotKey = btn.getAttribute('data-slot-key') || '';
        const prov = btn.getAttribute('data-pick-prov') || '';
        const model = btn.getAttribute('data-pick-route-model') || '';
        await commitRoutingPatch(slotKey, (draft) => {
          if (slotKey === 'global') {
            draft.defaultProvider = prov;
            draft.defaultModel = model;
          } else if (draft[slotKey]) {
            draft[slotKey].provider = prov;
            draft[slotKey].model = model;
          }
        });
      });
    });

    modal.querySelectorAll('[data-pick-route-effort]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const slotKey = btn.getAttribute('data-slot-key') || '';
        const effort = btn.getAttribute('data-pick-route-effort') || '';
        await commitRoutingPatch(slotKey, (draft) => {
          if (draft[slotKey]) draft[slotKey].effort = effort;
        });
      });
    });

    modal.querySelectorAll('[data-pick-route-fb-mode]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const slotKey = btn.getAttribute('data-slot-key') || '';
        const mode = btn.getAttribute('data-pick-route-fb-mode') || 'none';
        await commitRoutingPatch(slotKey, (draft) => {
          if (slotKey === 'global') {
            draft.defaultFailoverStrategy = mode === 'disabled' ? 'disabled' : '';
            draft.defaultFallbackProvider = '';
            draft.defaultFallbackModel = '';
            return;
          }
          if (!draft[slotKey]) return;
          draft[slotKey].failoverStrategy = mode === 'disabled' ? 'disabled' : '';
          draft[slotKey].fallbackProvider = '';
          draft[slotKey].fallbackModel = '';
        });
      });
    });

    modal.querySelectorAll('[data-pick-fallback-model]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const slotKey = btn.getAttribute('data-slot-key') || '';
        const fbProv = btn.getAttribute('data-pick-prov') || '';
        const fbModel = btn.getAttribute('data-pick-fallback-model') || '';
        await commitRoutingPatch(slotKey, (draft) => {
          if (slotKey === 'global') {
            draft.defaultFailoverStrategy = fbProv ? 'on_failure' : '';
            draft.defaultFallbackProvider = fbProv;
            draft.defaultFallbackModel = fbModel;
            return;
          }
          if (!draft[slotKey]) return;
          draft[slotKey].failoverStrategy = fbProv ? 'on_failure' : '';
          draft[slotKey].fallbackProvider = fbProv;
          draft[slotKey].fallbackModel = fbModel;
        });
      });
    });

    modal.querySelector('[data-save-imggen]')?.addEventListener('click', async () => {
      const outDirEl = modal.querySelector('#imggen-output-dir');
      const autoEl = modal.querySelector('#imggen-auto-deliver');
      const sizeEl = modal.querySelector('#imggen-default-size');
      const qualEl = modal.querySelector('#imggen-default-quality');
      const providerProtocols = {};
      modal.querySelectorAll('[data-imggen-proto]').forEach((sel) => {
        const pid = sel.getAttribute('data-imggen-proto');
        const val = String(sel.value || '').trim();
        if (pid && val && val !== 'auto') providerProtocols[pid] = val;
      });
      const imageGeneration = {
        outputDir: outDirEl?.value?.trim() || null,
        autoDeliverToMobile: autoEl ? Boolean(autoEl.checked) : true,
        defaultSize: sizeEl?.value?.trim() || null,
        defaultQuality: qualEl?.value?.trim() || null,
        providerProtocols,
      };
      await commitRoutingPatch('image_gen', () => {}, { extraImageGen: imageGeneration });
    });

    document.getElementById('prov-clear-project-override-btn')?.addEventListener('click', async () => {
      const pid = state.routingScope;
      if (!pid || pid === 'global' || pid === 'ceo' || state.routingSaveBusy) return;
      state.routingSaveBusy = true;
      await renderModal(result.data);
      try {
        const next = await apiClient.updateProviderDefaults({
          projectId: pid,
          clearProjectOverride: true,
        });
        state.routingDraft = null;
        state.routingSaveBusy = false;
        state.activePopover = null;
        shared.feedbackText = `已恢复「${pid}」继承全局默认`;
        await renderModal(next);
        await onChanged?.();
      } catch (err) {
        state.routingSaveBusy = false;
        state.routingFeedback = { kind: 'err', text: `恢复失败：${err?.message || err}` };
        await renderModal(result.data);
      }
    });

    // Pool row menu & actions
    modal.querySelectorAll('[data-prov-toggle-menu]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const id = btn.getAttribute('data-prov-toggle-menu') || '';
        if (state.activePopover?.kind === 'pool_menu' && state.activePopover?.providerId === id) {
          state.activePopover = null;
        } else {
          state.activePopover = { kind: 'pool_menu', providerId: id };
        }
        await renderModal(result.data);
      });
    });

    modal.querySelectorAll('[data-prov-set-default]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const id = btn.getAttribute('data-prov-set-default') || '';
        const target = pool.find((x) => x.id === id);
        if (!target) return;
        const firstModel = target.model || modelsForProvider.call(state, pool, id)[0] || '';
        state.activePopover = null;
        try {
          const next = await apiClient.updateProviderDefaults({
            defaultProvider: id,
            defaultModel: firstModel,
          });
          state.routingDraft = null;
          shared.feedbackText = `已将「${id}」设为全局默认`;
          await renderModal(next);
          await onChanged?.();
        } catch (err) {
          shared.feedbackText = `切换失败：${err?.message || err}`;
          await renderModal(result.data);
        }
      });
    });

    modal.querySelectorAll('[data-prov-row-quota]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const id = btn.getAttribute('data-prov-row-quota');
        if (id) void fetchRowQuota(id, true);
      });
    });

    modal.querySelectorAll('[data-prov-row-probe]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const id = btn.getAttribute('data-prov-row-probe');
        const target = pool.find((x) => x.id === id);
        if (!target) return;
        const testModel = target.model || modelsForProvider.call(state, pool, id)[0] || '';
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
        } catch (err) {
          state.rowProbeResults[id] = { running: false, ok: false, latencyMs: 0, error: err?.message || String(err) };
        }
        await renderModal(result.data);
      });
    });

    modal.querySelector('[data-prov-all-probe]')?.addEventListener('click', async () => {
      const targets = pool.filter((p) => p && p.enabled !== false);
      if (targets.length === 0 || state.probeAllBusy) return;
      state.probeAllBusy = true;
      for (const t of targets) state.rowProbeResults[t.id] = { running: true };
      await renderModal(result.data);
      try {
        await Promise.all(targets.map(async (t) => {
          try {
            const res = await apiClient.probeProvider({
              id: t.id,
              kind: t.kind,
              protocol: t.protocol || undefined,
              baseUrl: t.baseUrl || undefined,
              model: t.model || modelsForProvider.call(state, pool, t.id)[0] || undefined,
            });
            state.rowProbeResults[t.id] = { running: false, ...res };
          } catch (err) {
            state.rowProbeResults[t.id] = { running: false, ok: false, error: err?.message || String(err) };
          }
        }));
      } finally {
        state.probeAllBusy = false;
      }
      await renderModal(result.data);
    });

    const discoverAndPersistForProvider = async (target) => {
      const res = await apiClient.discoverProviderModels({
        id: target.id,
        kind: target.kind,
        protocol: target.protocol || undefined,
        baseUrl: target.baseUrl || undefined,
        persist: true,
      });
      const models = Array.isArray(res?.models) ? res.models : [];
      if (res?.ok !== false && models.length > 0) {
        return { ok: true, count: models.length, pool: res?.pool || null };
      }
      return { ok: false, count: 0, error: res?.error || res?.note || '未拉取到模型', pool: null };
    };

    modal.querySelectorAll('[data-prov-row-discover]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const id = btn.getAttribute('data-prov-row-discover');
        const target = pool.find((x) => x.id === id);
        if (!target || state.rowDiscoverBusy[id] || state.discoverAllBusy) return;
        state.rowDiscoverBusy[id] = true;
        shared.feedbackText = `正在拉取 ${id} 模型…`;
        await renderModal(result.data);
        let nextData = null;
        try {
          const outcome = await discoverAndPersistForProvider(target);
          shared.feedbackText = outcome.ok
            ? `已拉取 ${id} · ${outcome.count} 个模型`
            : `拉取失败：${outcome.error}`;
          if (outcome.ok && Array.isArray(outcome.pool) && result.data) {
            nextData = { ...result.data, pool: outcome.pool };
          }
        } catch (err) {
          shared.feedbackText = `拉取失败：${err?.message || err}`;
        } finally {
          state.rowDiscoverBusy[id] = false;
        }
        await renderModal(nextData);
        if (nextData) await onChanged?.();
      });
    });

    document.getElementById('prov-discover-all-btn')?.addEventListener('click', async () => {
      const targets = pool.filter((p) => p && p.enabled !== false);
      if (targets.length === 0 || state.discoverAllBusy) return;
      state.discoverAllBusy = true;
      shared.feedbackText = '正在拉取全部模型…';
      await renderModal(result.data);
      let okCount = 0;
      let latestPool = null;
      try {
        const outcomes = await Promise.all(targets.map(async (t) => {
          try {
            return await discoverAndPersistForProvider(t);
          } catch (err) {
            return { ok: false, error: err?.message || String(err) };
          }
        }));
        for (const out of outcomes) {
          if (out.ok) {
            okCount += 1;
            if (Array.isArray(out.pool)) latestPool = out.pool;
          }
        }
        shared.feedbackText = `模型拉取完成：${okCount} / ${targets.length} 成功`;
      } finally {
        state.discoverAllBusy = false;
      }
      const nextData = (latestPool && result.data) ? { ...result.data, pool: latestPool } : null;
      await renderModal(nextData);
      if (okCount > 0) await onChanged?.();
    });

    modal.querySelectorAll('[data-prov-edit]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        stopOAuthPolling();
        const id = btn.getAttribute('data-prov-edit');
        const target = pool.find((x) => x.id === id);
        if (!target) return;
        state.cardMode = 'edit';
        state.editingId = id;
        state.activePopover = null;
        state.showAdvancedEditor = false;
        state.draft = hydrateProviderEditDraft(target, modelsForProvider.call(state, pool, id));
        state.codexAuthState = target.oauthStatus || null;
        state.probeSelectedModel = state.draft.models[0] || '';
        state.probeState = null;
        state.discoverNote = '';
        state.saveBusy = false;
        state.saveFeedback = null;
        shared.feedbackText = '';
        await renderModal(result.data);
      });
    });

    modal.querySelectorAll('[data-prov-toggle]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const id = btn.getAttribute('data-prov-toggle');
        const target = pool.find((x) => x.id === id);
        if (!target) return;
        state.activePopover = null;
        try {
          const next = await apiClient.upsertProvider({ ...target, enabled: target.enabled === false });
          state.routingDraft = null;
          shared.feedbackText = `已${target.enabled === false ? '启用' : '停用'} ${id}`;
          await renderModal(next);
          await onChanged?.();
        } catch (err) {
          shared.feedbackText = `更新失败：${err?.message || err}`;
          await renderModal(null);
        }
      });
    });

    modal.querySelectorAll('[data-prov-delete]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const id = btn.getAttribute('data-prov-delete');
        if (!id || !window.confirm(`确认移除「${id}」？`)) return;
        state.activePopover = null;
        try {
          const next = await apiClient.deleteProvider(id);
          if (state.editingId === id) {
            state.cardMode = null;
            state.editingId = null;
            state.draft = null;
          }
          state.routingDraft = null;
          shared.feedbackText = `已移除 ${id}`;
          await renderModal(next);
          await onChanged?.();
        } catch (err) {
          shared.feedbackText = `移除失败：${err?.message || err}`;
          await renderModal(null);
        }
      });
    });
  };
}
