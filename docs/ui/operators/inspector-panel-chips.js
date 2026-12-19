import { bindTypedChips, chip } from './typed-chip.js';

/**
 * AppSDK Four-Slot Pure Decision Circuit for UI Inspector & Project Center Panels (`inspector-panel-chips.js`).
 *
 * Separates 100% pure, zero-DOM, zero-network, zero-global-store panel decision and ledger
 * projection logic from `views/inspector-panels.js`:
 *   1. `UiPanelOpenTransitionChip`: 17-panel admission, main-tab vs side-overlay routing,
 *      active loop stop matrix, scope-key invalidation, nav-guard spec, trace semantics, and doc line-range parsing.
 *   2. `UiTicketsLedgerChip`: paginated structured-ticket slice merge, status counts/filtering,
 *      unlinked ticket-task reconciliation, and review receipt badge styling.
 *   3. `UiBugsLedgerChip`: severity ranking (`P0 -> P1 -> P2 -> P3`), status filtering, stale selection
 *      pruning, deterministic change-detection signature (`\u001e`), automation bounds clamping, and countdown formatting.
 *   4. `UiProjectCenterDataChip`: versioned Project Center cache admission, historical-goals &
 *      done-board page deduplication mergers, callchain DAG traversal, and patrol schedule/delivery options.
 */

import {
  isBugClosed,
  isBugDispatchable,
  isBugInProgress,
  isBugPending,
  isTaskActiveRun,
  isTaskSucceeded,
  isTicketDone,
  isTicketFailed,
} from './op-table.js';
import { formatAgentAddress, formatTimelineTime, sortNewestFirst } from './task-tree.js';
import { isShellWrapperTool, resolveToolDisplay } from './shell-tool.js';

/**
 * @table:ui object=UiInspectorPanelPolicy kind=ui_inspector_panel_policy module=inspector_panel_chips
 * Declarative policy table for all 17 inspector & project-center panels.
 */
export const UI_INSPECTOR_PANEL_POLICY_TABLE = {
  doc: {
    kind: 'doc',
    standaloneOverlay: true,
    isMainTab: false,
    requiresAgent: false,
    prefetchAgentState: false,
    isBoard: false,
    trackRootTaskId: false,
    showSyncPlaceholder: false,
    agentStateOpts: null,
  },
  task_detail: {
    kind: 'task_detail',
    standaloneOverlay: true,
    isMainTab: false,
    requiresAgent: false,
    prefetchAgentState: false,
    isBoard: false,
    trackRootTaskId: false,
    showSyncPlaceholder: false,
    agentStateOpts: null,
  },
  overview: {
    kind: 'overview',
    standaloneOverlay: false,
    isMainTab: true,
    requiresAgent: false,
    prefetchAgentState: false,
    isBoard: false,
    trackRootTaskId: false,
    showSyncPlaceholder: false,
    agentStateOpts: null,
  },
  members: {
    kind: 'members',
    standaloneOverlay: false,
    isMainTab: true,
    requiresAgent: false,
    prefetchAgentState: false,
    isBoard: false,
    trackRootTaskId: false,
    showSyncPlaceholder: true,
    agentStateOpts: null,
  },
  graph: {
    kind: 'graph',
    standaloneOverlay: false,
    isMainTab: true,
    requiresAgent: false,
    prefetchAgentState: false,
    isBoard: false,
    trackRootTaskId: true,
    showSyncPlaceholder: true,
    agentStateOpts: null,
  },
  browser: {
    kind: 'browser',
    standaloneOverlay: false,
    isMainTab: false,
    requiresAgent: false,
    prefetchAgentState: false,
    isBoard: false,
    trackRootTaskId: false,
    showSyncPlaceholder: false,
    agentStateOpts: null,
  },
  design: {
    kind: 'design',
    standaloneOverlay: false,
    isMainTab: true,
    requiresAgent: false,
    prefetchAgentState: false,
    isBoard: false,
    trackRootTaskId: false,
    showSyncPlaceholder: true,
    agentStateOpts: null,
  },
  callchain: {
    kind: 'callchain',
    standaloneOverlay: false,
    isMainTab: false,
    requiresAgent: false,
    prefetchAgentState: false,
    isBoard: false,
    trackRootTaskId: false,
    showSyncPlaceholder: false,
    agentStateOpts: null,
  },
  trace: {
    kind: 'trace',
    standaloneOverlay: false,
    isMainTab: false,
    requiresAgent: false,
    prefetchAgentState: false,
    isBoard: false,
    trackRootTaskId: false,
    showSyncPlaceholder: false,
    agentStateOpts: null,
  },
  context: {
    kind: 'context',
    standaloneOverlay: false,
    isMainTab: false,
    requiresAgent: false,
    prefetchAgentState: false,
    isBoard: false,
    trackRootTaskId: false,
    showSyncPlaceholder: false,
    agentStateOpts: null,
  },
  checkpoints: {
    kind: 'checkpoints',
    standaloneOverlay: false,
    isMainTab: false,
    requiresAgent: false,
    prefetchAgentState: false,
    isBoard: false,
    trackRootTaskId: false,
    showSyncPlaceholder: false,
    agentStateOpts: null,
  },
  tickets: {
    kind: 'tickets',
    standaloneOverlay: false,
    isMainTab: true,
    requiresAgent: true,
    prefetchAgentState: false,
    isBoard: false,
    trackRootTaskId: false,
    showSyncPlaceholder: true,
    agentStateOpts: null,
  },
  bugs: {
    kind: 'bugs',
    standaloneOverlay: false,
    isMainTab: true,
    requiresAgent: true,
    prefetchAgentState: false,
    isBoard: false,
    trackRootTaskId: false,
    showSyncPlaceholder: true,
    agentStateOpts: null,
  },
  board: {
    kind: 'board',
    standaloneOverlay: false,
    isMainTab: true,
    requiresAgent: true,
    prefetchAgentState: true,
    isBoard: true,
    trackRootTaskId: true,
    showSyncPlaceholder: true,
    agentStateOpts: { completedLimit: 30, includeInbox: false, includeTickets: false },
  },
  inbox: {
    kind: 'inbox',
    standaloneOverlay: false,
    isMainTab: true,
    requiresAgent: true,
    prefetchAgentState: true,
    isBoard: false,
    trackRootTaskId: false,
    showSyncPlaceholder: true,
    agentStateOpts: { completedLimit: 0, includeInbox: true, includeTickets: false },
  },
  patrol: {
    kind: 'patrol',
    standaloneOverlay: false,
    isMainTab: true,
    requiresAgent: true,
    prefetchAgentState: false,
    isBoard: false,
    trackRootTaskId: false,
    showSyncPlaceholder: true,
    agentStateOpts: null,
  },
  comm: {
    kind: 'comm',
    standaloneOverlay: false,
    isMainTab: false,
    requiresAgent: true,
    prefetchAgentState: true,
    isBoard: false,
    trackRootTaskId: false,
    showSyncPlaceholder: false,
    agentStateOpts: { completedLimit: 0, includeInbox: false, includeTickets: false },
  },
};

/**
 * @table:ui object=UiTraceKindSemantic kind=ui_trace_kind_semantic module=inspector_panel_chips
 * Declarative semantic projection table for live inference trace entries.
 */
export const UI_TRACE_KIND_SEMANTIC_TABLE = {
  'model.request': (d) => ({ title: '发出模型请求', action: `调用模型 ${d.model || '默认'}（上下文 ${d.messageCount ?? 0} 条消息）` }),
  'model.delta': (d) => ({ title: '接收模型流式输出', action: `增量片段 ${d.bytes ?? 0} 字节` }),
  'tool.ask_user': (d) => ({ title: '向用户发起确认询问', action: d.question || '等待补充信息' }),
  'tool.turn_end': (d) => ({ title: d.shouldRollback ? '记录失败探索并回退重算' : '汇总本轮结论并收口检查点', action: d.outcome ? `结果状态：${d.outcome}` : '提交检查点' }),
  'turn.detail': (d) => ({ title: '保存本轮完整可展开详情', action: d.result || d.purpose || '写入轮次详情记录' }),
};

/**
 * @table:ui object=UiTicketLedgerConfig kind=ui_ticket_ledger_config module=inspector_panel_chips
 */
export const UI_TICKET_LEDGER_CONFIG_TABLE = {
  defaultPageLimit: 25,
  filterTabs: ['all', 'active', 'done', 'failed'],
};

/**
 * @table:ui object=UiTicketKindLabel kind=ui_ticket_kind_label module=inspector_panel_chips
 */
export const UI_TICKET_KIND_LABEL_TABLE = {
  simple: '简单任务',
  simple_task: '简单任务',
  fast: '快速任务',
  search: '只读调研',
  discussion: '讨论',
  bug: 'Bug 修复',
  debug: 'Debug 排障',
  feature: '功能需求',
  dev: '代码开发',
  coding: '代码开发',
  work: '工程任务',
  subticket: '子工单',
};

/**
 * @table:ui object=UiReviewVerdictBadge kind=ui_review_verdict_badge module=inspector_panel_chips
 */
export const UI_REVIEW_VERDICT_BADGE_TABLE = {
  ok: {
    label: '审查通过',
    style: 'background:rgba(34,197,94,0.15);border:1px solid rgba(34,197,94,0.4);color:#86efac;',
  },
  rejected: {
    label: '审查打回',
    style: 'background:rgba(239,68,68,0.15);border:1px solid rgba(239,68,68,0.4);color:#fca5a5;',
  },
  fallback: {
    label: '未知',
    style: 'background:rgba(148,163,184,0.14);border:1px solid rgba(148,163,184,0.3);color:var(--text);',
  },
};

/**
 * @table:ui object=UiBugSeverityRank kind=ui_bug_severity_rank module=inspector_panel_chips
 */
export const UI_BUG_SEVERITY_RANK_TABLE = {
  ranks: { p0: 0, p1: 1, p2: 2, p3: 3 },
  fallbackSeverity: 'p2',
  fallbackRank: 4,
  defaultTopSelectCount: 5,
};

/**
 * @table:ui object=UiBugAutomationBounds kind=ui_bug_automation_bounds module=inspector_panel_chips
 */
export const UI_BUG_AUTOMATION_BOUNDS_TABLE = {
  auditThresholdMin: 0,
  auditThresholdMax: 100,
  auditThresholdDefault: 2,
  dispatchThresholdMin: 1,
  dispatchThresholdMax: 50,
  dispatchThresholdDefault: 10,
  cooldownMinMinutes: 1,
  cooldownMaxMinutes: 60,
  cooldownDefaultMinutes: 5,
};

/**
 * @table:ui object=UiBugAutomationGuide kind=ui_bug_automation_guide module=inspector_panel_chips
 */
export const BUG_AUTOMATION_GUIDE_TABLE = {
  audit: {
    color: '#fcd34d',
    sections: [
      ['一、触发条件与防重复保护', [
        '开关默认为关闭；仅当显式勾选开启后，后台 30 秒巡检周期才会评估本项目。',
        '当前项目未关闭的 Bug 数量 <strong>≤ 设定阈值</strong>（默认 2）时满足触发条件。',
        '防抖保护：若本项目已有在途的深度审计任务（Auditor），或距离上次自动审计不足 30 分钟冷却期，系统自动跳过，不会重复拉起。',
      ]],
      ['二、自动深度审计涵盖的检查维度（只读独立 Auditor）', [
        '<strong>框架架构与规范合规</strong>：核查项目 <code>AGENTS.md</code> 硬红线、唯一 owner 边界、分层单入口/单出口、状态机不变量与控制面/业务面隔离。',
        '<strong>核心功能与稳定性缺陷</strong>：核查真实业务链路中的逻辑缺陷、并发竞态、静默吞错、异常恢复缺口与边界条件遗漏。',
        '<strong>资源与运行效率</strong>：排查内存滞留、无上限缓存、全量重复重读、未回收子进程或临时资源。',
      ]],
      ['三、审计产物与入账方式', [
        '审计员为严格只读角色，不直接修改业务代码。',
        '对每项有源码或日志实证确认的违规与缺陷，审计员直接调用 <code>bug.create</code> 登记到当前项目 Bug 账本（杜绝空报与重复建单），并输出本轮审计结论摘要。',
      ]],
    ],
  },
  dispatch: {
    color: '#86efac',
    sections: [
      ['一、派发依据（按处理中 Bug 数，不按运行任务数）', [
        '开关默认为关闭；仅当显式勾选开启后，后台巡检周期才会评估本项目。',
        '派发只看本项目当前处于 <code>in_progress</code>（正在处理中）的 Bug 条数，不再看全局运行任务数——避免交互 Agent 尚在审计与分发阶段时被误判为空闲。',
        '当本项目 <code>in_progress</code> Bug 数 <strong>&lt; 设定阈值</strong>（默认 10 条）时，本轮仅补派差额 <code>slots = 阈值 - 当前处理中 Bug 数</code>。',
      ]],
      ['二、延迟补齐与冷却防抖', [
        '每次自动补派完成后，本项目立即进入冷却期（默认 <strong>5 分钟</strong>，可按项目配置 1–60 分钟）。',
        '冷却期内即使 <code>in_progress</code> 仍存在缺口，系统也不会重复触发派发，给交互 Agent 留足审计、拆分与分发时间，防止在缺口内循环拉满派发队列。',
        '若全局模型池处于故障（Outage）状态则自动暂停；处于降级（Degraded）状态时自动限流至最多维持 1 条处理中。',
      ]],
      ['三、筛选排序与闭环链路', [
        '只选取本项目状态为 <code>open</code> 或 <code>reopened</code> 的待处理单据，严格按 <strong>P0 → P1 → P2 → P3</strong> 排序。',
        '调用标准 <code>dispatch_bugs_to_explicit</code> 创建结构化 Ticket 并将 Bug 置为 <code>in_progress</code>，唤醒本项目显式负责人 Agent 按架构标准审计分发并推进闭环。',
      ]],
    ],
  },
};

/**
 * @table:ui object=UiProjectCenterPageConfig kind=ui_project_center_page_config module=inspector_panel_chips
 */
export const UI_PROJECT_CENTER_PAGE_CONFIG_TABLE = {
  overviewInitialHistoryLimit: 6,
  overviewMoreHistoryLimit: 12,
  overviewDeliverablesLimit: 6,
  boardDonePageLimit: 20,
  maxPreviewBytesNotice: '文件超过 512 KB，仅预览前 512 KB',
  patrolDefaultTimezones: [
    'Asia/Shanghai',
    'America/Los_Angeles',
    'America/New_York',
    'Europe/London',
    'Asia/Tokyo',
    'UTC',
  ],
};

function evaluateTraceSemantic(entry, coldOverride = null) {
  const kindTable = coldOverride?.traceKindTable || UI_TRACE_KIND_SEMANTIC_TABLE;
  const d = entry?.data || {};
  const resolved = d.name
    ? resolveToolDisplay(d.name, d.arguments, {
        shellTool: d.shellTool || d.semantic?.shellTool,
        fileChange: d.fileChange || d.semantic?.fileChange,
        readInfo: d.readInfo,
        output: d.output,
      })
    : null;
  if (d.semantic?.title) {
    return {
      title: isShellWrapperTool(d.semantic.title) && resolved ? resolved.displayName : d.semantic.title,
      action: isShellWrapperTool(d.semantic.action) && resolved
        ? resolved.displayCommand
        : (d.semantic.action || (resolved?.targetLabel ? resolved.displayCommand : '')),
      fileChange: resolved?.fileChange || null,
      summary: d.semantic.summary || (typeof d.output === 'string' && d.ok === false ? d.output : undefined),
    };
  }
  const kindRule = kindTable[entry?.kind];
  if (kindRule) return kindRule(d);
  if (d.name && resolved) {
    const statSuffix = resolved.fileChange
      ? ` (+${resolved.fileChange.added} -${resolved.fileChange.removed})`
      : (resolved.kind === 'read' && resolved.readInfo?.lines ? ` (${resolved.readInfo.lines} 行)` : '');
    const titleTarget = resolved.targetLabel ? ` · ${resolved.targetLabel}` : '';
    const argsStr = resolved.isShell
      ? resolved.displayCommand
      : (resolved.targetLabel ? resolved.displayCommand : (d.arguments ? JSON.stringify(d.arguments) : ''));
    return {
      title: `${d.ok === false ? '失败：' : ''}${resolved.displayName}${titleTarget}${statSuffix}`,
      action: argsStr || resolved.displayName,
      fileChange: resolved.fileChange || null,
      summary: typeof d.output === 'string' ? d.output.slice(0, 160) : undefined,
    };
  }
  return { title: '运行记录', action: JSON.stringify(d) };
}

function parseDocPathLineRange(rawDocPath = '') {
  const docPath = String(rawDocPath || '');
  const lineMatch = docPath.match(/(?::|#L)(\d+)(?:-(?:L)?(\d+))?$/);
  const hlStart = lineMatch ? Number(lineMatch[1]) : null;
  const hlEnd = lineMatch ? Number(lineMatch[2] || lineMatch[1]) : null;
  const displayFile = docPath.replace(/(?::|#L)\d+(?:-(?:L)?\d+)?$/, '');
  const shortName = displayFile.split('/').pop() || displayFile || '文件';
  return {
    docPath,
    displayFile,
    shortName,
    hlStart,
    hlEnd,
    panelTitle: hlStart ? `预览 · ${shortName}:${hlStart}` : `预览 · ${shortName}`,
  };
}

/**
 * Pure evaluator for `UiPanelOpenTransitionChip` (`openPanel` / `closePanel`).
 */
function evaluatePanelOpenPlan(hotInput = {}, coldOverride = null) {
  const policyTable = coldOverride?.panelPolicyTable || UI_INSPECTOR_PANEL_POLICY_TABLE;
  const pageCfg = coldOverride?.pageConfig || UI_PROJECT_CENTER_PAGE_CONFIG_TABLE;
  const kind = String(hotInput.kind || '');
  const policy = policyTable[kind];
  if (!policy) {
    return { admitted: false, reason: 'unknown_panel_kind' };
  }

  const prevActivePanel = hotInput.prevActivePanel || null;
  const prevPolicy = prevActivePanel ? policyTable[prevActivePanel] : null;
  const isMainTab = Boolean(policy.isMainTab);
  const prevWasMainTab = Boolean(prevPolicy?.isMainTab);
  const isSideOverlayOnMainTab = Boolean(!isMainTab && prevWasMainTab);
  const isSameMainTab = Boolean(isMainTab && prevActivePanel === kind && hotInput.mainTabVisible);

  const stopLoops = {
    trace: Boolean(kind !== 'trace' && !isSameMainTab),
    browser: Boolean(kind !== 'browser' && !isSideOverlayOnMainTab && !isSameMainTab),
    autoDispatch: Boolean(kind !== 'bugs' && !isSideOverlayOnMainTab && !isSameMainTab),
  };

  if (policy.standaloneOverlay) {
    return {
      admitted: true,
      kind,
      standaloneOverlay: true,
      isMainTab,
      isSideOverlayOnMainTab,
      isSameMainTab,
      updateActivePanel: false,
      nextActivePanel: prevActivePanel,
      stopLoops: {
        trace: false,
        browser: false,
        autoDispatch: false,
      },
    };
  }

  const hasAgent = Boolean(hotInput.agentKey);
  if (policy.requiresAgent && !hasAgent) {
    return {
      admitted: false,
      kind,
      reason: 'agent_required',
      isMainTab,
      isSideOverlayOnMainTab,
      isSameMainTab,
      updateActivePanel: !isSideOverlayOnMainTab,
      nextActivePanel: isSideOverlayOnMainTab ? prevActivePanel : kind,
      stopLoops,
    };
  }

  const rawTaskIdArg = hotInput.taskId;
  const explicitTaskId = typeof rawTaskIdArg === 'string' && rawTaskIdArg ? rawTaskIdArg : null;
  const nextSelectedTaskId = explicitTaskId && !isSideOverlayOnMainTab
    ? explicitTaskId
    : (hotInput.selectedTaskId || null);
  const targetTaskId = explicitTaskId || nextSelectedTaskId || hotInput.firstTaskId || null;

  const activeNodeId = hotInput.activeNodeId || 'local';
  const projectId = hotInput.projectId || '';
  const rootTaskId = policy.trackRootTaskId ? (hotInput.projectCenterRootTaskId || '') : '';
  const scopeAgentPart = policy.requiresAgent ? (hotInput.agentKey || '') : '';
  const scopeKey = `${activeNodeId}::${projectId}::${scopeAgentPart}::${kind}::${rootTaskId}`;
  const scopeChanged = hotInput.renderedScopeKey !== scopeKey || hotInput.renderedPanelKind !== kind;

  const forceRefresh = Boolean(rawTaskIdArg && typeof rawTaskIdArg === 'object' && rawTaskIdArg.forceRefresh);
  const prefetchEnabled = Boolean(policy.prefetchAgentState && hasAgent);

  return {
    admitted: true,
    kind,
    standaloneOverlay: false,
    isMainTab,
    isSideOverlayOnMainTab,
    isSameMainTab,
    updateActivePanel: !isSideOverlayOnMainTab,
    nextActivePanel: isSideOverlayOnMainTab ? prevActivePanel : kind,
    nextSelectedTaskId,
    shouldWriteSelectedTaskId: Boolean(explicitTaskId && !isSideOverlayOnMainTab),
    targetTaskId,
    scopeKey,
    invalidateRenderedCache: scopeChanged,
    showLoadingPlaceholder: Boolean(scopeChanged && policy.showSyncPlaceholder),
    stopLoops,
    navGuardSpec: {
      projId: projectId || null,
      agentKey: hotInput.agentKey || null,
      activePanel: isSideOverlayOnMainTab ? prevActivePanel : kind,
      rootTaskId: hotInput.projectCenterRootTaskId || null,
    },
    navGuardCheckSpec: {
      checkEpoch: true,
      checkPanelEpoch: isMainTab,
      checkProject: true,
      checkAgent: Boolean(policy.requiresAgent),
      checkPanel: !isSideOverlayOnMainTab,
    },
    prefetchPlan: {
      enabled: prefetchEnabled,
      isBoard: Boolean(policy.isBoard),
      agentStateOpts: policy.agentStateOpts,
      boardProjectId: projectId || 'global',
      boardDoneLimit: pageCfg.boardDonePageLimit,
      forceRefresh,
    },
  };
}

function evaluatePanelClosePlan(hotInput = {}, coldOverride = null) {
  const policyTable = coldOverride?.panelPolicyTable || UI_INSPECTOR_PANEL_POLICY_TABLE;
  const activePolicy = hotInput.activePanel ? policyTable[hotInput.activePanel] : null;
  if (activePolicy?.isMainTab && hotInput.sidePanelVisible) {
    return {
      mode: 'hide_side_overlay_only',
      stopTrace: true,
      stopAutoDispatch: false,
      stopBrowser: false,
      clearActivePanel: false,
    };
  }
  return {
    mode: 'reset_to_session',
    stopTrace: true,
    stopAutoDispatch: true,
    stopBrowser: true,
    clearActivePanel: true,
  };
}

/**
 * Pure evaluator for `UiTicketsLedgerChip`.
 */
function evaluateTicketsLedgerPlan(hotInput = {}, coldOverride = null) {
  const cfg = coldOverride?.ticketConfig || UI_TICKET_LEDGER_CONFIG_TABLE;
  const kindLabels = coldOverride?.ticketKindLabels || UI_TICKET_KIND_LABEL_TABLE;
  const verdictBadges = coldOverride?.verdictBadges || UI_REVIEW_VERDICT_BADGE_TABLE;

  const isLoadMore = Boolean(hotInput.isLoadMore);
  const ticketScopeKey = `${hotInput.activeNodeId || 'local'}::${hotInput.agentKey || ''}`;
  const prevSlice = hotInput.prevSlice;
  const baseSlice = (isLoadMore && prevSlice && prevSlice.scopeKey === ticketScopeKey)
    ? { ...prevSlice, tickets: Array.isArray(prevSlice.tickets) ? [...prevSlice.tickets] : [] }
    : { scopeKey: ticketScopeKey, tickets: [], closedTicketsTotal: 0, closedLoaded: 0, ticketsHasMore: false };

  const isClosedTkt = (tk) => isTicketDone(tk) || isTicketFailed(tk);
  const incomingTickets = Array.isArray(hotInput.incomingTickets) ? hotInput.incomingTickets : [];

  if (hotInput.hasFetchedAgentState) {
    if (!isLoadMore) {
      baseSlice.tickets = [...incomingTickets];
    } else {
      const byTktId = new Map(baseSlice.tickets.map((t) => [t.ticketId, t]));
      for (const tk of incomingTickets) {
        if (tk?.ticketId) byTktId.set(tk.ticketId, tk);
      }
      baseSlice.tickets = Array.from(byTktId.values());
    }
    baseSlice.closedLoaded = baseSlice.tickets.filter(isClosedTkt).length;
    baseSlice.closedTicketsTotal = Number.isFinite(Number(hotInput.closedTicketsTotal))
      ? Number(hotInput.closedTicketsTotal)
      : baseSlice.closedLoaded;
    baseSlice.ticketsHasMore = Boolean(hotInput.ticketsHasMore) && baseSlice.closedLoaded < baseSlice.closedTicketsTotal;
  }

  const allTasks = Array.isArray(hotInput.allTasks) ? hotInput.allTasks : [];
  const projId = hotInput.projId || '';
  const isGlobalScope = hotInput.scopeType === 'global';
  const agentKey = hotInput.agentKey || '';

  const ticketTasks = sortNewestFirst(
    allTasks.filter(
      (t) => String(t?.title || '').startsWith('Ticket [')
        && (!projId || isGlobalScope || t.projectId === projId || t.agentKey === agentKey || t.creatorId === agentKey),
    ),
  );
  const structuredTickets = sortNewestFirst(baseSlice.tickets, (tk) => tk.updatedAt || tk.createdAt);
  const liveTaskByTicketId = new Map();
  for (const tk of ticketTasks) {
    if (tk.ticketId) liveTaskByTicketId.set(tk.ticketId, tk);
  }

  const ticketStatusFilter = hotInput.ticketStatusFilter || 'all';
  const isTicketActive = (tk) => !isTicketDone(tk) && !isTicketFailed(tk);
  const activeTicketCnt = structuredTickets.filter(isTicketActive).length;
  const doneTicketCnt = structuredTickets.filter((tk) => isTicketDone(tk)).length;
  const failedTicketCnt = structuredTickets.filter((tk) => isTicketFailed(tk)).length;

  const filteredStructuredTickets = structuredTickets.filter((tk) => {
    if (ticketStatusFilter === 'active') return isTicketActive(tk);
    if (ticketStatusFilter === 'done') return isTicketDone(tk);
    if (ticketStatusFilter === 'failed') return isTicketFailed(tk);
    return true;
  });

  const seenIds = new Set(structuredTickets.map((t) => t.ticketId).filter(Boolean));
  const unlinkedTicketTasks = ticketTasks.filter((tk) => !tk.ticketId || !seenIds.has(tk.ticketId));
  const totalTicketCount = Number.isFinite(Number(hotInput.ticketsTotal))
    ? (Number(hotInput.ticketsTotal) + unlinkedTicketTasks.length)
    : (structuredTickets.length + unlinkedTicketTasks.length);

  return {
    pageLimit: cfg.defaultPageLimit,
    reqOffset: isLoadMore && prevSlice && prevSlice.scopeKey === ticketScopeKey ? (prevSlice.closedLoaded || 0) : 0,
    slice: baseSlice,
    ticketStatusFilter,
    counts: {
      all: structuredTickets.length,
      active: activeTicketCnt,
      done: doneTicketCnt,
      failed: failedTicketCnt,
      totalTicketCount,
    },
    structuredTickets,
    filteredStructuredTickets,
    unlinkedTicketTasks,
    liveTaskByTicketId,
    resolveKindLabel: (rawKind) => kindLabels[String(rawKind || '').toLowerCase()] || (rawKind || ''),
    resolveVerdictBadge: (verdict) => {
      if (verdict === 'ok') return verdictBadges.ok;
      if (verdict === 'rejected') return verdictBadges.rejected;
      return { label: verdict || verdictBadges.fallback.label, style: verdictBadges.fallback.style };
    },
  };
}

function resolveBugSeverityCode(bug, severityCfg = UI_BUG_SEVERITY_RANK_TABLE) {
  const raw = String(bug?.severity || '').trim().toLowerCase();
  if (Object.prototype.hasOwnProperty.call(severityCfg.ranks, raw)) return raw;
  const upper = String(bug?.title || '').toUpperCase();
  const matched = Object.keys(severityCfg.ranks).find((lv) => upper.includes(`[${lv.toUpperCase()}]`));
  return matched || severityCfg.fallbackSeverity;
}

function normalizeBugAutomationPayload(raw = {}, coldOverride = null) {
  const bounds = coldOverride?.automationBounds || UI_BUG_AUTOMATION_BOUNDS_TABLE;
  const parseClamped = (val, fallback, min, max) => {
    const parsed = Number.parseInt(String(val ?? ''), 10);
    const num = Number.isFinite(parsed) ? parsed : fallback;
    return Math.max(min, Math.min(max, num));
  };
  const cooldownMin = parseClamped(
    raw.cooldownMinutes,
    bounds.cooldownDefaultMinutes,
    bounds.cooldownMinMinutes,
    bounds.cooldownMaxMinutes,
  );
  return {
    autoAuditEnabled: Boolean(raw.autoAuditEnabled),
    autoAuditBugThreshold: parseClamped(
      raw.autoAuditBugThreshold,
      raw.autoAuditBugThreshold === '0' || raw.autoAuditBugThreshold === 0 ? 0 : bounds.auditThresholdDefault,
      bounds.auditThresholdMin,
      bounds.auditThresholdMax,
    ),
    autoDispatchBugsEnabled: Boolean(raw.autoDispatchBugsEnabled),
    autoDispatchIdleThreshold: parseClamped(
      raw.autoDispatchIdleThreshold,
      bounds.dispatchThresholdDefault,
      bounds.dispatchThresholdMin,
      bounds.dispatchThresholdMax,
    ),
    autoDispatchCooldownSecs: cooldownMin * 60,
  };
}

function formatAutoDispatchCountdownText({
  nextEligibleMs = 0,
  nowMs = Date.now(),
  inProgress = 0,
  effectiveTarget = 10,
} = {}) {
  const next = Number(nextEligibleMs || 0);
  if (!next) return { expired: true, text: '' };
  const rem = Math.max(0, Math.ceil((next - Number(nowMs || 0)) / 1000));
  if (rem > 0) {
    const mm = String(Math.floor(rem / 60)).padStart(2, '0');
    const ss = String(rem % 60).padStart(2, '0');
    return {
      expired: false,
      remainingSecs: rem,
      text: `处理中 ${inProgress}/${effectiveTarget} · 冷却中 ${mm}:${ss}`,
    };
  }
  return {
    expired: true,
    remainingSecs: 0,
    text: `处理中 ${inProgress}/${effectiveTarget} · 即将补齐`,
  };
}

export function parseBugAutomationDetailToken(rawToken = '', fallbackProjectId = '') {
  const clean = String(rawToken || '').trim();
  if (!clean) return null;
  const sepIdx = clean.indexOf(':');
  const mode = (sepIdx > 0 ? clean.slice(0, sepIdx) : 'audit') === 'dispatch' ? 'dispatch' : 'audit';
  const projectId = sepIdx > 0 ? clean.slice(sepIdx + 1) : fallbackProjectId;
  return { mode, projectId, isAuditDetail: mode !== 'dispatch' };
}

/**
 * Pure evaluator for `UiBugsLedgerChip`.
 */
function evaluateBugsLedgerPlan(hotInput = {}, coldOverride = null) {
  const sevCfg = coldOverride?.severityTable || UI_BUG_SEVERITY_RANK_TABLE;
  const allLedgerBugs = Array.isArray(hotInput.allLedgerBugs) ? hotInput.allLedgerBugs : [];
  const allTasks = Array.isArray(hotInput.allTasks) ? hotInput.allTasks : [];
  const statusFilter = hotInput.statusFilter || 'open';
  const kindFilter = hotInput.kindFilter || '';
  const qVal = hotInput.qVal || '';
  const scopeProjId = hotInput.scopeProjId || '';
  const autoDispatchStatusMap = hotInput.autoDispatchStatusMap || {};
  const automationTargets = Array.isArray(hotInput.automationTargets) ? hotInput.automationTargets : [];

  const openCount = allLedgerBugs.filter((b) => !isBugClosed(b)).length;
  const pendingCount = allLedgerBugs.filter((b) => isBugPending(b)).length;
  const closedCount = allLedgerBugs.filter((b) => isBugClosed(b)).length;
  const bugCount = allLedgerBugs.filter((b) => b.kind === 'bug').length;
  const featCount = allLedgerBugs.filter((b) => b.kind === 'feature').length;

  const ledgerBugs = allLedgerBugs.filter((b) => {
    if (statusFilter === 'open') return !isBugClosed(b);
    if (statusFilter === 'pending') return isBugPending(b);
    if (statusFilter === 'closed') return isBugClosed(b);
    return true;
  });

  const validOpenIds = new Set(allLedgerBugs.filter((b) => !isBugClosed(b)).map((b) => b.bugId));
  const prevSelected = hotInput.selectedBugIds instanceof Set
    ? Array.from(hotInput.selectedBugIds)
    : (Array.isArray(hotInput.selectedBugIds) ? hotInput.selectedBugIds : []);
  const prunedSelectedBugIds = prevSelected.filter((id) => validOpenIds.has(id));

  const rankOf = (b) => {
    const code = resolveBugSeverityCode(b, sevCfg);
    return sevCfg.ranks[code] ?? sevCfg.fallbackRank;
  };
  const sortedLedgerBugs = [...ledgerBugs].sort(
    (a, b) => (rankOf(a) - rankOf(b)) || String(b?.updatedAt || '').localeCompare(String(a?.updatedAt || '')),
  );
  const dispatchableBugs = sortedLedgerBugs.filter((b) => isBugDispatchable(b));
  const topSelectCount = Math.min(sevCfg.defaultTopSelectCount, dispatchableBugs.length);

  const auditorTasks = allTasks.filter((t) => t && !t.archived && t.subagentRole === 'auditor');
  const items = sortedLedgerBugs.map((b) => {
    const closed = isBugClosed(b);
    const inProgress = isBugInProgress(b);
    const severity = resolveBugSeverityCode(b, sevCfg);
    const latestAudit = sortNewestFirst(
      auditorTasks.filter(
        (t) => (Array.isArray(t.bugIds) && t.bugIds.includes(b.bugId)) || String(t.title || '').includes(b.bugId),
      ),
    )[0] || null;
    const auditRunning = Boolean(latestAudit && isTaskActiveRun(latestAudit));
    const auditDone = Boolean(latestAudit && isTaskSucceeded(latestAudit));
    const auditSummary = String(latestAudit?.checkpoint?.summary || latestAudit?.resultSummary || '').trim();
    return {
      bug: b,
      isClosed: closed,
      isInProgress: inProgress,
      selectable: !closed && !inProgress,
      severity,
      latestAudit,
      auditRunning,
      auditDone,
      auditSummary,
    };
  });

  const nextBugSig = [
    scopeProjId,
    kindFilter,
    statusFilter,
    qVal,
    ...automationTargets.map((item) => {
      const p = item._ref || item;
      const st = autoDispatchStatusMap[p.id];
      return `${p.id}:${p.autoAuditEnabled ? 1 : 0}:${p.autoAuditBugThreshold ?? 2}:${p.autoDispatchBugsEnabled ? 1 : 0}:${p.autoDispatchIdleThreshold ?? 10}:${p.autoDispatchCooldownSecs ?? 300}:${st ? `${st.phase}:${st.inProgressCount}:${st.effectiveThreshold}:${Math.floor((st.cooldownRemainingSecs || 0) / 10)}` : ''}`;
    }),
    ...ledgerBugs.map((b) => `${b.bugId}:${b.status}:${(b.linkedTicketIds || []).join(',')}:${b.reopenCount || 0}`),
  ].join('\u001e');

  return {
    counts: {
      total: allLedgerBugs.length,
      open: openCount,
      pending: pendingCount,
      closed: closedCount,
      bug: bugCount,
      feature: featCount,
      dispatchable: dispatchableBugs.length,
    },
    prunedSelectedBugIds,
    sortedLedgerBugs,
    dispatchableBugs,
    topSelectCount,
    items,
    nextBugSig,
  };
}

/**
 * Pure evaluators for `UiProjectCenterDataChip`.
 */
export function buildProjectCenterCacheKey({
  activeNodeId = 'local',
  projectId = 'global',
  section = 'all',
  rootTaskId = null,
  viewerAgentKey = '',
} = {}) {
  return `${activeNodeId || 'local'}::${projectId || 'global'}::${section || 'all'}::${rootTaskId || ''}::${viewerAgentKey || ''}`;
}

function evaluateProjectCenterCacheDecision(hotInput = {}) {
  const pid = hotInput.projectId || 'global';
  const sec = hotInput.section || 'all';
  const historyOffset = Number(hotInput.historyOffset || 0);
  const doneOffset = Number(hotInput.doneOffset || 0);
  const isFirstPage = historyOffset === 0 && doneOffset === 0;
  const cacheKey = buildProjectCenterCacheKey({
    activeNodeId: hotInput.activeNodeId,
    projectId: pid,
    section: sec,
    rootTaskId: hotInput.rootTaskId,
    viewerAgentKey: hotInput.viewerAgentKey,
  });
  const hasCachedData = Boolean(hotInput.cachedData);
  const serveFromCache = Boolean(!hotInput.forceRefresh && !hotInput.isDirty && isFirstPage && hasCachedData);

  const queryOpts = {
    ...(sec ? { section: sec } : {}),
    ...(hotInput.rootTaskId ? { rootTaskId: hotInput.rootTaskId } : {}),
    ...(hotInput.viewerAgentKey ? { viewerAgentKey: hotInput.viewerAgentKey } : {}),
    ...(isFirstPage && hotInput.cachedData?.projectVersion ? { sinceVersion: hotInput.cachedData.projectVersion } : {}),
    ...(Number.isFinite(Number(hotInput.historyLimit)) ? { historyLimit: Number(hotInput.historyLimit) } : {}),
    ...(historyOffset > 0 ? { historyOffset } : {}),
    ...(Number.isFinite(Number(hotInput.doneLimit)) ? { doneLimit: Number(hotInput.doneLimit) } : {}),
    ...(doneOffset > 0 ? { doneOffset } : {}),
    ...(Number.isFinite(Number(hotInput.deliverablesLimit)) ? { deliverablesLimit: Number(hotInput.deliverablesLimit) } : {}),
  };

  return {
    projectId: pid,
    section: sec,
    cacheKey,
    isFirstPage,
    serveFromCache,
    commitCacheOnSuccess: isFirstPage,
    queryOpts: queryOpts,
  };
}

function mergeHistoricalGoalsPage(curCenter, nextCenter) {
  const curHist = Array.isArray(curCenter?.overview?.historicalGoals) ? curCenter.overview.historicalGoals : [];
  const nextHist = Array.isArray(nextCenter?.overview?.historicalGoals) ? nextCenter.overview.historicalGoals : [];
  const seen = new Set(curHist.map((g) => g?.rootTaskId).filter(Boolean));
  const mergedHist = [...curHist];
  for (const item of nextHist) {
    if (item?.rootTaskId && !seen.has(item.rootTaskId)) {
      seen.add(item.rootTaskId);
      mergedHist.push(item);
    }
  }
  return {
    ...(curCenter || nextCenter || {}),
    overview: {
      ...(curCenter?.overview || nextCenter?.overview || {}),
      historicalGoals: mergedHist,
      historicalGoalsTotal: Number(
        nextCenter?.overview?.historicalGoalsTotal
        ?? curCenter?.overview?.historicalGoalsTotal
        ?? mergedHist.length,
      ),
      historicalGoalsHasMore: Boolean(nextCenter?.overview?.historicalGoalsHasMore),
    },
  };
}

function mergeDoneBoardTasksPage(curCenter, nextCenter) {
  const curDone = Array.isArray(curCenter?.board?.columns?.done) ? curCenter.board.columns.done : [];
  const nextDone = Array.isArray(nextCenter?.board?.columns?.done) ? nextCenter.board.columns.done : [];
  const seen = new Set(curDone.map((t) => t?.taskId).filter(Boolean));
  const mergedDone = [...curDone];
  for (const item of nextDone) {
    if (item?.taskId && !seen.has(item.taskId)) {
      seen.add(item.taskId);
      mergedDone.push(item);
    }
  }
  return {
    ...(curCenter || nextCenter || {}),
    board: {
      ...(curCenter?.board || nextCenter?.board || {}),
      doneTotal: Number(nextCenter?.board?.doneTotal ?? curCenter?.board?.doneTotal ?? mergedDone.length),
      doneHasMore: Boolean(nextCenter?.board?.doneHasMore),
      columns: {
        ...(curCenter?.board?.columns || nextCenter?.board?.columns || {}),
        done: mergedDone,
      },
    },
  };
}

function evaluateCallchainGraphPlan({ targetTaskId = '', poolMap = new Map() } = {}) {
  const cur = poolMap.get(targetTaskId);
  if (!cur) return { found: false };

  const ancestors = [];
  const seenUp = new Set([cur.taskId]);
  let walk = cur;
  while (walk?.parentTaskId && poolMap.has(walk.parentTaskId) && !seenUp.has(walk.parentTaskId)) {
    const p = poolMap.get(walk.parentTaskId);
    ancestors.unshift(p);
    seenUp.add(p.taskId);
    walk = p;
  }
  const allList = Array.from(poolMap.values());
  const upDeps = (Array.isArray(cur.dependsOn) ? cur.dependsOn : []).map((id) => poolMap.get(id)).filter(Boolean);
  const downDeps = allList.filter((t) => Array.isArray(t.dependsOn) && t.dependsOn.includes(cur.taskId));
  const childrenByParent = new Map();
  for (const t of allList) {
    if (t?.parentTaskId) {
      const arr = childrenByParent.get(t.parentTaskId) || [];
      arr.push(t);
      childrenByParent.set(t.parentTaskId, arr);
    }
  }
  return {
    found: true,
    cur,
    allList,
    ancestors,
    upDeps,
    downDeps,
    childrenByParent,
    rootOriginAgent: (ancestors[0] || cur).creatorId || '',
  };
}

export function formatPatrolScheduleLabel(sched) {
  if (!sched) return '未配置';
  if (sched.kind === 'daily') {
    const days = Array.isArray(sched.weekdays) && sched.weekdays.length > 0
      ? `每周${sched.weekdays.map((d) => ['', '一', '二', '三', '四', '五', '六', '日'][d] || d).join('、')}`
      : '每天';
    return `${days} ${sched.timeOfDay || '09:00'} (${sched.timezone || 'Asia/Shanghai'})`;
  }
  const mins = Number(sched.intervalMinutes || 30);
  return mins >= 60 && mins % 60 === 0 ? `每 ${mins / 60} 小时` : `每 ${mins} 分钟`;
}

function evaluatePatrolPanelPlan({
  proj = null,
  agent = null,
  globalProjects = [],
  workspaces = [],
  browserTz = 'Asia/Shanghai',
} = {}, coldOverride = null) {
  const pageCfg = coldOverride?.pageConfig || UI_PROJECT_CENTER_PAGE_CONFIG_TABLE;
  const globalProj = (Array.isArray(globalProjects) ? globalProjects : [])[0] || null;
  const globalProjId = globalProj?.id || '';
  const ceoAgentKey = globalProj?.agents?.find((a) => a.role === 'ceo')?.key || globalProj?.agents?.[0]?.key || '';
  const projectId = proj?.id || globalProjId;
  const isGlobalProj = !projectId || Boolean(globalProjId && projectId === globalProjId);
  const projExplicitKey = proj?.agents?.find((a) => a.role === 'explicit' || a.role === 'ceo')?.key || agent?.key || ceoAgentKey;
  const defaultDeliverTarget = isGlobalProj ? ceoAgentKey : projExplicitKey;

  const tzChoices = Array.from(new Set([browserTz || 'Asia/Shanghai', ...pageCfg.patrolDefaultTimezones]));
  const deliverOptions = [];
  if (defaultDeliverTarget) {
    deliverOptions.push({
      key: defaultDeliverTarget,
      label: isGlobalProj ? `默认：全局 CEO (${defaultDeliverTarget})` : `默认：当前项目交互 Agent (${defaultDeliverTarget})`,
    });
  }
  if (ceoAgentKey && defaultDeliverTarget !== ceoAgentKey) {
    deliverOptions.push({ key: ceoAgentKey, label: `全局 CEO (${ceoAgentKey})` });
  }
  for (const ws of (Array.isArray(workspaces) ? workspaces : [])) {
    for (const wp of (ws.projects || [])) {
      const expKey = wp.agents?.find((a) => a.role === 'explicit')?.key || '';
      if (expKey && !deliverOptions.some((o) => o.key === expKey)) {
        deliverOptions.push({ key: expKey, label: `${ws.name} / ${wp.name} 交互 Agent (${expKey})` });
      }
    }
  }
  return {
    projectId,
    isGlobalProj,
    defaultDeliverTarget,
    tzChoices: tzChoices,
    deliverOptions: deliverOptions,
  };
}


function evaluateBugBatchSelectionState({ checkboxEntries = [], prevSelectedIds = [] } = {}) {
  const nextSet = new Set(Array.isArray(prevSelectedIds) ? prevSelectedIds : []);
  const entries = Array.isArray(checkboxEntries) ? checkboxEntries : [];
  const checkedIds = [];
  for (const entry of entries) {
    const bid = String(entry?.bugId || '').trim();
    if (!bid) continue;
    if (entry?.checked) {
      nextSet.add(bid);
      checkedIds.push(bid);
    } else {
      nextSet.delete(bid);
    }
  }
  const totalVisible = entries.length;
  const count = checkedIds.length;
  return {
    checkedIds: checkedIds,
    nextSelectedIds: Array.from(nextSet),
    countText: `已选 ${count} 项`,
    batchButtonDisabled: count === 0,
    batchButtonText: count > 0 ? `批量派发处理（${count} 项）` : '批量派发处理',
    selectAllChecked: totalVisible > 0 && count === totalVisible,
    selectAllIndeterminate: count > 0 && count < totalVisible,
  };
}

function evaluateInboxPanelPlan({
  agentKey = '',
  machine = '',
  globalProjects = [],
  workspaces = [],
  rawInbox = [],
} = {}) {
  const recipientAgents = [
    ...(Array.isArray(globalProjects) ? globalProjects : []).flatMap((p) =>
      (p.agents || []).map((a) => ({
        label: formatAgentAddress({ machine, projectName: p.name || p.id, agentName: a.name }),
        key: a.key,
      })),
    ),
    ...(Array.isArray(workspaces) ? workspaces : []).flatMap((w) =>
      (w.projects || []).flatMap((p) =>
        (p.agents || []).map((a) => ({
          label: formatAgentAddress({ machine, projectName: p.name || w.name || p.id, agentName: a.name }),
          key: a.key,
        })),
      ),
    ),
  ].filter((a) => a.key && a.key !== agentKey);

  const sorted = sortNewestFirst(
    (Array.isArray(rawInbox) ? rawInbox : []).filter((m) => m?.kind !== 'memory.pending_approval'),
    (m) => m.ts || m.data?.createdAt || m.data?.ts,
    (m) => m.seq || 0,
  );
  const items = sorted.map((m) => ({
    subject: m.data?.subject || (m.kind === 'patrol.tick' ? '周期巡检回执' : '消息'),
    timeLabel: formatTimelineTime(m.ts || m.data?.createdAt || m.data?.ts),
    fromKey: m.data?.from || m.data?.fromAgentKey || '',
    rawBody: m.data?.body || m.data?.prompt || '',
  }));
  return {
    recipientAgents: recipientAgents,
    items: items,
  };
}

function evaluateProjectScopeSelectionPlan({
  targetProjId = '',
  panelKind = 'overview',
  explicitAgentOverride = '',
  globalProjects = [],
  workspaces = [],
} = {}) {
  const pid = String(targetProjId || '').trim();
  if (!pid) return { admitted: false };
  const globals = Array.isArray(globalProjects) ? globalProjects : [];
  const allProjs = [
    ...globals,
    ...((Array.isArray(workspaces) ? workspaces : []).flatMap((w) => w.projects || [])),
  ];
  const targetProj = allProjs.find((p) => p.id === pid) || null;
  const scopeType = globals.some((p) => p.id === pid) ? 'global' : 'workspace';
  const explicitAgent = explicitAgentOverride
    || targetProj?.agents?.find((a) => a.role === 'explicit' || a.role === 'ceo')?.key
    || targetProj?.agents?.[0]?.key
    || null;
  const targetTab = panelKind || 'overview';
  return {
    admitted: true,
    targetTab,
    navPayload: {
      projId: pid,
      scopeType,
      ...(explicitAgent ? { agentKey: explicitAgent } : {}),
      panelKind: targetTab,
      mobilePane: 'center',
    },
  };
}

function shouldRefreshPanelOnSync(activePanel, coldOverride = null) {
  if (!activePanel) return false;
  const policyTable = coldOverride?.panelPolicyTable || UI_INSPECTOR_PANEL_POLICY_TABLE;
  const policy = policyTable[String(activePanel)];
  return Boolean(policy && !policy.standaloneOverlay);
}

// cold: &UiProjectionPolicyTable
export const UiPanelOpenTransitionChip = bindTypedChips('UiPanelOpenTransitionChip', 'ui_input', 'ui_output', [chip('ValidateUiPanelOpenTransitionChip', 'ui_input', 'ui_mid', 'Pure', 'evaluatePanelOpenPlan'), chip('ProjectUiPanelOpenTransitionChip', 'ui_mid', 'ui_output', 'Pure', 'evaluatePanelOpenPlan')], {
  id: 'UiPanelOpenTransitionChip',
  consumes: ['PanelOpenRequest', 'ActiveSelectionContext', 'RenderedScopeMetadata'],
  produces: ['PanelOpenExecutionPlan', 'PanelClosePlan', 'TraceEntrySemantic'],
  effect: 'Pure',
  tables: {
    UI_INSPECTOR_PANEL_POLICY_TABLE,
    UI_TRACE_KIND_SEMANTIC_TABLE,
  },
  evaluate: evaluatePanelOpenPlan,
  evaluateClose: evaluatePanelClosePlan,
  shouldRefreshOnSync: shouldRefreshPanelOnSync,
  evaluateTrace: evaluateTraceSemantic,
  parseDocRange: parseDocPathLineRange,});

// cold: &UiProjectionPolicyTable
export const UiTicketsLedgerChip = bindTypedChips('UiTicketsLedgerChip', 'ui_input', 'ui_output', [chip('ValidateUiTicketsLedgerChip', 'ui_input', 'ui_mid', 'Pure', 'evaluateTicketsLedgerPlan'), chip('ProjectUiTicketsLedgerChip', 'ui_mid', 'ui_output', 'Pure', 'evaluateTicketsLedgerPlan')], {
  id: 'UiTicketsLedgerChip',
  consumes: ['AgentTicketsSlicePage', 'TicketFilterSelection', 'AllTasksSnapshot'],
  produces: ['TicketsLedgerViewPlan'],
  effect: 'Pure',
  tables: {
    UI_TICKET_LEDGER_CONFIG_TABLE,
    UI_TICKET_KIND_LABEL_TABLE,
    UI_REVIEW_VERDICT_BADGE_TABLE,
  },
  evaluate: evaluateTicketsLedgerPlan,});

// cold: &UiProjectionPolicyTable
export const UiBugsLedgerChip = bindTypedChips('UiBugsLedgerChip', 'ui_input', 'ui_output', [chip('ValidateUiBugsLedgerChip', 'ui_input', 'ui_mid', 'Pure', 'evaluateBugsLedgerPlan'), chip('ProjectUiBugsLedgerChip', 'ui_mid', 'ui_output', 'Pure', 'evaluateBugsLedgerPlan')], {
  id: 'UiBugsLedgerChip',
  consumes: ['BugsLedgerSnapshot', 'AutoDispatchStatusMap', 'BugFilterSelection'],
  produces: ['BugsLedgerViewPlan', 'NormalizedBugAutomationPayload'],
  effect: 'Pure',
  tables: {
    UI_BUG_SEVERITY_RANK_TABLE,
    UI_BUG_AUTOMATION_BOUNDS_TABLE,
    BUG_AUTOMATION_GUIDE_TABLE,
  },
  evaluate: evaluateBugsLedgerPlan,
  evaluateBatchSelection: evaluateBugBatchSelectionState,
  normalizeAutomation: normalizeBugAutomationPayload,
  formatCountdown: formatAutoDispatchCountdownText,});

// cold: &UiProjectionPolicyTable
export const UiProjectCenterDataChip = bindTypedChips('UiProjectCenterDataChip', 'ui_input', 'ui_output', [chip('ValidateUiProjectCenterDataChip', 'ui_input', 'ui_mid', 'Pure', 'evaluateProjectCenterCacheDecision'), chip('ProjectUiProjectCenterDataChip', 'ui_mid', 'ui_output', 'Pure', 'evaluateProjectCenterCacheDecision')], {
  id: 'UiProjectCenterDataChip',
  consumes: ['ProjectCenterCacheState', 'PaginationCursor', 'WorkspaceTopology'],
  produces: ['ProjectCenterFetchPlan', 'MergedProjectCenterPage', 'CallchainGraphPlan', 'PatrolPanelPlan'],
  effect: 'Pure',
  tables: {
    UI_PROJECT_CENTER_PAGE_CONFIG_TABLE,
  },
  evaluate: evaluateProjectCenterCacheDecision,
  mergeHistoricalGoals: mergeHistoricalGoalsPage,
  mergeDoneBoardTasks: mergeDoneBoardTasksPage,
  evaluateCallchain: evaluateCallchainGraphPlan,
  evaluatePatrol: evaluatePatrolPanelPlan,
  evaluateInbox: evaluateInboxPanelPlan,
  evaluateProjectScope: evaluateProjectScopeSelectionPlan,});


export function partitionUrgentItemsPure(items = []) {
  const isHuman = (item) => {
    if (item?.handlerKind === 'human') return true;
    if (item?.handlerKind === 'agent') return false;
    const k = String(item?.urgentKind || item?.kind || '').trim().toLowerCase();
    return k === 'ask_user' || k === 'approval' || k === 'design_paused_for_human';
  };
  const indexed = items.map((item, idx) => ({ item, idx }));
  return {
    human: indexed.filter(({ item }) => isHuman(item)),
    internal: indexed.filter(({ item }) => !isHuman(item)),
  };
}

export function summarizeMemberRuntimeCountsPure(members = [], classifiers = {}) {
  const alive = classifiers.isAlive || (() => false);
  const healthy = classifiers.isHealthy || (() => false);
  const offline = classifiers.isOffline || (() => false);
  return {
    running: members.filter((m) => alive(m?.runtimeStatus)).length,
    healthyRest: members.filter((m) => healthy(m?.businessStatus, m?.runtimeStatus)).length,
    offline: members.filter((m) => offline(m?.runtimeStatus)).length,
  };
}
