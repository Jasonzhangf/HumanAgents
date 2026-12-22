/**
 * Single authoritative frontend owner for agent identity parsing, role predicates,
 * global project alias resolution, and selection resolution.
 *
 * Hydrated exclusively from backend `GET /api/system/ui-schema`
 * (`ha_types::AGENT_ROLE_IDENTITY_TABLE`, `roleSegmentAliases`, `globalProjectAliases`).
 * Zero duplicate role tables, zero `.endsWith(':<role>')` checks, zero silent Explicit fallbacks.
 */

// Hydrated from `ha_types::AGENT_ROLE_IDENTITY_TABLE` via `GET /api/system/ui-schema` (zero local copy).
const AGENT_ROLE_IDENTITY_MAP = Object.create(null);
const ROLE_SEGMENT_ALIAS_MAP = Object.create(null);
const SESSION_POLICY_BY_ROLE_MAP = Object.create(null);
const GLOBAL_PROJECT_ALIAS_SET = new Set();
let hydrated = false;

export function hydrateAgentIdentityFromSchema(schema) {
  if (!schema || typeof schema !== 'object') return false;
  if (schema.agentRoles && typeof schema.agentRoles === 'object') {
    for (const [k, v] of Object.entries(schema.agentRoles)) {
      if (v && typeof v === 'object') {
        AGENT_ROLE_IDENTITY_MAP[String(k).trim().toLowerCase()] = {
          ...(AGENT_ROLE_IDENTITY_MAP[String(k).trim().toLowerCase()] || {}),
          ...v,
        };
      }
    }
  }
  if (schema.roleSegmentAliases && typeof schema.roleSegmentAliases === 'object') {
    for (const [alias, canonical] of Object.entries(schema.roleSegmentAliases)) {
      const a = String(alias || '').trim().toLowerCase();
      const c = String(canonical || '').trim().toLowerCase();
      if (a && c) ROLE_SEGMENT_ALIAS_MAP[a] = c;
    }
  }
  if (schema.sessionPolicies && typeof schema.sessionPolicies === 'object') {
    for (const [k, v] of Object.entries(schema.sessionPolicies)) {
      if (v && typeof v === 'object') {
        SESSION_POLICY_BY_ROLE_MAP[String(k).trim().toLowerCase()] = { ...v };
      }
    }
  }
  if (Array.isArray(schema.globalProjectAliases)) {
    GLOBAL_PROJECT_ALIAS_SET.clear();
    for (const alias of schema.globalProjectAliases) {
      const a = String(alias || '').trim();
      if (a) GLOBAL_PROJECT_ALIAS_SET.add(a);
    }
  }
  hydrated = Object.keys(AGENT_ROLE_IDENTITY_MAP).length > 0;
  return hydrated;
}

export function isAgentIdentityHydrated() {
  return hydrated;
}

export function getAgentRoleIdentityMap() {
  return AGENT_ROLE_IDENTITY_MAP;
}

export function isGlobalProjectId(projectId) {
  const pid = String(projectId || '').trim();
  if (!pid) return false;
  return GLOBAL_PROJECT_ALIAS_SET.has(pid);
}

export function resolveRoleKeyOf(agentOrRole) {
  if (!agentOrRole) return '';
  let raw = '';
  if (typeof agentOrRole === 'string') {
    const s = agentOrRole.trim();
    raw = s.includes(':') ? s.slice(s.lastIndexOf(':') + 1).trim().toLowerCase() : s.toLowerCase();
  } else {
    raw = String(agentOrRole.role || agentOrRole.ownerRole || '').trim().toLowerCase();
  }
  if (!raw) return '';
  return ROLE_SEGMENT_ALIAS_MAP[raw] || raw;
}

export function lookupAgentRoleMeta(agentOrRole) {
  const key = resolveRoleKeyOf(agentOrRole);
  if (!key) return null;
  return AGENT_ROLE_IDENTITY_MAP[key] || null;
}

export function lookupSessionPolicy(agentOrRole) {
  const key = resolveRoleKeyOf(agentOrRole);
  if (!key) return null;
  return SESSION_POLICY_BY_ROLE_MAP[key] || null;
}

export function requireAgentRoleMeta(agentOrRole) {
  const key = resolveRoleKeyOf(agentOrRole);
  const row = key ? AGENT_ROLE_IDENTITY_MAP[key] : null;
  if (!row) throw new Error(`unknown agent role: ${key || '<empty>'}`);
  return row;
}

export function parseAgentKeyIdentity(agentKey) {
  const raw = String(agentKey || '').trim();
  if (!raw) {
    return { valid: false, raw: '', projectId: '', roleSegment: '', canonicalRole: '', isGlobalProject: false, row: null };
  }
  const idx = raw.lastIndexOf(':');
  if (idx <= 0 || idx === raw.length - 1) {
    return { valid: false, raw, projectId: '', roleSegment: '', canonicalRole: '', isGlobalProject: false, row: null };
  }
  const projectId = raw.slice(0, idx).trim();
  const roleSegment = raw.slice(idx + 1).trim().toLowerCase();
  const canonicalRole = ROLE_SEGMENT_ALIAS_MAP[roleSegment] || roleSegment;
  const row = AGENT_ROLE_IDENTITY_MAP[canonicalRole] || null;
  return {
    valid: Boolean(projectId && row),
    raw,
    projectId,
    roleSegment,
    canonicalRole: row ? canonicalRole : '',
    isGlobalProject: isGlobalProjectId(projectId),
    row,
  };
}

export function roleFromAgentKey(agentKey) {
  return parseAgentKeyIdentity(agentKey).canonicalRole;
}

export function isNonGlobalTask(task) {
  if (!task) return false;
  const pid = String(task.projectId || '').trim();
  if (pid && !isGlobalProjectId(pid)) return true;
  for (const raw of [task.agentKey, task.currentOwner]) {
    const s = String(raw || '').trim();
    const idx = s.indexOf(':');
    if (idx > 0 && !isGlobalProjectId(s.slice(0, idx))) return true;
  }
  return false;
}

export function isUserFacingRole(agentOrRole) {
  return Boolean(lookupAgentRoleMeta(agentOrRole)?.isUserFacing);
}

export function isUserFacingSessionRole(agentOrRole) {
  return Boolean(lookupAgentRoleMeta(agentOrRole)?.isUserFacingSession);
}

export function isSingleSessionRole(agentOrRole) {
  return Boolean(lookupAgentRoleMeta(agentOrRole)?.isSingleSession);
}

export function isPinnedModelRole(agentOrRole) {
  return Boolean(lookupAgentRoleMeta(agentOrRole)?.pinnedModel);
}

export function isControlPlaneRole(agentOrRole) {
  return Boolean(lookupAgentRoleMeta(agentOrRole)?.isControlPlane);
}

export function isProjectHubRole(agentOrRole) {
  return Boolean(lookupAgentRoleMeta(agentOrRole)?.isProjectHub);
}

export function isInternalBgRole(agentOrRole) {
  return Boolean(lookupAgentRoleMeta(agentOrRole)?.isInternalBg);
}

export function isInternalBgRoleKey(agentKey) {
  return Boolean(parseAgentKeyIdentity(agentKey).row?.isInternalBg);
}

export function isGlobalBgSingletonRole(agentOrRole) {
  return Boolean(lookupAgentRoleMeta(agentOrRole)?.isGlobalBgSingleton);
}

export function isMultiInstanceGroupRole(agentOrRole) {
  return Boolean(lookupAgentRoleMeta(agentOrRole)?.isMultiInstanceGroup);
}

export function isInteractiveComposerRole(agentOrRole) {
  return Boolean(lookupAgentRoleMeta(agentOrRole)?.interactiveComposer);
}

export function isCeoRole(agentOrRole) {
  return resolveRoleKeyOf(agentOrRole) === 'ceo';
}

export function isImplicitRole(agentOrRole) {
  return resolveRoleKeyOf(agentOrRole) === 'implicit';
}

export function isAuditorRole(agentOrRole) {
  return resolveRoleKeyOf(agentOrRole) === 'auditor';
}

export function isTechMasterRole(agentOrRole) {
  return resolveRoleKeyOf(agentOrRole) === 'tech_master';
}

export function isReviewerRole(agentOrRole) {
  return resolveRoleKeyOf(agentOrRole) === 'reviewer';
}

export function isMemoryRole(agentOrRole) {
  return resolveRoleKeyOf(agentOrRole) === 'memory';
}

export function getSessionTaskScope(agentOrRole) {
  return String(lookupAgentRoleMeta(agentOrRole)?.sessionTaskScope || '');
}

export function getSessionSurfaceKey(agentOrRole) {
  return String(lookupAgentRoleMeta(agentOrRole)?.sessionSurfaceKey || '');
}

export function getAgentRoleDisplayName(agentOrRole) {
  return String(lookupAgentRoleMeta(agentOrRole)?.displayName || '');
}

export function getAgentRoleShortLabel(agentOrRole) {
  return String(lookupAgentRoleMeta(agentOrRole)?.shortLabel || '');
}

export function findGlobalCeoEntry(globalProjects = []) {
  const list = Array.isArray(globalProjects) ? globalProjects : [];
  for (const p of list) {
    const agent = (p?.agents || []).find((a) => isCeoRole(a));
    if (agent) return { scopeType: 'global', ws: null, proj: p, agent };
  }
  const fallbackProj = list.find((p) => isGlobalProjectId(p?.id)) || list[0] || null;
  return {
    scopeType: 'global',
    ws: null,
    proj: fallbackProj,
    agent: fallbackProj?.agents?.find((a) => isCeoRole(a)) || null,
  };
}

export function findProjectHubAgent(proj) {
  const agents = Array.isArray(proj?.agents) ? proj.agents : [];
  return agents.find((a) => isProjectHubRole(a))
    || agents.find((a) => isCeoRole(a))
    || agents.find((a) => isUserFacingRole(a))
    || agents[0]
    || null;
}

export function createVirtualPeerAgent(projId, agentKey) {
  const parsed = parseAgentKeyIdentity(agentKey);
  if (!parsed.valid || !parsed.row?.virtualPeerEligible) return null;
  if (projId && parsed.projectId !== projId) return null;
  return {
    key: parsed.raw,
    role: parsed.canonicalRole,
    name: parsed.row.displayName,
    live: true,
  };
}

function collectProjectEntries(stateObj) {
  const globals = Array.isArray(stateObj?.globalProjects) ? stateObj.globalProjects : [];
  const workspaces = Array.isArray(stateObj?.workspaces) ? stateObj.workspaces : [];
  return [
    ...globals.map((p) => ({ scopeType: 'global', ws: null, proj: p })),
    ...workspaces.flatMap((w) => (w?.projects || []).map((p) => ({ scopeType: 'workspace', ws: w, proj: p }))),
  ];
}

// @table:decisions object=UiSelectionResolution module=agent_identity
export const UI_SELECTION_RESOLUTION_TABLE = [
  {
    id: 'exact_agent_in_proj',
    resolve(ctx) {
      if (!ctx.projEntry || !ctx.agentKey) return null;
      const hit = (ctx.projEntry.proj?.agents || []).find((a) => a?.key === ctx.agentKey);
      return hit ? { ...ctx.projEntry, agent: hit } : null;
    },
  },
  {
    id: 'agent_key_authoritative_project',
    resolve(ctx) {
      if (!ctx.agentKey) return null;
      for (const entry of ctx.allProjects) {
        const hit = (entry.proj?.agents || []).find((a) => a?.key === ctx.agentKey);
        if (hit) return { ...entry, agent: hit };
      }
      return null;
    },
  },
  {
    id: 'virtual_peer_in_parsed_project',
    resolve(ctx) {
      if (!ctx.parsedKey.valid || !ctx.parsedKey.row?.virtualPeerEligible) return null;
      const ownerEntry = ctx.allProjects.find((e) => e.proj?.id === ctx.parsedKey.projectId);
      if (!ownerEntry) return null;
      const peer = createVirtualPeerAgent(ownerEntry.proj.id, ctx.agentKey);
      return peer ? { ...ownerEntry, agent: peer } : null;
    },
  },
  {
    id: 'requested_proj_hub',
    resolve(ctx) {
      if (!ctx.projEntry) return null;
      return { ...ctx.projEntry, agent: findProjectHubAgent(ctx.projEntry.proj) };
    },
  },
  {
    id: 'global_ceo_or_first',
    resolve(ctx) {
      const ceoEntry = ctx.allProjects.find(
        (e) => e.scopeType === 'global' && (e.proj?.agents || []).some((a) => isCeoRole(a)),
      );
      const entry = ceoEntry || ctx.allProjects[0] || null;
      if (!entry) return { scopeType: 'global', ws: null, proj: null, agent: null };
      return { ...entry, agent: findProjectHubAgent(entry.proj) };
    },
  },
];

/**
 * Resolves the authoritative `{ scopeType, ws, proj, agent }` selection from UI state.
 * Ordered table guarantees an explicit `agentKey` is never silently hijacked into a stale `projId`.
 */
export function resolveAuthoritativeSelection(stateObj) {
  const allProjects = collectProjectEntries(stateObj);
  const projId = String(stateObj?.projId || '').trim();
  const agentKey = String(stateObj?.agentKey || '').trim();
  const ctx = {
    allProjects,
    projEntry: projId ? (allProjects.find((e) => e.proj?.id === projId) || null) : null,
    agentKey,
    parsedKey: parseAgentKeyIdentity(agentKey),
  };
  for (const row of UI_SELECTION_RESOLUTION_TABLE) {
    const resolved = row.resolve(ctx);
    if (resolved) return resolved;
  }
  return { scopeType: 'global', ws: null, proj: null, agent: null };
}
