import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  DESIGN_CONTROL_BAR_META_TABLE,
  DESIGN_EFFORT_OPTION_TABLE,
  DESIGN_MESSAGE_SUBMIT_META_TABLE,
  DESIGN_REVIEW_SECTION_TABLE,
  DESIGN_VERDICT_META_TABLE,
  GRAPH_CRITICAL_ROLE_CHIP_TABLE,
  GRAPH_EDGE_STYLE_TABLE,
  GRAPH_GLOBAL_STATUS_STYLE_TABLE,
  GRAPH_LOCAL_DEP_STYLE_TABLE,
  GRAPH_SOCKET_STYLE_TABLE,
  UI_DESIGN_VIEW_POLICY_TABLE,
  UI_GRAPH_DESIGN_CHIP_CHAIN,
  UI_GRAPH_NODE_FOCUS_TAB_TABLE,
  UI_GRAPH_VIEW_POLICY_TABLE,
  UiDesignRoundFeedAndResultChip,
  UiDesignSessionControlChip,
  UiGraphDagLayoutAndStyleChip,
  UiGraphSubgraphAndTreeChip,
  inspectGraphDesignCircuit,
} from '../../docs/ui/operators/graph-design-chips.js';

test('UiGraphDesignCircuit: four-slot topology is 100% Pure, zero-DOM, and all cold policy tables are deeply frozen', () => {
  const topo = inspectGraphDesignCircuit();
  assert.equal(topo.id, 'UiGraphDesignCircuit');
  assert.equal(topo.effect, 'Pure');
  assert.equal(UI_GRAPH_DESIGN_CHIP_CHAIN.length, 4);
  assert.deepEqual(
    topo.chips.map((c) => c.id),
    [
      'UiGraphSubgraphAndTreeChip',
      'UiGraphDagLayoutAndStyleChip',
      'UiDesignSessionControlChip',
      'UiDesignRoundFeedAndResultChip',
    ],
  );
  for (const chip of UI_GRAPH_DESIGN_CHIP_CHAIN) {
    assert.equal(chip.effect, 'Pure');
    assert.equal(Object.isFrozen(chip), true);
    assert.equal(Object.isFrozen(chip.tables), true);
    assert.ok(chip.consumes.length > 0 && chip.produces.length > 0);
  }
  for (const table of [
    GRAPH_EDGE_STYLE_TABLE,
    GRAPH_SOCKET_STYLE_TABLE,
    GRAPH_GLOBAL_STATUS_STYLE_TABLE,
    GRAPH_LOCAL_DEP_STYLE_TABLE,
    GRAPH_CRITICAL_ROLE_CHIP_TABLE,
    UI_GRAPH_NODE_FOCUS_TAB_TABLE,
    UI_GRAPH_VIEW_POLICY_TABLE,
    DESIGN_EFFORT_OPTION_TABLE,
    DESIGN_CONTROL_BAR_META_TABLE,
    DESIGN_MESSAGE_SUBMIT_META_TABLE,
    DESIGN_REVIEW_SECTION_TABLE,
    DESIGN_VERDICT_META_TABLE,
    UI_DESIGN_VIEW_POLICY_TABLE,
  ]) {
    assert.equal(Object.isFrozen(table), true);
  }

  const repoRoot = fileURLToPath(new URL('../..', import.meta.url));
  const src = fs.readFileSync(path.join(repoRoot, 'docs/ui/operators/graph-design-chips.js'), 'utf8');
  assert.equal(/\b(?:document|window|ResizeObserver|fetch)\b/.test(src), false, 'graph-design-chips.js must stay 100% DOM/network free');
  assert.equal(src.includes('state/store.js'), false, 'graph-design-chips.js must not import mutable global store');
});

test('UiGraphSubgraphAndTreeChip & UiGraphDagLayoutAndStyleChip: upstream closure, fallback trees, layered coordinates, and cold geometry override', () => {
  const sampleGraph = {
    leaders: [{ rootTaskId: 'goal-a', title: '目标 A', leader: 'agent-lead-a', isActive: true }],
    nodes: [
      { taskId: 'ext-upstream', title: '跨树前置产出', status: 'failed', businessStatus: 'failed' },
      { taskId: 'goal-a', title: '目标 A', status: 'running', businessStatus: 'executing', onCriticalPath: true },
      {
        taskId: 'step-a1',
        title: '受阻步骤 A1',
        status: 'waiting',
        businessStatus: 'waiting_dependency',
        deadProducer: true,
        waitingReason: '等待跨树前置产出',
        onCriticalPath: true,
        criticalRole: 'bottleneck',
        upstreamTotal: 1,
        upstreamSatisfied: 0,
      },
      { taskId: 'goal-b', title: '无关目标 B', status: 'succeeded', businessStatus: 'completed' },
    ],
    edges: [
      { from: 'goal-a', to: 'step-a1', kind: 'decomposition', onCriticalPath: true },
      { from: 'ext-upstream', to: 'step-a1', kind: 'dependency', satisfied: false, onCriticalPath: true },
    ],
  };

  // Subgraph filter retains goal-a, its child step-a1, AND direct upstream producer ext-upstream, while excluding goal-b
  const overview = UiGraphSubgraphAndTreeChip.evaluate(sampleGraph, { rootTaskId: 'goal-a' });
  assert.deepEqual(
    overview.filtered.nodes.map((n) => n.taskId).sort(),
    ['ext-upstream', 'goal-a', 'step-a1'],
  );
  assert.equal(overview.globalSummary.globalStatus, 'critical_blocked');
  assert.equal(overview.deadProducerNodes.length, 1);
  assert.equal(overview.uncoveredDeadCount, 1);

  // Cold geometry policy override adjusts canvas coordinates deterministically without code changes
  const defaultLayout = UiGraphDagLayoutAndStyleChip.evaluate(overview.filtered.nodes, overview.filtered.edges);
  const compactLayout = UiGraphDagLayoutAndStyleChip.evaluate(
    overview.filtered.nodes,
    overview.filtered.edges,
    {
      UI_GRAPH_VIEW_POLICY_TABLE: {
        ...UI_GRAPH_VIEW_POLICY_TABLE,
        nodeWidth: 200,
        colGap: 40,
        padX: 10,
      },
    },
  );
  const stepDefault = defaultLayout.nodes.find((b) => b.node.taskId === 'step-a1');
  const stepCompact = compactLayout.nodes.find((b) => b.node.taskId === 'step-a1');
  assert.equal(stepDefault.layer, 1);
  assert.equal(stepDefault.x, 24 + 1 * (276 + 86));
  assert.equal(stepCompact.x, 10 + 1 * (200 + 40));

  const deadDepEdge = defaultLayout.edges.find((e) => e.edge.kind === 'dependency');
  assert.equal(deadDepEdge.style, GRAPH_EDGE_STYLE_TABLE.critical_dead);

  const cardPlan = UiGraphDagLayoutAndStyleChip.evaluateNodeCard(stepDefault);
  assert.equal(cardPlan.focusTab, 'dependencies');
  assert.equal(cardPlan.localDepKey, 'blocked_dead_upstream');
  assert.ok(cardPlan.stateCls.includes('is-dead-producer'));
  assert.ok(cardPlan.stateCls.includes('is-bottleneck'));
});

test('UiDesignSessionControlChip & UiDesignRoundFeedAndResultChip: panelist allocation, control-bar/submit plans, round feed turns, and cold table overrides', () => {
  const providers = UiDesignSessionControlChip.extractProviders({
    pool: [
      { id: 'prov-a', enabled: true, model: 'm-a1', models: ['m-a1', 'm-a2'] },
      { id: 'prov-disabled', enabled: false, model: 'm-off' },
      { id: 'prov-b', enabled: true, model: 'm-b1', models: [] },
    ],
  });
  assert.equal(providers.length, 2);
  const defaults = UiDesignSessionControlChip.buildDefaultParticipants(providers);
  assert.equal(defaults.length, 3);
  assert.deepEqual(
    defaults.map((d) => `${d.providerId}:${d.model}`),
    ['prov-a:m-a1', 'prov-a:m-a2', 'prov-b:m-b1'],
  );

  // Control bar plan + cold table override
  const pausedSession = {
    designId: 'des-1',
    status: 'paused',
    currentRound: 2,
    roundBudget: 6,
    availableOperations: [
      { op: 'resume', enabled: true },
      { op: 'approve', enabled: true },
    ],
    controlProjection: { barMode: 'paused', defaultContinueRounds: 4, canEditModels: true },
  };
  const barPlan = UiDesignSessionControlChip.evaluate(pausedSession, 2, {
    ...DESIGN_CONTROL_BAR_META_TABLE,
    paused: {
      ...DESIGN_CONTROL_BAR_META_TABLE.paused,
      infoTemplate: '自定义暂停提示：已跑完 {completedRounds} 轮',
    },
  });
  assert.equal(barPlan.mode, 'paused');
  assert.equal(barPlan.roundsVal, 4);
  assert.equal(barPlan.showEditModelsBtn, true);
  assert.equal(barPlan.infoText, '自定义暂停提示：已跑完 2 轮');

  // Round feed turn projection during live reviewing round + pending next-round human guidance
  const liveSession = {
    designId: 'des-live',
    status: 'running',
    currentRound: 1,
    activeTicketHolderId: 'agent-2',
    activeTaskId: 'task-rev-live',
    docPath: '/workspace/design.md',
    finalDesignPath: '/workspace/final-design.md',
    finalDesignMarkdown: '# 定稿方案\n内容完整',
    deliveredBugId: 'FEAT-42',
    deliveredBugKind: 'feature',
    participants: [
      { id: 'agent-1', name: '架构师 A', providerId: 'prov-a', model: 'm-a1' },
      { id: 'agent-2', name: '评审官 B', providerId: 'prov-a', model: 'm-a2' },
      { id: 'agent-3', name: '方案官 C', providerId: 'prov-b', model: 'm-b1' },
    ],
    rounds: [
      {
        round: 1,
        status: 'reviewing',
        authorId: 'agent-1',
        authorName: '架构师 A',
        authorProviderId: 'prov-a',
        authorModel: 'm-a1',
        authorTaskId: 'task-auth-1',
        revisionSummary: '完成 v1 草案',
        diffAdded: 48,
        diffRemoved: 5,
        reviews: [],
      },
    ],
    humanMessages: [
      { round: 1, content: '请保持零 DOM 依赖', createdAt: '2026-12-16T01:00:00Z' },
      { round: 2, content: '下一轮补充冷表测试', createdAt: '2026-12-16T01:02:00Z' },
    ],
  };

  assert.equal(
    UiDesignSessionControlChip.resolveTraceTaskId(liveSession, 'agent-2', 1),
    'task-rev-live',
  );
  assert.equal(
    UiDesignSessionControlChip.resolveTraceTaskId(liveSession, 'agent-1', 1),
    'task-auth-1',
  );

  const memberBar = UiDesignRoundFeedAndResultChip.evaluateMemberBar(liveSession);
  assert.deepEqual(
    memberBar.map((m) => m.badgeMode),
    ['author_idle', 'reviewer_thinking', 'reviewer_idle'],
  );

  const feedPlan = UiDesignRoundFeedAndResultChip.evaluate(liveSession);
  assert.deepEqual(
    feedPlan.turns.map((t) => t.kind),
    [
      'round_divider',
      'author_summary',
      'reviewer_thinking',
      'reviewer_waiting',
      'human_guidance',
      'human_guidance',
    ],
  );
  assert.equal(feedPlan.turns[4].isPendingNextRound, false);
  assert.equal(feedPlan.turns[5].isPendingNextRound, true);

  const approvedPlan = UiDesignRoundFeedAndResultChip.evaluateApprovedResult(liveSession);
  assert.equal(approvedPlan.docFileName, 'final-design.md');
  assert.equal(approvedPlan.deliveredBugId, 'FEAT-42');
  assert.equal(approvedPlan.bugKindLabel, 'Feature 需求');
});
