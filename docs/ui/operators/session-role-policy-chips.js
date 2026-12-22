/**
 * Operators layer: UI session-strip and slash-command presentation policy.
 * Role/session policy facts are hydrated from backend `GET /api/system/ui-schema`
 * (`sessionPolicies`, authored by `CHAT_SESSION_ROLE_POLICY_TABLE`); this module
 * only maps the policy `mode` to presentation rows and never duplicates role checks.
 */

import { lookupSessionPolicy } from './agent-identity.js';

// @table:ui object=SessionCreateAction kind=session_create_action module=session_role_policy_chips
export const SESSION_CREATE_ACTION_TABLE = [
  {
    id: 'single_main_with_subs',
    mode: 'single_main_with_subs',
    showSessionStrip: true,
    createKind: 'sub',
    createLabel: '+ 子会话',
    isSingleMain: true,
    isMultiSession: false,
  },
  {
    id: 'multi_session',
    mode: 'multi_session',
    showSessionStrip: true,
    createKind: 'new',
    createLabel: '+ 新会话',
    isSingleMain: false,
    isMultiSession: true,
  },
  {
    id: 'legacy_single',
    mode: 'legacy_single',
    showSessionStrip: false,
    createKind: '',
    createLabel: '',
    isSingleMain: false,
    isMultiSession: false,
  },
];

// @table:ui object=SlashCommandSet kind=slash_command_sets module=session_role_policy_chips
export const SLASH_COMMAND_SETS_TABLE = [
  {
    id: 'single_main_with_subs',
    mode: 'single_main_with_subs',
    commands: [
      { cmd: '/side', desc: '开启 CEO 子规划会话（主会话不受影响，可附标题）', acceptsArgs: true },
      { cmd: '/new', desc: '重置当前 CEO 会话上下文（不新建平级会话）', acceptsArgs: true },
      { cmd: '/compact', desc: '手动压缩当前会话记忆与上下文（可附聚焦说明）', acceptsArgs: true },
      { cmd: '/clear', desc: '清空当前会话聊天记录与活跃上下文', acceptsArgs: false },
    ],
  },
  {
    id: 'multi_session',
    mode: 'multi_session',
    commands: [
      { cmd: '/new', desc: '开启全新独立会话，旧会话保留在列表中（可附新标题）', acceptsArgs: true },
      { cmd: '/compact', desc: '手动压缩当前会话记忆与上下文（可附聚焦说明）', acceptsArgs: true },
      { cmd: '/clear', desc: '清空当前会话聊天记录与活跃上下文', acceptsArgs: false },
    ],
  },
  {
    id: 'legacy_single',
    mode: 'legacy_single',
    commands: [
      { cmd: '/compact', desc: '手动压缩当前会话记忆与上下文（可附聚焦说明）', acceptsArgs: true },
      { cmd: '/clear', desc: '清空当前会话聊天记录与活跃上下文', acceptsArgs: false },
      { cmd: '/new', desc: '开启全新会话（归档旧会话上下文，可附新标题）', acceptsArgs: true },
    ],
  },
];

export function resolveSessionRoleUiPolicy(agentOrRole) {
  const backendPolicy = lookupSessionPolicy(agentOrRole);
  if (!backendPolicy) return null;
  const row = SESSION_CREATE_ACTION_TABLE.find((item) => item.mode === backendPolicy.mode);
  if (!row) return null;
  return {
    ...row,
    allowArchiveMain: Boolean(backendPolicy.allowArchiveMain),
    allowCreateNew: Boolean(backendPolicy.allowCreateNew),
    allowCreateSub: Boolean(backendPolicy.allowCreateSub),
    role: backendPolicy.role || '',
  };
}

export function resolveSlashCommandsForAgent(agentOrRole) {
  const backendPolicy = lookupSessionPolicy(agentOrRole);
  if (!backendPolicy) return [];
  const row = SLASH_COMMAND_SETS_TABLE.find((item) => item.mode === backendPolicy.mode);
  return row ? row.commands : [];
}