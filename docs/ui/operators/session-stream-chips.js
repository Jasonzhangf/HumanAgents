import { bindTypedChips, chip } from './typed-chip.js';
import { formatCompactTokenCount } from './task-stats-format.js';
import {
  findProjectHubAgent,
  isCeoRole,
  isGlobalProjectId,
  isImplicitRole,
  isInternalBgRoleKey,
  isMemoryRole,
  isNonGlobalTask,
  isProjectHubRole,
  isTechMasterRole,
} from './agent-identity.js';

/**
 * AppSDK Four-Slot Pure Decision Circuit for Session Stream, Task Pills & Top Dock (`session-stream-chips.js`).
 *
 * Separates 100% pure, zero-DOM, zero-network, zero-global-store decision and projection logic
 * from `views/session/task-header.js` and `views/session/message-list.js`:
 *   1. `UiSessionChannelAndDispatchChip`: incoming `[来自 ...]` agent message parsing, workspace/global
 *      sender source resolution, dispatch source classification, message channel/side metadata,
 *      blank/internal message predicates, history truncation preview, time-gap divider calculation,
 *      active intake view-model, and task conclusion card synthesis.
 *   2. `UiTaskPillAndTopDockChip`: user-facing scoped task partitioning (`relayedApprovals`,
 *      `delegatedLiveTasks`, `allScopedTasks`), Top-Dock (`tasks` / `board`) counters & lane buckets,
 *      and Task Pill tree root/descendant aggregation (compact summary vs pill bar).
 *   3. `UiJournalStreamFoldChip`: consecutive reasoning/text stream coalescing, `tool.call` <-> `tool.result`
 *      joiner, shell noise-command badge filter, authoritative vs journal progress timestamp arbitration,
 *      and live token/cache telemetry summary.
 *   4. `UiSessionLiveZoneAndTimelineChip`: session boundary cutoff, pending rerun rollback preview,
 *      synthetic caller bubble 90s/32-char deduplication, unified Live Zone root-suppression & counts,
 *      and live journal target selection.
 */

import {
  computeStatusSnapshot,
  isActiveRunningStatus,
  isDesignMemberTask,
  isHumanApprovalRequired,
  isLiveSessionStatus,
  isMemoryBackgroundTask,
  selectTaskTreeStatus,
} from './status-selector.js';
import { formatOwnerLabel } from './task-tree.js';
import {
  filterTimelineMessages,
  formatTimelineTimestamp,
  isDesignRunning,
  isDesignWaitingHuman,
  isTaskActiveRun,
  isTaskBlocked,
  isTaskCreated,
  isTaskFailed,
  isTaskQueued,
  isTaskRunning,
  isTaskRunningBackgroundWork,
  isTaskRuntimeBusy,
  isTaskSucceeded,
  isTaskWaitingOrBlocked,
  isUserFacingAgent,
  isUserFacingSessionAgent,
  resolveDesignStatusDisplay,
  resolveJournalStreamState,
  resolveLiveStreamBubbleMeta,
  resolveTaskStatusMeta,
} from './op-table.js';
import {
  resolveImplicitSessionFocus,
  resolveLiveZoneDefaultOpen,
  resolveSessionSurface,
} from './ui-route-table.js';
import {
  belongsToDirectSession,
  belongsToTechMasterSession,
  isIsolatedTechMasterTask,
} from './ui-state-dag.js';
import { formatParsedShellPayload, resolveToolDisplay } from './shell-tool.js';
import { renderInlineMarkdownPreviewHtml, stripMarkdownToPlainText } from './checkpoint-view.js';

/**
 * @table:ui object=UiSessionStreamPolicy kind=ui_session_stream_policy module=session_stream_chips
 */
export const UI_SESSION_STREAM_POLICY_TABLE = {
  historyCollapseThresholdChars: 1800,
  historyPreviewMaxChars: 400,
  historyPreviewBreakFloor: 240,
  intakePreviewMaxChars: 120,
  formalReportMinChars: 180,
  callerMatchWindowMs: 90_000,
  callerPrefixMatchLen: 32,
  pendingPersistGraceMs: 5000,
  timeGapSameDayMinMinutes: 10,
  maxVisibleHistoryTasks: 40,
  maxImplicitSwitchPills: 8,
  implicitSwitchTitleChars: 14,
  maxJournalRows: 60,
  toolOutputSliceChars: 1200,
  reasoningPreviewMaxChars: 76,
  toolTargetPreviewChars: 96,
  toolSecondaryTargetChars: 60,
  pillVisibleRootsCap: 6,
  pillShortTitleChars: 16,
  pillMaxIndentDepth: 3,
  pillIndentStepPx: 14,
  topDockTasksLimit: 24,
  topDockLaneItemsLimit: 12,
  liveDesignShortTitleChars: 52,
};

/**
 * @table:ui object=UiInternalSystemPrefix kind=ui_internal_system_prefix module=session_stream_chips
 */
export const UI_INTERNAL_SYSTEM_PREFIX_TABLE = [
  '[启动自检',
  '[内置定时器唤醒',
  '[框架巡检',
  '[任务状态异常通知',
  '[子任务回执回收 · 自动唤醒',
  '[下游请示已路由至',
];

/**
 * @table:ui object=UiUserChannelRule kind=ui_user_channel_rule module=session_stream_chips
 */
export const UI_USER_CHANNEL_RULE_TABLE = [
  {
    id: 'qq',
    channelKeywords: ['qq'],
    contentPrefixes: ['[QQ'],
    label: '用户发送 · QQ',
  },
  {
    id: 'remote_cluster',
    channelKeywords: ['remote', 'cluster'],
    contentPrefixes: [],
    label: '用户发送 · 远端节点',
  },
  {
    id: 'cli_api',
    channelKeywords: ['cli', 'api'],
    contentPrefixes: [],
    label: '用户发送 · CLI / API',
  },
  {
    id: 'patrol_timer',
    channelKeywords: ['patrol', 'timer'],
    contentPrefixes: [],
    label: '外部派发 · 定时巡检',
  },
];

/**
 * @table:ui object=UiDispatchSourceRule kind=ui_dispatch_source_rule module=session_stream_chips
 */
export const UI_DISPATCH_SOURCE_RULE_TABLE = {
  bugAutoLabel: '外部派发 · Bug 自动',
  bugManualLabel: '外部派发 · Bug 中心',
  ticketPrefix: '外部派发 · Ticket',
  parentTaskLabel: '外部派发 · 上级任务',
  implicitExternalPrefix: '外部派发',
  explicitExternalPrefix: '外部派发',
  implicitDefaultLabel: '外部派发 · 交互 Agent',
  explicitDefaultLabel: '用户发送',
  defaultUserChannelLabel: '用户发送',
};

/**
 * @table:ui object=UiMessageChannelRule kind=ui_message_channel_rule module=session_stream_chips
 */
export const UI_MESSAGE_CHANNEL_RULE_TABLE = [
  {
    id: 'assistant',
    match: ({ role }) => role === 'assistant',
    resolve: ({ m, selfLabel }) => ({
      side: 'left',
      channel: m?.data?.isTaskConclusion ? '任务结论' : '回复',
      actor: selfLabel,
      isBugCenter: false,
    }),
  },
  {
    id: 'bug_center',
    match: ({ rawChannel, content }) => (
      rawChannel.includes('bug')
      || rawChannel.includes('auto-dispatch')
      || content.startsWith('[批量 Bug 派发清单')
      || content.includes('来自 Bug 中心')
    ),
    resolve: ({ rawChannel, dispatchRules }) => ({
      side: 'right',
      channel: rawChannel.includes('auto-dispatch') ? dispatchRules.bugAutoLabel : dispatchRules.bugManualLabel,
      actor: 'Bug 中心',
      isBugCenter: true,
    }),
  },
  {
    id: 'user',
    match: ({ role }) => role === 'user',
    resolve: ({ rawChannel, content, dispatchRules, userChannelRules }) => {
      const matched = userChannelRules.find((r) => (
        (r.channelKeywords || []).some((kw) => rawChannel.includes(kw))
        || (r.contentPrefixes || []).some((pf) => content.startsWith(pf))
      ));
      return {
        side: 'right',
        channel: matched ? matched.label : dispatchRules.defaultUserChannelLabel,
        actor: '外部输入',
        isBugCenter: false,
      };
    },
  },
  {
    id: 'cross_ticket',
    match: ({ content }) => content.startsWith('[跨项目 Ticket'),
    resolve: () => ({ side: 'right', channel: '跨项目 Ticket', actor: '外部回执', isBugCenter: false }),
  },
  {
    id: 'system',
    match: () => true,
    resolve: ({ selfLabel }) => ({ side: 'left', channel: '系统', actor: selfLabel, isBugCenter: false }),
  },
];

/**
 * @table:ui object=UiConclusionOutcomeMeta kind=ui_conclusion_outcome_meta module=session_stream_chips
 */
export const UI_CONCLUSION_OUTCOME_META_TABLE = {
  succeeded: { icon: '✓', label: '任务已完成 · 正式结案', footer: '— ✓ 本轮任务已正式结案 —', cls: 'is-succeeded' },
  failed: { icon: '✕', label: '任务执行失败 · 已结束', footer: '— ✕ 本轮任务因异常结束 —', cls: 'is-failed' },
  blocked: { icon: '⚠', label: '任务受阻 · 等待处理', footer: '— ⚠ 本轮任务当前受阻 —', cls: 'is-blocked' },
  stopped: { icon: '■', label: '任务已停止 · 已结束', footer: '— ■ 本轮任务已停止 —', cls: 'is-stopped' },
};

/**
 * @table:ui object=UiDeliveryOutcomeLabel kind=ui_delivery_outcome_label module=session_stream_chips
 */
export const UI_DELIVERY_OUTCOME_LABEL_TABLE = {
  verified_delivered: '已验收交付',
  investigated_only: '只读调研完成',
  plan_proposed: '方案已提交',
  executed_pending_review: '待审查',
  handed_off: '已移交',
  rejected: '已驳回',
};

/**
 * @table:ui object=UiIntakeStageMeta kind=ui_intake_stage_meta module=session_stream_chips
 */
export const UI_INTAKE_STAGE_META_TABLE = {
  accepted: { label: '已接收 · 等待处理', cls: 'is-accepted' },
  routing: { label: '正在解析并路由', cls: 'is-routing' },
  retrying: { label: '请求重试中', cls: 'is-retrying' },
};

/**
 * @table:ui object=UiTopDockLaneSpec kind=ui_top_dock_lane_spec module=session_stream_chips
 */
export const UI_TOP_DOCK_LANE_SPEC_TABLE = [
  { id: 'waiting', titlePrefix: '待审批 / 阻塞' },
  { id: 'running', titlePrefix: '正在运行' },
  { id: 'queued', titlePrefix: '排队待执行' },
];

/**
 * @table:ui object=UiShellNoiseCmd kind=ui_shell_noise_cmd module=session_stream_chips
 */
export const UI_SHELL_NOISE_CMD_TABLE = [
  'echo', 'printf', 'true', 'false', 'for', 'do', 'done',
  'if', 'then', 'fi', 'head', 'tail', 'wc', 'sort', 'uniq', 'cut', 'tr', 'xargs',
];

/**
 * @table:ui object=UiJournalProgressKind kind=ui_journal_progress_kind module=session_stream_chips
 */
export const UI_JOURNAL_PROGRESS_KIND_TABLE = [
  'model.text',
  'model.reasoning',
  'checkpoint',
  'task.input',
  'tool.result',
];

/**
 * @table:ui object=UiJournalExecutionEventKind kind=ui_journal_execution_event_kind module=session_stream_chips
 */
const UI_JOURNAL_EXECUTION_EVENT_KIND_TABLE = [
  'model.text',
  'model.reasoning',
  'tool.call',
  'tool.result',
  'task.retry',
  'task.empty_response_retry',
  'provider.failover',
  'checkpoint',
  'task.input',
  'task.started',
];

/**
 * @table:ui object=UiLiveZoneTitlePolicy kind=ui_live_zone_title_policy module=session_stream_chips
 */
export const UI_LIVE_ZONE_TITLE_POLICY_TABLE = {
  waitingPrefix: '待审批',
  intakeOnlyPrefix: '接入处理中',
  busyRunningPrefix: '正在运行',
  delegatedBackgroundPrefix: '后台推进中',
  queuedRunningPrefix: '排队待执行',
  fallbackIdleTitle: '执行中',
};

/**
 * @table:ui object=UiLiveStepIcon kind=ui_live_step_icon module=session_stream_chips
 */
export const UI_LIVE_STEP_ICON_TABLE = [
  {
    rowKind: 'tool',
    searchKeywords: [
      'rg', 'grep', 'find', 'nn-code', 'search_web', 'web_search', 'glob', 'find_by_name', 'grep_search',
      'code.search', 'code.symbols', 'code.calls', 'code.value_flow', 'code.query',
      'bug.search', 'checkpoint.search', '搜索', '检索', '查找',
    ],
    iconKey: 'search',
    kindLabel: 'search',
    fallbackTitle: '检索代码与资料',
  },
  { rowKind: 'tool', toolKind: 'shell', iconKey: 'terminal', kindLabel: 'shell', fallbackTitle: '执行命令' },
  { rowKind: 'tool', toolKind: 'read', iconKey: 'file-read', kindLabel: 'read', fallbackTitle: '读取文件' },
  { rowKind: 'tool', toolKind: 'edit', iconKey: 'file-edit', kindLabel: 'edit', fallbackTitle: '编辑文件' },
  { rowKind: 'tool', toolKind: 'write', iconKey: 'file-edit', kindLabel: 'write', fallbackTitle: '写入文件' },
  { rowKind: 'tool', isDefault: true, iconKey: 'tool', kindLabel: 'tool', fallbackTitle: '调用工具' },
  { rowKind: 'reasoning', iconKey: 'thinking', kindLabel: 'thinking', fallbackTitle: '思考中' },
  { rowKind: 'text', iconKey: 'message', kindLabel: 'output', fallbackTitle: '生成回复' },
  { rowKind: 'alert', variant: 'retry-active', iconKey: 'retry', kindLabel: 'retry', fallbackTitle: '正在自动重试' },
  { rowKind: 'alert', variant: 'retry-recovered', iconKey: 'check', kindLabel: 'retry', fallbackTitle: '重试已恢复' },
  { rowKind: 'alert', variant: 'error', iconKey: 'error', kindLabel: 'error', fallbackTitle: '执行异常' },
  { rowKind: 'waiting', iconKey: 'comment', kindLabel: 'waiting', fallbackTitle: '等待确认' },
  { rowKind: 'input', iconKey: 'comment', kindLabel: 'input', fallbackTitle: '收到指令' },
  { rowKind: 'streaming', isDefault: true, iconKey: 'spinner', kindLabel: 'running', fallbackTitle: '继续处理任务中' },
];

/**
 * @table:ui object=UiStreamAlertReason kind=ui_stream_alert_reason module=session_stream_chips
 */
const UI_STREAM_ALERT_REASON_TABLE = [
  { kind: 'task.empty_response_retry', label: '模型返回空响应' },
  {
    errorKinds: ['stream_decode'],
    rawTokens: ['SSE stream read error', 'unexpected EOF', 'chunk size line'],
    label: '上游流式连接中断',
  },
  {
    errorKinds: ['header_timeout'],
    rawTokens: ['header timeout', 'first-frame timeout', 'response headers'],
    label: '模型首字响应超时',
  },
  {
    errorKinds: ['stream_idle_timeout'],
    rawTokens: ['idle timeout'],
    label: '模型响应空闲超时',
  },
  {
    errorKinds: ['rate_limited'],
    errorCodes: ['429', 'provider.rate_limit'],
    rawTokens: ['429', 'rate limit'],
    label: '上游触发限流',
  },
  {
    errorKinds: ['upstream5xx', 'upstream_5xx'],
    rawTokens: ['HTTP 5', '502', '503', '504'],
    label: '上游服务暂时异常',
  },
  {
    errorKinds: ['network'],
    rawTokens: ['connection', 'ECONNREFUSED', 'ECONNRESET', 'timed out'],
    label: '网络连接异常',
  },
  { errorKinds: ['client4xx', 'client_4xx'], label: '请求参数或权限异常' },
  { errorKinds: ['non_retryable_config'], label: '模型配置异常' },
  { errorKinds: ['tool_failure'], label: '工具执行异常' },
  { errorKinds: ['aborted'], label: '请求已中止' },
  { rawTokens: ['consecutive_error_backoff'], label: '连续异常冷却等待' },
  { kind: 'task.retry', isDefault: true, label: '上游连接临时波动' },
  { kind: 'task.error', isDefault: true, label: '执行异常' },
];

function pickLatestIsoPure(candidates) {
  let bestMs = -1;
  let bestIso = '';
  for (const c of candidates) {
    if (!c) continue;
    const ms = Date.parse(String(c));
    if (Number.isFinite(ms) && ms > bestMs) {
      bestMs = ms;
      bestIso = String(c);
    }
  }
  return bestIso;
}

function resolveOwnTaskLastActivityPure(task) {
  return pickLatestIsoPure([
    task?.lastActivityAt,
    task?.liveStats?.lastActivityAt,
    task?.checkpoint?.createdAt,
    task?.updatedAt,
    task?.createdAt,
  ]);
}

function resolveOwnTaskLastExecutionPure(task) {
  return pickLatestIsoPure([
    task?.lastExecutionAt,
    task?.liveStats?.lastExecutionAt,
    resolveOwnTaskLastActivityPure(task),
  ]);
}

export function stripZeroWidth(text) {
  return String(text || '').replace(/[\u200B-\u200D\u2060\uFEFF]/g, '');
}

export function isBlankVisualMessage(m) {
  if (!m || !m.data) return true;
  if (m.data.eventCard && typeof m.data.eventCard === 'object') return false;
  if (Array.isArray(m.data.images) && m.data.images.length > 0) return false;
  const role = m.data.role || 'system';
  if (role === 'assistant' || role === 'user') {
    return !stripZeroWidth(m.data.content).trim();
  }
  return false;
}

export function isInternalAgentSystemMessage(m, prefixTableOverride = null) {
  if (!m || m.data?.role !== 'system') return false;
  if (m.data?.eventCard) return false;
  if (m.data?.audience === 'agent') return true;
  const prefixes = Array.isArray(prefixTableOverride) ? prefixTableOverride : UI_INTERNAL_SYSTEM_PREFIX_TABLE;
  const content = String(m.data?.content || '').trim();
  return prefixes.some((prefix) => content.startsWith(prefix));
}

function resolveSourceMetaFromTopology(rawSender, topology = {}) {
  const key = String(rawSender || '').trim();
  if (!key) return null;
  const globalProjects = Array.isArray(topology.globalProjects) ? topology.globalProjects : [];
  const workspaces = Array.isArray(topology.workspaces) ? topology.workspaces : [];
  for (const gp of globalProjects) {
    const a = (gp?.agents || []).find((x) => x.key === key);
    if (a) {
      const explicitAgent = findProjectHubAgent(gp) || a;
      return {
        wsName: gp.name || '全局总控处理中心',
        projId: gp.id,
        scopeType: 'global',
        agentKey: a.key,
        explicitAgentKey: explicitAgent.key,
        agentName: a.name || formatOwnerLabel(a.key),
      };
    }
  }
  for (const ws of workspaces) {
    for (const p of (ws?.projects || [])) {
      const explicitAgent = findProjectHubAgent(p);
      const a = (p?.agents || []).find((x) => x.key === key);
      if (a) {
        return {
          wsName: ws.name || p.name || p.id,
          projId: p.id,
          scopeType: 'workspace',
          agentKey: a.key,
          explicitAgentKey: explicitAgent?.key || a.key,
          agentName: a.name || formatOwnerLabel(a.key),
        };
      }
      if (p?.id && key.startsWith(`${p.id}:`)) {
        return {
          wsName: ws.name || p.name || p.id,
          projId: p.id,
          scopeType: 'workspace',
          agentKey: key,
          explicitAgentKey: explicitAgent?.key || key,
          agentName: formatOwnerLabel(key),
        };
      }
    }
  }
  return {
    wsName: key.split(':')[0] || key,
    projId: key.includes(':') ? key.split(':')[0] : '',
    scopeType: 'workspace',
    agentKey: '',
    explicitAgentKey: '',
    agentName: formatOwnerLabel(key),
  };
}

function parseIncomingAgentMessagePure(rawContent, topology = {}) {
  const src = String(rawContent || '').trimStart();
  if (!src.startsWith('[来自 ')) return null;
  const closeIdx = src.indexOf(']');
  if (closeIdx <= 4) return null;
  const headerInner = src.slice('[来自 '.length, closeIdx).trim();
  const body = src.slice(closeIdx + 1).trimStart();
  let rawSender = '';
  let subject = '';
  if (headerInner.includes(' · ')) {
    const [left, ...rest] = headerInner.split(' · ');
    rawSender = left.trim();
    subject = rest.join(' · ').trim();
  } else {
    const parts = headerInner.split(/\s+/);
    rawSender = (parts[0] || '').trim();
    subject = parts.slice(1).join(' ').trim();
  }
  if (!rawSender) return null;
  const meta = resolveSourceMetaFromTopology(rawSender, topology);
  return { meta, subject, body };
}

function classifyTaskDispatchSourcePure(t, isImplicitView = false, ruleTableOverride = null) {
  const rules = ruleTableOverride || UI_DISPATCH_SOURCE_RULE_TABLE;
  const directive = String(t?.directive || '').trim();
  const title = String(t?.title || '').trim();
  const creator = String(t?.creatorId || '').trim();
  if (
    creator === 'auto-dispatch'
    || directive.includes('来自 Bug 中心')
    || directive.startsWith('[批量 Bug 派发清单')
    || /^\[(BUG|FEAT)-\d+\]/i.test(title)
  ) {
    return {
      label: creator === 'auto-dispatch' ? rules.bugAutoLabel : rules.bugManualLabel,
      isBugCenter: true,
    };
  }
  if (t?.ticketId) {
    return {
      label: creator && creator !== 'user'
        ? `${rules.ticketPrefix} · ${formatOwnerLabel(creator)}`
        : rules.ticketPrefix,
      isBugCenter: false,
    };
  }
  if (t?.parentTaskId) {
    return { label: rules.parentTaskLabel, isBugCenter: false };
  }
  if (creator && creator !== 'user') {
    const prefix = isImplicitView ? rules.implicitExternalPrefix : rules.explicitExternalPrefix;
    return { label: `${prefix} · ${formatOwnerLabel(creator)}`, isBugCenter: false };
  }
  return {
    label: isImplicitView ? rules.implicitDefaultLabel : rules.explicitDefaultLabel,
    isBugCenter: false,
  };
}

function resolveMessageChannelMetaPure(m, role, selection = {}, tablesOverride = null) {
  const userChannelRules = tablesOverride?.UI_USER_CHANNEL_RULE_TABLE || UI_USER_CHANNEL_RULE_TABLE;
  const dispatchRules = tablesOverride?.UI_DISPATCH_SOURCE_RULE_TABLE || UI_DISPATCH_SOURCE_RULE_TABLE;
  const channelRules = tablesOverride?.UI_MESSAGE_CHANNEL_RULE_TABLE || UI_MESSAGE_CHANNEL_RULE_TABLE;
  const { proj, agent } = selection;
  const wsName = proj?.name ? String(proj.name).replace(/\s*项目$/, '') : '';
  const selfName = agent?.name || (isCeoRole(agent) ? 'CEO' : '当前 Agent');
  const selfLabel = wsName && !isCeoRole(agent) ? `${wsName} · ${selfName}` : selfName;
  const rawChannel = String(m?.data?.channel || m?.data?.sourceChannel || m?.data?.source || '').trim().toLowerCase();
  const content = String(m?.data?.content || '');
  const ctx = { m, role, rawChannel, content, dispatchRules, userChannelRules, selfLabel };
  const rule = channelRules.find((candidate) => candidate.match(ctx));
  return rule.resolve(ctx);
}

function buildHistoryDeliveryPreview(content, policyOverride = null) {
  const policy = policyOverride || UI_SESSION_STREAM_POLICY_TABLE;
  const maxLen = typeof policy === 'number' ? policy : (policy.historyPreviewMaxChars ?? 400);
  const breakFloor = typeof policy === 'object' && policy !== null
    ? (policy.historyPreviewBreakFloor ?? 240)
    : 240;
  const text = String(content || '').trim();
  if (text.length <= maxLen) return text;
  const slice = text.slice(0, maxLen);
  const breakIdx = Math.max(slice.lastIndexOf('\n'), slice.lastIndexOf('。'), slice.lastIndexOf(' '));
  const cut = breakIdx >= breakFloor ? slice.slice(0, breakIdx + 1) : slice;
  return `${cut.trimEnd()}…`;
}

function formatTimeGapLabel(prevMs, curMs, policyOverride = null) {
  if (!curMs || curMs <= 0) return '';
  const policy = policyOverride || UI_SESSION_STREAM_POLICY_TABLE;
  const minGap = policy.timeGapSameDayMinMinutes ?? 10;
  const d = new Date(curMs);
  const pad = (n) => String(n).padStart(2, '0');
  const stamp = `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
  if (!prevMs || prevMs <= 0) return stamp;
  const diffMin = Math.round((curMs - prevMs) / 60000);
  if (diffMin < minGap && new Date(prevMs).toDateString() === d.toDateString()) return '';
  if (diffMin >= 1440) return `${stamp} · 间隔 ${Math.round(diffMin / 1440)} 天`;
  if (diffMin >= 60) return `${stamp} · 间隔 ${Math.round(diffMin / 60)} 小时`;
  return `${stamp} · 间隔 ${Math.max(1, diffMin)} 分钟`;
}

function evaluateActiveIntakePlan(intake, tablesOverride = null) {
  const stageTable = tablesOverride?.UI_INTAKE_STAGE_META_TABLE || UI_INTAKE_STAGE_META_TABLE;
  const policy = tablesOverride?.UI_SESSION_STREAM_POLICY_TABLE || UI_SESSION_STREAM_POLICY_TABLE;
  const stageKey = String(intake?.stage || 'routing').trim().toLowerCase();
  const meta = stageTable[stageKey] || { label: stageKey || '处理中', cls: 'is-routing' };
  const attempt = Number(intake?.attempt || 0);
  const showAttemptBadge = attempt > 1 || stageKey === 'retrying';
  const attemptNumber = attempt || 1;
  const startedAt = intake?.createdAt || intake?.updatedAt || '';
  const rawText = String(intake?.text || '').replace(/\s+/g, ' ').trim();
  const previewMax = policy.intakePreviewMaxChars ?? 120;
  const previewText = rawText.length > previewMax ? `${rawText.slice(0, previewMax)}…` : rawText;
  const errorText = intake?.error ? String(intake.error) : '';
  const requestId = String(intake?.requestId || '').trim();
  return {
    stageKey,
    stageMeta: meta,
    showAttemptBadge,
    attemptNumber,
    startedAt,
    previewText,
    errorText,
    requestId,
  };
}

// @table:ui object=DelegatedStepOutcome kind=delegated_step_outcome_meta module=session_stream_chips
export const UI_DELEGATED_STEP_OUTCOME_TABLE = [
  { id: 'succeeded', icon: '✓', stCls: 'is-ok' },
  { id: 'verified_delivered', icon: '✓', stCls: 'is-ok' },
  { id: 'failed', icon: '✕', stCls: 'is-fail' },
  { id: 'rejected', icon: '✕', stCls: 'is-fail' },
  { id: 'stopped', icon: '■', stCls: 'is-other' },
  { id: 'other', icon: '●', stCls: 'is-other' },
];

export function resolveDelegatedStepOutcome(outcome) {
  const key = String(outcome || '').trim().toLowerCase();
  const row = UI_DELEGATED_STEP_OUTCOME_TABLE.find((item) => item.id === key);
  if (row) return { icon: row.icon, stCls: row.stCls };
  const other = UI_DELEGATED_STEP_OUTCOME_TABLE.find((item) => item.id === 'other');
  return { icon: other.icon, stCls: other.stCls };
}

function evaluateTaskConclusionPlan(m, linkedTask, tablesOverride = null) {
  const outcomeTable = tablesOverride?.UI_CONCLUSION_OUTCOME_META_TABLE || UI_CONCLUSION_OUTCOME_META_TABLE;
  const deliveryTable = tablesOverride?.UI_DELIVERY_OUTCOME_LABEL_TABLE || UI_DELIVERY_OUTCOME_LABEL_TABLE;
  const taskId = m?.data?.taskId || linkedTask?.taskId || '';
  const outcomeRaw = String(m?.data?.taskOutcome || linkedTask?.status || 'succeeded').toLowerCase();
  const outcomeMeta = outcomeTable[outcomeRaw] || outcomeTable.succeeded;
  const title = m?.data?.taskTitle || linkedTask?.title || '任务结案';
  const deliveryRaw = String(m?.data?.deliveryOutcome || linkedTask?.deliveryOutcome || '').trim();
  const deliveryLabel = deliveryRaw ? (deliveryTable[deliveryRaw] || '') : '';
  const summaryRaw = String(m?.data?.conclusionSummary || '').trim();
  const contentTrimmed = String(m?.data?.content || '').trim();
  const showSummaryStrip = Boolean(summaryRaw) && !contentTrimmed;
  const rawSteps = Array.isArray(m?.data?.delegatedSteps) ? m.data.delegatedSteps : [];
  const steps = rawSteps.map((s) => {
    const outcomeMeta = resolveDelegatedStepOutcome(s?.outcome || s?.status || '');
    const icon = outcomeMeta.icon;
    const stCls = outcomeMeta.stCls;
    const summaryText = String(s?.summary || '').trim();
    const cleanSummary = summaryText && !summaryText.startsWith('子任务 task-') ? summaryText : '';
    return {
      icon,
      stCls,
      role: s?.role ? String(s.role) : '',
      title: s?.title || s?.taskId || '',
      summary: cleanSummary,
      tooltip: cleanSummary || s?.title || s?.taskId || '',
    };
  });
  return {
    taskId,
    outcomeMeta,
    title,
    deliveryLabel,
    summaryRaw,
    showSummaryStrip,
    steps,
  };
}

function formatMonthDayMinute(rawTs, withSeconds = false) {
  if (!rawTs) return '';
  const d = new Date(rawTs);
  if (Number.isNaN(d.getTime())) return '';
  const pad = (n) => String(n).padStart(2, '0');
  const base = `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
  return withSeconds ? `${base}:${pad(d.getSeconds())}` : base;
}

function evaluateMessagePresentationPlan(input = {}, tablesOverride = null) {
  const {
    message: m,
    isLatestAssistant = true,
    selection = {},
    topology = {},
    allTasks = [],
    tasks = [],
    debugState = {},
    fallbackProjectId = '',
  } = input;
  const policy = tablesOverride?.UI_SESSION_STREAM_POLICY_TABLE || UI_SESSION_STREAM_POLICY_TABLE;
  const role = m?.data?.role || 'system';
  const content = m?.data?.content || '';
  const seq = m?.seq;
  const userSeq = role === 'user' && typeof seq === 'number'
    ? seq
    : (typeof m?.data?.userMsgSeq === 'number' ? m.data.userMsgSeq : null);
  const requestId = typeof m?.data?.requestId === 'string' && m.data.requestId ? m.data.requestId : '';
  const isBoundMsg = Boolean(
    debugState.debugLocked && (
      (debugState.selectedRequestId && m?.data?.requestId === debugState.selectedRequestId)
      || (debugState.selectedUserSeq !== null && debugState.selectedUserSeq !== undefined && userSeq === debugState.selectedUserSeq)
      || (debugState.selectedTaskId && !debugState.selectedUserSeq && m?.data?.taskId === debugState.selectedTaskId)
    ),
  );

  if (m?.data?.eventCard && typeof m.data.eventCard === 'object') {
    const card = m.data.eventCard;
    const meta = resolveTaskStatusMeta(card.status || 'succeeded');
    const projId = card.projectId || fallbackProjectId || '';
    const liveInProj = projId
      ? (allTasks || []).filter((t) => t.projectId === projId && !isDesignMemberTask(t) && isActiveRunningStatus(t.status)).length
      : 0;
    const projectDone = Boolean(card.projectDone) && liveInProj === 0;
    const rawCardTs = m.ts || card.ts || m.data?.createdAt || '';
    const items = (Array.isArray(card.items) ? card.items : []).map((it) => ({
      isFailed: !isTaskSucceeded(it),
      taskId: it.taskId || '',
      agentKey: it.agentKey || '',
      title: it.title || it.taskId || '子任务',
      ownerLabel: it.agentKey ? formatOwnerLabel(it.agentKey) : '',
      summary: it.summary ? String(it.summary) : '',
    }));
    return {
      kind: 'event_card',
      role,
      seq,
      userSeq,
      requestId,
      isBoundMsg,
      eventCard: {
        statusCls: meta?.headerCls || 'is-succeeded',
        statusLabel: meta?.headerText || '已完成',
        sourceLabel: card.sourceAgent ? formatOwnerLabel(card.sourceAgent) : '',
        taskId: card.taskId || m.data?.taskId || '',
        taskTitle: card.taskTitle || card.taskId || m.data?.taskId || '',
        projId,
        liveInProj,
        projectDone,
        items,
        summaryFallback: String(card.summary || m.data?.content || ''),
        rawCardTs,
        cardTimeLabel: formatMonthDayMinute(rawCardTs, false),
      },
    };
  }

  if (m?.data?.isSessionBoundary || m?.kind === 'chat.session_new') {
    const rawTs = m.ts || '';
    return {
      kind: 'session_boundary',
      role,
      seq,
      userSeq,
      requestId,
      isBoundMsg,
      label: m.data?.sessionTitle || m.data?.sessionId || '新会话',
      tsStr: formatMonthDayMinute(rawTs, false),
    };
  }

  if (m?.data?.isCompactionSummary || m?.kind === 'chat.compact') {
    return {
      kind: 'compaction',
      role,
      seq,
      userSeq,
      requestId,
      isBoundMsg,
      compactedCount: Number(m.data?.compactedCount || 0),
      focus: String(m.data?.focus || '').trim(),
      content,
    };
  }

  const incoming = parseIncomingAgentMessagePure(content, topology);
  if (incoming && incoming.meta) {
    const { meta, subject, body } = incoming;
    const liveCount = meta.projId
      ? (allTasks || []).filter((t) => t.projectId === meta.projId && !isDesignMemberTask(t) && isActiveRunningStatus(t.status)).length
      : 0;
    const rawIncomingTs = m?.ts || m?.data?.createdAt || '';
    const cleanWs = String(meta.wsName || '').replace(/\s*项目$/, '');
    const originName = cleanWs && cleanWs !== meta.agentName && !String(meta.agentName || '').includes(cleanWs)
      ? `${cleanWs} / ${meta.agentName}`
      : (meta.agentName || cleanWs || 'Agent');
    return {
      kind: 'incoming_agent',
      role,
      seq,
      userSeq,
      requestId,
      isBoundMsg,
      incoming: {
        meta,
        subject,
        body: body || content,
        liveCount,
        isRunning: liveCount > 0,
        targetKey: meta.explicitAgentKey || meta.agentKey || '',
        cleanWs,
        sourceLabel: `外部派发 · ${originName}`,
        rawIncomingTs,
        formattedTime: formatMonthDayMinute(rawIncomingTs, true),
      },
    };
  }

  const canAct = (role === 'user' || role === 'assistant') && typeof seq === 'number';
  const isTaskConclusion = Boolean(m?.data?.isTaskConclusion);
  const linkedTask = isTaskConclusion && m?.data?.taskId
    ? ((tasks || []).find((t) => t.taskId === m.data.taskId) || (allTasks || []).find((t) => t.taskId === m.data.taskId) || null)
    : null;
  const formalReportMin = policy.formalReportMinChars ?? 180;
  const isFormalReport = role === 'system' && (
    isTaskConclusion
    || content.startsWith('[跨项目 Ticket 结案回执')
    || content.startsWith('[任务结论')
    || (content.length > formalReportMin && content.includes('\n'))
  );
  const dispatchRules = tablesOverride?.UI_DISPATCH_SOURCE_RULE_TABLE || UI_DISPATCH_SOURCE_RULE_TABLE;
  const channelMeta = resolveMessageChannelMetaPure(m, role, selection, tablesOverride);
  const rawTs = m?.ts || m?.data?.createdAt || m?.data?.timestamp || '';
  const formattedTs = formatMonthDayMinute(rawTs, true);
  const isPlainWebUser = Boolean(
    role === 'user'
    && !channelMeta.isBugCenter
    && channelMeta.channel === dispatchRules.defaultUserChannelLabel,
  );
  const isPlainAssistant = Boolean(role === 'assistant' && !isTaskConclusion && !isFormalReport);
  const showChannelHeader = Boolean((role === 'user' && !isPlainWebUser) || isFormalReport || isTaskConclusion);
  const showQuietFooter = Boolean(isPlainAssistant || isPlainWebUser);
  const collapseThreshold = policy.historyCollapseThresholdChars ?? 1800;
  const isCollapsedHistory = role === 'assistant' && !isLatestAssistant && content.length > collapseThreshold;
  const histFoldKey = `histmsg:${typeof seq === 'number' ? seq : `${m?.ts || ''}:${content.length}`}`;
  const historyPreview = isCollapsedHistory ? buildHistoryDeliveryPreview(content, policy) : '';
  const conclusionPlan = isTaskConclusion ? evaluateTaskConclusionPlan(m, linkedTask, tablesOverride) : null;

  const isExternalDispatch = Boolean(
    role === 'user' && (channelMeta.isBugCenter || String(channelMeta.channel || '').startsWith('外部派发')),
  );
  const userSourceLabel = role === 'user' ? channelMeta.channel : '';

  return {
    kind: 'standard',
    role,
    content,
    seq,
    userSeq,
    requestId,
    isBoundMsg,
    canAct,
    isTaskConclusion,
    isFormalReport,
    isPlainWebUser,
    isPlainAssistant,
    isExternalDispatch,
    userSourceLabel,
    channelMeta,
    rawTs,
    formattedTs,
    tsPrefix: channelMeta.side === 'right' ? '请求' : '响应',
    showChannelHeader,
    showQuietFooter,
    isCollapsedHistory,
    histFoldKey,
    historyPreview,
    conclusionPlan,
  };
}

function isMemoryAgentTaskPure(t, topology = {}) {
  if (!t) return false;
  if (t.taskCategory === 'memory_audit' || t.dispatchPurpose?.kind === 'memory_audit' || t.agentRole === 'memory') {
    return true;
  }
  const key = t.agentKey;
  if (!key) return false;
  for (const p of (topology.globalProjects || [])) {
    if ((p?.agents || []).some((a) => a.key === key && isMemoryRole(a))) return true;
  }
  for (const w of (topology.workspaces || [])) {
    for (const p of (w?.projects || [])) {
      if ((p?.agents || []).some((a) => a.key === key && isMemoryRole(a))) return true;
    }
  }
  return false;
}

function collectUserFacingScopedTasksPure({
  agent,
  proj,
  allTasks = [],
  globalProjects = [],
  workspaces = [],
  authoritativeProjection = null,
  excludeIds = new Set(),
} = {}) {
  const isUserFacing = isUserFacingAgent(agent);
  if (!isUserFacing) {
    return { relayedApprovals: [], delegatedLiveTasks: [], allScopedTasks: [] };
  }
  const isProjectManagerHub = isProjectHubRole(agent);
  const isCeoSession = isCeoRole(agent);
  const isTechMaster = isTechMasterRole(agent);
  const topology = { globalProjects, workspaces };
  const byId = new Map();
  for (const t of allTasks || []) {
    if (t?.taskId) byId.set(t.taskId, t);
  }
  const isTaskInternalBg = (t) => isInternalBgRoleKey(t?.agentKey) || isMemoryAgentTaskPure(t, topology);
  const belongsToCeoOwn = (t) => Boolean(
    t && !isNonGlobalTask(t) && !isTaskInternalBg(t) && belongsToDirectSession(t, agent.key, byId),
  );
  const snap = computeStatusSnapshot(allTasks, globalProjects, workspaces, authoritativeProjection);
  const rawAgentActive = snap.agentActiveTasks.get(agent.key) || [];
  const agentActive = isTechMaster
    ? rawAgentActive.filter((t) => belongsToTechMasterSession(t, agent.key, byId))
    : (isCeoSession
      ? rawAgentActive.filter(belongsToCeoOwn)
      : (isProjectManagerHub
        ? rawAgentActive.filter((t) => (!isIsolatedTechMasterTask(t, byId) && !isTaskInternalBg(t)) || t.agentKey === agent.key || t.currentOwner === agent.key)
        : rawAgentActive));
  const projectScoped = isProjectManagerHub && proj?.id
    ? (snap.projectTasks.get(proj.id) || []).filter((t) => !isIsolatedTechMasterTask(t, byId) && !isTaskInternalBg(t))
    : [];

  const relayedApprovals = [];
  const relayedIds = new Set();
  for (const t of agentActive) {
    if (!t || t.archived || excludeIds.has(t.taskId) || relayedIds.has(t.taskId)) continue;
    if (isMemoryAgentTaskPure(t, topology) || !isHumanApprovalRequired(t)) continue;
    relayedIds.add(t.taskId);
    relayedApprovals.push(t);
  }

  const delegatedCandidates = [];
  const seenDelegated = new Set();
  const pushDelegated = (t) => {
    if (!t || t.archived) return;
    if (isDesignMemberTask(t) || isMemoryBackgroundTask(t)) return;
    if (isProjectManagerHub && (isIsolatedTechMasterTask(t, byId) || isTaskInternalBg(t))) return;
    if (isCeoSession && !belongsToCeoOwn(t)) return;
    if (excludeIds.has(t.taskId) || relayedIds.has(t.taskId) || seenDelegated.has(t.taskId)) return;
    if (!isActiveRunningStatus(t.status) && !isTaskRunningBackgroundWork(t)) return;
    seenDelegated.add(t.taskId);
    delegatedCandidates.push(t);
  };
  for (const t of projectScoped) pushDelegated(t);
  const ownTaskIds = new Set(
    (allTasks || [])
      .filter((t) => t && !t.archived && (t.agentKey === agent.key || t.creatorId === agent.key))
      .map((t) => t.taskId),
  );
  for (const t of allTasks || []) {
    const matchesOwn = isTechMaster
      ? belongsToTechMasterSession(t, agent.key, byId)
      : (isCeoSession
        ? belongsToCeoOwn(t)
        : (t?.agentKey === agent.key || t?.creatorId === agent.key || (t?.parentTaskId && ownTaskIds.has(t.parentTaskId))));
    if (
      t
      && !t.archived
      && matchesOwn
      && (isLiveSessionStatus(t.status) || isTaskRunningBackgroundWork(t))
    ) {
      pushDelegated(t);
    }
  }

  const renderedLiveIds = new Set([...relayedIds, ...seenDelegated]);
  const delegatedLiveTasks = delegatedCandidates.filter(
    (t) => !t.parentTaskId || !renderedLiveIds.has(t.parentTaskId),
  );

  const allScopedMap = new Map();
  for (const t of projectScoped) if (t?.taskId) allScopedMap.set(t.taskId, t);
  for (const t of agentActive) if (t?.taskId) allScopedMap.set(t.taskId, t);
  for (const t of delegatedCandidates) if (t?.taskId) allScopedMap.set(t.taskId, t);

  return {
    relayedApprovals,
    delegatedLiveTasks,
    allScopedTasks: Array.from(allScopedMap.values()),
  };
}

function evaluateTopDockPlan(input = {}, tablesOverride = null) {
  const policy = tablesOverride?.UI_SESSION_STREAM_POLICY_TABLE || UI_SESSION_STREAM_POLICY_TABLE;
  const laneSpecs = tablesOverride?.UI_TOP_DOCK_LANE_SPEC_TABLE || UI_TOP_DOCK_LANE_SPEC_TABLE;
  const {
    agent,
    proj,
    tasks = [],
    allTasks = [],
    globalProjects = [],
    workspaces = [],
    authoritativeProjection = null,
    openTopDockTab = null,
    tabTable = [],
  } = input;

  const { relayedApprovals, delegatedLiveTasks, allScopedTasks } = proj
    ? collectUserFacingScopedTasksPure({ agent, proj, allTasks, globalProjects, workspaces, authoritativeProjection })
    : { relayedApprovals: [], delegatedLiveTasks: [], allScopedTasks: [] };

  const mergedMap = new Map();
  for (const t of tasks || []) {
    if (t?.taskId && !isDesignMemberTask(t)) mergedMap.set(t.taskId, t);
  }
  for (const t of allScopedTasks || []) {
    if (t?.taskId && !isDesignMemberTask(t) && !mergedMap.has(t.taskId)) mergedMap.set(t.taskId, t);
  }
  const scopedList = Array.from(mergedMap.values()).sort(
    (a, b) => (Date.parse(b.updatedAt || b.createdAt || '') || 0) - (Date.parse(a.updatedAt || a.createdAt || '') || 0),
  );
  const liveScoped = scopedList.filter((t) => isLiveSessionStatus(t.status));
  const waitingItems = relayedApprovals.length > 0
    ? relayedApprovals
    : liveScoped.filter((t) => isHumanApprovalRequired(t));
  const runningItems = liveScoped.filter((t) => !isHumanApprovalRequired(t) && isActiveRunningStatus(t.status));
  const queuedItems = liveScoped.filter((t) => !isHumanApprovalRequired(t) && isTaskQueued(t));
  const openTab = tabTable.some((t) => t.id === openTopDockTab) ? openTopDockTab : null;

  const tasksBtnMeta = liveScoped.length > 0 ? `进行 ${liveScoped.length}` : `${scopedList.length}`;
  const boardParts = [];
  if (runningItems.length > 0) boardParts.push(`运行 ${runningItems.length}`);
  if (waitingItems.length > 0) boardParts.push(`待审 ${waitingItems.length}`);
  if (boardParts.length === 0 && delegatedLiveTasks.length > 0) boardParts.push(`活跃 ${delegatedLiveTasks.length}`);
  const boardBtnMeta = boardParts.length > 0 ? boardParts.join(' · ') : '空闲';

  const tabButtons = tabTable.map((tab) => ({
    id: tab.id,
    label: tab.label,
    emptyText: tab.emptyText || '',
    isOpen: openTab === tab.id,
    metaText: tab.id === 'tasks' ? tasksBtnMeta : boardBtnMeta,
    hasAlert: tab.id === 'board' && waitingItems.length > 0,
  }));

  const itemsByLane = { waiting: waitingItems, running: runningItems, queued: queuedItems };
  const boardLanes = laneSpecs
    .map((spec) => {
      const items = itemsByLane[spec.id] || [];
      return {
        id: spec.id,
        title: `${spec.titlePrefix} (${items.length})`,
        totalCount: items.length,
        items: items.slice(0, policy.topDockLaneItemsLimit ?? 12),
      };
    })
    .filter((l) => l.totalCount > 0);

  return {
    scopedList,
    liveScoped,
    waitingItems,
    runningItems,
    queuedItems,
    openTab,
    tasksBtnMeta,
    boardBtnMeta,
    tabButtons,
    tasksRows: scopedList.slice(0, policy.topDockTasksLimit ?? 24),
    boardLanes,
  };
}

function evaluateTaskPillBarPlan(input = {}, tablesOverride = null) {
  const policy = tablesOverride?.UI_SESSION_STREAM_POLICY_TABLE || UI_SESSION_STREAM_POLICY_TABLE;
  const {
    agent,
    proj,
    viewMode = 'agent',
    selectedTaskId = null,
    tasks = [],
    allTasks = [],
    globalProjects = [],
    workspaces = [],
    authoritativeProjection = null,
    isCompactSpace = false,
    taskPillBarExpanded = false,
    openPillTaskId = null,
  } = input;

  const isImplicitView = Boolean(agent && isImplicitRole(agent));
  const isUserFacing = isUserFacingAgent(agent);
  const allById = new Map();
  for (const t of allTasks || []) if (t?.taskId) allById.set(t.taskId, t);
  for (const t of tasks || []) if (t?.taskId) allById.set(t.taskId, t);

  let scopedTasks = (tasks || []).filter((t) => !isDesignMemberTask(t));
  const isTaskFocused = Boolean(viewMode === 'agent' && isImplicitView && selectedTaskId);
  if (isTaskFocused) {
    const focusSet = new Set([selectedTaskId]);
    let grew = true;
    while (grew) {
      grew = false;
      for (const t of allById.values()) {
        if (t.parentTaskId && focusSet.has(t.parentTaskId) && !focusSet.has(t.taskId)) {
          focusSet.add(t.taskId);
          grew = true;
        }
      }
    }
    scopedTasks = Array.from(focusSet).map((id) => allById.get(id)).filter((t) => t && !isDesignMemberTask(t));
  } else if (isUserFacing && proj) {
    const { allScopedTasks } = collectUserFacingScopedTasksPure({
      agent,
      proj,
      allTasks,
      globalProjects,
      workspaces,
      authoritativeProjection,
    });
    const mergedMap = new Map();
    for (const t of scopedTasks) if (t?.taskId && !isDesignMemberTask(t)) mergedMap.set(t.taskId, t);
    for (const t of allScopedTasks) if (t?.taskId && !isDesignMemberTask(t) && !mergedMap.has(t.taskId)) mergedMap.set(t.taskId, t);
    scopedTasks = Array.from(mergedMap.values());
  }

  const scopedById = new Map(scopedTasks.map((t) => [t.taskId, t]));
  const childrenByParent = new Map();
  for (const t of allById.values()) {
    if (!t.parentTaskId) continue;
    if (isTaskFocused && !scopedById.has(t.taskId)) continue;
    if (!childrenByParent.has(t.parentTaskId)) childrenByParent.set(t.parentTaskId, []);
    childrenByParent.get(t.parentTaskId).push(t);
  }

  const findRootTask = (task) => {
    let cur = task;
    const seen = new Set([cur.taskId]);
    while (cur.parentTaskId && !seen.has(cur.parentTaskId)) {
      const parent = scopedById.get(cur.parentTaskId) || (!isTaskFocused ? allById.get(cur.parentTaskId) : null);
      if (!parent) break;
      seen.add(parent.taskId);
      cur = parent;
    }
    return cur;
  };

  const collectDescendants = (parentId, depth = 0, out = [], seen = new Set([parentId])) => {
    const kids = (childrenByParent.get(parentId) || []).slice().sort((a, b) => {
      const aLive = isLiveSessionStatus(a.status) ? 0 : 1;
      const bLive = isLiveSessionStatus(b.status) ? 0 : 1;
      if (aLive !== bLive) return aLive - bLive;
      return String(a.createdAt || '').localeCompare(String(b.createdAt || ''));
    });
    for (const child of kids) {
      if (seen.has(child.taskId)) continue;
      seen.add(child.taskId);
      out.push({ task: child, depth });
      collectDescendants(child.taskId, depth + 1, out, seen);
    }
    return out;
  };

  const liveTasks = scopedTasks.filter((t) => isLiveSessionStatus(t.status));
  const rootOrder = [];
  const rootSeen = new Set();
  for (const t of liveTasks) {
    const root = findRootTask(t);
    if (!rootSeen.has(root.taskId)) {
      rootSeen.add(root.taskId);
      rootOrder.push(root);
    }
  }
  const visibleRoots = rootOrder.slice(0, policy.pillVisibleRootsCap ?? 6);
  if (visibleRoots.length === 0) {
    return { mode: 'empty', visibleRoots: [], allTaskList: [] };
  }

  if (isCompactSpace && visibleRoots.length > 1 && !taskPillBarExpanded && !openPillTaskId) {
    let runningCnt = 0;
    let queuedCnt = 0;
    let blockedCnt = 0;
    for (const root of visibleRoots) {
      const descendants = collectDescendants(root.taskId);
      const hasBusyDescendant = descendants.some((d) => isTaskRuntimeBusy(d.task));
      if (isTaskRuntimeBusy(root) || hasBusyDescendant) runningCnt += 1;
      else if (isTaskWaitingOrBlocked(root)) blockedCnt += 1;
      else queuedCnt += 1;
    }
    const summaryParts = [];
    if (runningCnt > 0) summaryParts.push(`执行中 ${runningCnt}`);
    if (queuedCnt > 0) summaryParts.push(`排队 ${queuedCnt}`);
    if (blockedCnt > 0) summaryParts.push(`待协调 ${blockedCnt}`);
    return {
      mode: 'compact_summary',
      visibleRoots,
      runningCnt,
      queuedCnt,
      blockedCnt,
      summaryParts,
    };
  }

  const allTaskList = Array.from(allById.values());
  const shortLen = policy.pillShortTitleChars ?? 16;
  const pillItems = visibleRoots.map((root) => {
    const descendants = collectDescendants(root.taskId);
    const liveDescendants = descendants.filter((d) => isLiveSessionStatus(d.task.status));
    const treeStatus = selectTaskTreeStatus(root, allTaskList);
    const hasRunning = treeStatus.isLive;
    const busyDescendant = liveDescendants.find((d) => isTaskRuntimeBusy(d.task))?.task || null;
    const hasBusyNode = isTaskRuntimeBusy(root) || Boolean(busyDescendant);
    const hasBlocked = isTaskBlocked(treeStatus.effectiveStatus);
    const activeTimerAnchor = isTaskRuntimeBusy(root)
      ? root.createdAt
      : (busyDescendant ? (busyDescendant.updatedAt || busyDescendant.createdAt) : '');
    const ownerLabel = formatOwnerLabel(root.currentOwner || root.agentKey);
    const roleTag = root.subagentRole ? `[${root.subagentRole}] ` : `[${ownerLabel}] `;
    const rawTitle = String(root.title || root.taskId || '');
    const shortTitle = rawTitle.length > shortLen ? `${rawTitle.slice(0, shortLen)}…` : rawTitle;
    const isOpen = openPillTaskId === root.taskId;
    const childBadgeText = descendants.length > 0
      ? `${liveDescendants.length > 0 && liveDescendants.length < descendants.length ? `${liveDescendants.length}/${descendants.length}` : descendants.length} 子任务`
      : '';
    const hasRunningDescendant = liveDescendants.some((d) => isTaskRunning(d.task));
    const pillStageText = hasRunning
      ? (isTaskQueued(root) && !hasRunningDescendant
        ? '排队待执行'
        : (treeStatus.executionPhase?.label || '执行中'))
      : (resolveTaskStatusMeta(treeStatus.effectiveStatus)?.headerText || root.semanticStage || root.status);
    return {
      root,
      descendants,
      liveDescendants,
      treeStatus,
      hasRunning,
      hasBusyNode,
      hasBlocked,
      activeTimerAnchor,
      roleTag,
      shortTitle,
      isOpen,
      childBadgeText,
      pillStageText,
    };
  });

  const openTask = openPillTaskId
    ? (visibleRoots.find((t) => t.taskId === openPillTaskId) || allById.get(openPillTaskId) || null)
    : null;
  const openTaskDescendants = openTask ? collectDescendants(openTask.taskId) : [];

  return {
    mode: 'pills',
    visibleRoots,
    allTaskList,
    showCollapseToggle: Boolean(isCompactSpace && visibleRoots.length > 1),
    pillItems,
    openTask,
    openTaskDescendants,
    maxIndentDepth: policy.pillMaxIndentDepth ?? 3,
    indentStepPx: policy.pillIndentStepPx ?? 14,
  };
}

export function coalesceLiveJournalEntries(entries = []) {
  const out = [];
  for (const e of Array.isArray(entries) ? entries : []) {
    if (!e) continue;
    const isMergeable = e.kind === 'model.text' || e.kind === 'model.reasoning';
    const prev = out[out.length - 1];
    if (isMergeable && prev && prev.kind === e.kind) {
      const prevText = String(prev.data?.text ?? '');
      const nextText = String(e.data?.text ?? '');
      const joiner = (e.kind === 'model.reasoning' && prevText.trimEnd().endsWith('**') && nextText.trimStart().startsWith('**'))
        ? '\n\n'
        : '';
      const mergedTiming = e.data?.modelTiming || prev.data?.modelTiming || null;
      out[out.length - 1] = {
        ...prev,
        ts: e.ts || prev.ts,
        data: {
          ...prev.data,
          text: `${prevText}${joiner}${nextText}`,
          ...(mergedTiming ? { modelTiming: mergedTiming } : {}),
        },
      };
      continue;
    }
    out.push(e);
  }
  return out;
}

function compactShellToolBadge(resolved, rawName, noiseTableOverride = null) {
  if (!resolved?.isShell) return resolved?.displayName || rawName || 'tool';
  const noiseSet = new Set(
    (Array.isArray(noiseTableOverride) ? noiseTableOverride : UI_SHELL_NOISE_CMD_TABLE)
      .map((s) => String(s).toLowerCase()),
  );
  const chain = Array.isArray(resolved.parsed?.chain) ? resolved.parsed.chain : [];
  const meaningful = chain.filter((c) => !noiseSet.has(String(c || '').trim().toLowerCase()));
  if (meaningful.length === 0) return chain[0] || 'shell';
  if (meaningful.length === 1) return meaningful[0];
  if (meaningful.length === 2) return `${meaningful[0]} · ${meaningful[1]}`;
  return `${meaningful[0]} · ${meaningful[1]} (+${chain.length - 2})`;
}

function resolveStreamAlertReasonLabel(entry, reasonTable) {
  const kind = String(entry?.kind || '').trim();
  const errorKind = String(entry?.data?.errorKind || '').trim().toLowerCase();
  const errorCode = String(entry?.data?.errorCode || '').trim().toLowerCase();
  const rawMessage = String(entry?.data?.message || entry?.data?.error || entry?.data?.reason || '').trim();
  const rawLower = rawMessage.toLowerCase();

  for (const row of reasonTable) {
    if (row.isDefault) continue;
    if (row.kind && row.kind === kind) return row.label;
    if (errorKind && Array.isArray(row.errorKinds) && row.errorKinds.includes(errorKind)) {
      return row.label;
    }
    if (errorCode && Array.isArray(row.errorCodes) && row.errorCodes.includes(errorCode)) {
      return row.label;
    }
  }
  if (rawLower) {
    for (const row of reasonTable) {
      if (row.isDefault || !Array.isArray(row.rawTokens)) continue;
      if (row.rawTokens.some((tok) => rawLower.includes(String(tok).toLowerCase()))) {
        return row.label;
      }
    }
  }
  const fallback = reasonTable.find((row) => row.isDefault && row.kind === kind);
  return fallback?.label || (kind === 'task.error' ? '执行异常' : '上游连接临时波动');
}

function formatRetryDetailLine(r) {
  const parts = [];
  if (r.timeLabel) parts.push(`[${r.timeLabel}]`);
  if (r.attempt > 0) {
    parts.push(r.maxRetries > 0 ? `第 ${r.attempt}/${r.maxRetries} 次` : `第 ${r.attempt} 次`);
  }
  if (r.delayMs > 0) {
    parts.push(`退避 ${(r.delayMs / 1000).toFixed(1).replace(/\.0$/, '')}s`);
  }
  if (r.rawMessage) parts.push(r.rawMessage);
  return parts.join(' · ') || r.reasonLabel;
}

function coalesceStreamAlertRows(rawRows) {
  const progressKinds = new Set(['tool', 'text', 'reasoning', 'waiting', 'input']);
  let lastProgressIdx = -1;
  for (let i = rawRows.length - 1; i >= 0; i -= 1) {
    if (progressKinds.has(rawRows[i]?.rowKind)) {
      lastProgressIdx = i;
      break;
    }
  }

  const out = [];
  for (let i = 0; i < rawRows.length; i += 1) {
    const row = rawRows[i];
    if (row.rowKind !== 'alert') {
      out.push(row);
      continue;
    }
    if (row.kind === 'task.error') {
      out.push({
        rowKind: 'alert',
        variant: 'error',
        kind: row.kind,
        foldKey: `jerr:${String(row.seq ?? i)}`,
        headline: row.reasonLabel === '执行异常' ? '执行异常' : `执行异常 · ${row.reasonLabel}`,
        metaText: row.timeLabel || '',
        details: row.rawMessage ? [row.rawMessage] : [],
      });
      continue;
    }

    const burst = [row];
    let burstEnd = i;
    while (
      burstEnd + 1 < rawRows.length
      && rawRows[burstEnd + 1].rowKind === 'alert'
      && rawRows[burstEnd + 1].kind !== 'task.error'
    ) {
      burstEnd += 1;
      burst.push(rawRows[burstEnd]);
    }
    i = burstEnd;

    const last = burst[burst.length - 1];
    const count = burst.length;
    const recovered = burstEnd < lastProgressIdx;
    const details = burst.map(formatRetryDetailLine);
    if (recovered) {
      out.push({
        rowKind: 'alert',
        variant: 'retry-recovered',
        kind: last.kind,
        foldKey: `jretry:${String(last.seq ?? burstEnd)}`,
        count,
        reasonLabel: last.reasonLabel,
        headline: count === 1
          ? `已自动恢复 · 自动重试 1 次（${last.reasonLabel}）`
          : `已自动恢复 · 重试 ${count} 次（${last.reasonLabel}）`,
        metaText: last.timeLabel || '',
        details,
      });
    } else {
      const attemptPart = last.attempt > 0
        ? (last.maxRetries > 0 ? `第 ${last.attempt}/${last.maxRetries} 次` : `第 ${last.attempt} 次`)
        : (count > 1 ? `已重试 ${count} 次` : '');
      const delayPart = last.delayMs > 0
        ? `退避 ${(last.delayMs / 1000).toFixed(1).replace(/\.0$/, '')}s`
        : '';
      out.push({
        rowKind: 'alert',
        variant: 'retry-active',
        kind: last.kind,
        foldKey: `jretry:${String(last.seq ?? burstEnd)}`,
        count,
        attempt: last.attempt,
        maxRetries: last.maxRetries,
        delayMs: last.delayMs,
        reasonLabel: last.reasonLabel,
        headline: `${last.reasonLabel}，正在自动重试`,
        metaText: [attemptPart, delayPart, last.timeLabel].filter(Boolean).join(' · '),
        details,
      });
    }
  }
  return out;
}

function truncateWithEllipsis(str, max) {
  const s = String(str || '').replace(/\s+/g, ' ').trim();
  if (!max || s.length <= max) return s;
  return `${s.slice(0, max).trimEnd()}…`;
}

function matchLiveStepIconSpecPure(row, iconTable = UI_LIVE_STEP_ICON_TABLE) {
  const rowKind = String(row?.rowKind || 'streaming').trim();
  const toolKind = String(row?.resolved?.kind || '').trim();
  const variant = String(row?.variant || '').trim();
  const rawNameLow = String(row?.resolved?.rawName || '').toLowerCase();
  const badgeLow = String(row?.badgeLabel || row?.resolved?.displayName || '').toLowerCase();
  const rawCmdLow = String(row?.resolved?.rawCommand || '').toLowerCase();
  const spec = iconTable.find((r) => {
    if (r.rowKind !== rowKind) return false;
    if (Array.isArray(r.searchKeywords)) {
      return r.searchKeywords.some((kw) => rawNameLow === kw || rawNameLow.includes(kw) || badgeLow.includes(kw) || rawCmdLow.startsWith(`${kw} `) || rawCmdLow.includes(` ${kw} `));
    }
    if (r.toolKind) return r.toolKind === toolKind;
    if (r.variant) return r.variant === variant;
    return true;
  }) || iconTable.find((r) => r.isDefault && r.rowKind === rowKind) || iconTable[iconTable.length - 1];
  return spec;
}

function resolveLiveStepDisplayMeta(row, tableOverride = null) {
  const iconTable = tableOverride?.UI_LIVE_STEP_ICON_TABLE || UI_LIVE_STEP_ICON_TABLE;
  const spec = matchLiveStepIconSpecPure(row, iconTable);
  let conciseTitle = spec.fallbackTitle;
  let conciseTitleHtml = '';
  let statusLabel = '已完成';
  let copyPayload = '';
  if (row?.rowKind === 'tool') {
    const rawPurpose = stripMarkdownToPlainText(row.rawPurpose || '');
    if (rawPurpose) {
      conciseTitle = rawPurpose;
    } else {
      const actionLabel = String(row.badgeLabel || row.resolved?.displayName || spec.fallbackTitle).replace(/\s+/g, ' ').trim();
      const target = String(row.primaryTarget || row.headlineSlice || '').replace(/\s+/g, ' ').trim();
      if (!target) {
        conciseTitle = actionLabel;
      } else if (row.resolved?.isShell) {
        const isChain = Array.isArray(row.resolved?.parsed?.chain) && row.resolved.parsed.chain.length > 1;
        conciseTitle = isChain || target.startsWith(actionLabel) ? target : `${actionLabel} ${target}`;
      } else if (target.startsWith(actionLabel)) {
        conciseTitle = target;
      } else if (target.startsWith('「')) {
        conciseTitle = `${actionLabel}${target}`;
      } else {
        conciseTitle = `${actionLabel} · ${target}`;
      }
    }
    conciseTitle = truncateWithEllipsis(conciseTitle, 140) || spec.fallbackTitle;
    statusLabel = row.isPending ? '执行中' : (row.okFlag === false ? '失败' : '成功');
    copyPayload = [row.argStr, row.outStr].filter(Boolean).join('\n\n');
  } else if (row?.rowKind === 'reasoning') {
    const plain = String(row.preview || stripMarkdownToPlainText(row.reasonText) || '').replace(/\s+/g, ' ').trim();
    conciseTitle = plain || spec.fallbackTitle;
    conciseTitleHtml = String(row.previewHtml || renderInlineMarkdownPreviewHtml(row.reasonText || conciseTitle, 76) || '');
    statusLabel = '思考';
    copyPayload = String(row.reasonText || '');
  } else if (row?.rowKind === 'alert') {
    conciseTitle = String(row.headline || spec.fallbackTitle).trim();
    statusLabel = row.variant === 'error' ? '异常' : (row.variant === 'retry-recovered' ? '已恢复' : '重试中');
    copyPayload = Array.isArray(row.details) ? row.details.join('\n') : '';
  } else if (row?.rowKind === 'text') {
    const flat = stripMarkdownToPlainText(row.text || '');
    conciseTitle = flat ? truncateWithEllipsis(flat, 72) : spec.fallbackTitle;
    statusLabel = '输出';
    copyPayload = String(row.text || '');
  } else if (row?.rowKind === 'waiting') {
    conciseTitle = stripMarkdownToPlainText(row.questionText || '') || spec.fallbackTitle;
    statusLabel = '待确认';
    copyPayload = String(row.questionText || '');
  } else if (row?.rowKind === 'input') {
    conciseTitle = stripMarkdownToPlainText(row.rawText || '') || spec.fallbackTitle;
    statusLabel = '输入';
    copyPayload = String(row.rawText || '');
  }
  return {
    iconKey: spec.iconKey,
    kindLabel: spec.kindLabel,
    conciseTitle,
    conciseTitleHtml,
    statusLabel,
    copyPayload,
  };
}

export function deriveLiveStepSummaryPure(rowPlans = [], streamState = {}, focusedTask = null, meta = {}, tableOverride = null) {
  const rows = Array.isArray(rowPlans) ? rowPlans : [];
  const isBgWork = streamState?.key === 'background_exec';
  const isQueued = isTaskQueued(focusedTask);
  const isActive = (Boolean(streamState?.isStreaming) || isBgWork) && !isQueued;
  let picked = null;
  if (!isBgWork) {
    for (let i = rows.length - 1; i >= 0; i -= 1) {
      if (rows[i]?.rowKind === 'tool' && rows[i]?.isPending) {
        picked = rows[i];
        break;
      }
    }
    if (!picked) {
      for (let i = rows.length - 1; i >= 0; i -= 1) {
        const k = rows[i]?.rowKind;
        if (k === 'tool' || k === 'alert' || k === 'reasoning' || k === 'waiting' || k === 'text') {
          picked = rows[i];
          break;
        }
      }
    }
  }
  const stepMeta = picked
    ? resolveLiveStepDisplayMeta(picked, tableOverride)
    : resolveLiveStepDisplayMeta({ rowKind: isActive ? 'streaming' : 'text' }, tableOverride);
  const taskSemanticStage = String(focusedTask?.semanticStage || '').replace(/\s+/g, ' ').trim();
  const taskCurrentStep = String(focusedTask?.currentStep || '').replace(/\s+/g, ' ').trim();
  const headline = isBgWork
    ? (taskSemanticStage || streamState?.sessionTitle || '后台命令执行中')
    : (isQueued && !picked
      ? (streamState?.sessionTitle || '执行过程（排队待执行）')
      : (picked
        ? stepMeta.conciseTitle
        : (taskCurrentStep || (isActive ? '继续处理任务中' : (streamState?.sessionTitle || '执行过程')))));
  return {
    headline,
    iconKey: isBgWork ? 'spinner' : (picked ? stepMeta.iconKey : (isActive ? 'spinner' : (isQueued ? 'comment' : 'check'))),
    isActive,
    isQueued,
    startedAt: focusedTask?.createdAt || '',
    endedAt: !isActive ? (meta?.effectiveActivityIso || focusedTask?.updatedAt || '') : '',
    stepCount: rows.length,
    callsPart: meta?.callsPart || '',
    liveModel: meta?.liveModel || '',
    liveCacheStr: meta?.liveCacheStr || '',
  };
}

function evaluateJournalStreamFoldPlan(focusedTask, entries = [], opts = {}, tablesOverride = null) {
  const policy = tablesOverride?.UI_SESSION_STREAM_POLICY_TABLE || UI_SESSION_STREAM_POLICY_TABLE;
  const noiseCmds = tablesOverride?.UI_SHELL_NOISE_CMD_TABLE || UI_SHELL_NOISE_CMD_TABLE;
  const executionKinds = new Set(
    tablesOverride?.UI_JOURNAL_EXECUTION_EVENT_KIND_TABLE || UI_JOURNAL_EXECUTION_EVENT_KIND_TABLE,
  );
  const normalizedEntries = coalesceLiveJournalEntries(entries);
  const resultByCallId = new Map();
  for (const e of normalizedEntries) {
    if (e.kind === 'tool.result' && e.data?.callId) {
      resultByCallId.set(e.data.callId, e);
    }
  }
  let lastExecutionTs = null;
  for (let i = normalizedEntries.length - 1; i >= 0; i -= 1) {
    const entry = normalizedEntries[i];
    if (entry?.ts && executionKinds.has(entry.kind)) {
      lastExecutionTs = entry.ts;
      break;
    }
  }
  const streamState = resolveJournalStreamState(focusedTask);
  const authoritativeIso = resolveOwnTaskLastExecutionPure(focusedTask);
  const authMs = authoritativeIso ? Date.parse(authoritativeIso) : NaN;
  const entryMs = lastExecutionTs ? Date.parse(lastExecutionTs) : NaN;
  const effectiveActivityIso = (Number.isFinite(authMs) && (!Number.isFinite(entryMs) || authMs >= entryMs))
    ? authoritativeIso
    : (Number.isFinite(entryMs) ? lastExecutionTs : '');

  const reasonMax = policy.reasoningPreviewMaxChars ?? 76;
  const targetMax = policy.toolTargetPreviewChars ?? 96;
  const secondaryMax = policy.toolSecondaryTargetChars ?? 60;
  const outSlice = policy.toolOutputSliceChars ?? 1200;

  const rawRows = [];
  for (const e of normalizedEntries) {
    if (e.kind === 'model.reasoning' && stripZeroWidth(e.data?.text).trim()) {
      const reasonText = stripZeroWidth(e.data.text).trim();
      const plainReason = stripMarkdownToPlainText(reasonText);
      const truncated = plainReason.length > reasonMax;
      rawRows.push({
        rowKind: 'reasoning',
        foldKey: `jreason:${String(e.seq)}`,
        reasonText,
        preview: truncateWithEllipsis(plainReason, reasonMax),
        previewHtml: renderInlineMarkdownPreviewHtml(reasonText, reasonMax),
        truncated,
      });
    } else if (e.kind === 'model.text' && stripZeroWidth(e.data?.text).trim()) {
      rawRows.push({
        rowKind: 'text',
        text: stripZeroWidth(e.data.text),
        modelTiming: e.data?.modelTiming || null,
      });
    } else if (e.kind === 'tool.call') {
      const cid = e.data?.callId;
      const resEntry = cid ? resultByCallId.get(cid) : null;
      const okFlag = resEntry ? (resEntry.data?.ok !== false) : null;
      const statusIcon = okFlag === null ? '⋯' : (okFlag ? '✓' : '✗');
      const statusCls = okFlag === null ? 'running' : (okFlag ? 'ok' : 'fail');
      const resolved = resolveToolDisplay(e.data?.name, e.data?.arguments, {
        shellTool: e.data?.shellTool || resEntry?.data?.shellTool || resEntry?.data?.semantic?.shellTool,
        fileChange: resEntry?.data?.fileChange || resEntry?.data?.semantic?.fileChange || e.data?.fileChange,
        readInfo: resEntry?.data?.readInfo || e.data?.readInfo,
        output: resEntry?.data?.output,
      });
      const badgeLabel = compactShellToolBadge(resolved, e.data?.name, noiseCmds);
      const rawPurpose = String(
        e.data?.arguments?.purpose
        || e.data?.arguments?.toolSummary
        || '',
      ).trim();
      const primaryTarget = String(
        resolved.targetLabel || (resolved.argsPreview ? truncateWithEllipsis(resolved.argsPreview, targetMax) : '') || '',
      ).trim();
      const headlineText = rawPurpose || primaryTarget;
      const secondaryTarget = rawPurpose && resolved.filePath
        ? resolved.filePath
        : (rawPurpose && !resolved.isShell && primaryTarget && !rawPurpose.includes(primaryTarget)
          ? truncateWithEllipsis(primaryTarget, secondaryMax)
          : '');
      const argStr = resolved.isShell
        ? formatParsedShellPayload(resolved.parsed, resolved.rawCommand)
        : JSON.stringify(e.data?.arguments ?? {}, null, 2);
      const outStr = resEntry ? String(resEntry.data?.output ?? '').slice(0, outSlice) : '';
      rawRows.push({
        rowKind: 'tool',
        foldKey: `jcall:${String(e.seq)}`,
        okFlag,
        isPending: !resEntry,
        statusIcon,
        statusCls,
        resolved,
        badgeLabel,
        rawPurpose,
        primaryTarget,
        headlineText,
        headlineSlice: truncateWithEllipsis(headlineText, targetMax),
        headlineTruncated: headlineText.length > targetMax,
        secondaryTarget,
        durationMs: resEntry?.data?.durationMs,
        modelTiming: resEntry?.data?.modelTiming || e.data?.modelTiming,
        rawOutput: resEntry?.data?.output || '',
        argStr,
        outStr,
      });
    } else if (e.kind === 'task.waiting' && String(e.data?.question || e.data?.reason || '').trim()) {
      rawRows.push({
        rowKind: 'waiting',
        questionText: String(e.data.question || e.data.reason).trim(),
        askTime: formatTimelineTimestamp(e.ts, 'time24'),
        bubbleMeta: resolveLiveStreamBubbleMeta('task.waiting'),
      });
    } else if (e.kind === 'task.input' && (e.data?.isHumanOrigin || Number(e.seq || 0) > 1)) {
      const rawText = String(e.data?.rawUserText || e.data?.text || e.data?.input || e.data?.directive || '').trim();
      const inputImages = Array.isArray(e.data?.images) ? e.data.images : [];
      if (rawText || inputImages.length > 0) {
        rawRows.push({
          rowKind: 'input',
          rawText,
          inputImages,
          steerTime: formatTimelineTimestamp(e.ts, 'time24'),
          uiTagLabel: e.data?.uiTagLabel || '',
          bubbleMeta: resolveLiveStreamBubbleMeta('task.input', e.data),
        });
      }
    } else if (e.kind === 'task.retry' || e.kind === 'task.empty_response_retry' || e.kind === 'task.error') {
      const reasonTable = tablesOverride?.UI_STREAM_ALERT_REASON_TABLE || UI_STREAM_ALERT_REASON_TABLE;
      rawRows.push({
        rowKind: 'alert',
        seq: e.seq,
        ts: e.ts || '',
        timeLabel: formatTimelineTimestamp(e.ts, 'time24'),
        kind: e.kind,
        attempt: Number(e.data?.attempt || 0),
        maxRetries: Number(e.data?.maxRetries || 0),
        delayMs: Number(e.data?.delayMs || 0),
        errorKind: String(e.data?.errorKind || '').trim(),
        errorCode: String(e.data?.errorCode || '').trim(),
        rawMessage: String(e.data?.message || e.data?.error || e.data?.reason || '').trim(),
        reasonLabel: resolveStreamAlertReasonLabel(e, reasonTable),
      });
    }
  }
  const rawRowPlans = coalesceStreamAlertRows(rawRows);
  const rowPlans = rawRowPlans.map((r) => ({
    ...r,
    ...resolveLiveStepDisplayMeta(r, tablesOverride),
  }));

  const ls = focusedTask?.liveStats || {};
  const liveModel = String(ls.model || focusedTask?.modelOverride || '').trim();
  const liveProv = String(ls.providerId || focusedTask?.providerId || '').trim();
  const liveCalls = Number(ls.modelCalls || focusedTask?.turnCount || 0);
  const liveInTok = Number(ls.inputTokens || 0);
  const liveOutTok = Number(ls.outputTokens || 0);
  const liveCachedTok = Number(ls.cachedInputTokens || 0);
  const liveTok = Number(ls.totalTokens || (liveInTok + liveOutTok));
  const liveCacheRate = (ls.cacheHitRate !== null && ls.cacheHitRate !== undefined && Number.isFinite(Number(ls.cacheHitRate)))
    ? Math.max(0, Math.min(100, Number(ls.cacheHitRate)))
    : (liveInTok > 0 ? Math.min(100, (liveCachedTok / liveInTok) * 100) : null);
  const liveCacheStr = liveCacheRate !== null
    ? `${liveCacheRate.toFixed(1).replace(/\.0$/, '')}%`
    : '';
  const liveTokFormatted = formatCompactTokenCount(liveTok);
  const liveInFormatted = formatCompactTokenCount(liveInTok);
  const liveOutFormatted = formatCompactTokenCount(liveOutTok);
  const modelHint = liveModel
    ? `模型：${liveModel}${liveProv && liveProv !== 'default' ? ` (${liveProv})` : ''}`
    : (liveProv ? `Provider：${liveProv}` : '');
  const queuedAtLabel = focusedTask?.updatedAt
    ? formatTimelineTimestamp(focusedTask.updatedAt, 'smartToday')
    : '';
  const emptyMode = isTaskQueued(focusedTask)
    ? 'queued'
    : (streamState.isStreaming ? 'streaming' : 'idle');
  const maxRows = policy.maxJournalRows ?? 60;
  const visibleRowPlans = rowPlans.slice(-maxRows);
  const stepsPart = `共 ${rowPlans.length} 步`;
  const tokSegment = (liveInTok > 0 || liveOutTok > 0)
    ? `入 ${liveInFormatted} / 出 ${liveOutFormatted}`
    : `${liveTokFormatted} tok`;
  const callsPart = (liveCalls > 0 || liveTok > 0)
    ? `调用 ${liveCalls} 次 · ${tokSegment}${liveCacheStr ? ` · 缓存 ${liveCacheStr}` : ''}`
    : '';
  const liveSummary = deriveLiveStepSummaryPure(
    rowPlans,
    streamState,
    focusedTask,
    { effectiveActivityIso, callsPart, liveModel, liveCacheStr },
    tablesOverride,
  );

  return {
    streamState,
    effectiveActivityIso,
    rowPlans,
    visibleRowPlans,
    liveSummary,
    stepCount: rowPlans.length,
    liveModel,
    liveProv,
    liveCalls,
    liveInTok,
    liveOutTok,
    liveCachedTok,
    liveTok,
    liveTokFormatted,
    liveCacheStr,
    modelHint,
    queuedAtLabel,
    emptyMode,
    stepsPart,
    callsPart,
    readOnly: Boolean(opts.readOnly),
  };
}

function evaluateSessionTimelineAndLiveZonePlan(input = {}, tablesOverride = null) {
  const policy = tablesOverride?.UI_SESSION_STREAM_POLICY_TABLE || UI_SESSION_STREAM_POLICY_TABLE;
  const titlePolicy = tablesOverride?.UI_LIVE_ZONE_TITLE_POLICY_TABLE || UI_LIVE_ZONE_TITLE_POLICY_TABLE;
  const prefixTable = tablesOverride?.UI_INTERNAL_SYSTEM_PREFIX_TABLE || UI_INTERNAL_SYSTEM_PREFIX_TABLE;
  const dispatchRules = tablesOverride?.UI_DISPATCH_SOURCE_RULE_TABLE || UI_DISPATCH_SOURCE_RULE_TABLE;
  const {
    agent = null,
    proj = null,
    messages = [],
    tasks = [],
    allTasks = [],
    globalProjects = [],
    workspaces = [],
    authoritativeProjection = null,
    selectedTaskId = null,
    activeIntakes = [],
    chatHistoryMeta = null,
    pendingRerunSeq = null,
    pendingRerunAgentKey = null,
    pendingIntakeStartedAt = 0,
    pendingText = '',
    queuedPrompts = [],
    cachedDesigns = [],
    isNarrowViewport = false,
  } = input;

  const isUserFacing = isUserFacingAgent(agent);
  const isUserFacingSession = isUserFacingSessionAgent(agent);
  const isImplicitView = Boolean(agent && isImplicitRole(agent));

  const preScoped = (!selectedTaskId || isUserFacing)
    ? collectUserFacingScopedTasksPure({ agent, proj, allTasks, globalProjects, workspaces, authoritativeProjection })
    : { relayedApprovals: [], delegatedLiveTasks: [], allScopedTasks: [] };

  const { implicitTasks, focusedTask, forceOpenJournal, isGroupOverview } = resolveImplicitSessionFocus(
    agent,
    tasks,
    allTasks,
    selectedTaskId,
  );

  if (selectedTaskId && !focusedTask) {
    return {
      missingFocusedTask: true,
      implicitTasks,
      focusedTask: null,
      forceOpenJournal,
      isGroupOverview: false,
      groupInstances: implicitTasks,
    };
  }

  const matchingIntakesAll = (!focusedTask && isUserFacingSession && Array.isArray(activeIntakes))
    ? activeIntakes.filter((it) => {
        if (!it) return false;
        if (it.agentKey && agent?.key) return it.agentKey === agent.key;
        if (!it.agentKey && it.projectId && proj?.id && isProjectHubRole(agent)) {
          return it.projectId === proj.id;
        }
        return !it.agentKey && (!it.projectId || isGlobalProjectId(it.projectId)) && isCeoRole(agent);
      })
    : [];

  const historyBoundaryMs = Number(Date.parse(chatHistoryMeta?.sessionBoundaryTs || '') || 0);
  let msgBoundaryMs = 0;
  for (const m of messages || []) {
    if (
      m?.kind === 'chat.compact'
      || m?.kind === 'chat.session_new'
      || m?.data?.isCompactionSummary
      || m?.data?.isSessionBoundary
    ) {
      const tsMs = Date.parse(m.ts || '') || 0;
      if (tsMs > msgBoundaryMs) msgBoundaryMs = tsMs;
    }
  }
  const sessionBoundaryMs = Math.max(historyBoundaryMs, msgBoundaryMs);
  const boundaryScopedImplicitTasks = (!focusedTask && sessionBoundaryMs > 0)
    ? (implicitTasks || []).filter((t) => {
        if (!t) return false;
        if (isLiveSessionStatus(t.status)) return true;
        const createdMs = Date.parse(t.createdAt || '') || 0;
        return createdMs > sessionBoundaryMs;
      })
    : (implicitTasks || []);

  const isEmptySession = !isGroupOverview && (
    (messages || []).length === 0
    && boundaryScopedImplicitTasks.length === 0
    && preScoped.relayedApprovals.length === 0
    && preScoped.delegatedLiveTasks.length === 0
    && matchingIntakesAll.length === 0
    && !pendingIntakeStartedAt
  );
  if (isEmptySession) {
    const emptyMsg = agent && (agent.runtimeStatus === 'offline' || !agent.live)
      ? `${agent.name} 已离线`
      : '就绪';
    return {
      missingFocusedTask: false,
      isEmptySession: true,
      emptyMsg,
      implicitTasks,
      focusedTask,
      forceOpenJournal,
      isGroupOverview: false,
      groupInstances: implicitTasks,
    };
  }

  const activePendingRerunSeq = (
    !focusedTask
    && pendingRerunSeq !== null
    && pendingRerunSeq !== undefined
    && (!pendingRerunAgentKey || pendingRerunAgentKey === agent?.key)
  ) ? Number(pendingRerunSeq) : null;
  const targetRerunEntry = activePendingRerunSeq !== null
    ? (messages || []).find((m) => Number(m.seq || 0) === activePendingRerunSeq) || null
    : null;
  const rerunCutoffMs = targetRerunEntry?.ts ? (Date.parse(targetRerunEntry.ts) || 0) : 0;
  const nonDesignTasks = boundaryScopedImplicitTasks.filter(
    (t) => !isDesignMemberTask(t)
      && (activePendingRerunSeq === null || rerunCutoffMs <= 0 || (Date.parse(t.createdAt || '') || 0) < rerunCutoffMs),
  );
  const maxHistTasks = policy.maxVisibleHistoryTasks ?? 40;
  const visibleTasks = focusedTask
    ? [focusedTask]
    : [
        ...nonDesignTasks.filter((t) => isLiveSessionStatus(t.status)),
        ...nonDesignTasks.filter((t) => !isLiveSessionStatus(t.status)).slice(0, maxHistTasks),
      ];
  const allVisibleMessages = filterTimelineMessages(messages, focusedTask, {
    isInternal: (msg) => isInternalAgentSystemMessage(msg, prefixTable),
    isBlank: isBlankVisualMessage,
  });
  const rolledBackPreviewCount = activePendingRerunSeq !== null
    ? allVisibleMessages.filter((m) => Number(m.seq || 0) >= activePendingRerunSeq).length
    : 0;
  const visibleMessages = activePendingRerunSeq !== null
    ? allVisibleMessages.filter((m) => Number(m.seq || 0) < activePendingRerunSeq)
    : allVisibleMessages;

  const tasksWithSpokenConclusion = new Set(
    visibleMessages
      .filter((m) => m.data?.role === 'assistant' && m.data?.isTaskConclusion && m.data?.taskId)
      .map((m) => m.data.taskId),
  );
  const visibleIds = new Set(visibleTasks.map((t) => t.taskId));
  const topLevelTasks = focusedTask
    ? visibleTasks
    : visibleTasks.filter((t) => !t.parentTaskId || !visibleIds.has(t.parentTaskId));
  const liveTasks = topLevelTasks.filter((t) => isLiveSessionStatus(t.status));
  const stableTasks = topLevelTasks.filter((t) => !isLiveSessionStatus(t.status));
  let latestStableTaskId = null;
  let latestStableTs = -1;
  for (const tk of stableTasks) {
    const ts = Date.parse(tk.updatedAt || tk.createdAt || '') || 0;
    if (ts >= latestStableTs) {
      latestStableTs = ts;
      latestStableTaskId = tk.taskId;
    }
  }

  const userMessages = visibleMessages.filter((m) => m.data?.role === 'user');
  const matchWindowMs = policy.callerMatchWindowMs ?? 90_000;
  const prefixLen = policy.callerPrefixMatchLen ?? 32;
  const callerBubblePlans = [];
  for (const t of [...stableTasks, ...liveTasks]) {
    const directive = String(t.directive || '').trim();
    if (!directive) continue;
    const createdMs = Date.parse(t.createdAt || '') || 0;
    const hasMatchingUserMsg = userMessages.some((m) => {
      if (m.data?.taskId && m.data.taskId === t.taskId) return true;
      const mTs = Date.parse(m.ts || '') || 0;
      const mText = String(m.data?.content || '').trim();
      return Math.abs(createdMs - mTs) <= matchWindowMs
        && (mText.includes(directive.slice(0, prefixLen)) || directive.includes(mText.slice(0, prefixLen)));
    });
    if (hasMatchingUserMsg) continue;
    const dispatchSource = classifyTaskDispatchSourcePure(t, isImplicitView, dispatchRules);
    const isTruncated = /(?:\u2026|\.\.\.)\(truncated\)\s*$/.test(directive);
    callerBubblePlans.push({
      task: t,
      directive,
      trimmedDirective: isTruncated ? directive.replace(/(?:\u2026|\.\.\.)\(truncated\)\s*$/, '…') : directive,
      isTruncated,
      createdMs,
      sortMs: Math.max(0, createdMs - 2),
      dispatchSource,
      callerFormattedTs: formatTimelineTimestamp(t.createdAt, 'dateMinute'),
    });
  }

  const latestTimelineMsgMs = visibleMessages.reduce((acc, m) => {
    const ts = Date.parse(m.ts || '') || 0;
    return ts > acc ? ts : acc;
  }, 0);
  const surface = resolveSessionSurface({
    agentRole: agent?.role,
    hasFocusedTask: Boolean(focusedTask),
  });
  const useUnifiedLiveZone = Boolean(isUserFacing && !focusedTask);
  const settledProseUpdates = [];
  if (surface.showTaskCardsInTimeline) {
    const candidateTasks = focusedTask ? [focusedTask] : [...stableTasks, ...liveTasks];
    const conclusionTexts = new Set(
      [
        ...visibleMessages
          .filter((m) => m.data?.role === 'assistant')
          .map((m) => stripZeroWidth(m.data?.content || '').trim()),
        ...candidateTasks.map((t) => stripZeroWidth(t?.checkpoint?.compressed?.result || t?.checkpoint?.summary || '').trim()),
      ].filter(Boolean),
    );
    const seenProseKeys = new Set();
    for (const tk of candidateTasks) {
      const updates = Array.isArray(tk?.proseUpdates) ? tk.proseUpdates : [];
      for (const u of updates) {
        const text = stripZeroWidth(u?.text || '').trim();
        if (!text || conclusionTexts.has(text)) continue;
        const dedupeKey = `${tk.taskId}:${text}`;
        if (seenProseKeys.has(dedupeKey)) continue;
        seenProseKeys.add(dedupeKey);
        const sortMs = Date.parse(u?.ts || tk.updatedAt || tk.createdAt || '') || 0;
        settledProseUpdates.push({
          taskId: tk.taskId,
          seq: Number(u?.seq || 0),
          turnCount: Number(u?.turnCount || 0),
          ts: u?.ts || '',
          formattedTs: formatMonthDayMinute(u?.ts || '', true),
          sortMs,
          text,
        });
      }
    }
  }
  const timelineStableTasks = surface.showTaskCardsInTimeline ? stableTasks : [];
  const timelineLiveTasks = surface.showTaskCardsInTimeline && !useUnifiedLiveZone
    ? liveTasks.filter((t) => !isUserFacing || !isHumanApprovalRequired(t))
    : [];

  const topology = { globalProjects, workspaces };
  let latestAssistantMsg = null;
  for (let i = visibleMessages.length - 1; i >= 0; i -= 1) {
    const cand = visibleMessages[i];
    if (cand?.data?.role === 'assistant' && !parseIncomingAgentMessagePure(cand.data?.content || '', topology)) {
      latestAssistantMsg = cand;
      break;
    }
  }

  const agentQueuedItems = (!focusedTask && isUserFacingSession)
    ? (queuedPrompts || []).filter((q) => !q.agentKey || q.agentKey === agent.key)
    : [];
  const graceMs = policy.pendingPersistGraceMs ?? 5000;
  const alreadyPersisted = Boolean(
    pendingText && (
      (messages || []).some(
        (m) => m.data?.role === 'user'
          && String(m.data?.content || '').trim() === pendingText.trim()
          && Date.parse(m.ts || '') >= (pendingIntakeStartedAt - graceMs),
      )
      || agentQueuedItems.some((q) => String(q.text || '').trim() === pendingText.trim())
    ),
  );

  const allById = new Map();
  for (const t of [...(tasks || []), ...(allTasks || [])]) {
    if (t?.taskId) allById.set(t.taskId, t);
  }
  const isTechMasterSession = isTechMasterRole(agent);
  const isOwnAgentTask = (t) => Boolean(
    t && (
      isTechMasterSession
        ? belongsToTechMasterSession(t, agent.key, allById)
        : (!agent?.key || t.agentKey === agent.key || t.currentOwner === agent.key)
    ),
  );
  const ownLiveTasks = useUnifiedLiveZone
    ? (isTechMasterSession
      ? nonDesignTasks.filter((t) => isLiveSessionStatus(t.status) && isOwnAgentTask(t))
      : liveTasks.filter(isOwnAgentTask))
    : [];
  const scopedDelegatedLiveTasks = useUnifiedLiveZone
    ? liveTasks.filter((t) => !isOwnAgentTask(t) && !isMemoryBackgroundTask(t))
    : [];
  const liveTaskIds = new Set(liveTasks.map((t) => t.taskId));
  const ownWaitingPool = isUserFacing
    ? (focusedTask ? nonDesignTasks.filter((t) => isLiveSessionStatus(t.status)) : liveTasks)
    : [];
  const ownWaitingTasks = (useUnifiedLiveZone || isUserFacing)
    ? ownWaitingPool.filter((t) => isHumanApprovalRequired(t))
    : [];
  const seenApprovalIds = new Set(ownWaitingTasks.map((t) => t.taskId).filter(Boolean));
  const scopedCollection = (!focusedTask || isUserFacing)
    ? collectUserFacingScopedTasksPure({
        agent,
        proj,
        allTasks,
        globalProjects,
        workspaces,
        authoritativeProjection,
        excludeIds: focusedTask ? seenApprovalIds : liveTaskIds,
      })
    : { relayedApprovals: [], delegatedLiveTasks: [], allScopedTasks: [] };
  const relayedApprovals = scopedCollection.relayedApprovals;
  const delegatedLiveTasks = !focusedTask ? scopedCollection.delegatedLiveTasks : [];
  const allScopedTasks = !focusedTask ? scopedCollection.allScopedTasks : [];

  const ownRunningTasks = ownLiveTasks.filter((t) => (isTaskActiveRun(t) || isTaskRunningBackgroundWork(t)) && !isHumanApprovalRequired(t));
  const scopedDelegatedRunning = scopedDelegatedLiveTasks.filter((t) => (isTaskActiveRun(t) || isTaskRunningBackgroundWork(t)) && !isHumanApprovalRequired(t));
  const unifiedApprovals = [
    ...ownWaitingTasks,
    ...relayedApprovals.filter((t) => t?.taskId && !seenApprovalIds.has(t.taskId)),
  ];

  const delegatedPoolMap = new Map();
  if (surface.showDelegatedTasksInLiveZone) {
    for (const t of [
      ...scopedDelegatedRunning,
      ...delegatedLiveTasks,
      ...(allScopedTasks || []).filter(
        (x) => x && !isOwnAgentTask(x) && !isMemoryBackgroundTask(x) && !isDesignMemberTask(x)
          && (isActiveRunningStatus(x.status) || isTaskRunningBackgroundWork(x)) && !isHumanApprovalRequired(x),
      ),
    ]) {
      if (t?.taskId && !delegatedPoolMap.has(t.taskId)) {
        delegatedPoolMap.set(t.taskId, t);
      }
    }
  }
  const delegatedLivePool = Array.from(delegatedPoolMap.values());
  const useCompactDelegatedFeed = Boolean(surface.showDelegatedProgressFeedInLiveZone);
  const rawRunningPool = useCompactDelegatedFeed
    ? [...ownRunningTasks]
    : (surface.showDelegatedTasksInLiveZone
      ? (surface.showOnlyDelegatedInLiveZone
        ? [...scopedDelegatedRunning, ...delegatedLiveTasks]
        : [...ownRunningTasks, ...scopedDelegatedRunning, ...delegatedLiveTasks])
      : [...ownRunningTasks]);
  const seenRunningIds = new Set();
  const rawRunning = rawRunningPool.filter((t) => {
    if (!t?.taskId || seenRunningIds.has(t.taskId)) return false;
    seenRunningIds.add(t.taskId);
    return true;
  });
  const rawRunningIds = new Set(rawRunning.map((t) => t.taskId));
  const unifiedRunning = rawRunning.filter((t) => {
    const pid = t.parentTaskId && t.parentTaskId !== t.taskId ? t.parentTaskId : null;
    const rid = t.rootTaskId && t.rootTaskId !== t.taskId ? t.rootTaskId : null;
    return !(pid && rawRunningIds.has(pid)) && !(rid && rawRunningIds.has(rid));
  });

  const runningDesigns = (!focusedTask && surface.showDelegatedTasksInLiveZone)
    ? (cachedDesigns || []).filter((d) => d && (isDesignRunning(d) || isDesignWaitingHuman(d)))
    : [];
  const designShortMax = policy.liveDesignShortTitleChars ?? 52;
  const runningDesignPlans = runningDesigns.map((d) => {
    const title = String(d.title || d.goal || d.designId || '未命名设计').replace(/\s+/g, ' ').trim();
    return {
      designId: d.designId,
      projectId: d.projectId || '',
      title,
      shortTitle: title.length > designShortMax ? `${title.slice(0, designShortMax)}…` : title,
      statusLabel: resolveDesignStatusDisplay(d).label,
    };
  });

  const matchingIntakes = matchingIntakesAll.filter((it) => !it.taskId || !seenRunningIds.has(it.taskId));
  const optimisticIntake = (useUnifiedLiveZone && pendingIntakeStartedAt && matchingIntakes.length === 0)
    ? {
        requestId: 'pending-local',
        stage: 'routing',
        attempt: 1,
        text: pendingText || '',
        createdAt: new Date(pendingIntakeStartedAt).toISOString(),
      }
    : null;
  const liveIntakesList = optimisticIntake ? [optimisticIntake, ...matchingIntakes] : matchingIntakes;

  const waitingCount = unifiedApprovals.length;
  const intakeCount = liveIntakesList.length;
  const delegatedCount = useCompactDelegatedFeed ? delegatedLivePool.length : 0;
  const runningCount = unifiedRunning.length + runningDesigns.length + intakeCount + delegatedCount;

  const boardJumpParts = [];
  if (runningCount > 0) boardJumpParts.push(`运行中 ${runningCount}`);
  if (waitingCount > 0) boardJumpParts.push(`待审批 ${waitingCount}`);

  const liveJournalTask = focusedTask
    || (surface.showOwnLiveJournalInFirstScreen
      ? (ownRunningTasks.find((t) => isTaskRuntimeBusy(t))
        || ownRunningTasks.find((t) => isTaskRunningBackgroundWork(t))
        || ownRunningTasks.find((t) => isTaskActiveRun(t) && !isTaskCreated(t))
        || ownRunningTasks[0]
        || null)
      : null);
  const liveJournalStreamState = liveJournalTask ? resolveJournalStreamState(liveJournalTask) : null;
  const isFocusedStreaming = Boolean(liveJournalStreamState?.isStreaming);
  const hasBusyInLiveZone = Boolean(
    intakeCount > 0
    || unifiedRunning.some((t) => isTaskRuntimeBusy(t) || isTaskRunningBackgroundWork(t))
    || delegatedLivePool.some((t) => isTaskRuntimeBusy(t) || isTaskRunningBackgroundWork(t))
    || runningDesigns.some((d) => isDesignRunning(d))
    || isFocusedStreaming,
  );

  const liveZoneTitle = waitingCount > 0
    ? `${titlePolicy.waitingPrefix} ${waitingCount}`
    : (runningCount > 0
      ? (unifiedRunning.length === 0 && delegatedCount === 0 && runningDesigns.length === 0 && intakeCount > 0
        ? `${titlePolicy.intakeOnlyPrefix} ${intakeCount}`
        : (hasBusyInLiveZone
          ? `${titlePolicy.busyRunningPrefix} ${runningCount}`
          : (delegatedCount > 0
            ? `${titlePolicy.delegatedBackgroundPrefix} ${delegatedCount}`
            : `${titlePolicy.queuedRunningPrefix} ${runningCount}`)))
      : titlePolicy.fallbackIdleTitle);

  const liveZoneOpen = resolveLiveZoneDefaultOpen({
    waitingCount,
    intakeCount,
    isNarrow: isNarrowViewport,
  });
  const liveIdsNow = new Set(
    [...liveTasks, ...ownRunningTasks, ...ownWaitingTasks, ...delegatedLiveTasks].map((t) => t.taskId),
  );

  return {
    missingFocusedTask: false,
    isEmptySession: false,
    isUserFacingAgent: isUserFacing,
    isUserFacingSession,
    isImplicitView,
    implicitTasks,
    implicitSwitchTasks: (implicitTasks || []).slice(0, policy.maxImplicitSwitchPills ?? 8),
    implicitSwitchTitleChars: policy.implicitSwitchTitleChars ?? 14,
    focusedTask,
    forceOpenJournal,
    isGroupOverview: Boolean(isGroupOverview),
    groupInstances: implicitTasks,
    sessionBoundaryMs,
    activePendingRerunSeq,
    rolledBackPreviewCount,
    visibleTasks,
    visibleMessages,
    tasksWithSpokenConclusion,
    liveTasks,
    stableTasks,
    latestStableTaskId,
    callerBubblePlans,
    settledProseUpdates,
    latestTimelineMsgMs,
    latestAssistantMsg,
    surface,
    useUnifiedLiveZone,
    useCompactDelegatedFeed,
    timelineStableTasks,
    timelineLiveTasks,
    agentQueuedItems,
    alreadyPersisted,
    ownWaitingTasks,
    ownRunningTasks,
    delegatedLiveTasks,
    unifiedApprovals,
    delegatedLivePool,
    unifiedRunning,
    runningDesigns,
    runningDesignPlans,
    liveIntakesList,
    waitingCount,
    intakeCount,
    delegatedCount,
    runningCount,
    boardJumpParts,
    liveJournalTask,
    liveJournalStreamState,
    isFocusedStreaming,
    hasBusyInLiveZone,
    liveZoneTitle,
    liveZoneOpen,
    liveIdsNow,
  };
}

// cold: &UiProjectionPolicyTable
export const UiSessionChannelAndDispatchChip = bindTypedChips('UiSessionChannelAndDispatchChip', 'ui_input', 'ui_output', [chip('ValidateUiSessionChannelAndDispatchChip', 'ui_input', 'ui_mid', 'Pure', 'evaluateMessagePresentationPlan'), chip('ProjectUiSessionChannelAndDispatchChip', 'ui_mid', 'ui_output', 'Pure', 'evaluateMessagePresentationPlan')], {
  id: 'UiSessionChannelAndDispatchChip',
  consumes: ['SessionMessageRecord', 'WorkspaceTopology', 'TaskDispatchSnapshot'],
  produces: ['MessagePresentationPlan', 'ChannelMeta', 'DispatchSourceMeta', 'ActiveIntakePlan'],
  effect: 'Pure',
  tables: {
    UI_SESSION_STREAM_POLICY_TABLE,
    UI_INTERNAL_SYSTEM_PREFIX_TABLE,
    UI_USER_CHANNEL_RULE_TABLE,
    UI_DISPATCH_SOURCE_RULE_TABLE,
    UI_CONCLUSION_OUTCOME_META_TABLE,
    UI_DELIVERY_OUTCOME_LABEL_TABLE,
    UI_INTAKE_STAGE_META_TABLE,
  },
  evaluate: evaluateMessagePresentationPlan,
  evaluateIntake: evaluateActiveIntakePlan,
  evaluateConclusion: evaluateTaskConclusionPlan,
  resolveChannel: resolveMessageChannelMetaPure,
  classifyDispatch: classifyTaskDispatchSourcePure,
  parseIncoming: parseIncomingAgentMessagePure,
  resolveSourceMeta: resolveSourceMetaFromTopology,
  isInternalSystem: isInternalAgentSystemMessage,
  isBlankMessage: isBlankVisualMessage,
  buildHistoryPreview: buildHistoryDeliveryPreview,
  formatTimeGap: formatTimeGapLabel,});

// cold: &UiProjectionPolicyTable
export const UiTaskPillAndTopDockChip = bindTypedChips('UiTaskPillAndTopDockChip', 'ui_input', 'ui_output', [chip('ValidateUiTaskPillAndTopDockChip', 'ui_input', 'ui_mid', 'Pure', 'evaluateTaskPillBarPlan'), chip('ProjectUiTaskPillAndTopDockChip', 'ui_mid', 'ui_output', 'Pure', 'evaluateTaskPillBarPlan')], {
  id: 'UiTaskPillAndTopDockChip',
  consumes: ['AgentSelection', 'AllTasksSnapshot', 'TopDockTabState'],
  produces: ['UserFacingScopedTasks', 'TopDockViewPlan', 'TaskPillBarViewPlan'],
  effect: 'Pure',
  tables: {
    UI_SESSION_STREAM_POLICY_TABLE,
    UI_TOP_DOCK_LANE_SPEC_TABLE,
  },
  evaluate: evaluateTaskPillBarPlan,
  evaluateTopDock: evaluateTopDockPlan,
  collectScopedTasks: collectUserFacingScopedTasksPure,});

// cold: &UiProjectionPolicyTable
export const UiJournalStreamFoldChip = bindTypedChips('UiJournalStreamFoldChip', 'ui_input', 'ui_output', [chip('ValidateUiJournalStreamFoldChip', 'ui_input', 'ui_mid', 'Pure', 'evaluateJournalStreamFoldPlan'), chip('ProjectUiJournalStreamFoldChip', 'ui_mid', 'ui_output', 'Pure', 'evaluateJournalStreamFoldPlan')], {
  id: 'UiJournalStreamFoldChip',
  consumes: ['FocusedTaskSnapshot', 'RawJournalEntryStream'],
  produces: ['CoalescedJournalRowPlan', 'LiveTelemetrySummary'],
  effect: 'Pure',
  tables: {
    UI_SESSION_STREAM_POLICY_TABLE,
    UI_SHELL_NOISE_CMD_TABLE,
    UI_JOURNAL_PROGRESS_KIND_TABLE,
    UI_JOURNAL_EXECUTION_EVENT_KIND_TABLE,
    UI_LIVE_STEP_ICON_TABLE,
  },
  evaluate: evaluateJournalStreamFoldPlan,
  coalesceEntries: coalesceLiveJournalEntries,
  compactShellBadge: compactShellToolBadge,
  formatTokens: formatCompactTokenCount,
  resolveStepDisplayMeta: resolveLiveStepDisplayMeta,
  deriveLiveSummary: deriveLiveStepSummaryPure,});

/**
 * @table:ui object=SessionCompactDockVisibility kind=session_dock_visibility module=session_stream_chips
 * Complete disjoint partition governing compact task dock vs Board jump bar visibility.
 */
export const SESSION_COMPACT_DOCK_VISIBILITY_TABLE = [
  {
    id: 'compact_dock',
    renderCompactDock: true,
    renderBoardJumpBar: false,
    when: ({ hasCompactCards }) => Boolean(hasCompactCards),
  },
  {
    id: 'board_jump_bar',
    renderCompactDock: false,
    renderBoardJumpBar: true,
    when: ({ hasCompactCards, showBoardJumpBar, hasBoardJumpParts }) =>
      !hasCompactCards && Boolean(showBoardJumpBar) && Boolean(hasBoardJumpParts),
  },
  {
    id: 'none',
    renderCompactDock: false,
    renderBoardJumpBar: false,
    when: ({ hasCompactCards, showBoardJumpBar, hasBoardJumpParts }) =>
      !hasCompactCards && (!showBoardJumpBar || !hasBoardJumpParts),
  },
];

export function resolveSessionCompactDockVisibility({
  hasCompactCards = false,
  showBoardJumpBar = false,
  hasBoardJumpParts = false,
} = {}) {
  const matched = SESSION_COMPACT_DOCK_VISIBILITY_TABLE.filter((row) =>
    row.when({ hasCompactCards, showBoardJumpBar, hasBoardJumpParts }),
  );
  if (matched.length !== 1) {
    throw new Error(`SESSION_COMPACT_DOCK_VISIBILITY_TABLE partition violation (matches=${matched.length})`);
  }
  return matched[0];
}

// cold: &UiProjectionPolicyTable
export const UiSessionLiveZoneAndTimelineChip = bindTypedChips('UiSessionLiveZoneAndTimelineChip', 'ui_input', 'ui_output', [chip('ValidateUiSessionLiveZoneAndTimelineChip', 'ui_input', 'ui_mid', 'Pure', 'evaluateSessionTimelineAndLiveZonePlan'), chip('ProjectUiSessionLiveZoneAndTimelineChip', 'ui_mid', 'ui_output', 'Pure', 'evaluateSessionTimelineAndLiveZonePlan')], {
  id: 'UiSessionLiveZoneAndTimelineChip',
  consumes: ['SessionMessagesWindow', 'ScopedTasksSnapshot', 'ActiveIntakesList', 'DesignRunSnapshot'],
  produces: ['SessionTimelineAndLiveZonePlan'],
  effect: 'Pure',
  tables: {
    UI_SESSION_STREAM_POLICY_TABLE,
    UI_LIVE_ZONE_TITLE_POLICY_TABLE,
    UI_INTERNAL_SYSTEM_PREFIX_TABLE,
    UI_DISPATCH_SOURCE_RULE_TABLE,
  },
  evaluate: evaluateSessionTimelineAndLiveZonePlan,});

