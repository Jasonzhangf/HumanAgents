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
  UI_LIVE_STEP_ICON_TABLE,
  UI_LIVE_ZONE_TITLE_POLICY_TABLE,
  UI_SESSION_STREAM_POLICY_TABLE,
  UI_SHELL_NOISE_CMD_TABLE,
  UI_TOP_DOCK_LANE_SPEC_TABLE,
  UI_USER_CHANNEL_RULE_TABLE,
  UiJournalStreamFoldChip,
  UiSessionChannelAndDispatchChip,
  UiSessionLiveZoneAndTimelineChip,
  UiTaskPillAndTopDockChip,
} from '../../docs/ui/operators/session-stream-chips.js';
import { formatElapsedChinese } from '../../docs/ui/operators/checkpoint-view.js';
import './hydrate-ui-schema.mjs';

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

test('UiJournalStreamFoldChip: semantic Chinese retry projection & collapsed recovered bursts', () => {
  const plan = UiJournalStreamFoldChip.evaluate(
    { taskId: 't-retry', status: 'running' },
    [
      {
        seq: 1,
        kind: 'task.retry',
        ts: '2026-12-17T08:47:43Z',
        data: {
          attempt: 1,
          maxRetries: 10,
          delayMs: 3560,
          errorKind: 'stream_decode',
          error: 'SSE stream read error (frames=0, heartbeats=21, bytes=263): unexpected EOF during chunk size line',
        },
      },
      {
        seq: 2,
        kind: 'task.retry',
        ts: '2026-12-17T08:48:00Z',
        data: {
          attempt: 2,
          maxRetries: 10,
          delayMs: 8320,
          error: 'SSE stream read error (frames=0, heartbeats=21, bytes=263): unexpected EOF during chunk size line',
        },
      },
      {
        seq: 3,
        kind: 'tool.call',
        ts: '2026-12-17T08:48:20Z',
        data: { callId: 'c1', name: 'bash', arguments: { command: 'ls' } },
      },
      {
        seq: 4,
        kind: 'tool.result',
        ts: '2026-12-17T08:48:21Z',
        data: { callId: 'c1', ok: true, durationMs: 120, output: 'ok' },
      },
      {
        seq: 5,
        kind: 'task.retry',
        ts: '2026-12-17T08:50:00Z',
        data: {
          attempt: 1,
          maxRetries: 10,
          delayMs: 3560,
          errorKind: 'stream_decode',
          error: 'SSE stream read error: unexpected EOF',
        },
      },
      {
        seq: 6,
        kind: 'task.retry',
        ts: '2026-12-17T08:50:15Z',
        data: {
          attempt: 2,
          maxRetries: 10,
          delayMs: 8320,
          errorKind: 'header_timeout',
          error: 'upstream header timeout',
        },
      },
    ],
  );
  assert.equal(plan.rowPlans.length, 3);
  const recovered = plan.rowPlans[0];
  assert.equal(recovered.rowKind, 'alert');
  assert.equal(recovered.variant, 'retry-recovered');
  assert.ok(recovered.headline.includes('已自动恢复'));
  assert.ok(recovered.headline.includes('重试 2 次'));
  assert.ok(recovered.headline.includes('上游流式连接中断'));
  assert.ok(!recovered.headline.includes('task.retry'));
  assert.ok(!recovered.headline.includes('SSE stream read error'));
  assert.equal(recovered.details.length, 2);

  assert.equal(plan.rowPlans[1].rowKind, 'tool');

  const active = plan.rowPlans[2];
  assert.equal(active.rowKind, 'alert');
  assert.equal(active.variant, 'retry-active');
  assert.ok(active.headline.includes('模型首字响应超时'));
  assert.ok(active.headline.includes('正在自动重试'));
  assert.ok(active.metaText.includes('第 2/10 次'));
  assert.ok(active.metaText.includes('退避 8.3s'));

  const errPlan = UiJournalStreamFoldChip.evaluate(
    { taskId: 't-err', status: 'failed' },
    [
      {
        seq: 1,
        kind: 'task.error',
        ts: '2026-12-17T08:55:00Z',
        data: { errorKind: 'upstream5xx', message: 'HTTP 502 Bad Gateway' },
      },
    ],
  );
  assert.equal(errPlan.rowPlans.length, 1);
  assert.equal(errPlan.rowPlans[0].variant, 'error');
  assert.ok(errPlan.rowPlans[0].headline.includes('执行异常'));
  assert.ok(errPlan.rowPlans[0].headline.includes('上游服务暂时异常'));
  assert.ok(!errPlan.rowPlans[0].headline.includes('task.error'));
});

test('UiSessionLiveZoneAndTimelineChip & ConclusionPlan: settled prose updates render in stable zone without conclusion duplication', () => {
  const impAgent = { key: 'proj-alpha:implicit', name: '隐式编排 Agent', role: 'implicit', live: true };
  const proj = { id: 'proj-alpha', name: 'Alpha' };
  const focused = {
    taskId: 'task-prose-1',
    title: '排查工具刷新链',
    projectId: 'proj-alpha',
    agentKey: 'proj-alpha:implicit',
    currentOwner: 'proj-alpha:implicit',
    status: 'succeeded',
    createdAt: '2026-12-17T09:00:00Z',
    updatedAt: '2026-12-17T09:02:00Z',
    checkpoint: {
      summary: '已完成定位并输出结论',
      compressed: { result: '最终结论正文：已完成全量修改。' },
    },
    proseUpdates: [
      { seq: 2, ts: '2026-12-17T09:00:20Z', text: '我先核对后端 tool_exec 写入结构。', turnCount: 1 },
      { seq: 5, ts: '2026-12-17T09:01:10Z', text: '已找到问题点，接下来验证前端卡片排序。', turnCount: 2 },
      { seq: 8, ts: '2026-12-17T09:02:00Z', text: '最终结论正文：已完成全量修改。', turnCount: 3 },
    ],
  };
  const plan = UiSessionLiveZoneAndTimelineChip.evaluate({
    agent: impAgent,
    proj,
    selectedTaskId: 'task-prose-1',
    messages: [],
    tasks: [focused],
    allTasks: [focused],
    workspaces: [{ projects: [{ id: 'proj-alpha', agents: [impAgent] }] }],
  });
  assert.equal(plan.settledProseUpdates.length, 2);
  assert.equal(plan.settledProseUpdates[0].text, '我先核对后端 tool_exec 写入结构。');
  assert.equal(plan.settledProseUpdates[1].text, '已找到问题点，接下来验证前端卡片排序。');

  const concl = UiSessionChannelAndDispatchChip.evaluateConclusion(
    {
      data: {
        role: 'assistant',
        taskId: 'root-1',
        taskTitle: '主交付任务',
        taskOutcome: 'succeeded',
        content: '总结输出',
        delegatedSteps: [
          { role: 'worker', title: '子任务 A', outcome: 'verified_delivered', summary: '已修复工具意图投影' },
          { role: 'worker', title: '子任务 B', outcome: 'succeeded', summary: '子任务 task-old 已完成' },
        ],
      },
    },
    null,
  );
  assert.equal(concl.steps[0].summary, '已修复工具意图投影');
  assert.equal(concl.steps[1].summary, '');
});

test('UI_LIVE_STEP_ICON_TABLE, deriveLiveStepSummaryPure, formatElapsedChinese, and quiet stable message presentation', () => {
  assert.ok(Array.isArray(UI_LIVE_STEP_ICON_TABLE) && UI_LIVE_STEP_ICON_TABLE.length >= 10);

  // formatElapsedChinese across seconds / minutes / hours
  assert.equal(formatElapsedChinese('2026-12-18T10:00:00Z', '2026-12-18T10:00:42Z'), '已处理 42 秒');
  assert.equal(formatElapsedChinese('2026-12-18T10:00:00Z', '2026-12-18T10:10:27Z'), '已处理 10 分 27 秒');
  assert.equal(formatElapsedChinese('2026-12-18T10:00:00Z', '2026-12-18T11:05:00Z'), '已处理 1 小时 5 分');

  // Pending search/shell step becomes active headline + shimmer; queued preserves queued label
  const activePlan = UiJournalStreamFoldChip.evaluate(
    {
      taskId: 't-active',
      status: 'running',
      runtimeStatus: 'running',
      createdAt: '2026-12-18T10:00:00Z',
    },
    [
      { seq: 1, kind: 'model.reasoning', ts: '2026-12-18T10:00:02Z', data: { text: '分析内存流结构' } },
      { seq: 2, kind: 'tool.call', ts: '2026-12-18T10:00:04Z', data: { callId: 'c1', name: 'bash', arguments: { command: 'rg -n "memory" crates/', purpose: '检索内存流模块引用' } } },
    ],
  );
  assert.equal(activePlan.liveSummary.isActive, true);
  assert.equal(activePlan.liveSummary.iconKey, 'search');
  assert.equal(activePlan.liveSummary.headline, '检索内存流模块引用');
  assert.equal(activePlan.rowPlans[1].iconKey, 'search');
  assert.equal(activePlan.rowPlans[1].statusLabel, '执行中');
  assert.ok(activePlan.rowPlans[1].copyPayload.includes('rg -n'));

  const queuedPlan = UiJournalStreamFoldChip.evaluate(
    { taskId: 't-queued', status: 'queued', runtimeStatus: 'idle', createdAt: '2026-12-18T10:00:00Z' },
    [],
  );
  assert.equal(queuedPlan.liveSummary.isQueued, true);
  assert.equal(queuedPlan.liveSummary.isActive, false);
  assert.equal(queuedPlan.liveSummary.headline, '执行过程（排队待执行）');

  // Plain user & assistant hide fragmented channel header and show quiet footer; Bug Center & Conclusion preserve headers
  const selection = { proj: { name: 'Alpha' }, agent: { name: '显式交互', role: 'explicit' } };
  const plainUser = UiSessionChannelAndDispatchChip.evaluate({
    message: { seq: 1, ts: '2026-12-18T10:00:00Z', data: { role: 'user', content: '请检查排版' } },
    selection,
  });
  assert.equal(plainUser.isPlainWebUser, true);
  assert.equal(plainUser.showChannelHeader, false);
  assert.equal(plainUser.showQuietFooter, true);

  const plainAssistant = UiSessionChannelAndDispatchChip.evaluate({
    message: { seq: 2, ts: '2026-12-18T10:01:00Z', data: { role: 'assistant', content: '已完成清理。' } },
    selection,
  });
  assert.equal(plainAssistant.isPlainAssistant, true);
  assert.equal(plainAssistant.showChannelHeader, false);
  assert.equal(plainAssistant.showQuietFooter, true);

  const bugUser = UiSessionChannelAndDispatchChip.evaluate({
    message: { seq: 3, ts: '2026-12-18T10:02:00Z', data: { role: 'user', channel: 'bug-center', content: '修复崩溃' } },
    selection,
  });
  assert.equal(bugUser.isPlainWebUser, false);
  assert.equal(bugUser.showChannelHeader, true);
  assert.equal(bugUser.showQuietFooter, false);
  assert.equal(bugUser.isExternalDispatch, true);
  assert.equal(bugUser.userSourceLabel, '外部派发 · Bug 中心');
  assert.equal(plainUser.isExternalDispatch, false);
  assert.equal(plainUser.userSourceLabel, '用户发送');

  const qqUser = UiSessionChannelAndDispatchChip.evaluate({
    message: { seq: 31, ts: '2026-12-18T10:02:10Z', data: { role: 'user', channel: 'qqbot', content: '查进度' } },
    selection,
  });
  assert.equal(qqUser.isExternalDispatch, false);
  assert.equal(qqUser.userSourceLabel, '用户发送 · QQ');

  const extIncoming = UiSessionChannelAndDispatchChip.evaluate({
    message: { seq: 32, ts: '2026-12-18T10:02:20Z', data: { role: 'user', content: '[来自 global:ceo · 派发任务]\n请审计布局' } },
    selection,
    topology: { globalProjects: [{ id: 'global', name: '全局总控', agents: [{ key: 'global:ceo', name: 'CEO', role: 'ceo' }] }], workspaces: [] },
  });
  assert.equal(extIncoming.kind, 'incoming_agent');
  assert.equal(extIncoming.incoming.sourceLabel, '外部派发 · 全局总控 / CEO');

  const conclusionMsg = UiSessionChannelAndDispatchChip.evaluate({
    message: {
      seq: 4,
      ts: '2026-12-18T10:03:00Z',
      data: { role: 'assistant', content: '任务已交付', isTaskConclusion: true, taskId: 't-1', taskOutcome: 'succeeded' },
    },
    selection,
  });
  assert.equal(conclusionMsg.isPlainAssistant, false);
  assert.equal(conclusionMsg.showChannelHeader, true);
  assert.equal(conclusionMsg.showQuietFooter, false);
});
