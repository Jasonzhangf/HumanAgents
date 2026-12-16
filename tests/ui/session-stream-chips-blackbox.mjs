import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  UI_CONCLUSION_OUTCOME_META_TABLE,
  UI_DELIVERY_OUTCOME_LABEL_TABLE,
  UI_DISPATCH_SOURCE_RULE_TABLE,
  UI_INTAKE_STAGE_META_TABLE,
  UI_INTERNAL_SYSTEM_PREFIX_TABLE,
  UI_JOURNAL_PROGRESS_KIND_TABLE,
  UI_LIVE_ZONE_TITLE_POLICY_TABLE,
  UI_SESSION_STREAM_CHIP_CHAIN,
  UI_SESSION_STREAM_POLICY_TABLE,
  UI_SHELL_NOISE_CMD_TABLE,
  UI_TOP_DOCK_LANE_SPEC_TABLE,
  UI_USER_CHANNEL_RULE_TABLE,
  UiJournalStreamFoldChip,
  UiSessionChannelAndDispatchChip,
  UiSessionLiveZoneAndTimelineChip,
  UiTaskPillAndTopDockChip,
  inspectSessionStreamCircuit,
} from '../../docs/ui/operators/session-stream-chips.js';

test('UiSessionStreamCircuit: four-slot topology is 100% Pure, zero-DOM, and all cold policy tables are deeply frozen', () => {
  const topo = inspectSessionStreamCircuit();
  assert.equal(topo.id, 'UiSessionStreamCircuit');
  assert.equal(topo.effect, 'Pure');
  assert.equal(UI_SESSION_STREAM_CHIP_CHAIN.length, 4);
  assert.deepEqual(
    topo.chips.map((c) => c.id),
    [
      'UiSessionChannelAndDispatchChip',
      'UiTaskPillAndTopDockChip',
      'UiJournalStreamFoldChip',
      'UiSessionLiveZoneAndTimelineChip',
    ],
  );
  for (const chip of UI_SESSION_STREAM_CHIP_CHAIN) {
    assert.equal(chip.effect, 'Pure');
    assert.equal(Object.isFrozen(chip), true);
    assert.equal(Object.isFrozen(chip.tables), true);
    assert.ok(chip.consumes.length > 0 && chip.produces.length > 0);
  }
  for (const table of [
    UI_SESSION_STREAM_POLICY_TABLE,
    UI_INTERNAL_SYSTEM_PREFIX_TABLE,
    UI_USER_CHANNEL_RULE_TABLE,
    UI_DISPATCH_SOURCE_RULE_TABLE,
    UI_CONCLUSION_OUTCOME_META_TABLE,
    UI_DELIVERY_OUTCOME_LABEL_TABLE,
    UI_INTAKE_STAGE_META_TABLE,
    UI_TOP_DOCK_LANE_SPEC_TABLE,
    UI_SHELL_NOISE_CMD_TABLE,
    UI_JOURNAL_PROGRESS_KIND_TABLE,
    UI_LIVE_ZONE_TITLE_POLICY_TABLE,
  ]) {
    assert.equal(Object.isFrozen(table), true);
  }

  const repoRoot = fileURLToPath(new URL('../..', import.meta.url));
  const src = fs.readFileSync(path.join(repoRoot, 'docs/ui/operators/session-stream-chips.js'), 'utf8');
  assert.equal(/\b(?:document|window|ResizeObserver|fetch)\b/.test(src), false, 'session-stream-chips.js must stay 100% DOM/network free');
  assert.equal(src.includes('state/store.js'), false, 'session-stream-chips.js must not import mutable global store');
});

test('UiSessionChannelAndDispatchChip: incoming parser, dispatch/channel rules, conclusion plan, and cold-table overrides', () => {
  const topology = {
    globalProjects: [
      {
        id: 'global',
        name: '全局总控',
        agents: [{ key: 'agent-global-lead', name: '总控 CEO', role: 'ceo' }],
      },
    ],
    workspaces: [
      {
        name: '引擎工作区',
        projects: [
          {
            id: 'proj-alpha',
            name: 'Alpha 项目',
            agents: [
              { key: 'agent-alpha-exp', name: '显式交互', role: 'explicit' },
              { key: 'agent-alpha-imp', name: '后台编排', role: 'implicit' },
            ],
          },
        ],
      },
    ],
  };

  const incoming = UiSessionChannelAndDispatchChip.parseIncoming(
    '[来自 agent-alpha-imp · 构建验收回执]\n所有单元已通过',
    topology,
  );
  assert.ok(incoming);
  assert.equal(incoming.subject, '构建验收回执');
  assert.equal(incoming.body, '所有单元已通过');
  assert.equal(incoming.meta.projId, 'proj-alpha');
  assert.equal(incoming.meta.explicitAgentKey, 'agent-alpha-exp');

  assert.equal(
    UiSessionChannelAndDispatchChip.isBlankMessage({ data: { role: 'assistant', content: '\u200B\uFEFF   ' } }),
    true,
  );
  assert.equal(
    UiSessionChannelAndDispatchChip.isInternalSystem({ data: { role: 'system', content: '[框架巡检] tick' } }),
    true,
  );
  // Cold prefix table replacement flips internal classification without code edits
  assert.equal(
    UiSessionChannelAndDispatchChip.isInternalSystem(
      { data: { role: 'system', content: '[自定义内部心跳] ok' } },
      ['[自定义内部心跳'],
    ),
    true,
  );

  // Cold user-channel rule table replacement
  const customChannel = UiSessionChannelAndDispatchChip.resolveChannel(
    { data: { channel: 'feishu-webhook', content: '上线确认' } },
    'user',
    { proj: { name: 'Alpha 项目' }, agent: { name: '显式交互', role: 'explicit' } },
    {
      UI_USER_CHANNEL_RULE_TABLE: [
        { id: 'feishu', channelKeywords: ['feishu'], contentPrefixes: [], label: '人类 · 飞书群机器人' },
      ],
    },
  );
  assert.equal(customChannel.side, 'right');
  assert.equal(customChannel.channel, '人类 · 飞书群机器人');

  // Message presentation plan: history collapse + task conclusion synthesis with cold threshold override
  const longText = '第一段交付说明。'.repeat(40);
  const stdPlan = UiSessionChannelAndDispatchChip.evaluate(
    {
      message: {
        seq: 12,
        ts: '2026-12-16T01:02:03Z',
        data: {
          role: 'assistant',
          content: longText,
          isTaskConclusion: true,
          taskId: 't-100',
          taskOutcome: 'succeeded',
          deliveryOutcome: 'verified_delivered',
          conclusionSummary: '一句话独立结论摘要',
          delegatedSteps: [
            { role: 'coder', title: '算子消融', outcome: 'succeeded' },
            { role: 'reviewer', title: '门禁复核', outcome: 'rejected' },
          ],
        },
      },
      isLatestAssistant: false,
      selection: { proj: { name: 'Alpha 项目' }, agent: { name: '显式交互', role: 'explicit' } },
    },
    {
      UI_SESSION_STREAM_POLICY_TABLE: {
        ...UI_SESSION_STREAM_POLICY_TABLE,
        historyCollapseThresholdChars: 80,
        historyPreviewMaxChars: 48,
        historyPreviewBreakFloor: 16,
      },
    },
  );
  assert.equal(stdPlan.kind, 'standard');
  assert.equal(stdPlan.isCollapsedHistory, true);
  assert.ok(stdPlan.historyPreview.endsWith('…'));
  assert.equal(stdPlan.conclusionPlan.deliveryLabel, '已验收交付');
  assert.equal(stdPlan.conclusionPlan.showSummaryStrip, true);
  assert.deepEqual(
    stdPlan.conclusionPlan.steps.map((s) => [s.icon, s.stCls]),
    [['✓', 'is-ok'], ['✕', 'is-fail']],
  );
});

test('UiTaskPillAndTopDockChip: Top-Dock lane partitioning, Task Pill tree rollup, and compact summary mode', () => {
  const agent = { key: 'agent-alpha-exp', name: '显式交互', role: 'explicit' };
  const proj = { id: 'proj-alpha', name: 'Alpha' };
  const allTasks = [
    {
      taskId: 'root-1',
      title: '重构任务头部与消息流为四槽纯决策电路',
      projectId: 'proj-alpha',
      agentKey: 'agent-alpha-imp',
      currentOwner: 'agent-alpha-imp',
      creatorId: 'agent-alpha-exp',
      status: 'running',
      updatedAt: '2026-12-16T02:00:00Z',
    },
    {
      taskId: 'child-1',
      parentTaskId: 'root-1',
      title: '编写冷表替换黑盒测试',
      projectId: 'proj-alpha',
      agentKey: 'agent-alpha-imp',
      status: 'running',
      createdAt: '2026-12-16T01:55:00Z',
    },
    {
      taskId: 'wait-1',
      title: '生产部署人工确认',
      projectId: 'proj-alpha',
      agentKey: 'agent-alpha-exp',
      currentOwner: 'agent-alpha-exp',
      status: 'waiting',
      pendingApproval: { requiresHuman: true, currentApprover: 'human' },
      updatedAt: '2026-12-16T02:05:00Z',
    },
  ];
  const workspaces = [{ projects: [{ id: 'proj-alpha', agents: [agent, { key: 'agent-alpha-imp', role: 'implicit' }] }] }];

  const dockPlan = UiTaskPillAndTopDockChip.evaluateTopDock({
    agent,
    proj,
    tasks: [],
    allTasks,
    workspaces,
    openTopDockTab: 'board',
    tabTable: [
      { id: 'tasks', label: '任务', emptyText: '无任务' },
      { id: 'board', label: '看板', emptyText: '空闲' },
    ],
  });
  assert.equal(dockPlan.openTab, 'board');
  assert.equal(dockPlan.waitingItems.length, 1);
  assert.ok(dockPlan.tabButtons.find((b) => b.id === 'board')?.hasAlert);
  assert.ok(dockPlan.boardLanes.some((l) => l.id === 'waiting' && l.totalCount === 1));

  // Compact viewport collapses 2+ roots into summary counts
  const compactSummary = UiTaskPillAndTopDockChip.evaluate({
    agent,
    proj,
    tasks: [],
    allTasks,
    workspaces,
    isCompactSpace: true,
    taskPillBarExpanded: false,
    openPillTaskId: null,
  });
  assert.equal(compactSummary.mode, 'compact_summary');
  assert.equal(compactSummary.visibleRoots.length, 2);
  assert.ok(compactSummary.runningCnt >= 1);

  // Expanded pill mode with cold title-truncation policy override
  const expandedPills = UiTaskPillAndTopDockChip.evaluate(
    {
      agent,
      proj,
      tasks: [],
      allTasks,
      workspaces,
      isCompactSpace: true,
      taskPillBarExpanded: true,
      openPillTaskId: 'root-1',
    },
    {
      UI_SESSION_STREAM_POLICY_TABLE: {
        ...UI_SESSION_STREAM_POLICY_TABLE,
        pillShortTitleChars: 6,
      },
    },
  );
  assert.equal(expandedPills.mode, 'pills');
  assert.equal(expandedPills.showCollapseToggle, true);
  const rootPill = expandedPills.pillItems.find((p) => p.root.taskId === 'root-1');
  assert.ok(rootPill);
  assert.equal(rootPill.shortTitle, '重构任务头部…');
  assert.equal(rootPill.childBadgeText, '1 子任务');
  assert.equal(expandedPills.openTaskDescendants.length, 1);
});

test('UiJournalStreamFoldChip & UiSessionLiveZoneAndTimelineChip: stream coalescing, shell noise filter, rerun rollback, and Live Zone root suppression', () => {
  const coalesced = UiJournalStreamFoldChip.coalesceEntries([
    { seq: 1, kind: 'model.reasoning', ts: '2026-12-16T01:00:00Z', data: { text: '先检查 ' } },
    { seq: 2, kind: 'model.reasoning', ts: '2026-12-16T01:00:01Z', data: { text: '依赖图边界' } },
    { seq: 3, kind: 'tool.call', ts: '2026-12-16T01:00:02Z', data: { callId: 'c1', name: 'bash', arguments: { command: 'echo ok && cargo test && head -n 5' } } },
    { seq: 4, kind: 'tool.result', ts: '2026-12-16T01:00:04Z', data: { callId: 'c1', ok: true, durationMs: 1800, output: 'test result: ok' } },
  ]);
  assert.equal(coalesced.length, 3);
  assert.equal(coalesced[0].data.text, '先检查 依赖图边界');

  const journalPlan = UiJournalStreamFoldChip.evaluate(
    {
      taskId: 't-run',
      status: 'running',
      liveStats: { model: 'gemini-3-pro', providerId: 'google', modelCalls: 4, inputTokens: 10_000, cachedInputTokens: 7_500, totalTokens: 12_500 },
    },
    coalesced,
  );
  assert.equal(journalPlan.stepCount, 2);
  assert.equal(journalPlan.liveCacheStr, '75%');
  assert.equal(journalPlan.liveTokFormatted, '12.5K');
  assert.equal(journalPlan.rowPlans[1].statusCls, 'ok');

  // Timeline & Live Zone: pendingRerunSeq rolls back newer messages, and child running task is suppressed when parent is also running
  const agent = { key: 'agent-alpha-exp', name: '显式交互', role: 'explicit', live: true };
  const proj = { id: 'proj-alpha', name: 'Alpha' };
  const parentRun = {
    taskId: 'run-parent',
    title: '主流程执行',
    projectId: 'proj-alpha',
    agentKey: 'agent-alpha-exp',
    currentOwner: 'agent-alpha-exp',
    status: 'running',
    createdAt: '2026-12-16T01:00:00Z',
    updatedAt: '2026-12-16T01:05:00Z',
  };
  const childRun = {
    taskId: 'run-child',
    parentTaskId: 'run-parent',
    rootTaskId: 'run-parent',
    title: '子流程执行',
    projectId: 'proj-alpha',
    agentKey: 'agent-alpha-exp',
    currentOwner: 'agent-alpha-exp',
    status: 'running',
    createdAt: '2026-12-16T01:02:00Z',
    updatedAt: '2026-12-16T01:05:00Z',
  };
  const livePlan = UiSessionLiveZoneAndTimelineChip.evaluate(
    {
      agent,
      proj,
      messages: [
        { seq: 1, ts: '2026-12-16T00:50:00Z', data: { role: 'user', content: '第一轮指令' } },
        { seq: 2, ts: '2026-12-16T00:51:00Z', data: { role: 'assistant', content: '第一轮完成' } },
        { seq: 3, ts: '2026-12-16T01:10:00Z', data: { role: 'user', content: '将被重跑回滚的指令' } },
        { seq: 4, ts: '2026-12-16T01:11:00Z', data: { role: 'assistant', content: '将被回滚的回复' } },
      ],
      tasks: [parentRun, childRun],
      allTasks: [parentRun, childRun],
      workspaces: [{ projects: [{ id: 'proj-alpha', agents: [agent] }] }],
      pendingRerunSeq: 3,
      pendingRerunAgentKey: 'agent-alpha-exp',
      pendingIntakeStartedAt: Date.parse('2026-12-16T01:12:00Z'),
      pendingText: '重跑后的新指令',
    },
    {
      UI_LIVE_ZONE_TITLE_POLICY_TABLE: {
        ...UI_LIVE_ZONE_TITLE_POLICY_TABLE,
        busyRunningPrefix: '热运行中',
      },
    },
  );
  assert.equal(livePlan.rolledBackPreviewCount, 2);
  assert.equal(livePlan.visibleMessages.length, 2);
  assert.deepEqual(livePlan.unifiedRunning.map((t) => t.taskId), ['run-parent']);
  assert.equal(livePlan.intakeCount, 1);
  assert.equal(livePlan.liveZoneTitle, '热运行中 2');
});
