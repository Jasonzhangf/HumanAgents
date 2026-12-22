/**
 * Operators layer: declarative tables for Provider kinds, effort options, and role routing slots.
 * Single source of truth consumed by provider-tab, pool-list, oauth-panel, and role-defaults.
 */

const EFFORT_LEVEL_TABLE = [
  { value: 'off', label: 'off', codexLabel: 'off（关闭）' },
  { value: 'low', label: 'low', codexLabel: 'low' },
  { value: 'medium', label: 'medium', codexLabel: 'medium' },
  { value: 'high', label: 'high', codexLabel: 'high' },
  { value: 'xhigh', label: 'xhigh', codexLabel: 'xhigh' },
  { value: 'max', label: 'max', codexLabel: 'max（映射到 xhigh）' },
];

export function renderEffortOptionsHtml(esc, selected = '', emptyLabel = '（默认）', useCodexLabels = false) {
  return [
    `<option value="" ${!selected ? 'selected' : ''}>${esc(emptyLabel)}</option>`,
    ...EFFORT_LEVEL_TABLE.map((row) => (
      `<option value="${row.value}" ${selected === row.value ? 'selected' : ''}>${esc(useCodexLabels ? row.codexLabel : row.label)}</option>`
    )),
  ].join('');
}

export const PROVIDER_ROLE_SLOT_TABLE = [
  { key: 'ceo', title: 'CEO 交互总控', builtInEffort: '默认', builtInEffortValue: '' },
  { key: 'explicit', title: '项目交互 Agent', builtInEffort: '默认', builtInEffortValue: '' },
  { key: 'implicit', title: '后台编排', builtInEffort: '默认', builtInEffortValue: '' },
  { key: 'worker', title: 'Worker（框架强制）', builtInEffort: '默认: high', builtInEffortValue: 'high' },
  { key: 'task_review', title: 'Task Review（任务审查）', fallbackKey: 'reviewer', builtInEffort: '默认: medium', builtInEffortValue: 'medium' },
  { key: 'memory_review', title: 'Memory Review（记忆审查）', fallbackKey: 'reviewer', builtInEffort: '默认: medium', builtInEffortValue: 'medium' },
  { key: 'auditor', title: '深度审计 Auditor（独立模型）', builtInEffort: '默认: medium', builtInEffortValue: 'medium' },
  { key: 'tech_master', title: '技术大师 TechMaster（独立模型）', builtInEffort: '默认: high', builtInEffortValue: 'high' },
  { key: 'patrol', title: '巡检 Patrol（专用模型）', builtInEffort: '默认', builtInEffortValue: '' },
  { key: 'image_gen', title: '生图模型 ImageGen（统一生图）', builtInEffort: '默认', builtInEffortValue: '' },
];

export const IMAGE_PROTOCOL_OPTIONS = [
  { value: 'auto', label: '自动识别' },
  { value: 'openai-images', label: 'OpenAI / Codex Images REST' },
  { value: 'responses-image', label: 'Responses image_generation' },
  { value: 'agy-image', label: 'AGY Nano Banana' },
  { value: 'none', label: '不支持生图' },
];

// @table:ui object=ProviderSettingsTab kind=provider_settings_tab module=provider_kind_table
export const PROVIDER_SETTINGS_TAB_TABLE = [
  { id: 'routing', label: '路由表' },
  { id: 'pool', label: '连接池' },
];

// @table:ui object=ProviderRoleGroup kind=provider_role_group module=provider_kind_table
export const PROVIDER_ROLE_GROUP_TABLE = {
  ceo: 'ceo',
  explicit: 'primary',
  implicit: 'primary',
  worker: 'primary',
  task_review: 'primary',
  auditor: 'primary',
  tech_master: 'primary',
  memory_review: 'secondary',
  patrol: 'secondary',
  image_gen: 'secondary',
};

// @table:ui object=ProviderRoutingEffort kind=provider_routing_effort module=provider_kind_table
export const PROVIDER_ROUTING_EFFORT_TABLE = [
  { value: '', label: '默认' },
  { value: 'low', label: 'low' },
  { value: 'medium', label: 'medium' },
  { value: 'high', label: 'high' },
  { value: 'xhigh', label: 'xhigh' },
  { value: 'off', label: 'off' },
];

// @table:ui object=ProviderFallbackDisplay kind=provider_fallback_display module=provider_kind_table
export const PROVIDER_FALLBACK_DISPLAY_TABLE = [
  {
    id: 'disabled',
    cls: 'is-disabled',
    when: ({ isDisabled }) => Boolean(isDisabled),
    format: () => '禁用',
  },
  {
    id: 'configured',
    cls: 'is-configured',
    when: ({ isDisabled, hasFallback }) => !isDisabled && Boolean(hasFallback),
    format: ({ fallbackProvider, fallbackModel }) =>
      `→ ${fallbackProvider}${fallbackModel ? ` / ${fallbackModel}` : ''}`,
  },
  {
    id: 'none',
    cls: 'is-muted',
    when: ({ isDisabled, hasFallback }) => !isDisabled && !hasFallback,
    format: () => '—',
  },
];

export function resolveProviderFallbackDisplay({
  isDisabled = false,
  hasFallback = false,
  fallbackProvider = '',
  fallbackModel = '',
} = {}) {
  const matched = PROVIDER_FALLBACK_DISPLAY_TABLE.filter((r) =>
    r.when({ isDisabled, hasFallback }),
  );
  if (matched.length !== 1) {
    throw new Error(`PROVIDER_FALLBACK_DISPLAY_TABLE partition violation (${matched.length})`);
  }
  const row = matched[0];
  return {
    id: row.id,
    cls: row.cls,
    text: row.format({ fallbackProvider, fallbackModel }),
  };
}

function normStr(val) {
  return typeof val === 'string' ? val.trim() : '';
}

function matchBoolOpt(ruleVal, actual) {
  return ruleVal === null || ruleVal === undefined || ruleVal === actual;
}

function formatProvModel(provider, model) {
  const p = normStr(provider);
  const m = normStr(model);
  if (!p) return '';
  return m ? `${p} / ${m}` : p;
}

function canonicalProviderKey(raw) {
  const s = normStr(raw).toLowerCase();
  if (s === 'codex' || s === 'codex-oauth') return 'codex-oauth';
  return s;
}

export function doesProjectDefaultOverrideRole({
  projDefProvider = '',
  projDefModel = '',
  globalRoleProvider = '',
  globalDefProvider = '',
} = {}) {
  const pdp = normStr(projDefProvider);
  const pdm = normStr(projDefModel);
  if (pdp) return true;
  if (!pdm) return false;
  const grp = canonicalProviderKey(globalRoleProvider);
  const gdp = canonicalProviderKey(globalDefProvider);
  if (!grp) return true;
  return grp === gdp;
}

// @table:ui object=ProviderEffectiveRoute kind=provider_effective_route module=provider_kind_table
export const PROVIDER_EFFECTIVE_ROUTE_TABLE = [
  // Global scope (32 states)
  { scopeKind: 'global', isDefaultRow: true, hasRowOverride: null, projDefOverridesRole: null, hasGlobalRole: null, hasGlobalDef: true, origin: 'global_default', originLabel: '全局默认', isInherited: false },
  { scopeKind: 'global', isDefaultRow: true, hasRowOverride: null, projDefOverridesRole: null, hasGlobalRole: null, hasGlobalDef: false, origin: 'unconfigured', originLabel: '未配置', isInherited: false },
  { scopeKind: 'global', isDefaultRow: false, hasRowOverride: true, projDefOverridesRole: null, hasGlobalRole: null, hasGlobalDef: null, origin: 'global_role_explicit', originLabel: '角色指定', isInherited: false },
  { scopeKind: 'global', isDefaultRow: false, hasRowOverride: false, projDefOverridesRole: null, hasGlobalRole: null, hasGlobalDef: true, origin: 'inherited_global_default', originLabel: '继承全局默认', isInherited: true },
  { scopeKind: 'global', isDefaultRow: false, hasRowOverride: false, projDefOverridesRole: null, hasGlobalRole: null, hasGlobalDef: false, origin: 'unconfigured', originLabel: '未配置', isInherited: false },
  // CEO scope (32 states)
  { scopeKind: 'ceo', isDefaultRow: null, hasRowOverride: true, projDefOverridesRole: null, hasGlobalRole: null, hasGlobalDef: null, origin: 'ceo_explicit', originLabel: 'CEO 指定', isInherited: false },
  { scopeKind: 'ceo', isDefaultRow: null, hasRowOverride: false, projDefOverridesRole: null, hasGlobalRole: null, hasGlobalDef: true, origin: 'inherited_global_default', originLabel: '继承全局默认', isInherited: true },
  { scopeKind: 'ceo', isDefaultRow: null, hasRowOverride: false, projDefOverridesRole: null, hasGlobalRole: null, hasGlobalDef: false, origin: 'unconfigured', originLabel: '未配置', isInherited: false },
  // Project scope (32 states)
  { scopeKind: 'project', isDefaultRow: true, hasRowOverride: true, projDefOverridesRole: null, hasGlobalRole: null, hasGlobalDef: null, origin: 'project_default', originLabel: '项目默认', isInherited: false },
  { scopeKind: 'project', isDefaultRow: true, hasRowOverride: false, projDefOverridesRole: null, hasGlobalRole: null, hasGlobalDef: true, origin: 'inherited_global_default', originLabel: '继承全局默认', isInherited: true },
  { scopeKind: 'project', isDefaultRow: true, hasRowOverride: false, projDefOverridesRole: null, hasGlobalRole: null, hasGlobalDef: false, origin: 'unconfigured', originLabel: '未配置', isInherited: false },
  { scopeKind: 'project', isDefaultRow: false, hasRowOverride: true, projDefOverridesRole: null, hasGlobalRole: null, hasGlobalDef: null, origin: 'project_role_explicit', originLabel: '项目角色指定', isInherited: false },
  { scopeKind: 'project', isDefaultRow: false, hasRowOverride: false, projDefOverridesRole: true, hasGlobalRole: null, hasGlobalDef: null, origin: 'inherited_project_default', originLabel: '继承项目默认', isInherited: true },
  { scopeKind: 'project', isDefaultRow: false, hasRowOverride: false, projDefOverridesRole: false, hasGlobalRole: true, hasGlobalDef: null, origin: 'inherited_global_role', originLabel: '继承全局角色', isInherited: true },
  { scopeKind: 'project', isDefaultRow: false, hasRowOverride: false, projDefOverridesRole: false, hasGlobalRole: false, hasGlobalDef: true, origin: 'inherited_global_default', originLabel: '继承全局默认', isInherited: true },
  { scopeKind: 'project', isDefaultRow: false, hasRowOverride: false, projDefOverridesRole: false, hasGlobalRole: false, hasGlobalDef: false, origin: 'unconfigured', originLabel: '未配置', isInherited: false },
];

export function resolveEffectiveProviderRoute({
  scopeKind = 'global',
  isDefaultRow = false,
  rowProvider = '',
  rowModel = '',
  projDefProvider = '',
  projDefModel = '',
  globalRoleProvider = '',
  globalRoleModel = '',
  globalDefProvider = '',
  globalDefModel = '',
  poolDefaultModelFn = () => '',
} = {}) {
  const normScope = scopeKind === 'ceo' ? 'ceo' : (scopeKind === 'project' ? 'project' : 'global');
  const rp = normStr(rowProvider);
  const rm = normStr(rowModel);
  const pdp = normStr(projDefProvider);
  const pdm = normStr(projDefModel);
  const grp = normStr(globalRoleProvider);
  const grm = normStr(globalRoleModel);
  const gdp = normStr(globalDefProvider);
  const gdm = normStr(globalDefModel);

  const hasRowOverride = Boolean(rp || rm);
  const hasGlobalRole = Boolean(grp || grm);
  const hasGlobalDef = Boolean(gdp);
  const projDefOverridesRole = normScope === 'project' && !isDefaultRow
    && doesProjectDefaultOverrideRole({
      projDefProvider: pdp,
      projDefModel: pdm,
      globalRoleProvider: grp,
      globalDefProvider: gdp,
    });

  const matched = PROVIDER_EFFECTIVE_ROUTE_TABLE.filter((r) => (
    matchBoolOpt(r.scopeKind, normScope)
    && matchBoolOpt(r.isDefaultRow, Boolean(isDefaultRow))
    && matchBoolOpt(r.hasRowOverride, hasRowOverride)
    && matchBoolOpt(r.projDefOverridesRole, projDefOverridesRole)
    && matchBoolOpt(r.hasGlobalRole, hasGlobalRole)
    && matchBoolOpt(r.hasGlobalDef, hasGlobalDef)
  ));
  if (matched.length !== 1) {
    throw new Error(`PROVIDER_EFFECTIVE_ROUTE_TABLE partition violation (${matched.length})`);
  }
  const rule = matched[0];

  let effectiveProvider = '';
  let effectiveModel = '';
  if (rule.origin === 'global_default') {
    effectiveProvider = gdp;
    effectiveModel = gdm || normStr(poolDefaultModelFn(gdp));
  } else if (rule.origin === 'global_role_explicit' || rule.origin === 'ceo_explicit') {
    effectiveProvider = rp || gdp;
    effectiveModel = rm || (effectiveProvider === gdp ? gdm : '') || normStr(poolDefaultModelFn(effectiveProvider));
  } else if (rule.origin === 'project_default') {
    effectiveProvider = pdp || gdp;
    effectiveModel = pdm || (pdp ? normStr(poolDefaultModelFn(pdp)) : (gdm || normStr(poolDefaultModelFn(gdp))));
  } else if (rule.origin === 'project_role_explicit') {
    const baseProv = projDefOverridesRole ? (pdp || gdp) : (grp || gdp);
    effectiveProvider = rp || baseProv;
    effectiveModel = rm || (rp ? normStr(poolDefaultModelFn(rp)) : (
      projDefOverridesRole
        ? (pdm || (pdp ? normStr(poolDefaultModelFn(pdp)) : normStr(poolDefaultModelFn(effectiveProvider))))
        : (grm || normStr(poolDefaultModelFn(effectiveProvider)))
    ));
  } else if (rule.origin === 'inherited_project_default') {
    effectiveProvider = pdp || grp || gdp;
    effectiveModel = pdm || normStr(poolDefaultModelFn(effectiveProvider));
  } else if (rule.origin === 'inherited_global_role') {
    effectiveProvider = grp || gdp;
    effectiveModel = grm || normStr(poolDefaultModelFn(effectiveProvider));
  } else if (rule.origin === 'inherited_global_default') {
    effectiveProvider = gdp;
    effectiveModel = gdm || normStr(poolDefaultModelFn(gdp));
  }

  const hasEffective = Boolean(effectiveProvider);
  const displayValue = hasEffective ? formatProvModel(effectiveProvider, effectiveModel) : '未配置';
  return {
    origin: rule.origin,
    originLabel: rule.originLabel,
    isInherited: rule.isInherited,
    effectiveProvider,
    effectiveModel,
    displayValue,
    hasEffective,
  };
}

export function resolveInheritPreviewRoute(input = {}) {
  const preview = resolveEffectiveProviderRoute({
    ...input,
    rowProvider: '',
    rowModel: '',
  });
  if (!preview.hasEffective) {
    return `${preview.originLabel === '未配置' ? '继承默认（未配置）' : preview.originLabel}`;
  }
  return `${preview.originLabel} · ${preview.displayValue}`;
}

// @table:ui object=ProviderEffectiveEffort kind=provider_effective_effort module=provider_kind_table
export const PROVIDER_EFFECTIVE_EFFORT_TABLE = [
  { isProject: null, hasRowEffort: true, hasGlobalRoleEffort: null, hasBuiltInEffort: null, origin: 'row_explicit', isMuted: false, originLabel: '' },
  { isProject: true, hasRowEffort: false, hasGlobalRoleEffort: true, hasBuiltInEffort: null, origin: 'inherited_global_role', isMuted: true, originLabel: '继承全局角色' },
  { isProject: true, hasRowEffort: false, hasGlobalRoleEffort: false, hasBuiltInEffort: true, origin: 'built_in_default', isMuted: true, originLabel: '内置默认' },
  { isProject: true, hasRowEffort: false, hasGlobalRoleEffort: false, hasBuiltInEffort: false, origin: 'default', isMuted: true, originLabel: '' },
  { isProject: false, hasRowEffort: false, hasGlobalRoleEffort: null, hasBuiltInEffort: true, origin: 'built_in_default', isMuted: true, originLabel: '内置默认' },
  { isProject: false, hasRowEffort: false, hasGlobalRoleEffort: null, hasBuiltInEffort: false, origin: 'default', isMuted: true, originLabel: '' },
];

export function resolveEffectiveProviderEffort({
  isProject = false,
  rowEffort = '',
  globalRoleEffort = '',
  builtInEffort = '',
} = {}) {
  const re = normStr(rowEffort);
  const gre = normStr(globalRoleEffort);
  const bi = normStr(builtInEffort);
  const matched = PROVIDER_EFFECTIVE_EFFORT_TABLE.filter((r) => (
    matchBoolOpt(r.isProject, Boolean(isProject))
    && matchBoolOpt(r.hasRowEffort, Boolean(re))
    && matchBoolOpt(r.hasGlobalRoleEffort, Boolean(gre))
    && matchBoolOpt(r.hasBuiltInEffort, Boolean(bi))
  ));
  if (matched.length !== 1) {
    throw new Error(`PROVIDER_EFFECTIVE_EFFORT_TABLE partition violation (${matched.length})`);
  }
  const rule = matched[0];
  let value = '默认';
  if (rule.origin === 'row_explicit') value = re;
  else if (rule.origin === 'inherited_global_role') value = gre;
  else if (rule.origin === 'built_in_default') value = bi;
  return {
    origin: rule.origin,
    value,
    originLabel: rule.originLabel,
    isMuted: rule.isMuted,
  };
}

// @table:ui object=ProviderEffectiveFallback kind=provider_effective_fallback module=provider_kind_table
// 4-tier cascading override (strict replacement):
//   Project Role > Project Default > Global Role > Global Default
export const PROVIDER_EFFECTIVE_FALLBACK_TABLE = [
  // 1. Explicit row disable always wins
  { rowDisabled: true, rowHasFallback: null, isDefaultRow: null, isProject: null, projDefDisabled: null, projDefHasFallback: null, globalRoleDisabled: null, globalRoleHasFallback: null, globalDefHasFallback: null, kind: 'disabled', cls: 'is-disabled', originLabel: '', isInherited: false },
  // 2. Explicit row fallback (default row vs role row)
  { rowDisabled: false, rowHasFallback: true, isDefaultRow: true, isProject: false, projDefDisabled: null, projDefHasFallback: null, globalRoleDisabled: null, globalRoleHasFallback: null, globalDefHasFallback: null, kind: 'configured', cls: 'is-configured', originLabel: '全局默认回退', isInherited: false },
  { rowDisabled: false, rowHasFallback: true, isDefaultRow: true, isProject: true, projDefDisabled: null, projDefHasFallback: null, globalRoleDisabled: null, globalRoleHasFallback: null, globalDefHasFallback: null, kind: 'configured', cls: 'is-configured', originLabel: '项目默认回退', isInherited: false },
  { rowDisabled: false, rowHasFallback: true, isDefaultRow: false, isProject: false, projDefDisabled: null, projDefHasFallback: null, globalRoleDisabled: null, globalRoleHasFallback: null, globalDefHasFallback: null, kind: 'configured', cls: 'is-configured', originLabel: '角色指定', isInherited: false },
  { rowDisabled: false, rowHasFallback: true, isDefaultRow: false, isProject: true, projDefDisabled: null, projDefHasFallback: null, globalRoleDisabled: null, globalRoleHasFallback: null, globalDefHasFallback: null, kind: 'configured', cls: 'is-configured', originLabel: '项目角色指定', isInherited: false },
  // 3. Default row without override
  { rowDisabled: false, rowHasFallback: false, isDefaultRow: true, isProject: false, projDefDisabled: null, projDefHasFallback: null, globalRoleDisabled: null, globalRoleHasFallback: null, globalDefHasFallback: null, kind: 'none', cls: 'is-muted', originLabel: '', isInherited: false },
  { rowDisabled: false, rowHasFallback: false, isDefaultRow: true, isProject: true, projDefDisabled: null, projDefHasFallback: null, globalRoleDisabled: null, globalRoleHasFallback: null, globalDefHasFallback: true, kind: 'inherited_global_default', cls: 'is-configured is-inherited', originLabel: '继承全局默认', isInherited: true },
  { rowDisabled: false, rowHasFallback: false, isDefaultRow: true, isProject: true, projDefDisabled: null, projDefHasFallback: null, globalRoleDisabled: null, globalRoleHasFallback: null, globalDefHasFallback: false, kind: 'none', cls: 'is-muted', originLabel: '', isInherited: false },
  // 4. Global role row without override -> falls back to global default fallback
  { rowDisabled: false, rowHasFallback: false, isDefaultRow: false, isProject: false, projDefDisabled: null, projDefHasFallback: null, globalRoleDisabled: null, globalRoleHasFallback: null, globalDefHasFallback: true, kind: 'inherited_global_default', cls: 'is-configured is-inherited', originLabel: '继承全局默认', isInherited: true },
  { rowDisabled: false, rowHasFallback: false, isDefaultRow: false, isProject: false, projDefDisabled: null, projDefHasFallback: null, globalRoleDisabled: null, globalRoleHasFallback: null, globalDefHasFallback: false, kind: 'none', cls: 'is-muted', originLabel: '', isInherited: false },
  // 5. Project role row without override -> Project Default > Global Role > Global Default
  { rowDisabled: false, rowHasFallback: false, isDefaultRow: false, isProject: true, projDefDisabled: true, projDefHasFallback: null, globalRoleDisabled: null, globalRoleHasFallback: null, globalDefHasFallback: null, kind: 'inherited_project_disabled', cls: 'is-disabled', originLabel: '继承项目默认', isInherited: true },
  { rowDisabled: false, rowHasFallback: false, isDefaultRow: false, isProject: true, projDefDisabled: false, projDefHasFallback: true, globalRoleDisabled: null, globalRoleHasFallback: null, globalDefHasFallback: null, kind: 'inherited_project_default', cls: 'is-configured is-inherited', originLabel: '继承项目默认', isInherited: true },
  { rowDisabled: false, rowHasFallback: false, isDefaultRow: false, isProject: true, projDefDisabled: false, projDefHasFallback: false, globalRoleDisabled: true, globalRoleHasFallback: null, globalDefHasFallback: null, kind: 'inherited_disabled', cls: 'is-disabled', originLabel: '继承全局角色', isInherited: true },
  { rowDisabled: false, rowHasFallback: false, isDefaultRow: false, isProject: true, projDefDisabled: false, projDefHasFallback: false, globalRoleDisabled: false, globalRoleHasFallback: true, globalDefHasFallback: null, kind: 'inherited_configured', cls: 'is-configured is-inherited', originLabel: '继承全局角色', isInherited: true },
  { rowDisabled: false, rowHasFallback: false, isDefaultRow: false, isProject: true, projDefDisabled: false, projDefHasFallback: false, globalRoleDisabled: false, globalRoleHasFallback: false, globalDefHasFallback: true, kind: 'inherited_global_default', cls: 'is-configured is-inherited', originLabel: '继承全局默认', isInherited: true },
  { rowDisabled: false, rowHasFallback: false, isDefaultRow: false, isProject: true, projDefDisabled: false, projDefHasFallback: false, globalRoleDisabled: false, globalRoleHasFallback: false, globalDefHasFallback: false, kind: 'none', cls: 'is-muted', originLabel: '', isInherited: false },
];

export function resolveEffectiveProviderFallback({
  rowFailoverStrategy = '',
  rowFallbackProvider = '',
  rowFallbackModel = '',
  isDefaultRow = false,
  isProject = false,
  projDefFailoverStrategy = '',
  projDefFallbackProvider = '',
  projDefFallbackModel = '',
  globalRoleFailoverStrategy = '',
  globalRoleFallbackProvider = '',
  globalRoleFallbackModel = '',
  globalDefFallbackProvider = '',
  globalDefFallbackModel = '',
} = {}) {
  const rs = normStr(rowFailoverStrategy).toLowerCase();
  const rfp = normStr(rowFallbackProvider);
  const rfm = normStr(rowFallbackModel);
  const pds = normStr(projDefFailoverStrategy).toLowerCase();
  const pdfp = normStr(projDefFallbackProvider);
  const pdfm = normStr(projDefFallbackModel);
  const gs = normStr(globalRoleFailoverStrategy).toLowerCase();
  const gfp = normStr(globalRoleFallbackProvider);
  const gfm = normStr(globalRoleFallbackModel);
  const gdfp = normStr(globalDefFallbackProvider);
  const gdfm = normStr(globalDefFallbackModel);

  const rowDisabled = rs === 'disabled' || rs === 'none';
  const rowHasFallback = Boolean(rfp);
  const projDefDisabled = pds === 'disabled' || pds === 'none';
  const projDefHasFallback = Boolean(pdfp);
  const globalRoleDisabled = gs === 'disabled' || gs === 'none';
  const globalRoleHasFallback = Boolean(gfp);
  const globalDefHasFallback = Boolean(gdfp);

  const matched = PROVIDER_EFFECTIVE_FALLBACK_TABLE.filter((r) => (
    matchBoolOpt(r.rowDisabled, rowDisabled)
    && matchBoolOpt(r.rowHasFallback, rowHasFallback)
    && matchBoolOpt(r.isDefaultRow, Boolean(isDefaultRow))
    && matchBoolOpt(r.isProject, Boolean(isProject))
    && matchBoolOpt(r.projDefDisabled, projDefDisabled)
    && matchBoolOpt(r.projDefHasFallback, projDefHasFallback)
    && matchBoolOpt(r.globalRoleDisabled, globalRoleDisabled)
    && matchBoolOpt(r.globalRoleHasFallback, globalRoleHasFallback)
    && matchBoolOpt(r.globalDefHasFallback, globalDefHasFallback)
  ));
  if (matched.length !== 1) {
    throw new Error(`PROVIDER_EFFECTIVE_FALLBACK_TABLE partition violation (${matched.length})`);
  }
  const rule = matched[0];
  let text = '—';
  if (rule.kind === 'disabled' || rule.kind === 'inherited_project_disabled' || rule.kind === 'inherited_disabled') {
    text = '禁用';
  } else if (rule.kind === 'configured') {
    text = `→ ${formatProvModel(rfp, rfm)}`;
  } else if (rule.kind === 'inherited_project_default') {
    text = `→ ${formatProvModel(pdfp, pdfm)}`;
  } else if (rule.kind === 'inherited_configured') {
    text = `→ ${formatProvModel(gfp, gfm)}`;
  } else if (rule.kind === 'inherited_global_default') {
    text = `→ ${formatProvModel(gdfp, gdfm)}`;
  }
  return {
    kind: rule.kind,
    text,
    originLabel: rule.originLabel,
    cls: rule.cls,
    isInherited: rule.isInherited,
  };
}

// @table:ui object=ProviderPoolMenuAction kind=provider_pool_menu_action module=provider_kind_table
export const PROVIDER_POOL_MENU_ACTION_TABLE = [
  {
    id: 'set_default',
    label: '设为默认',
    attr: 'data-prov-set-default',
    danger: false,
    when: ({ isDefault, enabled }) => !isDefault && enabled,
  },
  {
    id: 'probe',
    label: '探针验证',
    attr: 'data-prov-row-probe',
    danger: false,
    when: () => true,
  },
  {
    id: 'discover',
    label: '拉取模型',
    attr: 'data-prov-row-discover',
    danger: false,
    when: () => true,
  },
  {
    id: 'quota',
    label: '刷新额度',
    attr: 'data-prov-row-quota',
    danger: false,
    when: ({ supportsQuota }) => Boolean(supportsQuota),
  },
  {
    id: 'toggle',
    label: ({ enabled }) => (enabled ? '停用' : '启用'),
    attr: 'data-prov-toggle',
    danger: false,
    when: () => true,
  },
  {
    id: 'delete',
    label: '移除',
    attr: 'data-prov-delete',
    danger: true,
    when: () => true,
  },
];

// @table:ui object=ProviderEditorField kind=provider_editor_field module=provider_kind_table
export const PROVIDER_EDITOR_FIELD_TABLE = {
  http: {
    basic: ['id', 'label', 'protocol', 'baseUrl', 'apiKey'],
    advanced: ['effort', 'firstResponseTimeoutMs', 'maxTokens', 'headers'],
  },
  'codex-oauth': {
    basic: ['id', 'label', 'oauth'],
    advanced: ['effort', 'firstResponseTimeoutMs', 'maxTokens', 'headers'],
  },
  agy: {
    basic: ['id', 'label', 'promptMode'],
    advanced: ['effort', 'firstResponseTimeoutMs', 'maxTokens', 'customSystemPrompt'],
  },
  pi: {
    basic: ['id', 'label', 'promptMode'],
    advanced: ['effort', 'firstResponseTimeoutMs', 'maxTokens', 'customSystemPrompt'],
  },
};

function canonicalProviderKind(kind) {
  if (kind === 'codex' || kind === 'codex-oauth') return 'codex-oauth';
  if (kind === 'agy') return 'agy';
  if (kind === 'pi') return 'pi';
  return 'http';
}

export const PROVIDER_KIND_TABLE = {
  'codex-oauth': {
    kind: 'codex-oauth',
    label: 'Codex OAuth',
    pickerBadge: '[Codex]',
    wizardTabLabel: 'Codex OAuth 订阅（分步激活）',
    supportsOAuth: true,
    defaultProtocol: 'codex-responses',
    defaultDraft: {
      id: 'codex-oauth',
      label: 'Codex OAuth 订阅',
      protocol: 'codex-responses',
      baseUrl: 'https://chatgpt.com/backend-api',
      effort: '',
      promptMode: '',
    },
    supportsQuota: (p) => Boolean(p?.oauthStatus?.authorized),
    formatDetails: (p, modelCount) => {
      const oauth = p.oauthStatus || null;
      return [
        p.protocol || 'codex-responses',
        `${modelCount} 个模型`,
        oauth?.email || (oauth?.accountId ? `acct:${oauth.accountId.slice(0, 8)}…` : ''),
        p.baseUrl || 'https://chatgpt.com/backend-api',
      ].filter(Boolean).join(' · ');
    },
  },
  http: {
    kind: 'http',
    label: 'HTTP 接口',
    pickerBadge: '[HTTP]',
    wizardTabLabel: 'HTTP 兼容接口（Anthropic / Responses / OpenAI Chat / RCC）',
    supportsOAuth: false,
    defaultProtocol: 'responses',
    defaultDraft: {
      id: '',
      label: '',
      protocol: 'anthropic',
      baseUrl: 'http://127.0.0.1:4444',
      effort: '',
      promptMode: '',
    },
    supportsQuota: () => false,
    formatDetails: (p, modelCount) => [
      p.protocol || 'responses',
      `${modelCount} 个模型`,
      p.baseUrl || '',
    ].filter(Boolean).join(' · '),
  },
  agy: {
    kind: 'agy',
    label: 'AGY 订阅',
    pickerBadge: '[AGY]',
    wizardTabLabel: 'AGY CLI 托管后端',
    supportsOAuth: false,
    defaultProtocol: 'responses',
    defaultDraft: {
      id: '',
      label: '',
      protocol: 'anthropic',
      baseUrl: 'http://127.0.0.1:4444',
      effort: 'medium',
      promptMode: 'humanagent',
    },
    supportsQuota: () => true,
    formatDetails: (p, modelCount) => [
      p.promptMode === 'native' ? 'AGY 原生默认模式 + 内置工具桥' : 'HumanAgent 深度客制化提示词',
      p.customSystemPrompt ? '已配自定义提示词' : '',
      p.effort ? `档位 ${p.effort}` : '',
      `${modelCount} 个模型`,
    ].filter(Boolean).join(' · '),
  },
  pi: {
    kind: 'pi',
    label: 'Pi CLI',
    pickerBadge: '[Pi]',
    wizardTabLabel: 'Pi CLI 托管后端（Checkpoint / Native）',
    supportsOAuth: false,
    defaultProtocol: 'responses',
    defaultDraft: {
      id: '',
      label: '',
      protocol: 'responses',
      baseUrl: '',
      effort: 'medium',
      promptMode: 'humanagent',
    },
    supportsQuota: () => false,
    formatDetails: (p, modelCount) => [
      p.promptMode === 'native' ? 'Pi 原生直接执行模式 + 内置工具桥' : 'HumanAgent 逐轮 Checkpoint 控制模式',
      p.customSystemPrompt ? '已配自定义提示词' : '',
      p.effort ? `档位 ${p.effort}` : '',
      `${modelCount} 个模型`,
    ].filter(Boolean).join(' · '),
  },
};

export function getProviderKindSpec(kind) {
  return PROVIDER_KIND_TABLE[canonicalProviderKind(kind)];
}

const liveProviderDefaults = {
  firstResponseTimeoutMs: undefined,
};

function parseNonNegativeTimeoutMs(val) {
  if (val === undefined || val === null || val === '') return undefined;
  const num = Number(val);
  return Number.isFinite(num) && num >= 0 ? num : undefined;
}

function extractFirstResponseTimeoutDefault(source) {
  if (!source || typeof source !== 'object') return undefined;
  return parseNonNegativeTimeoutMs(
    source.defaultFirstResponseTimeoutMs
    ?? source.firstResponseTimeoutMs
    ?? source.providerDefaults?.firstResponseTimeoutMs,
  );
}

/**
 * Hydrate provider defaults directly from backend schema (`/api/system/ui-schema`
 * `providerDefaults.firstResponseTimeoutMs` or `/api/providers` `defaultFirstResponseTimeoutMs`).
 */
export function hydrateProviderDefaultsFromBackend(source) {
  const candidate = extractFirstResponseTimeoutDefault(source);
  if (candidate === undefined) return false;
  liveProviderDefaults.firstResponseTimeoutMs = candidate;
  return true;
}

export function getProviderDefaultFirstResponseTimeoutMs(source = null) {
  const direct = extractFirstResponseTimeoutDefault(source);
  return direct !== undefined ? direct : liveProviderDefaults.firstResponseTimeoutMs;
}

export function makeEmptyProviderDraft(kind = 'codex-oauth', backendDefaults = null) {
  const spec = getProviderKindSpec(kind);
  return {
    ...spec.defaultDraft,
    kind,
    enabled: true,
    apiKey: '',
    hasApiKey: false,
    models: [],
    headers: [],
    customSystemPrompt: '',
    timeoutMs: undefined,
    firstResponseTimeoutMs: getProviderDefaultFirstResponseTimeoutMs(backendDefaults),
    maxTokens: 32768,
  };
}

export function hydrateProviderEditDraft(target, models) {
  const spec = getProviderKindSpec(target.kind);
  return {
    id: target.id,
    kind: target.kind,
    label: target.label || '',
    enabled: target.enabled !== false,
    protocol: target.protocol || spec.defaultProtocol,
    baseUrl: target.baseUrl || '',
    apiKey: '',
    hasApiKey: Boolean(target.hasApiKey),
    models,
    headers: Object.entries(target.headers || {}).map(([k, v]) => ({ k, v })),
    effort: target.effort || '',
    promptMode: target.promptMode || ((spec.kind === 'agy' || spec.kind === 'pi') ? 'humanagent' : ''),
    customSystemPrompt: target.customSystemPrompt || '',
    timeoutMs: target.timeoutMs,
    firstResponseTimeoutMs: target.firstResponseTimeoutMs ?? getProviderDefaultFirstResponseTimeoutMs(),
    maxTokens: Number.isFinite(Number(target.maxTokens)) && Number(target.maxTokens) > 0 ? Number(target.maxTokens) : 32768,
  };
}

export function normalizeProviderSavePayload(draft, headersMap) {
  const spec = getProviderKindSpec(draft.kind);
  return {
    id: draft.id,
    kind: draft.kind,
    label: draft.label || undefined,
    enabled: draft.enabled !== false,
    protocol: spec.kind === 'codex-oauth' ? 'codex-responses' : (draft.protocol || undefined),
    baseUrl: draft.baseUrl || undefined,
    apiKey: draft.apiKey || undefined,
    model: draft.models[0] || undefined,
    models: draft.models,
    headers: headersMap,
    effort: draft.effort || undefined,
    promptMode: (spec.kind === 'agy' || spec.kind === 'pi') ? (draft.promptMode || 'humanagent') : undefined,
    customSystemPrompt: (spec.kind === 'agy' || spec.kind === 'pi') ? (String(draft.customSystemPrompt || '').trim() || undefined) : undefined,
    timeoutMs: Number.isFinite(Number(draft.timeoutMs)) && Number(draft.timeoutMs) > 0
      ? Number(draft.timeoutMs)
      : undefined,
    firstResponseTimeoutMs: draft.firstResponseTimeoutMs !== undefined
      && draft.firstResponseTimeoutMs !== null
      && draft.firstResponseTimeoutMs !== ''
      && Number.isFinite(Number(draft.firstResponseTimeoutMs))
      && Number(draft.firstResponseTimeoutMs) >= 0
      ? Number(draft.firstResponseTimeoutMs)
      : undefined,
    maxTokens: Number.isFinite(Number(draft.maxTokens)) && Number(draft.maxTokens) > 0
      ? Math.round(Number(draft.maxTokens))
      : 32768,
  };
}
