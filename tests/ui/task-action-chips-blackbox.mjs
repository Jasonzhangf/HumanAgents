import test from 'node:test';
import assert from 'node:assert/strict';

import {
  UI_BOARD_BATCH_TOKEN_PREFIX_TABLE,
  UI_POPOVER_LAYOUT_CONFIG_TABLE,
  UI_SESSION_CARD_CLICK_POLICY_TABLE,
  UI_SIMPLE_TASK_OP_SPEC_TABLE,
  UI_WAITING_ANSWER_ROUTE_TABLE,
  UiOverlayAndPopoverChip,
  UiSessionCardFocusAndBatchChip,
  UiWaitingAnswerRouteChip,
} from '../../docs/ui/operators/task-action-chips.js';

test('UiWaitingAnswerRouteChip: multi-choice assembly, option toggle glyphs, Explicit/CEO target routing, and cold-table replacement proof', () => {
  const emptyMulti = UiWaitingAnswerRouteChip.evaluate({
    taskId: 't-ask-1',
    rawInput: '   ',
    isMulti: true,
    multiSelected: [],
  });
  assert.equal(emptyMulti.shouldSubmit, false);
  assert.equal(emptyMulti.focusInput, true);

  const multiPlan = UiWaitingAnswerRouteChip.evaluate({
    taskId: 't-ask-1',
    rawInput: '补充备注',
    isMulti: true,
    multiSelected: ['方案 A', '方案 B'],
    askedBy: 'worker-imp',
    proxyAgent: 'leader-exp',
    currentAgentKey: 'worker-imp',
    creatorId: 'boss-ceo',
    roleByAgentKey: {
      'worker-imp': 'implicit',
      'leader-exp': 'explicit',
      'boss-ceo': 'ceo',
    },
  });
  assert.equal(multiPlan.shouldSubmit, true);
  assert.equal(multiPlan.clearMultiSelection, true);
  assert.equal(multiPlan.targetAgentKey, 'leader-exp');
  assert.equal(multiPlan.input, '已选择：\n- 方案 A\n- 方案 B\n- 补充备注');

  // Fallback to projectRoleAgents when viewing an implicit worker directly with no explicit/ceo in candidate chain
  const fallbackPlan = UiWaitingAnswerRouteChip.evaluate({
    taskId: 't-ask-2',
    rawInput: '确认继续',
    isMulti: false,
    askedBy: 'worker-imp',
    currentAgentKey: 'worker-imp',
    roleByAgentKey: { 'worker-imp': 'implicit' },
    projectRoleAgents: { explicit: 'proj-leader-exp', ceo: 'global-boss' },
  });
  assert.equal(fallbackPlan.targetAgentKey, 'proj-leader-exp');

  // Option toggle view plan
  const toggleOn = UiWaitingAnswerRouteChip.evaluateOptionToggle({
    currentSelected: ['选项 1'],
    optionLabel: '选项 2',
  });
  assert.deepEqual(toggleOn.nextSelected, ['选项 1', '选项 2']);
  assert.equal(toggleOn.isSelected, true);
  assert.equal(toggleOn.checkGlyph, '☑');
  assert.equal(toggleOn.arrowGlyph, '✓');
  assert.equal(toggleOn.submitButtonText, '提交已选 (2)');

  const toggleOff = UiWaitingAnswerRouteChip.evaluateOptionToggle({
    currentSelected: toggleOn.nextSelected,
    optionLabel: '选项 1',
  });
  assert.deepEqual(toggleOff.nextSelected, ['选项 2']);
  assert.equal(toggleOff.isSelected, false);
  assert.equal(toggleOff.checkGlyph, '☐');
  assert.equal(toggleOff.submitButtonText, '提交已选 (1)');

  // Cold-table replacement control proof: restrict preferredCandidateRoles strictly to ['ceo'] and customize header/label
  const customWaitingTable = Object.freeze({
    preferredCandidateRoles: Object.freeze(['ceo']),
    fallbackProjectRoles: Object.freeze(['ceo']),
    multiHeaderLine: 'Selected:',
    multiBulletPrefix: '* ',
    submitButtonBaseLabel: 'Confirm',
  });
  const overridden = UiWaitingAnswerRouteChip.evaluate(
    {
      taskId: 't-ask-1',
      rawInput: '',
      isMulti: true,
      multiSelected: ['Alpha', 'Beta'],
      proxyAgent: 'leader-exp',
      creatorId: 'boss-ceo',
      roleByAgentKey: { 'leader-exp': 'explicit', 'boss-ceo': 'ceo' },
    },
    { waitingRouteTable: customWaitingTable },
  );
  assert.equal(overridden.targetAgentKey, 'boss-ceo');
  assert.equal(overridden.input, 'Selected:\n* Alpha\n* Beta');

  const overriddenToggle = UiWaitingAnswerRouteChip.evaluateOptionToggle(
    { currentSelected: [], optionLabel: 'Alpha' },
    { waitingRouteTable: customWaitingTable },
  );
  assert.equal(overriddenToggle.submitButtonText, 'Confirm (1)');
});

test('UiOverlayAndPopoverChip: popover viewport clamping, URI diff payload parsing, cyclic lightbox, exclusive top-dock/pills, Escape priority, and cold-table replacement proof', () => {
  // Sufficient room above -> placement='above'
  const above = UiOverlayAndPopoverChip.evaluate({
    viewportWidth: 1200,
    viewportHeight: 800,
    anchorLeft: 900,
    anchorTop: 400,
    anchorBottom: 430,
    popoverWidth: 500,
    popoverHeight: 200,
  });
  assert.equal(above.placement, 'above');
  assert.equal(above.leftPx, 690); // clamped to 1200 - 10 - 500
  assert.equal(above.topPx, 192); // 400 - 200 - 8

  // Near top edge -> flips to 'below'
  const below = UiOverlayAndPopoverChip.evaluate({
    viewportWidth: 1200,
    viewportHeight: 800,
    anchorLeft: 4,
    anchorTop: 30,
    anchorBottom: 56,
    popoverWidth: 400,
    popoverHeight: 220,
  });
  assert.equal(below.placement, 'below');
  assert.equal(below.leftPx, 10);
  assert.equal(below.topPx, 64);

  // Cold-table replacement control proof on popover margin & vertical gap
  const customPopover = UiOverlayAndPopoverChip.evaluate(
    {
      viewportWidth: 1200,
      viewportHeight: 800,
      anchorLeft: 4,
      anchorTop: 30,
      anchorBottom: 56,
      popoverWidth: 400,
      popoverHeight: 220,
    },
    {
      popoverConfig: Object.freeze({
        ...UI_POPOVER_LAYOUT_CONFIG_TABLE,
        marginPx: 36,
        verticalGapPx: 14,
        hideDelayMs: 400,
      }),
    },
  );
  assert.equal(customPopover.leftPx, 36);
  assert.equal(customPopover.topPx, 70);
  assert.equal(customPopover.hideDelayMs, 400);

  // Encoded diff attributes
  const encodedFiles = encodeURIComponent(JSON.stringify([{ path: 'a.js', diff: '+1' }]));
  assert.deepEqual(
    UiOverlayAndPopoverChip.parseCardFiles({ changesPayloadAttr: encodedFiles }),
    [{ path: 'a.js', diff: '+1' }],
  );
  assert.equal(UiOverlayAndPopoverChip.decodePayload('%E0%A4%A'), null);

  // Lightbox cyclic stepping & zoom reset
  const lbWrapPrev = UiOverlayAndPopoverChip.evaluateLightbox({
    gallery: [{ src: '/1.png', name: 'One' }, { src: '/2.png', name: 'Two' }, { src: '/3.png', name: 'Three' }],
    currentIndex: 0,
    delta: -1,
    zoomed: true,
  });
  assert.equal(lbWrapPrev.valid, true);
  assert.equal(lbWrapPrev.index, 2);
  assert.equal(lbWrapPrev.zoomed, false);
  assert.equal(lbWrapPrev.countLabel, '3 / 3');
  assert.equal(lbWrapPrev.zoomButtonLabel, '原图大小');

  // Top-dock & pill exclusivity + Escape dismiss priority
  const pillOpen = UiOverlayAndPopoverChip.evaluateTopDockPill({
    action: 'toggle_pill_task',
    taskId: 't-9',
    openTopDockTab: null,
    taskPillBarExpanded: false,
    openPillTaskId: null,
  });
  assert.equal(pillOpen.exclusivePanel, 'pillPopover');
  assert.equal(pillOpen.taskPillBarExpanded, true);
  assert.equal(pillOpen.openPillTaskId, 't-9');

  const outsideClose = UiOverlayAndPopoverChip.evaluateTopDockPill({
    action: 'outside_pill_click',
    insidePillBar: false,
    openTopDockTab: 'files',
    taskPillBarExpanded: true,
    openPillTaskId: 't-9',
  });
  assert.equal(outsideClose.changed, true);
  assert.equal(outsideClose.openTopDockTab, null);
  assert.equal(outsideClose.openPillTaskId, null);

  const escWithLightbox = UiOverlayAndPopoverChip.evaluateEscape({
    lightboxOpen: true,
    openPillTaskId: 't-9',
  });
  assert.equal(escWithLightbox.mode, 'close_lightbox_only');
  assert.equal(escWithLightbox.closeModals, false);

  const escNormal = UiOverlayAndPopoverChip.evaluateEscape({
    lightboxOpen: false,
    openPillTaskId: 't-9',
  });
  assert.equal(escNormal.mode, 'dismiss_overlays_and_modals');
  assert.equal(escNormal.closePillOverlays, true);
  assert.equal(escNormal.closeModals, true);
});

test('UiSessionCardFocusAndBatchChip: batch review tokens, 6-row card click precedence, rerun banner, nav payloads, and cold-table replacement proof', () => {
  const batch = UiSessionCardFocusAndBatchChip.evaluateBatchTokens([
    'task:t-101',
    'ticket:TKT-88',
    'task:t-102',
    '',
  ]);
  assert.equal(batch.empty, false);
  assert.equal(batch.totalCount, 3);
  assert.deepEqual(batch.taskIds, ['t-101', 't-102']);
  assert.deepEqual(batch.ticketIds, ['TKT-88']);

  // Cold-table replacement control proof on batch token prefixes
  const customBatch = UiSessionCardFocusAndBatchChip.evaluateBatchTokens(
    ['job#alpha', 'tkt#beta'],
    { batchPrefixes: Object.freeze({ taskPrefix: 'job#', ticketPrefix: 'tkt#' }) },
  );
  assert.deepEqual(customBatch.taskIds, ['alpha']);
  assert.deepEqual(customBatch.ticketIds, ['beta']);

  const summary = UiSessionCardFocusAndBatchChip.formatBatchSummary({
    bugAnchored: [{ bugId: 'BUG-1', title: 'Race fix' }],
    unlinkedTasks: [{ title: 'Refactor utils' }],
    failedCount: 1,
    ticketTotal: 2,
    ticketFulfilled: 2,
  });
  assert.match(summary, /BUG-1（Race fix）/);
  assert.match(summary, /「Refactor utils」/);
  assert.match(summary, /失败 1 项/);
  assert.match(summary, /2\/2 项/);

  // 6-row session card click precedence
  assert.equal(
    UiSessionCardFocusAndBatchChip.evaluate({ isInteractiveControl: true, subtaskId: 'sub-1' }).decision,
    'ignore',
  );
  assert.equal(
    UiSessionCardFocusAndBatchChip.evaluate({ isInteractiveControl: false, subtaskId: 'sub-1' }).decision,
    'navigate_subtask',
  );
  assert.equal(
    UiSessionCardFocusAndBatchChip.evaluate({ isSummaryElement: true }).decision,
    'native_summary',
  );
  const drillImplicit = UiSessionCardFocusAndBatchChip.evaluate({
    hasFocusHolder: true,
    clickedTaskId: 't-worker-1',
    inTaskHead: true,
    clickedTaskAgentKey: 'agent-worker',
    clickedTaskAgentRole: 'implicit',
    clickedTaskProjId: 'proj-alpha',
    currentAgentKey: 'agent-leader',
    activeNodeId: 'remote-node-2',
  });
  assert.equal(drillImplicit.decision, 'enter_implicit_session');
  assert.deepEqual(drillImplicit.navPayload, {
    agentKey: 'agent-worker',
    projId: 'proj-alpha',
    taskId: 't-worker-1',
    keepRemoteNode: true,
  });

  const lockDebug = UiSessionCardFocusAndBatchChip.evaluate({
    hasFocusHolder: true,
    clickedTaskId: 't-exp-1',
    clickedUserSeq: 14,
    clickedReqId: 'req-14',
    inTaskHead: false,
  });
  assert.equal(lockDebug.decision, 'lock_debug_selection');
  assert.equal(lockDebug.debugSummaryText, 'Debug · 已锁定请求 #14 (t-exp-1)');
  assert.equal(lockDebug.statePatch.selectedUserSeq, 14);
  assert.equal(lockDebug.statePatch.debugSelectedTaskId, 't-exp-1');
  assert.equal('selectedTaskId' in lockDebug.statePatch, false);

  // Rerun banner, composer target ref, and audit/agent drill navigation
  const rerun = UiSessionCardFocusAndBatchChip.evaluateRerun({
    seq: 9,
    message: { data: { content: '重试构建', images: ['/img/a.png', '/img/b.png'] } },
    currentAgentKey: 'agent-leader',
  });
  assert.equal(rerun.admitted, true);
  assert.equal(rerun.rerunImages.length, 2);
  assert.match(rerun.bannerText, /附带 2 张原图/);

  const compRef = UiSessionCardFocusAndBatchChip.buildComposerRef({
    mode: 'instruct',
    taskId: 't-live-7',
  });
  assert.equal(compRef.mode, 'instruct');
  assert.equal(compRef.rootTaskId, 't-live-7');
  assert.equal(compRef.title, 't-live-7');

  const auditNav = UiSessionCardFocusAndBatchChip.evaluateAuditNav({
    createdTask: { taskId: 't-aud-1', agentKey: 'auditor-1', projectId: 'proj-alpha' },
    activeNodeId: '',
  });
  assert.equal(auditNav.shouldNavigate, true);
  assert.equal(auditNav.payload.scopeType, 'workspace');

  const agentDrill = UiSessionCardFocusAndBatchChip.evaluateAgentDrillNav({
    targetAgentKey: 'global-hub:boss',
    globalProjectIds: ['global-hub'],
    activeNodeId: 'node-x',
  });
  assert.equal(agentDrill.shouldNavigate, true);
  assert.equal(agentDrill.payload.projId, 'global-hub');
  assert.equal(agentDrill.payload.scopeType, 'global');
  assert.equal(agentDrill.payload.keepRemoteNode, true);
});

test('UiWaitingAnswerRouteChip: TechMaster isolated direct session routing and non-hijack guard', () => {
  // 1) Direct TechMaster waiting task routes reply back to tech_master (not project explicit)
  const tmDirect = UiWaitingAnswerRouteChip.evaluate({
    taskId: 'task-60d48fc9',
    rawInput: '选 A',
    isMulti: false,
    askedBy: 'proj-cb4a27fd:tech_master',
    targetTaskAgentKey: 'proj-cb4a27fd:tech_master',
    proxyAgent: 'human',
    creatorId: 'user',
    currentAgentKey: 'proj-cb4a27fd:tech_master',
    roleByAgentKey: {
      'proj-cb4a27fd:tech_master': 'tech_master',
    },
    projectRoleAgents: {
      explicit: 'proj-cb4a27fd:explicit',
      ceo: 'global:ceo',
    },
  });
  assert.equal(tmDirect.shouldSubmit, true);
  assert.equal(tmDirect.targetAgentKey, 'proj-cb4a27fd:tech_master');
  assert.equal(tmDirect.payload.agentKey, 'proj-cb4a27fd:tech_master');

  // 2) TechMaster shadow-worker waiting task viewed from CEO still routes to owning tech_master
  const tmShadow = UiWaitingAnswerRouteChip.evaluate({
    taskId: 'task-tm-shadow',
    rawInput: '继续验证',
    isMulti: false,
    isolatedDirectSessionOwner: 'proj-cb4a27fd:tech_master',
    askedBy: 'proj-cb4a27fd:implicit',
    currentAgentKey: 'global:ceo',
    roleByAgentKey: {
      'proj-cb4a27fd:tech_master': 'tech_master',
      'proj-cb4a27fd:implicit': 'implicit',
      'global:ceo': 'ceo',
    },
    projectRoleAgents: {
      explicit: 'proj-cb4a27fd:explicit',
      ceo: 'global:ceo',
    },
  });
  assert.equal(tmShadow.shouldSubmit, true);
  assert.equal(tmShadow.targetAgentKey, 'proj-cb4a27fd:tech_master');
  assert.equal(tmShadow.payload.agentKey, 'proj-cb4a27fd:tech_master');

  // 3) Non-TechMaster waiting task viewed while currentAgentKey is tech_master must NOT be hijacked
  const nonTmTask = UiWaitingAnswerRouteChip.evaluate({
    taskId: 'task-exp-shared',
    rawInput: '批准',
    isMulti: false,
    isolatedDirectSessionOwner: '',
    targetTaskAgentKey: 'proj-cb4a27fd:implicit',
    askedBy: 'proj-cb4a27fd:implicit',
    proxyAgent: 'proj-cb4a27fd:explicit',
    currentAgentKey: 'proj-cb4a27fd:tech_master',
    roleByAgentKey: {
      'proj-cb4a27fd:implicit': 'implicit',
      'proj-cb4a27fd:explicit': 'explicit',
      'proj-cb4a27fd:tech_master': 'tech_master',
    },
    projectRoleAgents: {
      explicit: 'proj-cb4a27fd:explicit',
      ceo: 'global:ceo',
    },
  });
  assert.equal(nonTmTask.shouldSubmit, true);
  assert.equal(nonTmTask.targetAgentKey, 'proj-cb4a27fd:explicit');
  assert.equal(nonTmTask.payload.agentKey, 'proj-cb4a27fd:explicit');
});
