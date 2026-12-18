import test from 'node:test';
import assert from 'node:assert/strict';

import {
  BUG_AUTOMATION_GUIDE_TABLE,
  UI_BUG_AUTOMATION_BOUNDS_TABLE,
  UI_BUG_SEVERITY_RANK_TABLE,
  UI_INSPECTOR_PANEL_POLICY_TABLE,
  UI_PROJECT_CENTER_PAGE_CONFIG_TABLE,
  UI_REVIEW_VERDICT_BADGE_TABLE,
  UI_TICKET_KIND_LABEL_TABLE,
  UI_TICKET_LEDGER_CONFIG_TABLE,
  UI_TRACE_KIND_SEMANTIC_TABLE,
  UiBugsLedgerChip,
  UiPanelOpenTransitionChip,
  UiProjectCenterDataChip,
  UiTicketsLedgerChip,
  formatPatrolScheduleLabel,
  parseBugAutomationDetailToken,
} from '../../docs/ui/operators/inspector-panel-chips.js';
import './hydrate-ui-schema.mjs';

test('UiPanelOpenTransitionChip: 17-panel admission, side-overlay loop preservation, scope-key invalidation, close modes, and doc/trace parsers', () => {
  const unknown = UiPanelOpenTransitionChip.evaluate({ kind: 'nonexistent' });
  assert.equal(unknown.admitted, false);
  assert.equal(unknown.reason, 'unknown_panel_kind');

  const blockedNoAgent = UiPanelOpenTransitionChip.evaluate({
    kind: 'bugs',
    prevActivePanel: 'overview',
    mainTabVisible: true,
    agentKey: '',
    projectId: 'proj-alpha',
  });
  assert.equal(blockedNoAgent.admitted, false);
  assert.equal(blockedNoAgent.reason, 'agent_required');
  assert.equal(blockedNoAgent.isMainTab, true);

  const boardOpen = UiPanelOpenTransitionChip.evaluate({
    kind: 'board',
    taskId: 'task-root-1',
    prevActivePanel: 'bugs',
    mainTabVisible: true,
    agentKey: 'agent-exp-alpha',
    projectId: 'proj-alpha',
    activeNodeId: 'node-1',
    projectCenterRootTaskId: 'root-9',
    renderedScopeKey: 'node-1::proj-alpha::agent-exp-alpha::bugs::',
    renderedPanelKind: 'bugs',
  });
  assert.equal(boardOpen.admitted, true);
  assert.equal(boardOpen.isMainTab, true);
  assert.equal(boardOpen.isSideOverlayOnMainTab, false);
  assert.equal(boardOpen.invalidateRenderedCache, true);
  assert.equal(boardOpen.showLoadingPlaceholder, true);
  assert.equal(boardOpen.scopeKey, 'node-1::proj-alpha::agent-exp-alpha::board::root-9');
  assert.deepEqual(boardOpen.stopLoops, { trace: true, browser: true, autoDispatch: true });
  assert.equal(boardOpen.prefetchPlan.enabled, true);
  assert.equal(boardOpen.prefetchPlan.isBoard, true);
  assert.equal(boardOpen.prefetchPlan.boardDoneLimit, 20);

  // Opening trace side overlay on top of active bugs main tab preserves activePanel='bugs' and autoDispatch ticker
  const traceOverlayOnBugs = UiPanelOpenTransitionChip.evaluate({
    kind: 'trace',
    taskId: 'task-42',
    prevActivePanel: 'bugs',
    mainTabVisible: true,
    agentKey: 'agent-exp-alpha',
    projectId: 'proj-alpha',
  });
  assert.equal(traceOverlayOnBugs.admitted, true);
  assert.equal(traceOverlayOnBugs.isSideOverlayOnMainTab, true);
  assert.equal(traceOverlayOnBugs.updateActivePanel, false);
  assert.equal(traceOverlayOnBugs.nextActivePanel, 'bugs');
  assert.equal(traceOverlayOnBugs.shouldWriteSelectedTaskId, false);
  assert.deepEqual(traceOverlayOnBugs.stopLoops, { trace: false, browser: false, autoDispatch: false });

  // Opening standalone overlay (doc / task_detail) from Session NEVER pollutes activePanel or stops loops
  const docInSession = UiPanelOpenTransitionChip.evaluate({
    kind: 'doc',
    taskId: { path: 'research/report.md', cwd: '/repo/demo' },
    prevActivePanel: null,
    mainTabVisible: false,
    agentKey: 'proj:explicit',
    projectId: 'proj',
  });
  assert.equal(docInSession.admitted, true);
  assert.equal(docInSession.standaloneOverlay, true);
  assert.equal(docInSession.updateActivePanel, false);
  assert.equal(docInSession.nextActivePanel, null);
  assert.deepEqual(docInSession.stopLoops, { trace: false, browser: false, autoDispatch: false });

  const detailInSession = UiPanelOpenTransitionChip.evaluate({
    kind: 'task_detail',
    taskId: 'task-99',
    prevActivePanel: null,
    mainTabVisible: false,
    agentKey: 'proj:explicit',
    projectId: 'proj',
  });
  assert.equal(detailInSession.updateActivePanel, false);
  assert.equal(detailInSession.nextActivePanel, null);

  assert.equal(UiPanelOpenTransitionChip.shouldRefreshOnSync(null), false);
  assert.equal(UiPanelOpenTransitionChip.shouldRefreshOnSync('doc'), false);
  assert.equal(UiPanelOpenTransitionChip.shouldRefreshOnSync('task_detail'), false);
  assert.equal(UiPanelOpenTransitionChip.shouldRefreshOnSync('overview'), true);
  assert.equal(UiPanelOpenTransitionChip.shouldRefreshOnSync('board'), true);

  // Closing side overlay while on a main tab only hides side overlay without resetting main tab
  const closeOverlayOnly = UiPanelOpenTransitionChip.evaluateClose({
    activePanel: 'bugs',
    sidePanelVisible: true,
  });
  assert.equal(closeOverlayOnly.mode, 'hide_side_overlay_only');
  assert.equal(closeOverlayOnly.clearActivePanel, false);
  assert.equal(closeOverlayOnly.stopAutoDispatch, false);

  const closeFull = UiPanelOpenTransitionChip.evaluateClose({
    activePanel: 'bugs',
    sidePanelVisible: false,
  });
  assert.equal(closeFull.mode, 'reset_to_session');
  assert.equal(closeFull.clearActivePanel, true);
  assert.equal(closeFull.stopAutoDispatch, true);

  const rangeA = UiPanelOpenTransitionChip.parseDocRange('crates/ha-runtime/src/bugs.rs:120-145');
  assert.equal(rangeA.displayFile, 'crates/ha-runtime/src/bugs.rs');
  assert.equal(rangeA.shortName, 'bugs.rs');
  assert.equal(rangeA.hlStart, 120);
  assert.equal(rangeA.hlEnd, 145);
  assert.equal(rangeA.panelTitle, '预览 · bugs.rs:120');

  const rangeB = UiPanelOpenTransitionChip.parseDocRange('docs/README.md#L18');
  assert.equal(rangeB.hlStart, 18);
  assert.equal(rangeB.hlEnd, 18);

  // Live module integration: parseTraceSemantic in inspector-panels.js delegates to UiPanelOpenTransitionChip
  const traceSem = UiPanelOpenTransitionChip.evaluateTrace({
    kind: 'model.request',
    data: { model: 'gemini-2.5-pro', messageCount: 7 },
  });
  assert.equal(traceSem.title, '发出模型请求');
  assert.match(traceSem.action, /gemini-2\.5-pro/);
});

test('UiTicketsLedgerChip: pagination merge, status counts, unlinked ticket reconciliation, and cold-table replacement proof', () => {
  const page1 = UiTicketsLedgerChip.evaluate({
    isLoadMore: false,
    activeNodeId: 'local',
    agentKey: 'agent-a',
    projId: 'proj-1',
    scopeType: 'workspace',
    hasFetchedAgentState: true,
    incomingTickets: [
      { ticketId: 'TKT-1', title: 'Active fix', status: 'in_progress', kind: 'bug', updatedAt: '2026-12-15T10:00:00Z' },
      { ticketId: 'TKT-2', title: 'Done work', status: 'resolved', kind: 'feature', updatedAt: '2026-12-15T09:00:00Z' },
    ],
    closedTicketsTotal: 3,
    ticketsHasMore: true,
    ticketsTotal: 4,
    allTasks: [
      { taskId: 'tk-1', ticketId: 'TKT-1', title: 'Ticket [TKT-1] Active fix', projectId: 'proj-1' },
      { taskId: 'tk-unlinked', title: 'Ticket [LEGACY-9] Unlinked task', projectId: 'proj-1', updatedAt: '2026-12-15T11:00:00Z' },
    ],
    ticketStatusFilter: 'active',
  });

  assert.equal(page1.pageLimit, 25);
  assert.equal(page1.counts.all, 2);
  assert.equal(page1.counts.active, 1);
  assert.equal(page1.counts.done, 1);
  assert.equal(page1.counts.totalTicketCount, 5); // 4 ticketsTotal + 1 unlinked
  assert.equal(page1.filteredStructuredTickets.length, 1);
  assert.equal(page1.filteredStructuredTickets[0].ticketId, 'TKT-1');
  assert.equal(page1.unlinkedTicketTasks.length, 1);
  assert.equal(page1.slice.closedLoaded, 1);
  assert.equal(page1.slice.ticketsHasMore, true);
  assert.equal(page1.resolveKindLabel('bug'), 'Bug 修复');
  assert.equal(page1.resolveVerdictBadge('ok').label, UI_REVIEW_VERDICT_BADGE_TABLE.ok.label);

  // Load more appends and deduplicates by ticketId, and flips ticketsHasMore=false once closedLoaded === closedTicketsTotal
  const page2 = UiTicketsLedgerChip.evaluate({
    isLoadMore: true,
    activeNodeId: 'local',
    agentKey: 'agent-a',
    projId: 'proj-1',
    scopeType: 'workspace',
    prevSlice: page1.slice,
    hasFetchedAgentState: true,
    incomingTickets: [
      { ticketId: 'TKT-2', title: 'Done work', status: 'resolved', updatedAt: '2026-12-15T09:00:00Z' },
      { ticketId: 'TKT-3', title: 'Rejected item', status: 'rejected', updatedAt: '2026-12-15T08:00:00Z' },
      { ticketId: 'TKT-4', title: 'Resolved older', status: 'resolved', updatedAt: '2026-12-15T07:00:00Z' },
    ],
    closedTicketsTotal: 3,
    ticketsHasMore: true,
    ticketStatusFilter: 'all',
  });
  assert.equal(page2.reqOffset, 1);
  assert.equal(page2.counts.all, 4);
  assert.equal(page2.counts.done, 3); // TKT-2, TKT-4 resolved + TKT-3 rejected (done && failed)
  assert.equal(page2.counts.failed, 1);
  assert.equal(page2.slice.closedLoaded, 3);
  assert.equal(page2.slice.ticketsHasMore, false);

  // Cold-table replacement control proof: custom page limit & custom kind label map steer output without code edits
  const customPlan = UiTicketsLedgerChip.evaluate(
    { isLoadMore: false, activeNodeId: 'local', agentKey: 'agent-a', hasFetchedAgentState: false },
    {
      ticketConfig: Object.freeze({ ...UI_TICKET_LEDGER_CONFIG_TABLE, defaultPageLimit: 10 }),
      ticketKindLabels: Object.freeze({ ...UI_TICKET_KIND_LABEL_TABLE, bug: 'Custom Defect' }),
    },
  );
  assert.equal(customPlan.pageLimit, 10);
  assert.equal(customPlan.resolveKindLabel('bug'), 'Custom Defect');
});

test('UiBugsLedgerChip: severity ranking, stale selection pruning, batch UI state, automation bounds, and cold-table replacement proof', () => {
  const bugs = [
    {
      bugId: 'BUG-P2',
      kind: 'bug',
      severity: 'p2',
      status: 'open',
      title: 'Medium issue',
      availableOperations: [{ op: 'dispatch_ticket', enabled: true }, { op: 'close', enabled: true }],
      updatedAt: '2026-12-15T12:00:00Z',
    },
    {
      bugId: 'BUG-P0',
      kind: 'bug',
      title: '[P0] Critical crash',
      status: 'reopened',
      reopenCount: 2,
      availableOperations: [{ op: 'dispatch_ticket', enabled: true }, { op: 'close', enabled: true }],
      updatedAt: '2026-12-15T10:00:00Z',
    },
    {
      bugId: 'FEAT-P1',
      kind: 'feature',
      severity: 'p1',
      status: 'open',
      title: 'High priority feature',
      availableOperations: [{ op: 'dispatch_ticket', enabled: true }, { op: 'close', enabled: true }],
      updatedAt: '2026-12-15T11:00:00Z',
    },
    {
      bugId: 'BUG-CLOSED',
      kind: 'bug',
      severity: 'p0',
      status: 'closed',
      title: 'Already fixed',
      availableOperations: [{ op: 'reopen', enabled: true }, { op: 'audit', enabled: true }],
      updatedAt: '2026-12-15T13:00:00Z',
    },
  ];

  const defaultPlan = UiBugsLedgerChip.evaluate({
    allLedgerBugs: bugs,
    allTasks: [
      {
        taskId: 'audit-1',
        subagentRole: 'auditor',
        status: 'succeeded',
        bugIds: ['BUG-P0'],
        resultSummary: 'Verified repro & root cause',
        updatedAt: '2026-12-15T12:30:00Z',
      },
    ],
    statusFilter: 'open',
    selectedBugIds: new Set(['BUG-P0', 'BUG-CLOSED']),
  });

  assert.deepEqual(
    defaultPlan.sortedLedgerBugs.map((b) => b.bugId),
    ['BUG-P0', 'FEAT-P1', 'BUG-P2'],
  );
  assert.deepEqual(defaultPlan.prunedSelectedBugIds, ['BUG-P0']);
  assert.equal(defaultPlan.counts.open, 3);
  assert.equal(defaultPlan.counts.closed, 1);
  assert.equal(defaultPlan.topSelectCount, 3);
  assert.equal(defaultPlan.items[0].auditDone, true);
  assert.equal(defaultPlan.items[0].auditSummary, 'Verified repro & root cause');

  // Cold-table replacement control proof: reversing severity priority and capping defaultTopSelectCount to 2
  const invertedPlan = UiBugsLedgerChip.evaluate(
    { allLedgerBugs: bugs, statusFilter: 'open' },
    {
      severityTable: Object.freeze({
        ranks: Object.freeze({ p3: 0, p2: 1, p1: 2, p0: 3 }),
        fallbackSeverity: 'p2',
        fallbackRank: 4,
        defaultTopSelectCount: 2,
      }),
    },
  );
  assert.deepEqual(
    invertedPlan.sortedLedgerBugs.map((b) => b.bugId),
    ['BUG-P2', 'FEAT-P1', 'BUG-P0'],
  );
  assert.equal(invertedPlan.topSelectCount, 2);

  // Batch checkbox selection state
  const batchSel = UiBugsLedgerChip.evaluateBatchSelection({
    checkboxEntries: [
      { bugId: 'BUG-P0', checked: true },
      { bugId: 'FEAT-P1', checked: false },
    ],
    prevSelectedIds: ['FEAT-P1', 'OTHER-OPEN'],
  });
  assert.deepEqual(batchSel.checkedIds, ['BUG-P0']);
  assert.deepEqual(batchSel.nextSelectedIds, ['OTHER-OPEN', 'BUG-P0']);
  assert.equal(batchSel.batchButtonDisabled, false);
  assert.equal(batchSel.selectAllChecked, false);
  assert.equal(batchSel.selectAllIndeterminate, true);

  // Automation payload clamping & countdown formatting
  const clamped = UiBugsLedgerChip.normalizeAutomation({
    autoAuditEnabled: true,
    autoAuditBugThreshold: '999',
    autoDispatchBugsEnabled: true,
    autoDispatchIdleThreshold: '-3',
    cooldownMinutes: '120',
  });
  assert.deepEqual(clamped, {
    autoAuditEnabled: true,
    autoAuditBugThreshold: 100,
    autoDispatchBugsEnabled: true,
    autoDispatchIdleThreshold: 1,
    autoDispatchCooldownSecs: 3600,
  });

  const cdActive = UiBugsLedgerChip.formatCountdown({
    nextEligibleMs: 100_000 + 125_000,
    nowMs: 100_000,
    inProgress: 4,
    effectiveTarget: 10,
  });
  assert.equal(cdActive.expired, false);
  assert.equal(cdActive.text, '处理中 4/10 · 冷却中 02:05');

  assert.deepEqual(parseBugAutomationDetailToken('dispatch:proj-x'), {
    mode: 'dispatch',
    projectId: 'proj-x',
    isAuditDetail: false,
  });
});

test('UiProjectCenterDataChip: cache hit/miss fencing, page deduplication mergers, callchain DAG, patrol, inbox, and scope selection', () => {
  const hit = UiProjectCenterDataChip.evaluate({
    activeNodeId: 'local',
    projectId: 'proj-a',
    section: 'overview',
    forceRefresh: false,
    isDirty: false,
    cachedData: { projectVersion: 17, overview: {} },
  });
  assert.equal(hit.serveFromCache, true);
  assert.equal(hit.queryOpts.sinceVersion, 17);

  const dirtyMiss = UiProjectCenterDataChip.evaluate({
    activeNodeId: 'local',
    projectId: 'proj-a',
    section: 'overview',
    forceRefresh: false,
    isDirty: true,
    cachedData: { projectVersion: 17, overview: {} },
  });
  assert.equal(dirtyMiss.serveFromCache, false);
  assert.equal(dirtyMiss.commitCacheOnSuccess, true);

  const mergedGoals = UiProjectCenterDataChip.mergeHistoricalGoals(
    { overview: { historicalGoals: [{ rootTaskId: 'g-1' }, { rootTaskId: 'g-2' }] } },
    { overview: { historicalGoals: [{ rootTaskId: 'g-2' }, { rootTaskId: 'g-3' }], historicalGoalsTotal: 5, historicalGoalsHasMore: true } },
  );
  assert.deepEqual(mergedGoals.overview.historicalGoals.map((g) => g.rootTaskId), ['g-1', 'g-2', 'g-3']);
  assert.equal(mergedGoals.overview.historicalGoalsHasMore, true);

  const mergedDone = UiProjectCenterDataChip.mergeDoneBoardTasks(
    { board: { columns: { done: [{ taskId: 'd-1' }] } } },
    { board: { doneTotal: 2, doneHasMore: false, columns: { done: [{ taskId: 'd-1' }, { taskId: 'd-2' }] } } },
  );
  assert.deepEqual(mergedDone.board.columns.done.map((t) => t.taskId), ['d-1', 'd-2']);

  const pool = new Map([
    ['t-root', { taskId: 't-root', creatorId: 'ceo-main' }],
    ['t-dep', { taskId: 't-dep' }],
    ['t-cur', { taskId: 't-cur', parentTaskId: 't-root', dependsOn: ['t-dep'] }],
    ['t-child', { taskId: 't-child', parentTaskId: 't-cur' }],
    ['t-down', { taskId: 't-down', dependsOn: ['t-cur'] }],
  ]);
  const graph = UiProjectCenterDataChip.evaluateCallchain({ targetTaskId: 't-cur', poolMap: pool });
  assert.equal(graph.found, true);
  assert.deepEqual(graph.ancestors.map((a) => a.taskId), ['t-root']);
  assert.deepEqual(graph.upDeps.map((d) => d.taskId), ['t-dep']);
  assert.deepEqual(graph.downDeps.map((d) => d.taskId), ['t-down']);
  assert.deepEqual(graph.childrenByParent.get('t-cur').map((c) => c.taskId), ['t-child']);
  assert.equal(graph.rootOriginAgent, 'ceo-main');

  assert.equal(formatPatrolScheduleLabel({ kind: 'interval', intervalMinutes: 120 }), '每 2 小时');
  assert.equal(formatPatrolScheduleLabel({ kind: 'daily', weekdays: [1, 3], timeOfDay: '08:30', timezone: 'UTC' }), '每周一、三 08:30 (UTC)');

  const inboxPlan = UiProjectCenterDataChip.evaluateInbox({
    agentKey: 'agent-self',
    machine: 'MacStudio',
    globalProjects: [{ id: 'global', name: 'Global', agents: [{ key: 'agent-ceo', name: 'CEO' }] }],
    workspaces: [{ name: 'WS', projects: [{ id: 'p1', name: 'Alpha', agents: [{ key: 'agent-self', name: 'Self' }, { key: 'agent-peer', name: 'Peer' }] }] }],
    rawInbox: [
      { seq: 1, kind: 'memory.pending_approval', ts: '2026-12-15T10:00:00Z' },
      { seq: 2, kind: 'patrol.tick', ts: '2026-12-15T11:00:00Z', data: { body: 'All healthy' } },
    ],
  });
  assert.deepEqual(inboxPlan.recipientAgents.map((a) => a.key), ['agent-ceo', 'agent-peer']);
  assert.equal(inboxPlan.items.length, 1);
  assert.equal(inboxPlan.items[0].subject, '周期巡检回执');

  const scopePlan = UiProjectCenterDataChip.evaluateProjectScope({
    targetProjId: 'p1',
    panelKind: 'board',
    globalProjects: [{ id: 'global', agents: [{ key: 'agent-ceo', role: 'ceo' }] }],
    workspaces: [{ projects: [{ id: 'p1', agents: [{ key: 'agent-imp', role: 'implicit' }, { key: 'agent-exp', role: 'explicit' }] }] }],
  });
  assert.equal(scopePlan.admitted, true);
  assert.deepEqual(scopePlan.navPayload, {
    projId: 'p1',
    scopeType: 'workspace',
    agentKey: 'agent-exp',
    panelKind: 'board',
    mobilePane: 'center',
  });
});
