/**
 * Pure declarative routing scope operator for Session Composer provider/model overrides.
 *
 * Unifies scope resolution (`COMPOSER_ROUTING_SCOPE_TABLE`) across project sessions,
 * CEO (`global:ceo`) sessions, and pinned model agents (`auditor`).
 * Zero DOM, zero network, zero mutable global state.
 */

import { isGlobalProjectId } from './agent-identity.js';
import { isPinnedModelAgent } from './op-table.js';

/**
 * @table:ui object=ComposerRoutingScope kind=composer_routing_scope module=composer_routing_chips
 * Declarative routing scope rules for persisting session composer provider/model changes.
 */
export const COMPOSER_ROUTING_SCOPE_TABLE = [
  {
    id: 'pinned_agent',
    scope: 'pinned',
    action: 'noop',
    when: (ctx) => ctx.isPinned,
  },
  {
    id: 'project_override',
    scope: 'project',
    action: 'update_project',
    when: (ctx) => !ctx.isPinned && ctx.hasNonGlobalProject,
  },
  {
    id: 'ceo_role_override',
    scope: 'ceo',
    action: 'update_ceo',
    when: (ctx) => !ctx.isPinned && !ctx.hasNonGlobalProject,
  },
];

function cleanStr(v) {
  return String(v || '').trim();
}

function buildContext({ agent = null, project = null } = {}) {
  const role = cleanStr(agent?.role);
  const projectId = cleanStr(project?.id || agent?.projectId);
  const agentKey = cleanStr(agent?.key);
  const isPinned = isPinnedModelAgent(agent || role);
  const hasNonGlobalProject = Boolean(projectId && !isGlobalProjectId(projectId));
  return {
    role,
    projectId,
    agentKey,
    isPinned,
    hasNonGlobalProject,
  };
}

export function resolveComposerProjectOverride(projectOverrides, projectId, projects = []) {
  const sid = cleanStr(projectId);
  if (!sid || isGlobalProjectId(sid)) return null;
  const overrides = (projectOverrides && typeof projectOverrides === 'object') ? projectOverrides : {};
  if (overrides[sid]) return overrides[sid];
  const lower = sid.toLowerCase();
  const pMeta = (Array.isArray(projects) ? projects : []).find((p) => p && p.id === sid);
  if (pMeta?.name && overrides[pMeta.name]) return overrides[pMeta.name];
  for (const [k, v] of Object.entries(overrides)) {
    if (k.toLowerCase() === lower) return v;
    if (pMeta?.name && k.toLowerCase() === cleanStr(pMeta.name).toLowerCase()) return v;
  }
  return null;
}

export function resolveComposerEffectiveOverride({
  agent = null,
  project = null,
  projects = [],
  projectOverrides = {},
  roleRouting = {},
  defaultProvider = '',
  defaultModel = '',
} = {}) {
  const ctx = buildContext({ agent, project });
  const rule = COMPOSER_ROUTING_SCOPE_TABLE.find((r) => r.when(ctx))
    || COMPOSER_ROUTING_SCOPE_TABLE[COMPOSER_ROUTING_SCOPE_TABLE.length - 1];
  if (rule.scope === 'pinned') {
    return {
      scope: 'pinned',
      projectId: '',
      defaultProvider: '',
      defaultModel: '',
      subagentDefaults: {},
      isOverridden: false,
      hasAnyProjectOverride: false,
    };
  }
  if (rule.scope === 'ceo') {
    const ceoSlot = (roleRouting && typeof roleRouting === 'object' && roleRouting.ceo) ? roleRouting.ceo : null;
    const p = cleanStr(ceoSlot?.provider);
    const m = cleanStr(ceoSlot?.model);
    const gp = cleanStr(defaultProvider);
    const gm = cleanStr(defaultModel);
    const isDiffProv = Boolean(p && p !== gp);
    const isDiffModel = Boolean(m && (isDiffProv || m !== gm));
    const isOverridden = isDiffProv || isDiffModel;
    return {
      scope: 'ceo',
      projectId: 'global',
      defaultProvider: isOverridden ? p : '',
      defaultModel: isOverridden ? m : '',
      subagentDefaults: {},
      isOverridden,
      hasAnyProjectOverride: false,
    };
  }
  const ov = resolveComposerProjectOverride(projectOverrides, ctx.projectId, projects);
  const dp = cleanStr(ov?.defaultProvider);
  const dm = cleanStr(ov?.defaultModel);
  const sub = (ov?.subagentDefaults && typeof ov.subagentDefaults === 'object') ? ov.subagentDefaults : {};
  const hasAnyProjectOverride = Boolean(dp || dm || Object.keys(sub).length > 0);
  return {
    scope: 'project',
    projectId: ctx.projectId,
    defaultProvider: dp,
    defaultModel: dm,
    subagentDefaults: sub,
    isOverridden: Boolean(dp || dm),
    hasAnyProjectOverride,
  };
}

export function planComposerRoutingPersist({
  agent = null,
  project = null,
  projects = [],
  selectedProviderId = '',
  selectedModelId = '',
  projectOverrides = {},
  roleRouting = {},
} = {}) {
  const ctx = buildContext({ agent, project });
  const rule = COMPOSER_ROUTING_SCOPE_TABLE.find((r) => r.when(ctx))
    || COMPOSER_ROUTING_SCOPE_TABLE[COMPOSER_ROUTING_SCOPE_TABLE.length - 1];
  const defaultProvider = cleanStr(selectedProviderId);
  const defaultModel = cleanStr(selectedModelId);

  if (rule.action === 'noop') {
    return { scope: 'pinned', action: 'noop', payload: null };
  }
  if (rule.action === 'update_ceo') {
    return {
      scope: 'ceo',
      action: 'update_ceo',
      payload: {
        routingScope: 'ceo',
        defaultProvider,
        defaultModel,
        syncOpenSessionAgentKey: ctx.agentKey || 'global:ceo',
      },
    };
  }
  const existing = resolveComposerProjectOverride(projectOverrides, ctx.projectId, projects);
  const subagentDefaults = (existing?.subagentDefaults && typeof existing.subagentDefaults === 'object')
    ? existing.subagentDefaults
    : {};
  return {
    scope: 'project',
    action: 'update_project',
    payload: {
      projectId: ctx.projectId,
      defaultProvider,
      defaultModel,
      subagentDefaults,
      syncOpenSessionAgentKey: ctx.agentKey,
    },
  };
}
