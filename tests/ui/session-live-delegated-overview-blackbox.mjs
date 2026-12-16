import assert from 'node:assert/strict';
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
  availableOperations: [
    { op: 'stop', enabled: true },
    { op: 'remove', enabled: false },
  ],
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

const feedHtml = renderLiveDelegatedFeedHtml(
  [liveRoot, liveWorker, completedRoot],
  [liveRoot, liveWorker, completedRoot],
  { proj: { id: 'humanagent' } },
);

assert.match(feedHtml, /data-live-delegated-root="root-live-1"/);
assert.match(feedHtml, /data-live-delegated-task="worker-live-1"/);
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

console.log('session-live-delegated-overview-blackbox OK');
