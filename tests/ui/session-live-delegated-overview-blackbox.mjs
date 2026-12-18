import assert from 'node:assert/strict';
import './hydrate-ui-schema.mjs';
import { renderLiveDelegatedFeedHtml } from '../../docs/ui/components/live-delegated-feed.js';
import { buildAskExplicitDraft } from '../../docs/ui/views/session/composer-bar.js';
import { renderProjectCenterOverview } from '../../docs/ui/views/project-overview.js';
import { UI_SESSION_SURFACE_TABLE } from '../../docs/ui/operators/ui-route-table.js';

// 1. User-facing Session surface enables delegated live feed while keeping timeline pure
assert.equal(UI_SESSION_SURFACE_TABLE.user_facing_session.showTaskCardsInTimeline, false);
assert.equal(UI_SESSION_SURFACE_TABLE.user_facing_session.showDelegatedTasksInLiveZone, true);
assert.equal(UI_SESSION_SURFACE_TABLE.user_facing_session.showDelegatedProgressFeedInLiveZone, true);

// 2. Live delegated feed renders active root + worker with pulse dot, green timer, Option B buttons,
//    and server-enabled quick operations only, while excluding finished/closed root trees.
const nowIso = new Date().toISOString();
const liveRoot = {
  taskId: 'root-live-1',
  projectId: 'humanagent',
  title: 'Refactor projection layer',
  status: 'running',
  runtimeStatus: 'busy',
  subagentRole: 'lead',
  agentKey: 'humanagent:implicit',
  currentOwner: 'humanagent:implicit',
  lastActivityAt: nowIso,
  updatedAt: nowIso,
  checkpoint: { summary: '正在协调 Wave 1 实施节点' },
  availableOperations: [
    { op: 'stop', enabled: true },
    { op: 'resume', enabled: false },
    { op: 'close', enabled: false },
  ],
};
const liveWorker = {
  taskId: 'worker-live-1',
  rootTaskId: 'root-live-1',
  parentTaskId: 'root-live-1',
  projectId: 'humanagent',
  ticketId: 'TKT-99',
  title: 'Update session CSS tokens',
  status: 'running',
  runtimeStatus: 'busy',
  subagentRole: 'worker',
  agentKey: 'humanagent:implicit',
  currentOwner: 'humanagent:implicit',
  lastActivityAt: nowIso,
  updatedAt: nowIso,
  progressNote: '已完成按钮样式对比，正在运行单测',
  liveStats: {
    currentTool: {
      tool: 'cargo test',
      rawTool: 'exec_command',
      phase: 'running',
      intent: '验证会话样式与卡片投影',
      target: '-p ha-operators',
      at: nowIso,
    },
    recentTools: [
      {
        tool: '编辑',
        rawTool: 'edit_file',
        phase: 'ok',
        intent: '调整子任务独立卡片样式',
        target: 'ui/styles.css',
        fileDelta: '+31/-0',
        durationMs: 42,
        at: nowIso,
      },
    ],
  },
  availableOperations: [
    { op: 'stop', enabled: true },
    { op: 'remove', enabled: false },
  ],
};
const problemChildOfLiveRoot = {
  taskId: 'worker-problem-1',
  rootTaskId: 'root-live-1',
  parentTaskId: 'root-live-1',
  projectId: 'humanagent',
  title: 'Failing probe slice',
  status: 'failed',
  subagentRole: 'worker',
  agentKey: 'humanagent:implicit',
  updatedAt: nowIso,
  error: { code: 'probe_failed', message: '端口校验失败：缺少目标路由' },
  milestone: {
    kind: 'problem',
    priority: 0,
    headline: '执行异常失败',
    summary: '端口校验失败：缺少目标路由',
    problemReason: '端口校验失败：缺少目标路由',
    handoffTo: '需要 Lead / 显式确认处理',
    hasFullResult: false,
    updatedAt: nowIso,
  },
  availableOperations: [],
};
const completedRoot = {
  taskId: 'root-done-1',
  projectId: 'humanagent',
  title: 'Already completed task',
  status: 'succeeded',
  stage: 'closed',
  agentKey: 'humanagent:implicit',
  updatedAt: nowIso,
  availableOperations: [{ op: 'reopen', enabled: true }],
};
const completedChildOfLiveRoot = {
  taskId: 'worker-done-1',
  rootTaskId: 'root-live-1',
  parentTaskId: 'root-live-1',
  projectId: 'humanagent',
  title: 'Finished audit slice',
  status: 'succeeded',
  stage: 'closed',
  subagentRole: 'worker',
  agentKey: 'humanagent:implicit',
  updatedAt: nowIso,
  progressNote: '子任务 worker-done-1 已完成',
  checkpoint: { summary: '已完成 CSS 与状态投射盘点，发现 2 处遮蔽' },
  milestone: {
    kind: 'completed',
    priority: 3,
    headline: '已完成',
    summary: '已完成 CSS 与状态投射盘点，发现 2 处遮蔽',
    handoffTo: '已交回 Lead 验收',
    hasFullResult: false,
    updatedAt: nowIso,
  },
  availableOperations: [],
};

const extraCompleted = [1, 2, 3].map((n) => ({
  taskId: `worker-done-extra-${n}`,
  rootTaskId: 'root-live-1',
  parentTaskId: 'root-live-1',
  projectId: 'humanagent',
  title: `Earlier done slice ${n}`,
  status: 'succeeded',
  stage: 'closed',
  subagentRole: 'worker',
  agentKey: 'humanagent:implicit',
  updatedAt: `2026-12-17T00:0${n}:00Z`,
  milestone: {
    kind: 'completed',
    priority: 3,
    headline: '已完成',
    summary: `第 ${n} 片早期调研已交回`,
    handoffTo: '结果已交回上级',
    hasFullResult: false,
    updatedAt: `2026-12-17T00:0${n}:00Z`,
  },
  availableOperations: [],
}));

const feedHtml = renderLiveDelegatedFeedHtml(
  [liveRoot, liveWorker, problemChildOfLiveRoot, completedChildOfLiveRoot, ...extraCompleted, completedRoot],
  [liveRoot, liveWorker, problemChildOfLiveRoot, completedChildOfLiveRoot, ...extraCompleted, completedRoot],
  { proj: { id: 'humanagent' } },
);

assert.match(feedHtml, /data-live-delegated-root="root-live-1"/);
assert.match(feedHtml, /data-live-delegated-task="worker-live-1"/);
assert.match(feedHtml, /验证会话样式与卡片投影/, 'structured live currentTool intent must render without expanding');
assert.match(feedHtml, /-p ha-operators/, 'structured live currentTool target must render');
assert.match(feedHtml, /调整子任务独立卡片样式/, 'recentTool intent must render');
assert.match(feedHtml, /data-live-delegated-task="worker-problem-1"/, 'failed child under active root must remain visible');
assert.match(feedHtml, /端口校验失败：缺少目标路由/);
assert.match(feedHtml, /data-live-delegated-task="worker-done-1"/, 'completed child under an active root must stay visible as an independent milestone card');
assert.match(feedHtml, /已完成 CSS 与状态投射盘点，发现 2 处遮蔽/);
assert.match(feedHtml, /已交回 Lead 验收/);
assert.match(feedHtml, /其余 1 个已完成里程碑（点击展开）/, 'completed cards beyond 3 must fold cleanly');
assert.ok(
  feedHtml.indexOf('data-live-delegated-task="worker-problem-1"')
    < feedHtml.indexOf('data-live-delegated-task="worker-live-1"')
    && feedHtml.indexOf('data-live-delegated-task="worker-live-1"')
    < feedHtml.indexOf('data-live-delegated-task="worker-done-1"'),
  'problem -> active -> completed ordering must hold',
);
assert.doesNotMatch(feedHtml, /root-done-1/, 'finished/closed tasks must be cleared from dynamic zone');
assert.match(feedHtml, /class="pulse-dot"/, 'busy delegated tasks must show breathing pulse dot');
assert.match(feedHtml, /live-activity-timer is-compact is-live-green/, 'delegated tasks must show green last activity timer');
assert.match(feedHtml, /data-live-ask-explicit="worker-live-1"/);
assert.match(feedHtml, /data-live-instruct-explicit="worker-live-1"/);
assert.match(feedHtml, /data-live-open-graph="worker-live-1"/);
assert.match(feedHtml, /data-stop-task="worker-live-1"/);
assert.doesNotMatch(feedHtml, /data-resume-task=/, 'disabled server ops must not render');
assert.doesNotMatch(feedHtml, /data-remove-task="worker-live-1"/, 'disabled remove op must not render');

// Option B ask draft instructs Explicit Agent to query via tools
const askDraft = buildAskExplicitDraft({
  taskId: 'worker-live-1',
  ticketId: 'TKT-99',
  title: 'Update session CSS tokens',
});
assert.match(askDraft, /使用工具查询/);
assert.match(askDraft, /worker-live-1/);
assert.match(askDraft, /TKT-99/);

// Empty dynamic feed when all tasks are finished
assert.equal(renderLiveDelegatedFeedHtml([completedRoot], [completedRoot], {}), '');

// 2b. Waiting/handoff (>= 5m old) and settled/completed children must NOT render red timeout pill (`is-stalled`)
{
  const fifteenMinsAgoIso = new Date(Date.now() - 15 * 60 * 1000).toISOString();
  const twentyMinsAgoIso = new Date(Date.now() - 20 * 60 * 1000).toISOString();
  const handoffWorker = {
    taskId: 'worker-handoff-1',
    rootTaskId: 'root-live-1',
    parentTaskId: 'root-live-1',
    projectId: 'humanagent',
    title: 'Worker B2: 门户分页检索',
    status: 'waiting_review',
    stage: 'ready_for_review',
    runtimeStatus: 'idle',
    subagentRole: 'worker',
    agentKey: 'humanagent:explicit',
    currentOwner: 'humanagent:explicit',
    lastActivityAt: fifteenMinsAgoIso,
    updatedAt: fifteenMinsAgoIso,
    deliveryOutcome: 'executed_pending_review',
    milestone: {
      kind: 'handoff',
      priority: 2,
      headline: '已执行待审查',
      summary: '等待独立 Reviewer 或 Lead 验收',
      handoffTo: '等待独立 Reviewer 或 Lead 验收',
      hasFullResult: false,
      updatedAt: fifteenMinsAgoIso,
    },
    availableOperations: [],
  };
  const oldCompletedWorker = {
    ...completedChildOfLiveRoot,
    taskId: 'worker-done-old-1',
    lastActivityAt: twentyMinsAgoIso,
    updatedAt: twentyMinsAgoIso,
    milestone: {
      ...completedChildOfLiveRoot.milestone,
      updatedAt: twentyMinsAgoIso,
    },
  };
  const waitFeedHtml = renderLiveDelegatedFeedHtml(
    [liveRoot, liveWorker, handoffWorker, oldCompletedWorker],
    [liveRoot, liveWorker, handoffWorker, oldCompletedWorker],
    { proj: { id: 'humanagent' } },
  );
  const handoffCardIdx = waitFeedHtml.indexOf('data-live-delegated-task="worker-handoff-1"');
  const doneOldCardIdx = waitFeedHtml.indexOf('data-live-delegated-task="worker-done-old-1"');
  assert.ok(handoffCardIdx >= 0 && doneOldCardIdx >= 0, 'handoff and old completed workers must render');

  const handoffCardSlice = waitFeedHtml.slice(handoffCardIdx, doneOldCardIdx);
  assert.match(handoffCardSlice, /live-activity-timer is-compact is-waiting/, 'handoff waiting worker must use calm .is-waiting timer');
  assert.match(handoffCardSlice, /data-activity-mode="waiting"/);
  assert.match(handoffCardSlice, /data-allow-stall="0"/);
  assert.match(handoffCardSlice, /已等待 /);
  assert.doesNotMatch(handoffCardSlice, /is-stalled/, 'waiting/handoff worker must never look timed out');
  assert.doesNotMatch(handoffCardSlice, /最近执行 /, 'waiting/handoff worker must not claim 最近执行');
  assert.doesNotMatch(handoffCardSlice, /疑似卡滞/, 'waiting/handoff worker tooltip must not warn 疑似卡滞');

  const doneOldCardSlice = waitFeedHtml.slice(doneOldCardIdx);
  assert.match(doneOldCardSlice, /live-activity-timer is-compact is-settled/, 'completed worker must use calm .is-settled timer');
  assert.match(doneOldCardSlice, /data-activity-mode="completed"/);
  assert.match(doneOldCardSlice, /data-allow-stall="0"/);
  assert.match(doneOldCardSlice, /完成于 /);
  assert.doesNotMatch(doneOldCardSlice, /data-last-activity-at=/, 'completed static timer must not carry live tick timestamp');
  assert.doesNotMatch(doneOldCardSlice, /is-stalled/, 'completed worker must never turn red');

  const liveCardIdx = waitFeedHtml.indexOf('data-live-delegated-task="worker-live-1"');
  const liveCardSlice = waitFeedHtml.slice(liveCardIdx, handoffCardIdx);
  assert.match(liveCardSlice, /live-activity-timer is-compact is-live-green/, 'active executing worker keeps green timer');
  assert.match(liveCardSlice, /最近执行 /);
  assert.match(liveCardSlice, /data-allow-stall="1"/);
}

// 3. Overview renders breathing pulse dot & green live-activity timer on single-project and CEO scopes
function mkOverviewContainer() {
  return {
    innerHTML: '',
    dataset: {},
    scrollTop: 0,
    querySelector: () => null,
    querySelectorAll: () => [],
  };
}

const singleProjContainer = mkOverviewContainer();
renderProjectCenterOverview(singleProjContainer, {
  proj: { id: 'humanagent', name: 'humanagent' },
  center: {
    projectId: 'humanagent',
    overview: {
      goal: { title: 'Goal X', currentStage: '执行中', source: 'active_root_task' },
      kpis: { inProgress: 1, pendingReview: 0, waiting: 0, needsAttention: 0 },
      executingNow: [
        {
          taskId: 'exec-1',
          title: 'Active Worker Task',
          owner: 'humanagent:implicit',
          ownerRole: 'worker',
          isRuntimeBusy: true,
          lastActivityAt: nowIso,
          updatedAt: nowIso,
          currentStep: 'Running tests',
        },
      ],
      workGoals: [
        {
          rootTaskId: 'goal-1',
          title: 'Root Goal',
          leader: 'humanagent:implicit',
          inProgressCount: 1,
          pendingReviewCount: 0,
          waitingCount: 0,
          doneNodes: 1,
          totalNodes: 3,
          hasBusyNode: true,
          lastActivityAt: nowIso,
        },
      ],
      recentDeliverables: [],
      needsAttention: [],
    },
  },
});
assert.match(singleProjContainer.innerHTML, /class="pc-item-card is-clickable is-live-running"/);
assert.match(singleProjContainer.innerHTML, /class="pulse-dot"/);
assert.match(singleProjContainer.innerHTML, /live-activity-timer is-compact is-live-green/);

const ceoContainer = mkOverviewContainer();
renderProjectCenterOverview(ceoContainer, {
  proj: { id: 'global', name: '全局总控' },
  center: {
    projectId: 'global',
    overview: {
      goal: { title: 'Global', currentStage: '执行中', source: 'project_workspace' },
      kpis: { inProgress: 1, pendingReview: 0, waiting: 0, needsAttention: 0 },
      tieredOverview: {
        isGlobalCeoScope: true,
        counts: { humanUrgent: 0, internalUrgent: 0, running: 1, completed: 0, projects: 1 },
        urgent: [],
        completed: [],
        runningByProject: [
          {
            projectId: 'humanagent',
            projectName: 'humanagent',
            inProgressCount: 1,
            pendingReviewCount: 0,
            waitingCount: 0,
            hasBusyNode: true,
            lastActivityAt: nowIso,
            latestUpdatedAt: nowIso,
            activeTasks: [
              {
                taskId: 'ceo-exec-1',
                title: 'Parallel Worker A',
                owner: 'humanagent:implicit',
                boardLane: 'in_progress',
                isRuntimeBusy: true,
                lastActivityAt: nowIso,
                updatedAt: nowIso,
                currentProgress: 'Building patch',
              },
            ],
          },
        ],
      },
    },
  },
});
assert.match(ceoContainer.innerHTML, /pc-project-task-row is-clickable is-live-running/);
assert.match(ceoContainer.innerHTML, /class="pulse-dot"/);
assert.match(ceoContainer.innerHTML, /live-activity-timer is-compact is-live-green/);

// 4. CEO Overview groups human & internal urgent items by Project, renders Project > Task hierarchy first,
//    standardizes `交互 Agent` naming, and never leaks raw `proj-xxxx:explicit`.
const ceoHierContainer = mkOverviewContainer();
renderProjectCenterOverview(ceoHierContainer, {
  proj: { id: 'global', name: '全局总控' },
  center: {
    projectId: 'global',
    overview: {
      goal: { title: 'Global', currentStage: '执行中', source: 'project_workspace' },
      kpis: { inProgress: 0, pendingReview: 2, waiting: 1, needsAttention: 3 },
      tieredOverview: {
        isGlobalCeoScope: true,
        counts: { humanUrgent: 1, internalUrgent: 2, running: 0, completed: 0, projects: 2 },
        urgent: [
          {
            kind: 'ask_user',
            urgentKind: 'ask_user',
            id: 't-human-1',
            sourceTaskId: 't-human-1',
            sourceProjectId: 'proj-jetson-1',
            sourceProjectName: 'Jetson',
            sourceActorLabel: 'Jetson · 交互 Agent',
            owner: 'proj-jetson-1:explicit',
            initiator: 'proj-jetson-1:explicit',
            rootTaskId: 't-root-j',
            rootTaskTitle: '主任务：单入口门户构建',
            displayTitle: '是否保留旧版兼容入口',
            question: '请确认是否继续保留旧入口？',
            handlerKind: 'human',
            actionGuidance: {
              handlerKind: 'human',
              handlerLabel: '由你处理',
              statusLabel: '待你决定',
              expectedInput: '请选择是否保留',
              routeTargetAgentKey: 'proj-jetson-1:explicit',
              routeTargetLabel: 'Jetson · 交互 Agent',
            },
            updatedAt: nowIso,
          },
          {
            kind: 'pending_review',
            urgentKind: 'pending_review',
            id: 't-rev-1',
            sourceTaskId: 't-rev-1',
            sourceProjectId: 'proj-jetson-1',
            sourceProjectName: 'Jetson',
            sourceActorLabel: 'Jetson · 交互 Agent',
            owner: 'proj-jetson-1:explicit',
            rootTaskId: 't-root-j',
            rootTaskTitle: '主任务：单入口门户构建',
            displayTitle: '等待最终验收日志完整落盘',
            question: '单入口与八图产物已验证可用',
            handlerKind: 'agent',
            actionGuidance: {
              handlerKind: 'agent',
              handlerLabel: '由 Jetson · 交互 Agent / 隐式 Agent 内部自动裁决',
              statusLabel: '内部待审',
              expectedInput: '系统内部自动裁决',
            },
            internalProgress: {
              state: 'awaiting_handler',
              label: '等待接收方验收',
              actorLabel: 'Jetson · 交互 Agent',
              lastActivityAt: new Date(Date.now() - 12 * 60 * 1000).toISOString(),
            },
            updatedAt: nowIso,
          },
          {
            kind: 'pending_review',
            urgentKind: 'pending_review',
            id: 't-rev-2',
            sourceTaskId: 't-rev-2',
            sourceProjectId: 'proj-xingchi-1',
            sourceProjectName: 'xingchi-auto',
            sourceActorLabel: 'xingchi-auto · 交互 Agent',
            owner: 'proj-xingchi-1:explicit',
            displayTitle: '离线落定最终签到分类与顺序回执',
            question: 'Offline integration verified',
            handlerKind: 'agent',
            actionGuidance: {
              handlerKind: 'agent',
              handlerLabel: '由 xingchi-auto · 交互 Agent / 隐式 Agent 内部自动裁决',
              statusLabel: '内部待审',
            },
            internalProgress: {
              state: 'awaiting_handler',
              label: '等待接收方验收',
              actorLabel: 'proj-xingchi-1:explicit',
              lastActivityAt: new Date(Date.now() - 8 * 60 * 1000).toISOString(),
            },
            updatedAt: nowIso,
          },
        ],
        completed: [],
        runningByProject: [],
      },
    },
  },
});

const ceoHtml = ceoHierContainer.innerHTML;
assert.match(ceoHtml, /data-pc-urgent-project="proj-jetson-1"/, 'CEO Overview must group urgent/internal items by project');
assert.match(ceoHtml, /data-pc-urgent-project="proj-xingchi-1"/);
assert.match(ceoHtml, /class="pc-urgent-hierarchy"/, 'each card must render Project > Task hierarchy header');
assert.match(ceoHtml, /主任务：单入口门户构建/);
assert.doesNotMatch(ceoHtml, /主任务：主任务：/);
const jCardStart = ceoHtml.indexOf('data-pc-source-task="t-rev-1"');
assert.ok(jCardStart > 0);
assert.ok(
  ceoHtml.indexOf('pc-urgent-hierarchy', jCardStart) < ceoHtml.indexOf('pc-status-badge', jCardStart),
  'Project > Task hierarchy must appear BEFORE status badges inside urgent card',
);
assert.match(ceoHtml, /交互 Agent/);
assert.doesNotMatch(ceoHtml, /显式 Agent/, 'CEO Overview must not display legacy 显式 Agent');
assert.doesNotMatch(ceoHtml, /等待接收方验收（proj-xingchi-1:explicit）/, 'raw agent key must be formatted to 交互 Agent');

console.log('session-live-delegated-overview-blackbox OK');
