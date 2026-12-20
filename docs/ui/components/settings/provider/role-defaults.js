/**
 * Components layer: sole owner of provider role default binding and update controls.
 * Driven by PROVIDER_KIND_TABLE and PROVIDER_ROLE_SLOT_TABLE.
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

    const patchRowQuotaDom = (pid) => {
      const box = modal.querySelector(`[data-prov-quota-box="${CSS.escape(pid)}"]`);
      if (box) box.innerHTML = state.renderQuotaBarHtml(state.rowQuotaMap[pid]);
      const btn = modal.querySelector(`[data-prov-row-quota="${CSS.escape(pid)}"]`);
      if (btn) btn.disabled = Boolean(state.rowQuotaMap[pid]?.loading);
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
      if (getProviderKindSpec(p.kind).supportsQuota(p) && !state.rowQuotaMap[p.id]) {
        void fetchRowQuota(p.id, false);
      }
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
        const testModel = sel?.value || state.rowProbeModels[id] || target.model || modelsForProvider.call(state, pool, id)[0] || '';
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
        return { ok: true, count: models.length, source: res?.source || '', pool: res?.pool || null };
      }
      return {
        ok: false,
        count: 0,
        error: res?.error || res?.note || '未拉取到可用模型',
        pool: null,
      };
    };

    modal.querySelectorAll('[data-prov-row-discover]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const id = btn.getAttribute('data-prov-row-discover');
        const target = pool.find((x) => x.id === id);
        if (!target || state.rowDiscoverBusy[id] || state.discoverAllBusy) return;
        state.rowDiscoverBusy[id] = true;
        state.rowDiscoverResults[id] = null;
        await renderModal(result.data);
        let nextData = null;
        try {
          const outcome = await discoverAndPersistForProvider(target);
          state.rowDiscoverResults[id] = outcome;
          shared.feedbackText = outcome.ok
            ? `✓ 「${id}」已自动拉取并保存 ${outcome.count} 个支持模型。`
            : `✗ 「${id}」拉取模型失败：${outcome.error}`;
          if (outcome.ok && Array.isArray(outcome.pool) && result.data) {
            nextData = { ...result.data, pool: outcome.pool };
          }
        } catch (err) {
          const msg = err?.message || String(err);
          state.rowDiscoverResults[id] = { ok: false, count: 0, error: msg };
          shared.feedbackText = `✗ 「${id}」拉取模型失败：${msg}`;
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
      for (const t of targets) state.rowDiscoverBusy[t.id] = true;
      shared.feedbackText = `正在并发拉取 ${targets.length} 个 Provider 的支持模型…`;
      await renderModal(result.data);
      let okCount = 0;
      let failCount = 0;
      let latestPool = null;
      try {
        const outcomes = await Promise.all(targets.map(async (t) => {
          try {
            const out = await discoverAndPersistForProvider(t);
            return { id: t.id, out };
          } catch (err) {
            return { id: t.id, out: { ok: false, count: 0, error: err?.message || String(err), pool: null } };
          }
        }));
        for (const { id, out } of outcomes) {
          state.rowDiscoverResults[id] = out;
          state.rowDiscoverBusy[id] = false;
          if (out.ok) {
            okCount += 1;
            if (Array.isArray(out.pool)) latestPool = out.pool;
          } else {
            failCount += 1;
          }
        }
        shared.feedbackText = `模型拉取完成：成功 ${okCount} 个，失败 ${failCount} 个${okCount > 0 ? '（已写入 config.toml）' : ''}。`;
      } finally {
        state.discoverAllBusy = false;
        for (const t of targets) state.rowDiscoverBusy[t.id] = false;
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
        const spec = getProviderKindSpec(target.kind);
        state.cardMode = 'edit';
        state.editingId = id;
        state.draft = hydrateProviderEditDraft(target, modelsForProvider.call(state, pool, id));
        state.codexAuthState = target.oauthStatus || null;
        state.codexStep = target.oauthStatus?.authorized ? 3 : 2;
        state.probeSelectedModel = state.draft.models[0] || '';
        state.probeState = null;
        state.discoverNote = '';
        state.showHeaders = state.draft.headers.length > 0;
        state.saveBusy = false;
        state.saveFeedback = null;
        shared.feedbackText = '';
        await renderModal(result.data);
        const shouldAutoDiscover = spec.supportsOAuth
          ? Boolean(target.oauthStatus?.authorized)
          : state.draft.models.length <= 1;
        if (shouldAutoDiscover) {
          await state.runDiscoverForDraft?.(true);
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
          await onChanged?.();
        } catch (err) {
          shared.feedbackText = `移除失败：${err?.message || err}`;
          await renderModal(null);
        }
      });
    });

    const rebuildModelSelectInPlace = (selEl, availModels, selectedModel, emptyFallback) => {
      if (!selEl) return;
      selEl.innerHTML = [
        `<option value="">${availModels.length > 0 ? `（默认：${state.esc(availModels[0])}）` : emptyFallback}</option>`,
        ...availModels.map((m) => `<option value="${state.esc(m)}" ${selectedModel === m ? 'selected' : ''}>${state.esc(m)}</option>`),
        ...(selectedModel && !availModels.includes(selectedModel)
          ? [`<option value="${state.esc(selectedModel)}" selected>${state.esc(selectedModel)} (自定义)</option>`]
          : []),
      ].join('');
      selEl.value = selectedModel || '';
    };

    modal.querySelectorAll('[data-prov-section]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const nextSec = btn.getAttribute('data-prov-section') === 'routing' ? 'routing' : 'pool';
        if (state.activeSection === nextSec) return;
        state.activeSection = nextSec;
        state.routingFeedback = null;
        await renderModal(result.data);
      });
    });

    modal.querySelectorAll('[data-prov-routing-zone]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const nextZone = btn.getAttribute('data-prov-routing-zone') === 'projects' ? 'projects' : 'global';
        state.activeSection = 'routing';
        state.routingZone = nextZone;
        if (nextZone === 'global') {
          state.routingScope = 'global';
        } else if (state.routingScope === 'global') {
          // Stay on overview list when entering projects zone.
          state.routingScope = 'global';
        }
        state.routingDraft = null;
        state.routingFeedback = null;
        await renderModal(result.data);
      });
    });

    modal.querySelectorAll('[data-open-routing-scope]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const targetScope = btn.getAttribute('data-open-routing-scope');
        if (!targetScope) return;
        state.activeSection = 'routing';
        state.routingZone = 'projects';
        state.routingScope = targetScope;
        state.routingDraft = null;
        state.routingFeedback = null;
        await renderModal(result.data);
      });
    });

    document.getElementById('prov-back-projects-btn')?.addEventListener('click', async () => {
      state.activeSection = 'routing';
      state.routingZone = 'projects';
      state.routingScope = 'global';
      state.routingDraft = null;
      state.routingFeedback = null;
      await renderModal(result.data);
    });

    modal.querySelector('[data-route-scope]')?.addEventListener('change', async (ev) => {
      state.routingScope = ev.target.value || 'global';
      state.routingDraft = null;
      state.routingFeedback = null;
      await renderModal(result.data);
    });

    const clearProjectOverride = async (pid) => {
      if (!pid || pid === 'global' || pid === 'ceo' || state.routingSaveBusy) return;
      state.routingSaveBusy = true;
      state.routingFeedback = { kind: 'info', text: '正在清除项目独立覆盖并恢复继承全局默认…' };
      await renderModal(result.data);
      try {
        const next = await apiClient.updateProviderDefaults({
          projectId: pid,
          clearProjectOverride: true,
        });
        state.routingDraft = null;
        state.routingSaveBusy = false;
        state.routingScope = 'global';
        state.routingZone = 'projects';
        const msg = '✓ 已清除该项目独立配置，恢复继承全局默认路由。';
        state.routingFeedback = { kind: 'ok', text: msg };
        shared.feedbackText = msg;
        await renderModal(next);
        await onChanged?.();
      } catch (err) {
        state.routingSaveBusy = false;
        const msg = `恢复全局默认失败：${err?.message || err}`;
        state.routingFeedback = { kind: 'err', text: msg };
        shared.feedbackText = msg;
        await renderModal(result.data);
      }
    };

    modal.querySelectorAll('[data-quick-clear-scope]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const pid = btn.getAttribute('data-quick-clear-scope');
        if (pid) await clearProjectOverride(pid);
      });
    });

    document.getElementById('prov-clear-project-override-btn')?.addEventListener('click', async () => {
      await clearProjectOverride(state.routingScope);
    });

    modal.querySelectorAll('[data-route-prov]').forEach((sel) => {
      sel.addEventListener('change', () => {
        state.routingFeedback = null;
        const slot = sel.getAttribute('data-route-prov');
        const val = sel.value;
        if (!state.routingDraft) return;
        const fallbackBaseProv = (state.routingScope && state.routingScope !== 'global') ? (result.data?.defaultProvider || '') : '';
        if (slot === 'global') {
          state.routingDraft.defaultProvider = val;
          const avail = modelsForProvider.call(state, pool, val || fallbackBaseProv);
          state.routingDraft.defaultModel = val ? (avail[0] || '') : '';
          rebuildModelSelectInPlace(modal.querySelector('select[data-route-model="global"]'), avail, state.routingDraft.defaultModel, '（跟随默认）');
          for (const { key } of PROVIDER_ROLE_SLOT_TABLE) {
            if (state.routingDraft[key] && !state.routingDraft[key].provider) {
              rebuildModelSelectInPlace(modal.querySelector(`select[data-route-model="${key}"]`), avail, state.routingDraft[key].model || '', '（跟随默认）');
            }
          }
        } else if (state.routingDraft[slot]) {
          state.routingDraft[slot].provider = val;
          const avail = modelsForProvider.call(state, pool, val || state.routingDraft.defaultProvider || fallbackBaseProv);
          state.routingDraft[slot].model = val ? (avail[0] || '') : '';
          rebuildModelSelectInPlace(modal.querySelector(`select[data-route-model="${slot}"]`), avail, state.routingDraft[slot].model, '（跟随默认）');
        }
      });
    });

    modal.querySelectorAll('[data-route-model]').forEach((sel) => {
      sel.addEventListener('change', () => {
        state.routingFeedback = null;
        const slot = sel.getAttribute('data-route-model');
        if (!state.routingDraft) return;
        if (slot === 'global') state.routingDraft.defaultModel = sel.value;
        else if (state.routingDraft[slot]) state.routingDraft[slot].model = sel.value;
      });
    });

    modal.querySelectorAll('[data-route-effort]').forEach((sel) => {
      sel.addEventListener('change', () => {
        state.routingFeedback = null;
        const slot = sel.getAttribute('data-route-effort');
        if (state.routingDraft?.[slot]) state.routingDraft[slot].effort = sel.value;
      });
    });

    modal.querySelectorAll('[data-route-fb-strategy]').forEach((sel) => {
      sel.addEventListener('change', () => {
        state.routingFeedback = null;
        const slot = sel.getAttribute('data-route-fb-strategy');
        if (!state.routingDraft?.[slot]) return;
        const val = sel.value === 'disabled' ? 'disabled' : 'on_failure';
        state.routingDraft[slot].failoverStrategy = val;
        const fbProvEl = modal.querySelector(`select[data-route-fb-prov="${slot}"]`);
        const fbModelEl = modal.querySelector(`select[data-route-fb-model="${slot}"]`);
        if (val === 'disabled') {
          state.routingDraft[slot].fallbackProvider = '';
          state.routingDraft[slot].fallbackModel = '';
          if (fbProvEl) { fbProvEl.value = ''; fbProvEl.disabled = true; }
          if (fbModelEl) { fbModelEl.value = ''; fbModelEl.disabled = true; }
        } else {
          if (fbProvEl) fbProvEl.disabled = false;
          if (fbModelEl) fbModelEl.disabled = false;
        }
      });
    });

    modal.querySelectorAll('[data-route-fb-prov]').forEach((sel) => {
      sel.addEventListener('change', () => {
        state.routingFeedback = null;
        const slot = sel.getAttribute('data-route-fb-prov');
        if (!state.routingDraft?.[slot]) return;
        state.routingDraft[slot].fallbackProvider = sel.value;
        state.routingDraft[slot].fallbackModel = '';
        if (sel.value && state.routingDraft[slot].failoverStrategy === 'disabled') {
          state.routingDraft[slot].failoverStrategy = 'on_failure';
          const stratEl = modal.querySelector(`select[data-route-fb-strategy="${slot}"]`);
          if (stratEl) stratEl.value = 'on_failure';
        }
        rebuildModelSelectInPlace(
          modal.querySelector(`select[data-route-fb-model="${slot}"]`),
          modelsForProvider.call(state, pool, sel.value),
          '',
          '（自动）',
        );
      });
    });

    modal.querySelectorAll('[data-route-fb-model]').forEach((sel) => {
      sel.addEventListener('change', () => {
        state.routingFeedback = null;
        const slot = sel.getAttribute('data-route-fb-model');
        if (state.routingDraft?.[slot]) state.routingDraft[slot].fallbackModel = sel.value;
      });
    });

    document.getElementById('prov-defaults-form')?.addEventListener('submit', async (ev) => {
      ev.preventDefault();
      if (!state.routingDraft || state.routingSaveBusy) return;
      const cleanSlot = (slot) => {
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
        subagentDefaults.ceo = cleanSlot(state.routingDraft.ceo);
      } else {
        for (const { key } of PROVIDER_ROLE_SLOT_TABLE) {
          if (key === 'ceo' && result.data?.subagentDefaults?.ceo && !scopedProjectId) {
            subagentDefaults.ceo = { ...result.data.subagentDefaults.ceo };
            continue;
          }
          subagentDefaults[key] = cleanSlot(state.routingDraft[key]);
        }
      }
      let imageGeneration;
      if (!scopedProjectId && !isCeoScope) {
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
        imageGeneration = {
          outputDir: outDirEl?.value?.trim() || null,
          autoDeliverToMobile: autoEl ? Boolean(autoEl.checked) : true,
          defaultSize: sizeEl?.value?.trim() || null,
          defaultQuality: qualEl?.value?.trim() || null,
          providerProtocols,
        };
      }
      state.routingSaveBusy = true;
      state.routingFeedback = {
        kind: 'info',
        text: isCeoScope
          ? '正在保存 CEO 路由到 config.toml…'
          : (scopedProjectId ? '正在保存项目覆盖路由到 config.toml…' : '正在保存默认路由到 config.toml…'),
      };
      await renderModal(result.data);
      try {
        const next = await apiClient.updateProviderDefaults({
          ...(scopedProjectId ? { projectId: scopedProjectId } : {}),
          defaultProvider: isCeoScope ? (result.data?.defaultProvider || '') : (state.routingDraft.defaultProvider || ''),
          defaultModel: isCeoScope ? (result.data?.defaultModel || '') : (state.routingDraft.defaultModel || ''),
          subagentDefaults,
          ...(imageGeneration ? { imageGeneration } : {}),
        });
        state.routingDraft = null;
        state.routingSaveBusy = false;
        const warnings = Array.isArray(next?.warnings) ? next.warnings.filter(Boolean) : [];
        if (warnings.length > 0) {
          const msg = `✓ 已保存${isCeoScope ? ' CEO ' : (scopedProjectId ? '项目覆盖' : '默认与角色')}路由到 config.toml（提示：${warnings.join('；')}）`;
          state.routingFeedback = { kind: 'warn', text: msg };
          shared.feedbackText = msg;
        } else {
          const msg = isCeoScope
            ? '✓ 已保存 CEO 交互总控路由到 config.toml。'
            : (scopedProjectId
              ? '✓ 已保存项目独立 Provider 覆盖路由到 config.toml（未填写项继承全局默认，覆盖项默认禁止继承全局回退）。'
              : '✓ 已保存全局默认与子 Agent 角色路由（Provider + 模型）到 config.toml。');
          state.routingFeedback = { kind: 'ok', text: msg };
          shared.feedbackText = msg;
        }
        await renderModal(next);
        await onChanged?.();
      } catch (err) {
        state.routingSaveBusy = false;
        const msg = `保存路由失败：${err?.message || err}`;
        state.routingFeedback = { kind: 'err', text: msg };
        shared.feedbackText = msg;
        await renderModal(result.data);
      }
    });
  };
}
