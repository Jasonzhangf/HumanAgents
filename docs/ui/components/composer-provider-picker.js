/**
 * Components layer: two-step cascading Provider -> Model picker for the session composer.
 * Reuses the `.ha-select-sheet-*` overlay/dialog shell for consistent dark-theme presentation
 * on both desktop (centered dialog) and mobile (bottom sheet).
 */

import { apiClient } from '../api/client.js';
import { esc } from '../operators/task-tree.js';
import { getProviderKindSpec } from '../operators/provider-kind-table.js';

let activePickerEl = null;

export function formatProviderKindBadge(kind) {
  const spec = getProviderKindSpec(kind);
  if (spec.kind === 'codex-oauth') return '[Codex]';
  if (spec.kind === 'agy') return '[AGY]';
  if (spec.kind === 'pi') return '[Pi]';
  if (spec.kind === 'http') return '[HTTP]';
  return spec.label ? `[${spec.label}]` : '';
}

export function collectProviderModels(providerId, providers = [], providerPool = []) {
  const pid = String(providerId || '').trim();
  if (!pid) return [];
  const out = [];
  const push = (raw) => {
    const clean = String(raw || '').trim();
    if (clean && !out.includes(clean)) out.push(clean);
  };
  const poolEntry = (Array.isArray(providerPool) ? providerPool : []).find((p) => p && p.id === pid);
  if (poolEntry) {
    if (Array.isArray(poolEntry.models)) {
      for (const m of poolEntry.models) push(m);
    }
    if (poolEntry.model) push(poolEntry.model);
  }
  const provEntry = (Array.isArray(providers) ? providers : []).find((p) => p && p.id === pid);
  if (provEntry) {
    if (Array.isArray(provEntry.models)) {
      for (const m of provEntry.models) push(m);
    }
    if (provEntry.model) push(provEntry.model);
  }
  return out;
}

export function buildProviderListRowsHtml({
  providers = [],
  providerPool = [],
  activeProviderId = '',
  effectiveDefaultProviderId = '',
  effectiveDefaultModelId = '',
  hasProjectOverride = false,
}) {
  const list = Array.isArray(providers) ? providers : [];
  const defProv = list.find((p) => p && p.id === effectiveDefaultProviderId)
    || (Array.isArray(providerPool) ? providerPool : []).find((p) => p && p.id === effectiveDefaultProviderId);
  const defLabel = defProv ? (defProv.label || defProv.id) : (effectiveDefaultProviderId || '系统角色路由');
  const defSummary = effectiveDefaultModelId ? `${defLabel} · ${effectiveDefaultModelId}` : defLabel;
  const followSelected = !hasProjectOverride;
  const rows = [
    `<button type="button" class="ha-select-sheet-item ha-picker-prov-item${followSelected ? ' is-selected' : ''}" data-picker-follow-default="1">
      <span class="ha-picker-item-main">
        <span class="ha-select-sheet-item-label">跟随全局默认</span>
        <span class="ha-picker-item-sub">${esc(defSummary)}</span>
      </span>
      <span class="ha-select-sheet-item-check">${followSelected ? '✓' : ''}</span>
    </button>`,
  ];

  for (const p of list) {
    if (!p || !p.id) continue;
    const badge = formatProviderKindBadge(p.kind);
    const title = p.label || p.id;
    const models = collectProviderModels(p.id, list, providerPool);
    const isActive = hasProjectOverride && activeProviderId === p.id;
    const subParts = [];
    if (p.label && p.label !== p.id) subParts.push(p.id);
    subParts.push(`${models.length} 个模型`);
    if (p.isDefault) subParts.push('全局默认');
    rows.push(`<button type="button" class="ha-select-sheet-item ha-picker-prov-item${isActive ? ' is-selected' : ''}" data-picker-provider="${esc(p.id)}">
      <span class="ha-picker-item-main">
        <span class="ha-select-sheet-item-label">${badge ? `<span class="ha-picker-kind-tag">${esc(badge)}</span>` : ''}${esc(title)}</span>
        <span class="ha-picker-item-sub">${esc(subParts.join(' · '))}</span>
      </span>
      <span class="ha-picker-item-tail">
        ${isActive ? '<span class="ha-select-sheet-item-check">✓</span>' : ''}
        <span class="ha-picker-arrow" aria-hidden="true">›</span>
      </span>
    </button>`);
  }
  return rows.join('');
}

export function buildModelListRowsHtml({
  provider = null,
  models = [],
  selectedModelId = '',
  isActiveProvider = false,
  query = '',
}) {
  const q = String(query || '').trim().toLowerCase();
  const list = Array.isArray(models) ? models : [];
  const defModel = provider?.model || list[0] || '';
  const rows = [];
  if (!q || '默认模型'.includes(q) || String(defModel).toLowerCase().includes(q)) {
    const isDefSelected = isActiveProvider && !selectedModelId;
    rows.push(`<button type="button" class="ha-select-sheet-item ha-picker-model-item${isDefSelected ? ' is-selected' : ''}" data-picker-model="">
      <span class="ha-picker-item-main">
        <span class="ha-select-sheet-item-label">使用该 Provider 默认模型</span>
        <span class="ha-picker-item-sub">${esc(defModel || '由网关自动决定')}</span>
      </span>
      <span class="ha-select-sheet-item-check">${isDefSelected ? '✓' : ''}</span>
    </button>`);
  }
  for (const m of list) {
    if (q && !String(m).toLowerCase().includes(q)) continue;
    const isSel = isActiveProvider && selectedModelId === m;
    rows.push(`<button type="button" class="ha-select-sheet-item ha-picker-model-item${isSel ? ' is-selected' : ''}" data-picker-model="${esc(m)}">
      <span class="ha-select-sheet-item-label">${esc(m)}</span>
      <span class="ha-select-sheet-item-check">${isSel ? '✓' : ''}</span>
    </button>`);
  }
  if (isActiveProvider && selectedModelId && !list.includes(selectedModelId) && (!q || selectedModelId.toLowerCase().includes(q))) {
    rows.push(`<button type="button" class="ha-select-sheet-item ha-picker-model-item is-selected" data-picker-model="${esc(selectedModelId)}">
      <span class="ha-select-sheet-item-label">${esc(selectedModelId)} (当前自定义)</span>
      <span class="ha-select-sheet-item-check">✓</span>
    </button>`);
  }
  return rows.length > 0
    ? rows.join('')
    : '<div class="ha-select-sheet-empty">无匹配模型，可尝试点击右上角「刷新模型」</div>';
}

export function closeComposerProviderPicker() {
  if (activePickerEl) {
    activePickerEl.remove();
    activePickerEl = null;
  }
}

export function openComposerProviderPicker({
  providers = [],
  providerPool = [],
  activeProjectId = '',
  activeProjectName = '',
  routingScope = '',
  activeOverride = null,
  selectedProviderId = '',
  selectedModelId = '',
  effectiveDefaultProviderId = '',
  effectiveDefaultModelId = '',
  onSelect = null,
  onOpenProjectSettings = null,
  onPoolUpdated = null,
  discoverModelsFn = null,
} = {}) {
  if (typeof document === 'undefined') return null;
  closeComposerProviderPicker();

  const discoverFn = discoverModelsFn || ((req) => apiClient.discoverProviderModels(req));
  const hasProjectScope = Boolean(activeProjectId && activeProjectId !== 'global');
  const hasProjectOverride = Boolean(
    activeOverride && (activeOverride.defaultProvider || activeOverride.defaultModel)
  );
  const currentActiveProvId = selectedProviderId || (hasProjectOverride ? effectiveDefaultProviderId : '');
  let localPool = Array.isArray(providerPool) ? [...providerPool] : [];
  let localProviders = Array.isArray(providers) ? [...providers] : [];
  let step = 'provider';
  let chosenProviderId = '';
  let searchQuery = '';
  let discoverBusy = false;
  let discoverStatusText = '';
  let discoverErrorText = '';
  const autoDiscoveredIds = new Set();

  const overlay = document.createElement('div');
  overlay.className = 'ha-select-sheet-overlay ha-provider-picker-overlay';
  overlay.setAttribute('role', 'dialog');
  overlay.setAttribute('aria-modal', 'true');
  overlay.setAttribute('aria-label', '选择 Provider 与模型');

  const findProvider = (pid) => localProviders.find((p) => p && p.id === pid)
    || localPool.find((p) => p && p.id === pid)
    || null;

  const findPoolEntry = (pid) => localPool.find((p) => p && p.id === pid) || null;

  const triggerDiscoverForProvider = async (pid, { silent = false } = {}) => {
    if (discoverBusy) return;
    const prov = findProvider(pid);
    const poolEntry = findPoolEntry(pid);
    if (!prov && !poolEntry) return;
    discoverBusy = true;
    discoverErrorText = '';
    discoverStatusText = silent ? '正在自动拉取支持模型…' : '正在拉取最新支持模型…';
    render();
    try {
      const res = await discoverFn({
        id: pid,
        kind: poolEntry?.kind || prov?.kind || 'http',
        protocol: poolEntry?.protocol || prov?.protocol || undefined,
        baseUrl: poolEntry?.baseUrl || prov?.baseUrl || undefined,
        persist: true,
      });
      if (Array.isArray(res?.pool)) {
        localPool = res.pool;
        onPoolUpdated?.(res.pool);
      }
      const fetched = Array.isArray(res?.models) ? res.models : [];
      if (res?.ok !== false && fetched.length > 0) {
        const existingIdx = localPool.findIndex((p) => p && p.id === pid);
        if (existingIdx >= 0) {
          localPool = localPool.map((p) => (p && p.id === pid ? { ...p, models: fetched } : p));
        }
        discoverStatusText = `已拉取 ${fetched.length} 个支持模型${res?.persisted ? '并保存' : ''}`;
      } else {
        discoverStatusText = '';
        discoverErrorText = res?.error || res?.note || '未拉取到可用模型';
      }
    } catch (err) {
      discoverStatusText = '';
      discoverErrorText = `拉取模型失败：${err?.message || err}`;
    } finally {
      discoverBusy = false;
      if (overlay.isConnected) render();
    }
  };

  const render = () => {
    const isCeoScope = routingScope === 'ceo' || (!hasProjectScope && activeProjectId === 'global');
    const scopeText = hasProjectScope
      ? `项目：${activeProjectName || activeProjectId}`
      : (isCeoScope ? 'CEO 独立路由 (global:ceo)' : '当前会话');
    const footerHtml = hasProjectScope
      ? `<div class="ha-picker-footer">
          <button type="button" class="subtle-btn ha-picker-detail-btn" data-picker-open-settings="1">在系统设置中细化该项目配置 →</button>
        </div>`
      : (isCeoScope
        ? `<div class="ha-picker-footer">
            <button type="button" class="subtle-btn ha-picker-detail-btn" data-picker-open-settings="1">在系统设置中细化 CEO 路由 →</button>
          </div>`
        : '');

    if (step === 'provider') {
      overlay.innerHTML = `
        <div class="ha-select-sheet-backdrop" data-picker-close="1"></div>
        <div class="ha-select-sheet-dialog ha-provider-picker-dialog">
          <div class="ha-select-sheet-handle" aria-hidden="true"></div>
          <div class="ha-select-sheet-head">
            <div class="ha-picker-head-title">
              <strong class="ha-select-sheet-title">选择 Provider</strong>
              <span class="ha-picker-head-sub">${esc(scopeText)} · 选择后再挑选模型</span>
            </div>
            <button type="button" class="subtle-btn" data-picker-close="1">关闭</button>
          </div>
          <div class="ha-select-sheet-list">
            ${buildProviderListRowsHtml({
              providers: localProviders,
              providerPool: localPool,
              activeProviderId: currentActiveProvId,
              effectiveDefaultProviderId,
              effectiveDefaultModelId,
              hasProjectOverride,
            })}
          </div>
          ${footerHtml}
        </div>
      `;
      return;
    }

    const prov = findProvider(chosenProviderId);
    const models = collectProviderModels(chosenProviderId, localProviders, localPool);
    const isActiveProvider = currentActiveProvId === chosenProviderId;
    const provLabel = prov ? (prov.label || prov.id) : chosenProviderId;
    const statusHtml = discoverStatusText
      ? `<div class="ha-picker-status-bar">${esc(discoverStatusText)}</div>`
      : (discoverErrorText
        ? `<div class="ha-picker-status-bar is-error">${esc(discoverErrorText)}</div>`
        : '');
    const searchHtml = models.length > 8
      ? `<div class="ha-select-sheet-search-wrap">
          <input type="search" class="ws-modal-input ha-select-sheet-search" id="ha-picker-model-search" value="${esc(searchQuery)}" placeholder="搜索 ${models.length} 个模型..." autocomplete="off" />
        </div>`
      : '';

    overlay.innerHTML = `
      <div class="ha-select-sheet-backdrop" data-picker-close="1"></div>
      <div class="ha-select-sheet-dialog ha-provider-picker-dialog">
        <div class="ha-select-sheet-handle" aria-hidden="true"></div>
        <div class="ha-select-sheet-head ha-picker-step2-head">
          <button type="button" class="subtle-btn ha-picker-back-btn" data-picker-back="1">← Provider</button>
          <div class="ha-picker-head-title">
            <strong class="ha-select-sheet-title">${esc(provLabel)}</strong>
            <span class="ha-picker-head-sub">${models.length} 个可用模型</span>
          </div>
          <div class="ha-picker-head-actions">
            <button type="button" class="subtle-btn" data-picker-refresh-models="1" ${discoverBusy ? 'disabled' : ''}>${discoverBusy ? '拉取中…' : '刷新模型'}</button>
            <button type="button" class="subtle-btn" data-picker-close="1">关闭</button>
          </div>
        </div>
        ${statusHtml}
        ${searchHtml}
        <div class="ha-select-sheet-list" id="ha-picker-model-list">
          ${buildModelListRowsHtml({
            provider: prov,
            models,
            selectedModelId: selectedModelId || '',
            isActiveProvider,
            query: searchQuery,
          })}
        </div>
        ${footerHtml}
      </div>
    `;

    const selectedEl = overlay.querySelector('#ha-picker-model-list .is-selected');
    selectedEl?.scrollIntoView?.({ block: 'center' });
  };

  overlay.addEventListener('input', (ev) => {
    const searchEl = ev.target?.closest?.('#ha-picker-model-search');
    if (!searchEl) return;
    searchQuery = searchEl.value || '';
    const listEl = overlay.querySelector('#ha-picker-model-list');
    if (listEl) {
      listEl.innerHTML = buildModelListRowsHtml({
        provider: findProvider(chosenProviderId),
        models: collectProviderModels(chosenProviderId, localProviders, localPool),
        selectedModelId: selectedModelId || '',
        isActiveProvider: currentActiveProvId === chosenProviderId,
        query: searchQuery,
      });
    }
  });

  overlay.addEventListener('click', (ev) => {
    if (ev.target.closest?.('[data-picker-close]')) {
      closeComposerProviderPicker();
      return;
    }
    if (ev.target.closest?.('[data-picker-open-settings]')) {
      closeComposerProviderPicker();
      onOpenProjectSettings?.(activeProjectId);
      return;
    }
    if (ev.target.closest?.('[data-picker-back]')) {
      step = 'provider';
      searchQuery = '';
      discoverStatusText = '';
      discoverErrorText = '';
      render();
      return;
    }
    if (ev.target.closest?.('[data-picker-refresh-models]')) {
      if (chosenProviderId) {
        void triggerDiscoverForProvider(chosenProviderId, { silent: false });
      }
      return;
    }
    if (ev.target.closest?.('[data-picker-follow-default]')) {
      closeComposerProviderPicker();
      onSelect?.({ providerId: '', modelId: '' });
      return;
    }
    const provBtn = ev.target.closest?.('button[data-picker-provider]');
    if (provBtn) {
      chosenProviderId = provBtn.getAttribute('data-picker-provider') || '';
      if (!chosenProviderId) return;
      step = 'model';
      searchQuery = '';
      discoverStatusText = '';
      discoverErrorText = '';
      render();
      const cachedModels = collectProviderModels(chosenProviderId, localProviders, localPool);
      if (cachedModels.length <= 1 && !autoDiscoveredIds.has(chosenProviderId)) {
        autoDiscoveredIds.add(chosenProviderId);
        void triggerDiscoverForProvider(chosenProviderId, { silent: true });
      }
      return;
    }
    const modelBtn = ev.target.closest?.('button[data-picker-model]');
    if (modelBtn) {
      const nextModel = modelBtn.getAttribute('data-picker-model') ?? '';
      const nextProv = chosenProviderId;
      closeComposerProviderPicker();
      onSelect?.({ providerId: nextProv, modelId: nextModel });
    }
  });

  const onKeyDown = (ev) => {
    if (ev.key === 'Escape' && overlay.isConnected) {
      closeComposerProviderPicker();
      document.removeEventListener('keydown', onKeyDown);
    }
  };
  document.addEventListener('keydown', onKeyDown);

  document.body.appendChild(overlay);
  activePickerEl = overlay;
  render();
  return overlay;
}
