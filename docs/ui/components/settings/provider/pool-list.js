/**
 * Components layer: table-selection minimal Provider settings renderer.
 * Driven exclusively by declarative tables in `provider-kind-table.js`.
 */

import {
  PROVIDER_KIND_TABLE,
  PROVIDER_POOL_MENU_ACTION_TABLE,
  PROVIDER_ROLE_GROUP_TABLE,
  PROVIDER_ROLE_SLOT_TABLE,
  PROVIDER_ROUTING_EFFORT_TABLE,
  PROVIDER_SETTINGS_TAB_TABLE,
  IMAGE_PROTOCOL_OPTIONS,
  doesProjectDefaultOverrideRole,
  getProviderKindSpec,
  hydrateProviderDefaultsFromBackend,
  renderEffortOptionsHtml,
  resolveEffectiveProviderEffort,
  resolveEffectiveProviderFallback,
  resolveEffectiveProviderRoute,
  resolveInheritPreviewRoute,
} from '../../../operators/provider-kind-table.js';

function isSlotCustomized(slotObj) {
  if (!slotObj) return false;
  return Boolean(
    slotObj.provider
    || slotObj.model
    || slotObj.effort
    || slotObj.fallbackProvider
    || slotObj.failoverStrategy === 'disabled',
  );
}

export function createPoolListRenderer(state) {
  const {
    apiClient, esc, formatDurationMs, shared,
    modelsForProvider, formatCompactQuotaSummary,
  } = state;

  return async (cachedData = null) => {
    const data = cachedData || await apiClient.getProviders().catch(() => null);
    if (data) hydrateProviderDefaultsFromBackend(data);
    const pool = Array.isArray(data?.pool) ? data.pool : [];
    const defaultProvider = data?.defaultProvider || '';
    const defaultModel = data?.defaultModel || '';
    const defaultFallbackProvider = data?.defaultFallbackProvider || '';
    const defaultFallbackModel = data?.defaultFallbackModel || '';
    const subDefaults = data?.subagentDefaults || {};
    const projectOverrides = data?.projectOverrides || {};
    const imageGenCfg = data?.imageGeneration || { autoDeliverToMobile: true, providerProtocols: {} };
    const projects = Array.isArray(data?.projects) ? data.projects : [];
    const hasLocalCodexAuth = Boolean(data?.hasLocalCodexAuth);
    const enabledPool = pool.filter((p) => p.enabled !== false);

    const resolveOverrideForScope = (sid) => {
      if (!sid || sid === 'global' || sid === 'ceo') return null;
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
    const activeOverride = isProjectScope ? resolveOverrideForScope(routingScope) : null;

    const activeSection = PROVIDER_SETTINGS_TAB_TABLE.some((t) => t.id === state.activeSection)
      ? state.activeSection
      : 'routing';
    state.activeSection = activeSection;

    if (!state.routingDraft) {
      const srcDefaultProv = isProjectScope ? (activeOverride?.defaultProvider || '') : defaultProvider;
      const srcDefaultModel = isProjectScope ? (activeOverride?.defaultModel || '') : defaultModel;
      const srcDefaultFbProv = isProjectScope ? (activeOverride?.defaultFallbackProvider || '') : defaultFallbackProvider;
      const srcDefaultFbModel = isProjectScope ? (activeOverride?.defaultFallbackModel || '') : defaultFallbackModel;
      const rawDefFbStrat = isProjectScope
        ? String(activeOverride?.defaultFailoverStrategy || '').trim().toLowerCase()
        : (defaultFallbackProvider ? 'on_failure' : '');
      const srcSubMap = isProjectScope ? (activeOverride?.subagentDefaults || {}) : subDefaults;
      const draftSlots = {
        defaultProvider: srcDefaultProv,
        defaultModel: srcDefaultModel,
        defaultFallbackProvider: srcDefaultFbProv,
        defaultFallbackModel: srcDefaultFbModel,
        defaultFailoverStrategy: rawDefFbStrat === 'none' ? 'disabled' : rawDefFbStrat,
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
          : (rawFbProv ? 'on_failure' : '');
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

    const projectEntries = (() => {
      const seen = new Set();
      const rows = projects.map((p) => {
        const ov = resolveOverrideForScope(p.id);
        if (ov) {
          seen.add(p.id);
          if (p.name) seen.add(p.name);
        }
        return { id: p.id, label: p.name || p.id, hasOverride: Boolean(ov) };
      });
      for (const [k, v] of Object.entries(projectOverrides)) {
        const lower = k.toLowerCase();
        const covered = rows.some((r) => r.id.toLowerCase() === lower || r.label.toLowerCase() === lower) || seen.has(k);
        if (!covered && v) rows.push({ id: k, label: k, hasOverride: true });
      }
      return rows;
    })();

    const ceoOverridden = isSlotCustomized(subDefaults.ceo);
    const scopePillsHtml = [
      { id: 'global', label: '全局', hasOverride: false },
      { id: 'ceo', label: 'CEO', hasOverride: ceoOverridden },
      ...projectEntries,
    ].map((item) => {
      const active = routingScope === item.id;
      const dotHtml = item.hasOverride ? '<span class="prov-scope-dot" aria-label="已覆盖"></span>' : '';
      return `<button type="button" class="prov-scope-pill${active ? ' is-active' : ''}" data-prov-scope-pill="${esc(item.id)}" aria-pressed="${active}">${esc(item.label)}${dotHtml}</button>`;
    }).join('');

    const sectionTabsHtml = `<div class="prov-top-tabs" role="tablist" aria-label="Provider 设置">${
      PROVIDER_SETTINGS_TAB_TABLE.map((t) => {
        const active = activeSection === t.id;
        return `<button type="button" role="tab" aria-selected="${active}" class="prov-top-tab${active ? ' is-active' : ''}" data-prov-section="${esc(t.id)}">${esc(t.label)}</button>`;
      }).join('')
    }</div>`;

    const pop = state.activePopover || null;
    const renderTwoColModelPicker = ({
      slotKey,
      targetKind, // 'route' | 'fallback'
      currentProvider,
      currentModel,
      allowInherit,
      inheritLabel,
    }) => {
      const query = String(pop?.query || '').trim().toLowerCase();
      const leftPid = pop?.leftProviderId
        || currentProvider
        || enabledPool[0]?.id
        || '';
      const models = modelsForProvider.call(state, pool, leftPid).filter((m) =>
        !query || String(m).toLowerCase().includes(query),
      );
      const inheritRow = allowInherit
        ? `<button type="button" class="prov-pick-row${!currentProvider && !currentModel ? ' is-selected' : ''}" data-pick-${targetKind}-model="" data-pick-prov="" data-slot-key="${esc(slotKey)}">${esc(inheritLabel)}</button>`
        : '';
      const provListHtml = enabledPool.map((p) => {
        const isSel = leftPid === p.id;
        return `<button type="button" class="prov-pick-row${isSel ? ' is-active' : ''}" data-pick-left-provider="${esc(p.id)}" data-slot-key="${esc(slotKey)}"><span>${esc(p.id)}</span><span class="prov-pick-meta">${modelsForProvider.call(state, pool, p.id).length}</span></button>`;
      }).join('');
      const modelListHtml = models.length > 0
        ? models.map((m) => {
            const isSel = currentProvider === leftPid && currentModel === m;
            return `<button type="button" class="prov-pick-row${isSel ? ' is-selected' : ''}" data-pick-${targetKind}-model="${esc(m)}" data-pick-prov="${esc(leftPid)}" data-slot-key="${esc(slotKey)}"><span>${esc(m)}</span>${isSel ? '<span class="prov-pick-check">✓</span>' : ''}</button>`;
          }).join('')
        : '<div class="prov-pick-empty">无匹配模型</div>';
      return `<div class="prov-two-col-picker" data-picker-for="${esc(slotKey)}">
        <div class="prov-two-col-head">
          <input type="search" class="prov-pick-search" data-prov-picker-search="1" value="${esc(pop?.query || '')}" placeholder="筛选模型…" autocomplete="off" />
          <div class="prov-two-col-actions">
            ${leftPid ? `<button type="button" class="subtle-btn" data-prov-row-discover="${esc(leftPid)}">刷新模型</button>` : ''}
            <button type="button" class="subtle-btn" data-close-route-popover="1">关闭</button>
          </div>
        </div>
        <div class="prov-two-col-body">
          <div class="prov-two-col-left" role="listbox" aria-label="Provider">${inheritRow}${provListHtml}</div>
          <div class="prov-two-col-right" role="listbox" aria-label="Model">${modelListHtml}</div>
        </div>
      </div>`;
    };

    const getPoolDefaultModel = (pid) => {
      if (!pid) return '';
      const entry = pool.find((p) => p.id === pid);
      if (!entry) return '';
      return entry.model || (Array.isArray(entry.models) ? entry.models[0] : '') || '';
    };

    const getGlobalSlot = (slotKey) => {
      if (!slotKey || slotKey === 'global') return null;
      const meta = PROVIDER_ROLE_SLOT_TABLE.find((s) => s.key === slotKey);
      const primary = subDefaults[slotKey];
      const hasPrimary = primary && (
        primary.provider || primary.model || primary.effort || primary.fallbackProvider || primary.failoverStrategy
      );
      if (hasPrimary) return primary;
      return meta?.fallbackKey ? (subDefaults[meta.fallbackKey] || null) : null;
    };

    const scopeKind = isCeoScope ? 'ceo' : (isProjectScope ? 'project' : 'global');

    const renderRouteRow = (slotKey, label, isDefaultRow = false) => {
      const slotObj = isDefaultRow
        ? {
            provider: state.routingDraft.defaultProvider || '',
            model: state.routingDraft.defaultModel || '',
            effort: '',
            fallbackProvider: state.routingDraft.defaultFallbackProvider || '',
            fallbackModel: state.routingDraft.defaultFallbackModel || '',
            failoverStrategy: state.routingDraft.defaultFailoverStrategy || '',
          }
        : (state.routingDraft[slotKey] || {
            provider: '',
            model: '',
            effort: '',
            fallbackProvider: '',
            fallbackModel: '',
            failoverStrategy: '',
          });

      const roleMeta = PROVIDER_ROLE_SLOT_TABLE.find((s) => s.key === slotKey);
      const globalSlot = getGlobalSlot(slotKey);
      const projDefProv = isProjectScope ? (state.routingDraft.defaultProvider || '') : '';
      const projDefModel = isProjectScope ? (state.routingDraft.defaultModel || '') : '';
      const projDefFbProv = isProjectScope ? (state.routingDraft.defaultFallbackProvider || '') : '';
      const projDefFbModel = isProjectScope ? (state.routingDraft.defaultFallbackModel || '') : '';
      const projDefFbStrat = isProjectScope ? (state.routingDraft.defaultFailoverStrategy || '') : '';

      const routeInput = {
        scopeKind,
        isDefaultRow,
        rowProvider: slotObj.provider,
        rowModel: slotObj.model,
        projDefProvider: projDefProv,
        projDefModel: projDefModel,
        globalRoleProvider: globalSlot?.provider || '',
        globalRoleModel: globalSlot?.model || '',
        globalDefProvider: defaultProvider,
        globalDefModel: defaultModel,
        poolDefaultModelFn: getPoolDefaultModel,
      };
      const routeMeta = resolveEffectiveProviderRoute(routeInput);
      const inheritPreviewLabel = resolveInheritPreviewRoute(routeInput);

      const effMeta = resolveEffectiveProviderEffort({
        isProject: isProjectScope,
        rowEffort: slotObj.effort,
        globalRoleEffort: globalSlot?.effort || '',
        builtInEffort: roleMeta?.builtInEffortValue || '',
      });
      const isDisabled = slotObj.failoverStrategy === 'disabled';
      const hasFallback = Boolean(slotObj.fallbackProvider);
      const fbMeta = resolveEffectiveProviderFallback({
        rowFailoverStrategy: slotObj.failoverStrategy,
        rowFallbackProvider: slotObj.fallbackProvider,
        rowFallbackModel: slotObj.fallbackModel,
        isDefaultRow,
        isProject: isProjectScope,
        projDefFailoverStrategy: projDefFbStrat,
        projDefFallbackProvider: projDefFbProv,
        projDefFallbackModel: projDefFbModel,
        globalRoleFailoverStrategy: globalSlot?.failoverStrategy || '',
        globalRoleFallbackProvider: globalSlot?.fallbackProvider || '',
        globalRoleFallbackModel: globalSlot?.fallbackModel || '',
        globalDefFallbackProvider: defaultFallbackProvider,
        globalDefFallbackModel: defaultFallbackModel,
      });

      const modelOriginHtml = routeMeta.hasEffective && routeMeta.originLabel
        ? `<span class="prov-origin-tag${routeMeta.isInherited ? ' is-inherited' : ' is-explicit'}">${esc(routeMeta.originLabel)}</span>`
        : '';
      const effOriginHtml = effMeta.originLabel
        ? `<span class="prov-origin-tag is-inherited">${esc(effMeta.originLabel)}</span>`
        : '';
      const fbOriginHtml = fbMeta.originLabel
        ? `<span class="prov-origin-tag${fbMeta.isInherited ? ' is-inherited' : ' is-explicit'}">${esc(fbMeta.originLabel)}</span>`
        : '';

      const modelBtnCls = !routeMeta.hasEffective
        ? ' is-muted'
        : (routeMeta.isInherited ? ' is-inherited' : '');
      const isSaving = state.savingSlotKey === slotKey;
      const slotErr = state.slotErrors?.[slotKey] || '';
      const imgGearBtn = slotKey === 'image_gen'
        ? `<button type="button" class="prov-cell-gear" data-open-route-popover="imggen" data-slot-key="image_gen" title="生图目录与推送">⚙</button>`
        : '';

      const statusBadge = isSaving
        ? '<span class="prov-cell-saving">保存中</span>'
        : (slotErr ? `<span class="prov-cell-err" title="${esc(slotErr)}">● 失败</span>` : '');

      const mainRow = `<tr class="prov-matrix-row${slotErr ? ' has-err' : ''}" data-route-row="${esc(slotKey)}">
        <td class="prov-col-role"><div class="prov-role-inner"><span>${esc(label)}</span>${imgGearBtn}${statusBadge}</div></td>
        <td class="prov-col-model" data-label="模型">
          <button type="button" class="prov-cell-btn${modelBtnCls}" data-open-route-popover="model" data-slot-key="${esc(slotKey)}" data-cur-prov="${esc(routeMeta.effectiveProvider)}"><span class="prov-cell-val">${esc(routeMeta.displayValue)}</span>${modelOriginHtml}</button>
        </td>
        <td class="prov-col-effort${isDefaultRow ? ' is-empty-mobile' : ''}" data-label="思考档位">
          ${isDefaultRow
            ? '<span class="prov-cell-static is-muted">—</span>'
            : `<button type="button" class="prov-cell-btn${effMeta.isMuted ? ' is-muted' : ''}" data-open-route-popover="effort" data-slot-key="${esc(slotKey)}"><span class="prov-cell-val">${esc(effMeta.value)}</span>${effOriginHtml}</button>`}
        </td>
        <td class="prov-col-fb" data-label="回退">
          <button type="button" class="prov-cell-btn ${esc(fbMeta.cls)}" data-open-route-popover="fallback" data-slot-key="${esc(slotKey)}" data-cur-prov="${esc(slotObj.fallbackProvider || '')}"><span class="prov-cell-val">${esc(fbMeta.text)}</span>${fbOriginHtml}</button>
        </td>
      </tr>`;

      if (!pop || pop.slotKey !== slotKey) return mainRow;

      let popInner = '';
      if (pop.kind === 'model') {
        popInner = renderTwoColModelPicker({
          slotKey,
          targetKind: 'route',
          currentProvider: slotObj.provider,
          currentModel: slotObj.model,
          allowInherit: !isDefaultRow || isProjectScope,
          inheritLabel: inheritPreviewLabel,
        });
      } else if (pop.kind === 'effort') {
        popInner = `<div class="prov-effort-pills">
          ${PROVIDER_ROUTING_EFFORT_TABLE.map((e) => {
            const active = (slotObj.effort || '') === e.value;
            return `<button type="button" class="prov-scope-pill${active ? ' is-active' : ''}" data-pick-route-effort="${esc(e.value)}" data-slot-key="${esc(slotKey)}">${esc(e.label)}</button>`;
          }).join('')}
          <button type="button" class="subtle-btn" data-close-route-popover="1">关闭</button>
        </div>`;
      } else if (pop.kind === 'fallback') {
        const inheritFbLabel = (isDefaultRow && !isProjectScope) ? '无默认回退' : '继承上级';
        popInner = `<div class="prov-fb-popover">
          <div class="prov-effort-pills">
            <button type="button" class="prov-scope-pill${!isDisabled && !hasFallback ? ' is-active' : ''}" data-pick-route-fb-mode="none" data-slot-key="${esc(slotKey)}">${inheritFbLabel}</button>
            <button type="button" class="prov-scope-pill${isDisabled ? ' is-active' : ''}" data-pick-route-fb-mode="disabled" data-slot-key="${esc(slotKey)}">禁用回退</button>
            <span class="muted" style="font-size:11px;">或点选备用模型：</span>
          </div>
          ${renderTwoColModelPicker({
            slotKey,
            targetKind: 'fallback',
            currentProvider: slotObj.fallbackProvider || '',
            currentModel: slotObj.fallbackModel || '',
            allowInherit: false,
            inheritLabel: '',
          })}
        </div>`;
      } else if (pop.kind === 'imggen') {
        const ig = state.routingDraft.imageGeneration || {};
        const protoMap = ig.providerProtocols || {};
        const protoInputs = pool.map((p) => {
          const cur = protoMap[p.id] || 'auto';
          const opts = IMAGE_PROTOCOL_OPTIONS.map((o) => `<option value="${esc(o.value)}" ${cur === o.value ? 'selected' : ''}>${esc(o.label)}</option>`).join('');
          return `<label class="prov-inline-field"><span>${esc(p.id)}</span><select class="ws-modal-input" data-imggen-proto="${esc(p.id)}">${opts}</select></label>`;
        }).join('');
        popInner = `<div class="prov-imggen-inline">
          <div class="prov-editor-grid">
            <label class="prov-inline-field"><span>保存目录</span><input type="text" class="ws-modal-input" id="imggen-output-dir" value="${esc(ig.outputDir || '')}" placeholder="~/Downloads/humanagent-images" /></label>
            <label class="prov-inline-field"><span>默认尺寸</span><input type="text" class="ws-modal-input" id="imggen-default-size" value="${esc(ig.defaultSize || '')}" placeholder="auto" /></label>
            <label class="prov-inline-field"><span>默认质量</span><select class="ws-modal-input" id="imggen-default-quality"><option value="" ${!ig.defaultQuality ? 'selected' : ''}>默认</option><option value="low" ${ig.defaultQuality === 'low' ? 'selected' : ''}>low</option><option value="medium" ${ig.defaultQuality === 'medium' ? 'selected' : ''}>medium</option><option value="high" ${ig.defaultQuality === 'high' ? 'selected' : ''}>high</option><option value="auto" ${ig.defaultQuality === 'auto' ? 'selected' : ''}>auto</option></select></label>
          </div>
          <label class="prov-check-line"><input type="checkbox" id="imggen-auto-deliver" ${ig.autoDeliverToMobile !== false ? 'checked' : ''} /><span>生图后自动推送到手机</span></label>
          ${protoInputs ? `<div class="prov-editor-grid">${protoInputs}</div>` : ''}
          <div style="display:flex;justify-content:flex-end;gap:6px;">
            <button type="button" class="subtle-btn" data-save-imggen="1">保存生图配置</button>
            <button type="button" class="subtle-btn" data-close-route-popover="1">关闭</button>
          </div>
        </div>`;
      }

      if (!popInner) return mainRow;
      return `${mainRow}<tr class="prov-popover-row"><td colspan="4">${popInner}</td></tr>`;
    };

    let routingBodyRows = '';
    if (isCeoScope) {
      routingBodyRows = renderRouteRow('ceo', 'CEO 交互总控', false);
    } else {
      const primarySlots = PROVIDER_ROLE_SLOT_TABLE.filter((s) => PROVIDER_ROLE_GROUP_TABLE[s.key] === 'primary');
      const secondarySlots = PROVIDER_ROLE_SLOT_TABLE.filter((s) => PROVIDER_ROLE_GROUP_TABLE[s.key] === 'secondary');
      const visibleSecondary = state.showMoreRoles
        ? secondarySlots
        : secondarySlots.filter((s) => isSlotCustomized(state.routingDraft[s.key]) || pop?.slotKey === s.key);
      const hiddenCount = secondarySlots.length - visibleSecondary.length;
      const moreRow = secondarySlots.length > 0
        ? `<tr class="prov-more-roles-row"><td colspan="4"><button type="button" class="prov-more-roles-btn" data-toggle-more-roles="1">${state.showMoreRoles ? '▾ 收起更多角色' : `▸ 更多角色（记忆审查 · 巡检 · 生图${hiddenCount < secondarySlots.length ? ` · 已显示 ${secondarySlots.length - hiddenCount}` : ''}）`}</button></td></tr>`
        : '';
      routingBodyRows = [
        renderRouteRow('global', isProjectScope ? '项目默认' : '默认', true),
        ...primarySlots.map((s) => renderRouteRow(s.key, s.title.replace(/（.*?）/g, ''), false)),
        moreRow,
        ...visibleSecondary.map((s) => renderRouteRow(s.key, s.title.replace(/（.*?）/g, ''), false)),
      ].join('');
    }

    const clearOverrideBtn = isProjectScope && activeOverride
      ? `<button type="button" class="subtle-btn" id="prov-clear-project-override-btn" ${state.routingSaveBusy ? 'disabled' : ''}>恢复继承</button>`
      : '';

    const routingSectionHtml = `
      <div class="prov-scope-bar">
        <div class="prov-scope-pills" role="tablist" aria-label="路由作用域">${scopePillsHtml}</div>
        ${clearOverrideBtn}
      </div>
      <div class="prov-table-wrap">
        <table class="prov-matrix-table">
          <thead><tr><th scope="col">角色</th><th scope="col">模型 (Provider / Model)</th><th scope="col">思考档位</th><th scope="col">回退</th></tr></thead>
          <tbody>${routingBodyRows}</tbody>
        </table>
      </div>
      ${state.routingFeedback?.kind === 'err' ? `<div class="prov-inline-err">${esc(state.routingFeedback.text)}</div>` : ''}
    `;

    const poolRowsHtml = pool.length > 0
      ? pool.map((p) => {
          const spec = getProviderKindSpec(p.kind);
          const mList = modelsForProvider.call(state, pool, p.id);
          const isDefault = defaultProvider === p.id;
          const enabled = p.enabled !== false;
          const supportsQuota = spec.supportsQuota(p);
          const quotaTxt = supportsQuota ? formatCompactQuotaSummary.call(state, state.rowQuotaMap[p.id]) : '';
          const probe = state.rowProbeResults[p.id];
          const statusTxt = probe?.running
            ? '探活中…'
            : (probe?.ok === false
              ? `异常 ${probe.error ? `· ${probe.error.slice(0, 24)}` : ''}`
              : (quotaTxt || (probe?.ok ? formatDurationMs(probe.latencyMs) : (enabled ? '可用' : '已停用'))));
          const typeTxt = p.kind === 'http' && p.protocol ? `${spec.label} · ${p.protocol}` : spec.label;
          const rowHtml = `<tr class="prov-pool-tr${!enabled ? ' is-disabled' : ''}">
            <td class="prov-pool-col-dot"><span class="acct-dot ${enabled ? 'ok' : 'off'}" title="${enabled ? '已启用' : '已停用'}"></span></td>
            <td class="prov-pool-col-name"><strong>${esc(p.label || p.id)}</strong>${isDefault ? '<span class="prov-default-tag">默认</span>' : ''}${p.label && p.label !== p.id ? `<span class="prov-pool-id">${esc(p.id)}</span>` : ''}</td>
            <td class="prov-pool-col-type">${esc(typeTxt)}</td>
            <td class="prov-pool-col-num">${mList.length}</td>
            <td class="prov-pool-col-status${probe?.ok === false ? ' is-err' : ''}">${esc(statusTxt)}</td>
            <td class="prov-pool-col-ops">
              <button type="button" class="subtle-btn" data-prov-edit="${esc(p.id)}">编辑</button>
              <button type="button" class="subtle-btn" data-prov-toggle-menu="${esc(p.id)}" aria-label="更多操作">···</button>
            </td>
          </tr>`;
          if (!pop || pop.kind !== 'pool_menu' || pop.providerId !== p.id) return rowHtml;
          const actions = PROVIDER_POOL_MENU_ACTION_TABLE.filter((a) => a.when({ isDefault, enabled, supportsQuota }));
          const btns = actions.map((a) => {
            const lbl = typeof a.label === 'function' ? a.label({ enabled }) : a.label;
            return `<button type="button" class="subtle-btn${a.danger ? ' danger-btn' : ''}" ${a.attr}="${esc(p.id)}">${esc(lbl)}</button>`;
          }).join('');
          return `${rowHtml}<tr class="prov-popover-row"><td colspan="6"><div class="prov-pool-menu-strip">${btns}</div></td></tr>`;
        }).join('')
      : '<tr><td colspan="6" class="prov-pick-empty">连接池为空，点击右上角「+ 添加」配置。</td></tr>';

    const renderEditorCard = () => {
      if (!state.cardMode || !state.draft) return '';
      const isEdit = state.cardMode === 'edit';
      const spec = getProviderKindSpec(state.draft.kind);
      const kindTabs = isEdit
        ? ''
        : `<div class="prov-scope-pills">${
            Object.values(PROVIDER_KIND_TABLE).map((kSpec) => (
              `<button type="button" class="prov-scope-pill${spec.kind === kSpec.kind ? ' is-active' : ''}" data-wiz-kind="${kSpec.kind}">${esc(kSpec.label)}</button>`
            )).join('')
          }</div>`;

      let basicHtml = '';
      if (spec.kind === 'codex-oauth') {
        const liveEntry = pool.find((x) => x.id === state.draft.id);
        const auth = state.codexAuthState || liveEntry?.oauthStatus || null;
        const isAuthed = Boolean(auth?.authorized);
        basicHtml = `
          <div class="prov-editor-grid two">
            <label class="prov-inline-field"><span>ID</span><input type="text" id="prov-id" class="ws-modal-input" value="${esc(state.draft.id)}" ${isEdit ? 'readonly' : ''} placeholder="codex-oauth" /></label>
            <label class="prov-inline-field"><span>名称</span><input type="text" id="prov-label" class="ws-modal-input" value="${esc(state.draft.label)}" placeholder="Codex" /></label>
          </div>
          <div class="prov-oauth-bar">
            <span class="prov-oauth-state">${isAuthed ? `✓ 已授权${auth?.email ? ` · ${esc(auth.email)}` : ''}` : '未授权'}</span>
            <div style="display:flex;gap:6px;flex-wrap:wrap;">
              ${hasLocalCodexAuth ? '<button type="button" class="subtle-btn" id="codex-oauth-import-btn">导入本机登录态</button>' : ''}
              <button type="button" class="subtle-btn" id="codex-oauth-browser-btn">${isAuthed ? '重新授权' : '浏览器 OAuth'}</button>
              ${isAuthed ? '<button type="button" class="subtle-btn danger-btn" id="codex-oauth-revoke-btn">撤销</button>' : ''}
            </div>
          </div>`;
      } else if (spec.kind === 'http') {
        basicHtml = `
          <div class="prov-editor-grid three">
            <label class="prov-inline-field"><span>ID</span><input type="text" id="prov-id" class="ws-modal-input" value="${esc(state.draft.id)}" ${isEdit ? 'readonly' : ''} placeholder="rcc-responses" /></label>
            <label class="prov-inline-field"><span>名称</span><input type="text" id="prov-label" class="ws-modal-input" value="${esc(state.draft.label)}" placeholder="RCC" /></label>
            <label class="prov-inline-field"><span>协议</span><select id="prov-protocol" class="ws-modal-input"><option value="anthropic" ${state.draft.protocol === 'anthropic' ? 'selected' : ''}>anthropic</option><option value="responses" ${state.draft.protocol !== 'anthropic' && state.draft.protocol !== 'openai-chat' ? 'selected' : ''}>responses</option><option value="openai-chat" ${state.draft.protocol === 'openai-chat' ? 'selected' : ''}>openai-chat</option></select></label>
          </div>
          <div class="prov-editor-grid two">
            <label class="prov-inline-field"><span>Base URL</span><input type="text" id="prov-baseurl" class="ws-modal-input" value="${esc(state.draft.baseUrl)}" placeholder="http://127.0.0.1:4444" /></label>
            <label class="prov-inline-field"><span>API Key</span><input type="password" id="prov-apikey" class="ws-modal-input" value="${esc(state.draft.apiKey || '')}" placeholder="${state.draft.hasApiKey ? '已配置，留空保持' : '可选'}" /></label>
          </div>`;
      } else {
        basicHtml = `
          <div class="prov-editor-grid three">
            <label class="prov-inline-field"><span>ID</span><input type="text" id="prov-id" class="ws-modal-input" value="${esc(state.draft.id)}" ${isEdit ? 'readonly' : ''} placeholder="${spec.kind === 'pi' ? 'pi-local' : 'agy-neon'}" /></label>
            <label class="prov-inline-field"><span>名称</span><input type="text" id="prov-label" class="ws-modal-input" value="${esc(state.draft.label)}" /></label>
            <label class="prov-inline-field"><span>模式</span><select id="prov-prompt-mode" class="ws-modal-input"><option value="humanagent" ${!state.draft.promptMode || state.draft.promptMode === 'humanagent' ? 'selected' : ''}>Checkpoint 控制</option><option value="native" ${state.draft.promptMode === 'native' ? 'selected' : ''}>原生直接执行</option></select></label>
          </div>`;
      }

      const models = Array.isArray(state.draft.models) ? state.draft.models : [];
      const modelChips = models.map((m) => `<span class="prov-model-chip"><span>${esc(m)}</span><button type="button" data-prov-remove-model="${esc(m)}" aria-label="移除">×</button></span>`).join('');
      const modelsHtml = `<div class="prov-models-inline">
        <div class="prov-models-head">
          <span>模型（${models.length}）</span>
          <button type="button" class="subtle-btn" id="prov-discover-btn" ${state.discoverBusy ? 'disabled' : ''}>${state.discoverBusy ? '拉取中…' : '拉取模型'}</button>
        </div>
        ${modelChips ? `<div class="prov-model-chips">${modelChips}</div>` : ''}
        <div style="display:flex;gap:6px;">
          <input type="text" id="prov-add-model-input" class="ws-modal-input" placeholder="手动添加模型 ID" style="flex:1;" />
          <button type="button" class="subtle-btn" id="prov-add-model-btn">添加</button>
        </div>
      </div>`;

      const headerRows = Array.isArray(state.draft.headers) ? state.draft.headers : [];
      const advHtml = state.showAdvancedEditor
        ? `<div class="prov-advanced-body">
            <div class="prov-editor-grid three">
              <label class="prov-inline-field"><span>默认思考档位</span><select id="prov-effort" class="ws-modal-input">${renderEffortOptionsHtml(esc, state.draft.effort, '默认', spec.kind === 'codex-oauth')}</select></label>
              <label class="prov-inline-field"><span>首响应超时（秒）</span><input type="number" id="prov-first-response-timeout-seconds" class="ws-modal-input" min="0" step="1" value="${Number.isSafeInteger(state.draft.firstResponseTimeoutMs) && state.draft.firstResponseTimeoutMs >= 0 ? esc(state.draft.firstResponseTimeoutMs / 1000) : ''}" /></label>
              <label class="prov-inline-field"><span>maxTokens</span><input type="number" id="prov-max-tokens" class="ws-modal-input" min="1" step="1024" value="${Number.isFinite(Number(state.draft.maxTokens)) && Number(state.draft.maxTokens) > 0 ? esc(Math.round(Number(state.draft.maxTokens))) : '32768'}" /></label>
            </div>
            ${spec.kind === 'http' || spec.kind === 'codex-oauth'
              ? `<div class="prov-headers-inline">
                  <div class="prov-models-head"><span>Headers（${headerRows.length}）</span><button type="button" class="subtle-btn" id="prov-add-header-btn">+ Header</button></div>
                  ${headerRows.map((h, idx) => `<div style="display:grid;grid-template-columns:1fr 1.3fr auto;gap:6px;"><input type="text" class="ws-modal-input" data-hdr-k="${idx}" value="${esc(h.k || '')}" placeholder="Key" /><input type="text" class="ws-modal-input" data-hdr-v="${idx}" value="${esc(h.v || '')}" placeholder="Value" /><button type="button" class="subtle-btn danger-btn" data-hdr-del="${idx}">删</button></div>`).join('')}
                </div>`
              : `<label class="prov-inline-field"><span>自定义系统提示词</span><textarea id="prov-custom-system-prompt" class="ws-modal-input" rows="2">${esc(state.draft.customSystemPrompt || '')}</textarea></label>`}
          </div>`
        : '';

      const probeHtml = state.probeState
        ? `<div class="prov-inline-${state.probeState.ok === false ? 'err' : 'ok'}">${state.probeState.running ? '探针检测中…' : (state.probeState.ok ? `✓ ${esc(state.probeState.model)} · ${esc(formatDurationMs(state.probeState.latencyMs))}` : `✗ ${esc(state.probeState.error || '失败')}`)}</div>`
        : '';

      return `<div class="prov-editor-card">
        <div class="prov-editor-head">
          <strong>${isEdit ? `编辑 ${esc(state.editingId)}` : '添加 Provider'}</strong>
          <button type="button" class="subtle-btn" id="prov-close-card">取消</button>
        </div>
        ${kindTabs}
        ${basicHtml}
        ${modelsHtml}
        <button type="button" class="prov-more-roles-btn" id="prov-toggle-advanced">${state.showAdvancedEditor ? '▾ 收起高级选项' : '▸ 高级选项'}</button>
        ${advHtml}
        ${probeHtml}
        ${state.saveFeedback?.text ? `<div class="prov-inline-${state.saveFeedback.kind === 'err' ? 'err' : 'ok'}">${esc(state.saveFeedback.text)}</div>` : ''}
        <div class="prov-editor-foot">
          <button type="button" class="subtle-btn" id="prov-probe-btn" ${state.probeState?.running || state.saveBusy ? 'disabled' : ''}>探针验证</button>
          <button type="button" class="send-btn" id="prov-save-btn" ${state.saveBusy ? 'disabled' : ''}>${state.saveBusy ? '保存中…' : '保存'}</button>
        </div>
      </div>`;
    };

    const poolSectionHtml = `
      <div class="prov-pool-head">
        <span class="prov-pool-title">连接池（${pool.length}）</span>
        <span style="display:inline-flex;gap:6px;flex-wrap:wrap;">
          ${pool.length > 0 ? `<button type="button" class="subtle-btn" data-prov-all-probe="1" ${state.probeAllBusy ? 'disabled' : ''}>${state.probeAllBusy ? '探活中…' : '全部探活'}</button>` : ''}
          ${pool.length > 0 ? `<button type="button" class="subtle-btn" id="prov-discover-all-btn" ${state.discoverAllBusy ? 'disabled' : ''}>${state.discoverAllBusy ? '拉取中…' : '拉取全部'}</button>` : ''}
          ${!state.cardMode ? '<button type="button" class="send-btn" id="prov-open-add">+ 添加</button>' : ''}
        </span>
      </div>
      <div class="prov-table-wrap">
        <table class="prov-pool-table">
          <thead><tr><th scope="col">状态</th><th scope="col">名称</th><th scope="col">类型</th><th scope="col" class="is-num">模型</th><th scope="col">额度 / 状态</th><th scope="col" class="is-ops">操作</th></tr></thead>
          <tbody>${poolRowsHtml}</tbody>
        </table>
      </div>
      ${renderEditorCard()}
    `;

    const bodyHtml = `
      ${sectionTabsHtml}
      ${shared.feedbackText ? `<div class="prov-status-toast">${esc(shared.feedbackText)}</div>` : ''}
      ${activeSection === 'routing' ? routingSectionHtml : poolSectionHtml}
    `;
    return { bodyHtml, data, pool };
  };
}
