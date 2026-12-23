import assert from 'node:assert/strict';
import {
  BOARD_COLUMN_SPECS,
  BOARD_FILTER_SPECS,
  BOARD_LIST_COLUMNS,
  normalizeBoardProjection,
  filterBoardColumns,
  renderBoardViewHtml,
} from '../../docs/ui/views/board-view.js';
import {
  renderBoardKanbanCardHtml,
  renderBoardListRowHtml,
} from '../../docs/ui/components/task-card.js';
import {
  resolveTaskFromCenterOrPool,
  renderTaskDetailDrawerHtml,
} from '../../docs/ui/components/task-detail-drawer.js';
import {
  renderSwarmBoardPanelHtml,
} from '../../docs/ui/components/swarm-board-panel.js';
import {
  MEMBER_BUSINESS_STATUS_META,
  MEMBER_RUNTIME_STATUS_META,
  isHealthyOnDemandRuntime,
  renderMembersViewHtml,
} from '../../docs/ui/views/members-view.js';
import {
  computeDagLayout,
  filterGraphByLeader,
  resolveGraphNodeFocusTab,
  renderGraphViewHtml,
} from '../../docs/ui/views/graph-view.js';
import {
  resolveTaskLastActivityAt,
  patchTaskLiveActivityInState,
  resolveCallChainStall,
} from '../../docs/ui/operators/task-activity.js';
import {
  coalesceLiveJournalEntries,
  buildTaskJournalStreamView,
} from '../../docs/ui/views/session/message-list.js';

// Fixture strictly adhering to #30 `/api/projects/{id}/center` JSON contract
const SAMPLE_CENTER = {
  ok: true,
  projectId: 'proj-alpha',
  projectName: 'Alpha 引擎',
  rootTaskId: null,
  tasksVersion: 19,
  board: {
    scope: 'project',
    rootTaskId: null,
    goalTitle: null,
    leader: 'proj-alpha:implicit',
    counts: { all: 4, mine: 2, pendingReview: 1, done: 1 },
    columns: {
      pending: [
        {
          taskId: 'task-wait-dead',
          title: '集成测试与验收',
          owner: 'proj-alpha:worker-qa',
          issuer: 'proj-alpha:implicit',
          role: 'worker',
          status: 'queued',
          boardLane: 'waiting',
          businessStatus: 'waiting_dependency',
          runtimeStatus: 'not_started',
          currentProgress: '等待后端接口产出后开始回归',
          writeScope: ['tests/e2e/alpha.mjs'],
          dependsOn: ['task-dead-api'],
          dependents: [],
          waitingReason: '等待上游「构建后端投影接口」提交结果，但上游已失败终止',
          deadProducer: true,
          recoveryOwner: 'proj-alpha:implicit',
          deliveryOutcome: null,
          reportPath: null,
          directive: '执行完整黑盒端到端回归并提交验收证据',
          deliverableSummary: '',
          activityFeed: [
            { ts: '2026-12-13T10:00:00Z', kind: 'task.created', label: '创建任务', summary: '由执行负责人委派' },
            { ts: '2026-12-13T10:05:00Z', kind: 'task.waiting', label: '等待上游依赖', summary: '依赖 task-dead-api' },
          ],
          technicalDetails: {
            taskId: 'task-wait-dead',
            parentTaskId: 'task-root-1',
            ticketId: null,
            bugIds: ['BUG-101'],
            ownerEpoch: 2,
            turnCount: 0,
            deliveryVersion: 0,
            deliveryEventId: null,
            providerId: 'rcc',
            model: 'gpt-5',
            totalTokens: 0,
            workspaceCwd: '/tmp/alpha',
            reviewReceiptsCount: 0,
          },
          availableOperations: [
            { op: 'stop', enabled: true },
            { op: 'close', enabled: false, reason: '尚无交付结果' },
          ],
          updatedAt: '2026-12-13T10:05:00Z',
        },
      ],
      in_progress: [
        {
          taskId: 'task-root-1',
          title: '实现 Project Center 视图与投影',
          owner: 'proj-alpha:implicit',
          issuer: 'proj-alpha:explicit',
          role: 'implicit',
          status: 'running',
          boardLane: 'running',
          businessStatus: 'executing',
          runtimeStatus: 'running',
          currentProgress: '正在并行推进后端投影与前端视图',
          writeScope: ['docs/ui/views/'],
          dependsOn: [],
          dependents: ['task-review-1', 'task-wait-dead'],
          deliveryOutcome: null,
          reportPath: null,
          directive: '交付 Overview / Board / Members / Graph 四大核心视图',
          deliverableSummary: '',
          activityFeed: [
            { ts: '2026-12-13T09:50:00Z', kind: 'task.started', label: '开始编排执行', summary: '拆分 3 个独立子任务' },
          ],
          technicalDetails: {
            taskId: 'task-root-1',
            parentTaskId: null,
            ticketId: 'TK-9',
            bugIds: ['FEAT-22'],
            ownerEpoch: 4,
            turnCount: 3,
            deliveryVersion: 1,
            deliveryEventId: 'ev-9001',
            providerId: 'rcc',
            model: 'claude-4',
            totalTokens: 18420,
            workspaceCwd: '/tmp/alpha',
            reviewReceiptsCount: 0,
          },
          availableOperations: [],
          updatedAt: '2026-12-13T10:06:00Z',
        },
      ],
      pending_review: [
        {
          taskId: 'task-review-1',
          title: '审查前端看板组件',
          owner: 'proj-alpha:reviewer-1',
          issuer: 'proj-alpha:implicit',
          role: 'reviewer',
          status: 'ready_for_review',
          boardLane: 'ready_for_review',
          businessStatus: 'pending_review',
          runtimeStatus: 'released',
          currentProgress: 'Worker 已提交实现，等待独立 Reviewer 验收',
          writeScope: ['docs/ui/views/board-view.js'],
          dependsOn: ['task-root-1'],
          dependents: [],
          deliveryOutcome: 'executed_pending_review',
          reportPath: 'docs/reviews/board-review.md',
          directive: '核查表驱动唯一性与真实黑盒行为',
          deliverableSummary: '已完成看板 Kanban 与 List 视图并附带完整测试。',
          activityFeed: [
            { ts: '2026-12-13T10:04:00Z', kind: 'peer.handoff', label: '成员直接交接', summary: 'Worker 直接唤醒 Reviewer' },
          ],
          technicalDetails: {
            taskId: 'task-review-1',
            parentTaskId: 'task-root-1',
            ticketId: null,
            bugIds: ['FEAT-22'],
            ownerEpoch: 1,
            turnCount: 2,
            deliveryVersion: 2,
            deliveryEventId: 'ev-9002',
            providerId: 'rcc',
            model: 'gpt-6',
            totalTokens: 9200,
            workspaceCwd: '/tmp/alpha',
            reviewReceiptsCount: 1,
          },
          availableOperations: [
            { op: 'close', enabled: true },
            { op: 'audit', enabled: true },
          ],
          updatedAt: '2026-12-13T10:04:00Z',
        },
      ],
      done: [
        {
          taskId: 'task-done-schema',
          title: '定义 Project Center JSON Schema',
          owner: 'proj-alpha:implicit',
          issuer: 'proj-alpha:explicit',
          role: 'worker',
          status: 'succeeded',
          boardLane: 'completed',
          businessStatus: 'completed',
          runtimeStatus: 'released',
          currentProgress: '已交付并验收',
          writeScope: ['crates/ha-operators/src/subjects/s11_project_center/project_center_op.rs'],
          dependsOn: [],
          dependents: ['task-root-1'],
          deliveryOutcome: 'verified_delivered',
          reportPath: 'docs/reviews/schema-report.md',
          directive: '输出完整 JSON 协议契约',
          deliverableSummary: '全部字段已锁定并在前后端对齐。',
          activityFeed: [],
          technicalDetails: {
            taskId: 'task-done-schema',
            parentTaskId: 'task-root-1',
            ticketId: null,
            bugIds: [],
            ownerEpoch: 1,
            turnCount: 1,
            deliveryVersion: 1,
            deliveryEventId: 'ev-9000',
            providerId: 'rcc',
            model: 'gpt-5',
            totalTokens: 4100,
            workspaceCwd: '/tmp/alpha',
            reviewReceiptsCount: 1,
          },
          availableOperations: [{ op: 'reopen', enabled: true }],
          updatedAt: '2026-12-13T09:40:00Z',
        },
      ],
    },
  },
  members: {
    management: [
      {
        agentKey: 'proj-alpha:explicit',
        role: 'explicit',
        displayTitle: 'Alpha 项目经理',
        activeOwnedCount: 1,
        delegatedCount: 3,
        pendingAcceptanceCount: 1,
        businessStatus: 'idle',
        runtimeStatus: 'released',
        lastActivityAt: '2026-12-13T10:02:00Z',
      },
      {
        agentKey: 'proj-alpha:implicit',
        role: 'implicit',
        displayTitle: 'Alpha 执行负责人',
        activeOwnedCount: 2,
        delegatedCount: 4,
        pendingAcceptanceCount: 1,
        businessStatus: 'executing',
        runtimeStatus: 'running',
        lastActivityAt: '2026-12-13T10:06:00Z',
      },
    ],
    execution: [
      {
        agentKey: 'proj-alpha:worker-qa',
        role: 'worker',
        taskId: 'task-wait-dead',
        taskTitle: '集成测试与验收',
        writeScope: ['tests/e2e/alpha.mjs'],
        latestProgress: '等待上游接口产出',
        businessStatus: 'waiting_dependency',
        runtimeStatus: 'not_started',
        lastActivityAt: '2026-12-13T10:05:00Z',
      },
      {
        agentKey: 'proj-alpha:reviewer-1',
        role: 'reviewer',
        taskId: 'task-review-1',
        taskTitle: '审查前端看板组件',
        writeScope: ['docs/ui/views/board-view.js'],
        latestProgress: '已提交审查结论，等待收口',
        businessStatus: 'submitted',
        runtimeStatus: 'released',
        lastActivityAt: '2026-12-13T10:04:00Z',
      },
      {
        agentKey: 'proj-alpha:patrol-1',
        role: 'patrol',
        taskId: 'task-patrol-offline',
        taskTitle: '后台巡检探针',
        writeScope: [],
        latestProgress: '心跳超时',
        businessStatus: 'failed',
        runtimeStatus: 'offline',
        lastActivityAt: '2026-12-13T09:10:00Z',
      },
    ],
  },
  graph: {
    nodes: [
      {
        taskId: 'task-root-1',
        title: '实现 Project Center 视图与投影',
        owner: 'proj-alpha:implicit',
        role: 'implicit',
        status: 'running',
        businessStatus: 'executing',
        runtimeStatus: 'running',
        waitingReason: null,
        deadProducer: false,
        recoveryOwner: null,
        deliveryOutcome: null,
        reportPath: null,
      },
      {
        taskId: 'task-dead-api',
        title: '构建后端投影接口',
        owner: 'proj-alpha:worker-be',
        role: 'worker',
        status: 'failed',
        businessStatus: 'failed',
        runtimeStatus: 'released',
        waitingReason: null,
        deadProducer: false,
        recoveryOwner: null,
        deliveryOutcome: null,
        reportPath: null,
      },
      {
        taskId: 'task-wait-dead',
        title: '集成测试与验收',
        owner: 'proj-alpha:worker-qa',
        role: 'worker',
        status: 'queued',
        businessStatus: 'waiting_dependency',
        runtimeStatus: 'not_started',
        waitingReason: '等待上游「构建后端投影接口」提交结果，但上游已失败终止',
        deadProducer: true,
        recoveryOwner: 'proj-alpha:implicit',
        deliveryOutcome: null,
        reportPath: null,
      },
      {
        taskId: 'task-review-1',
        title: '审查前端看板组件',
        owner: 'proj-alpha:reviewer-1',
        role: 'reviewer',
        status: 'ready_for_review',
        businessStatus: 'pending_review',
        runtimeStatus: 'released',
        waitingReason: null,
        deadProducer: false,
        recoveryOwner: null,
        deliveryOutcome: 'executed_pending_review',
        reportPath: 'docs/reviews/board-review.md',
      },
      {
        taskId: 'task-other-root',
        title: '独立支线：文档整理',
        owner: 'proj-alpha:implicit',
        role: 'implicit',
        status: 'succeeded',
        businessStatus: 'completed',
        runtimeStatus: 'released',
        waitingReason: null,
        deadProducer: false,
        recoveryOwner: null,
        deliveryOutcome: 'verified_delivered',
        reportPath: 'docs/summary.md',
      },
    ],
    edges: [
      { from: 'task-root-1', to: 'task-dead-api', kind: 'decomposition', satisfied: false, waitingReason: null },
      { from: 'task-root-1', to: 'task-wait-dead', kind: 'decomposition', satisfied: false, waitingReason: null },
      { from: 'task-root-1', to: 'task-review-1', kind: 'decomposition', satisfied: true, waitingReason: null },
      { from: 'task-dead-api', to: 'task-wait-dead', kind: 'dependency', satisfied: false, waitingReason: '上游失败未产出' },
      { from: 'task-root-1', to: 'task-review-1', kind: 'dependency', satisfied: true, waitingReason: null },
    ],
    leaders: [
      { rootTaskId: 'task-root-1', title: '实现 Project Center 视图与投影', leader: 'proj-alpha:implicit' },
      { rootTaskId: 'task-other-root', title: '独立支线：文档整理', leader: 'proj-alpha:implicit' },
    ],
  },
};

// 1. Board Dual Scope, Filter Bar, Kanban + List, and Fail-Closed `availableOperations`
const normProjectBoard = normalizeBoardProjection(SAMPLE_CENTER.board, [], {
  viewerAgentKey: 'proj-alpha:implicit',
});
assert.equal(normProjectBoard.scope, 'project');
assert.deepEqual(normProjectBoard.counts, { all: 4, mine: 2, pendingReview: 1, done: 1, failed: 0, stopped: 0, ended: 1 });
assert.equal(BOARD_COLUMN_SPECS.length, 4);
assert.equal(BOARD_COLUMN_SPECS.find((c) => c.key === 'done')?.label, '已结束');
assert.equal(BOARD_FILTER_SPECS.length, 4);
assert.equal(BOARD_FILTER_SPECS.find((f) => f.id === 'done')?.label, '已结束');
assert.deepEqual(BOARD_LIST_COLUMNS, ['工作内容', '负责人', '状态', '当前进展', '依赖', '交付']);

const mineFiltered = filterBoardColumns(normProjectBoard, {
  filter: 'mine',
  viewerAgentKey: 'proj-alpha:implicit',
});
assert.equal(mineFiltered.in_progress.length, 1);
assert.equal(mineFiltered.done.length, 1);
assert.equal(mineFiltered.pending.length, 1, 'mine filter includes tasks issued by viewer');

const reviewOnly = filterBoardColumns(normProjectBoard, { filter: 'pendingReview' });
assert.equal(reviewOnly.pending_review.length, 1);
assert.equal(reviewOnly.in_progress.length, 0);
assert.equal(reviewOnly.pending.length, 0);
assert.equal(reviewOnly.done.length, 0);

const kanbanHtml = renderBoardViewHtml(
  {
    projId: 'proj-alpha',
    projDisplayName: 'Alpha 引擎',
    viewerAgentKey: 'proj-alpha:implicit',
    board: normProjectBoard,
    leaders: SAMPLE_CENTER.graph.leaders,
  },
  { filter: 'all', viewMode: 'kanban' },
);
assert.ok(kanbanHtml.includes('pc-board-top-bar'), 'Board renders single compact .pc-board-top-bar header');
assert.ok(kanbanHtml.includes('data-board-mode="swarm"'), 'Board includes 3rd peer Swarm viewMode toggle');
assert.ok(kanbanHtml.includes('data-board-view="kanban"'), 'Kanban view renders');
for (const col of BOARD_COLUMN_SPECS) {
  assert.ok(kanbanHtml.includes(`data-board-col="${col.key}"`), `Kanban renders column ${col.key}`);
  assert.ok(kanbanHtml.includes(col.label), `Kanban renders label ${col.label}`);
}
for (const f of BOARD_FILTER_SPECS) {
  assert.ok(kanbanHtml.includes(`data-board-filter="${f.id}"`), `Filter pill ${f.id} renders`);
}
// Strict backend `availableOperations`: task-root-1 has empty availableOperations -> zero op buttons
const emptyOpsCard = renderBoardKanbanCardHtml(SAMPLE_CENTER.board.columns.in_progress[0]);
for (const attr of ['data-close-task', 'data-stop-task', 'data-resume-task', 'data-reopen-task', 'data-archive-task', 'data-audit-task']) {
  assert.ok(!emptyOpsCard.includes(attr), `Empty availableOperations Kanban card must not render ${attr}`);
}
const reviewCard = renderBoardKanbanCardHtml(SAMPLE_CENTER.board.columns.pending_review[0]);
assert.ok(reviewCard.includes('data-close-task="task-review-1"'), 'Enabled close op renders');
assert.ok(reviewCard.includes('data-audit-task="task-review-1"'), 'Enabled audit op renders');
assert.ok(!reviewCard.includes('data-stop-task='), 'Unlisted stop op stays Fail-Closed');

const readonlyCard = renderBoardKanbanCardHtml(SAMPLE_CENTER.board.columns.pending_review[0], { readOnly: true });
assert.ok(!/<button\b/i.test(readonlyCard), 'readOnly Kanban card emits 0 <button> tags');
const readonlyRow = renderBoardListRowHtml(SAMPLE_CENTER.board.columns.pending_review[0], { readOnly: true });
assert.ok(!/<button\b/i.test(readonlyRow), 'readOnly List row emits 0 <button> tags');

// List mode renders exact 6 table columns and same tasks
const listHtml = renderBoardViewHtml(
  {
    projId: 'proj-alpha',
    projDisplayName: 'Alpha 引擎',
    viewerAgentKey: 'proj-alpha:implicit',
    board: normProjectBoard,
    leaders: SAMPLE_CENTER.graph.leaders,
  },
  { filter: 'all', viewMode: 'list' },
);
assert.ok(listHtml.includes('data-board-view="list"'), 'List view renders');
for (const colTitle of BOARD_LIST_COLUMNS) {
  assert.ok(listHtml.includes(`<th>${colTitle}</th>`), `List table includes column ${colTitle}`);
}
assert.ok(listHtml.includes('data-board-open-task="task-review-1"'), 'List view includes underlying tasks');

// Task/Leader scoped Board header & breadcrumb
const scopedBoard = normalizeBoardProjection(
  {
    ...SAMPLE_CENTER.board,
    scope: 'task',
    rootTaskId: 'task-root-1',
    goalTitle: '实现 Project Center 视图与投影',
    leader: 'proj-alpha:implicit',
  },
  [],
  { rootTaskId: 'task-root-1' },
);
const scopedBoardHtml = renderBoardViewHtml(
  {
    projId: 'proj-alpha',
    projDisplayName: 'Alpha 引擎',
    board: scopedBoard,
    leaders: SAMPLE_CENTER.graph.leaders,
  },
  { filter: 'all', viewMode: 'kanban' },
);
assert.ok(scopedBoardHtml.includes('data-board-scope="task"'), 'Scoped board sets task scope attribute');
assert.ok(scopedBoardHtml.includes('data-board-scope-clear="1"'), 'Scoped board provides breadcrumb back to Project Board');
assert.ok(scopedBoardHtml.includes('返回项目看板'), 'Scoped board breadcrumb uses readable Chinese label');
assert.ok(scopedBoardHtml.includes('实现 Project Center 视图与投影'), 'Scoped board displays goal title');
assert.ok(scopedBoardHtml.includes('后台编排'), 'Scoped board displays human-readable Leader label');

// Terminal breakdown (succeeded / failed / stopped) and failed/stopped card badges
const mixedTerminalBoard = normalizeBoardProjection({
  scope: 'project',
  counts: { all: 3, mine: 1, pendingReview: 0, done: 1, failed: 1, stopped: 1, ended: 3 },
  columns: {
    pending: [],
    in_progress: [],
    pending_review: [],
    done: [
      { taskId: 't-ok', title: '成功任务', owner: 'proj-alpha:worker-1', role: 'worker', status: 'succeeded', businessStatus: 'completed', runtimeStatus: 'released', availableOperations: [] },
      { taskId: 't-fail', title: '失败任务', owner: 'proj-alpha:worker-2', role: 'worker', status: 'failed', terminalOutcome: 'failed', businessStatus: 'failed', runtimeStatus: 'released', availableOperations: [] },
      { taskId: 't-stop', title: '已停止任务', owner: 'proj-alpha:worker-3', role: 'worker', status: 'stopped', terminalOutcome: 'stopped', businessStatus: 'idle', runtimeStatus: 'released', availableOperations: [] },
    ],
  },
});
const mixedBoardHtml = renderBoardViewHtml({
  projId: 'proj-alpha',
  projDisplayName: 'Alpha 引擎',
  board: mixedTerminalBoard,
  leaders: [],
}, { filter: 'all', viewMode: 'kanban' });
assert.ok(mixedBoardHtml.includes('已结束 <strong>3</strong>'), 'Board KPI shows total ended count');
assert.ok(mixedBoardHtml.includes('成功 1 / 失败 1 / 已停止 1'), 'Board renders separated succeeded/failed/stopped breakdown');
assert.ok(mixedBoardHtml.includes('data-terminal-outcome="failed"'), 'Failed card in 已结束 column renders failed terminal badge');
assert.ok(mixedBoardHtml.includes('data-terminal-outcome="stopped"'), 'Stopped card in 已结束 column renders stopped terminal badge');
assert.ok(!mixedBoardHtml.includes('data-swarm-board-panel="1"'), 'Kanban Board view must NOT stack Swarm board panel underneath');
assert.ok(!mixedBoardHtml.includes('id="board-todos"'), 'Kanban Board view must NOT stack Design/Todo clutter');

const swarmBoardTabHtml = renderBoardViewHtml({
  projId: 'proj-alpha',
  projDisplayName: 'Alpha 引擎',
  board: mixedTerminalBoard,
  leaders: [],
  swarmBoard: { members: [], messages: [] },
}, { filter: 'all', viewMode: 'swarm' });
assert.ok(swarmBoardTabHtml.includes('data-swarm-board-panel="1"'), 'Swarm viewMode renders Swarm board panel as a clean peer sub-view');
assert.ok(!swarmBoardTabHtml.includes('pc-kanban-grid'), 'Swarm viewMode does NOT render Kanban grid simultaneously');

// 2. Task Detail Drawer: dependencies, full deliverable content, activity log, technical details, Fail-Closed ops
const resolvedDeadTask = resolveTaskFromCenterOrPool('task-wait-dead', SAMPLE_CENTER);
assert.ok(resolvedDeadTask, 'resolveTaskFromCenterOrPool resolves task from center');
assert.equal(resolvedDeadTask.deadProducer, true);
assert.equal(resolvedDeadTask.recoveryOwner, 'proj-alpha:implicit');
assert.deepEqual(resolvedDeadTask.dependsOn, ['task-dead-api']);

const longDeliverable = '## 完整交付报告\n\n' + '验收条目详情说明。'.repeat(80) + '\n\n结尾标记-FINAL-UNTRUNCATED';
const drawerHtml = renderTaskDetailDrawerHtml(
  resolveTaskFromCenterOrPool('task-review-1', SAMPLE_CENTER),
  { center: SAMPLE_CENTER, deliverableContent: longDeliverable, focusTab: 'summary' },
);
assert.ok(drawerHtml.includes('独立 Reviewer') || drawerHtml.includes('proj-alpha:reviewer-1'), 'Drawer displays owner');
assert.ok(drawerHtml.includes('data-drawer-select-task="task-root-1"'), 'Drawer renders clickable upstream dependency');
assert.ok(drawerHtml.includes('结尾标记-FINAL-UNTRUNCATED'), 'Drawer renders complete untruncated deliverable content');
assert.ok(drawerHtml.includes('docs/reviews/board-review.md'), 'Drawer displays deliverable report path');
assert.ok(drawerHtml.includes('成员直接交接'), 'Drawer displays human-readable activity log');
assert.ok(drawerHtml.includes('<details class="pc-drawer-section" data-drawer-technical="1"'), 'Drawer renders collapsible technical details');
assert.ok(drawerHtml.includes('ev-9002'), 'Technical details contain deliveryEventId');
assert.ok(drawerHtml.includes('data-drawer-op="close"'), 'Drawer renders enabled backend op');
assert.ok(!drawerHtml.includes('data-drawer-op="stop"'), 'Drawer omits disabled/unlisted backend ops');

const deadDrawerHtml = renderTaskDetailDrawerHtml(resolvedDeadTask, { center: SAMPLE_CENTER, focusTab: 'dependencies' });
assert.ok(deadDrawerHtml.includes('data-drawer-blocker-banner="1"'), 'Drawer highlights dead producer blocker banner');
assert.ok(deadDrawerHtml.includes('上游生产者已终止'), 'Drawer flags dead producer clearly');
assert.ok(deadDrawerHtml.includes('后台编排'), 'Drawer shows recovery owner');

const inlineDeliverableDrawerHtml = renderTaskDetailDrawerHtml({
  taskId: 'task-inline-deliv',
  title: '无 reportPath 的完整交付',
  owner: 'proj-alpha:worker-1',
  role: 'worker',
  status: 'succeeded',
  reportPath: null,
  deliverableSummary: '简短摘要',
  deliverableContent: '## 正文交付\n\n完整交付内容-INLINE-FULL',
  availableOperations: [],
}, { focusTab: 'deliverable' });
assert.ok(inlineDeliverableDrawerHtml.includes('完整交付内容-INLINE-FULL'), 'Drawer prefers task.deliverableContent over summary when no reportPath');

// 3. Members View: Management + Execution groups & Dual Business + Runtime Status
assert.ok(Object.keys(MEMBER_BUSINESS_STATUS_META).length >= 7);
assert.ok(Object.keys(MEMBER_RUNTIME_STATUS_META).length >= 4);
assert.equal(isHealthyOnDemandRuntime('waiting_dependency', 'not_started'), true, 'waiting_dependency + not_started is healthy');
assert.equal(isHealthyOnDemandRuntime('submitted', 'released'), true, 'submitted + released is healthy');
assert.equal(isHealthyOnDemandRuntime('completed', 'released'), true, 'completed + released is healthy');
assert.equal(isHealthyOnDemandRuntime('failed', 'offline'), false, 'failed + offline is NOT healthy');
assert.equal(isHealthyOnDemandRuntime('executing', 'released'), false, 'executing + released is NOT healthy');

const membersHtml = renderMembersViewHtml(SAMPLE_CENTER.members, {
  center: SAMPLE_CENTER,
  projectName: 'Alpha 引擎',
});
assert.ok(membersHtml.includes('data-members-section="management"'), 'Members renders Management group');
assert.ok(membersHtml.includes('data-members-section="execution"'), 'Members renders Execution group');
assert.ok(membersHtml.includes('持有中 <strong>2</strong>'), 'Leader card renders held count');
assert.ok(membersHtml.includes('已委派 <strong>4</strong>'), 'Leader card renders delegated count');
assert.ok(membersHtml.includes('待验收 <strong>1</strong>'), 'Leader card renders pending acceptance count');
assert.ok(membersHtml.includes('data-business-status="waiting_dependency"'), 'Execution card shows Business Status badge');
assert.ok(membersHtml.includes('data-runtime-status="not_started"'), 'Execution card shows Runtime Status badge');
assert.ok(membersHtml.includes('data-business-status="submitted"'), 'Submitted member shows Business Status badge');
assert.ok(membersHtml.includes('data-runtime-status="released"'), 'Released member shows Runtime Status badge');
assert.ok(membersHtml.includes('data-runtime-health="healthy_on_demand"'), 'Waiting/submitted member with released/not_started runtime is explicitly marked healthy');
assert.ok(membersHtml.includes('is-offline'), 'Offline member card is flagged distinctly');
assert.ok(membersHtml.includes('data-member-open-task="task-wait-dead"'), 'Clicking member task triggers detail drawer');
assert.ok(membersHtml.includes('data-member-open-board="task-root-1"'), 'Leader card offers jump to scoped Board');
assert.ok(membersHtml.includes('data-member-open-graph="task-root-1"'), 'Leader card offers jump to scoped Graph');

// 4. Graph DAG View: decomposition vs dependency edges, deadProducer highlight, Leader subgraph filter
const fullLayout = computeDagLayout(SAMPLE_CENTER.graph.nodes, SAMPLE_CENTER.graph.edges);
assert.equal(fullLayout.nodes.length, 5);
assert.equal(fullLayout.edges.length, 5);
const rootBox = fullLayout.nodes.find((b) => b.node.taskId === 'task-root-1');
const waitBox = fullLayout.nodes.find((b) => b.node.taskId === 'task-wait-dead');
assert.ok(waitBox.layer > rootBox.layer, 'Dependent node is placed in a later topological layer');
assert.ok(waitBox.x > rootBox.x, 'Downstream node X coordinate is strictly to the right of upstream');

const subgraph = filterGraphByLeader(SAMPLE_CENTER.graph, 'task-root-1');
assert.equal(subgraph.nodes.length, 4, 'Leader subgraph includes root + decomposition children + dependency producers');
assert.ok(!subgraph.nodes.some((n) => n.taskId === 'task-other-root'), 'Leader subgraph excludes unrelated root');

const graphHtml = renderGraphViewHtml(SAMPLE_CENTER.graph, { rootTaskId: 'task-root-1' });
assert.ok(graphHtml.includes('<svg class="pc-graph-svg"'), 'Graph renders layered SVG');
assert.ok(graphHtml.includes('data-edge-kind="decomposition"') && graphHtml.includes('stroke-dasharray="5 4"'), 'Decomposition edges render dashed');
assert.ok(graphHtml.includes('data-edge-kind="dependency"') && graphHtml.includes('data-edge-satisfied="true"'), 'Satisfied dependency edge renders');
assert.ok(graphHtml.includes('data-edge-kind="dependency"') && graphHtml.includes('data-edge-satisfied="false"'), 'Waiting dependency edge renders');
assert.ok(graphHtml.includes('data-dead-producer="true"'), 'Graph flags deadProducer node');
assert.ok(graphHtml.includes('data-graph-dead-producer-alert="1"'), 'Graph displays top deadProducer alert banner');
assert.ok(graphHtml.includes('恢复人：后台编排') || graphHtml.includes('恢复负责人：<strong>后台编排</strong>'), 'Graph displays recoveryOwner');
assert.ok(graphHtml.includes('等待上游「构建后端投影接口」提交结果'), 'Graph displays exact waitingReason');
assert.equal(graphHtml.includes('pc-filter-pills'), false, 'Graph must NOT render .pc-filter-pills multi-button wall');
assert.equal(graphHtml.includes('data-graph-leader-pill'), false, 'Graph must NOT render leader pill buttons');
assert.ok(graphHtml.includes('data-graph-toolbar="1"'), 'Graph renders compact toolbar');
assert.ok(graphHtml.includes('data-graph-global-toggle="1"'), 'Graph renders global view toggle');
assert.ok(graphHtml.includes('data-graph-leader-select="1"'), 'Graph renders Leader subgraph dropdown');
assert.ok(graphHtml.includes('data-graph-global-status="1"'), 'Graph renders global status summary bar');
assert.ok(graphHtml.includes('data-graph-tree="task-root-1"'), 'Graph renders per-root semantic tree container');
assert.ok(graphHtml.includes('data-node-local-dep='), 'Graph nodes render local dependency status pill');
assert.ok(graphHtml.includes('data-socket-in=') && graphHtml.includes('data-socket-out='), 'Graph nodes render input and output sockets');

// Rich backend semantic tree payload: critical path, sockets, global & local status, historical toggle
const richSemanticGraphHtml = renderGraphViewHtml({
  nodes: [
    {
      taskId: 'tree-a',
      title: 'Ticket [tkt-proj-001] [BUG-proj-001] 修复主窗口渲染卡顿',
      semanticTitle: '修复主窗口渲染卡顿',
      semanticRoleLabel: '目标负责',
      semanticSummary: '协调 Worker 修复渲染路径并复验',
      recordBadges: ['BUG-001', 'TKT-001'],
      treeRootId: 'tree-a',
      owner: 'proj-alpha:explicit',
      role: 'explicit',
      status: 'waiting',
      businessStatus: 'waiting_dependency',
      runtimeStatus: 'released',
      localDepStatus: 'waiting_upstream',
      localDepLabel: '等待前置完成',
      upstreamTotal: 1,
      upstreamSatisfied: 0,
      downstreamCount: 1,
      onCriticalPath: true,
      criticalRole: 'path',
      inSocket: 'critical_dead',
      outSocket: 'critical_active',
    },
    {
      taskId: 'tree-a-leaf',
      title: '实施渲染批量提交',
      semanticTitle: '实施渲染批量提交',
      semanticRoleLabel: '工程实施',
      semanticSummary: '上游失败阻断待恢复',
      recordBadges: ['BUG-001'],
      treeRootId: 'tree-a',
      owner: 'proj-alpha:worker-1',
      role: 'worker',
      status: 'queued',
      businessStatus: 'waiting_dependency',
      runtimeStatus: 'not_started',
      waitingReason: '等待上游产出构建产物',
      deadProducer: true,
      recoveryOwner: 'proj-alpha:implicit',
      localDepStatus: 'blocked_dead_upstream',
      localDepLabel: '上游已终止阻断',
      upstreamTotal: 1,
      upstreamSatisfied: 0,
      downstreamCount: 0,
      onCriticalPath: true,
      criticalRole: 'bottleneck',
      inSocket: 'critical_dead',
      outSocket: 'none',
    },
    {
      taskId: 'hist-root',
      title: '历史已归档任务树',
      semanticTitle: '历史已归档任务树',
      treeRootId: 'hist-root',
      owner: 'proj-alpha:implicit',
      role: 'implicit',
      status: 'succeeded',
      businessStatus: 'completed',
      runtimeStatus: 'released',
      localDepStatus: 'no_dependencies',
      inSocket: 'none',
      outSocket: 'none',
      onCriticalPath: false,
      criticalRole: 'none',
    },
  ],
  edges: [
    {
      from: 'tree-a',
      to: 'tree-a-leaf',
      kind: 'decomposition',
      satisfied: false,
      onCriticalPath: true,
      visualKind: 'critical_dead',
      waitingReason: '等待上游产出构建产物',
    },
  ],
  leaders: [
    { rootTaskId: 'tree-a', title: '修复主窗口渲染卡顿', leader: 'proj-alpha:explicit', isActive: true },
    { rootTaskId: 'hist-root', title: '历史已归档任务树', leader: 'proj-alpha:implicit', isActive: false },
  ],
  trees: [
    {
      rootTaskId: 'tree-a',
      semanticTitle: '修复主窗口渲染卡顿',
      recordBadges: ['BUG-001'],
      leader: 'proj-alpha:explicit',
      isActive: true,
      globalStatus: 'critical_blocked',
      globalStatusLabel: '死上游阻断',
      globalStatusBadgeCls: 'pc-biz-failed',
      doneNodes: 0,
      totalNodes: 2,
      criticalPathNodeIds: ['tree-a', 'tree-a-leaf'],
      bottleneckTaskId: 'tree-a-leaf',
      bottleneckTitle: '实施渲染批量提交',
      nodeIds: ['tree-a', 'tree-a-leaf'],
    },
    {
      rootTaskId: 'hist-root',
      semanticTitle: '历史已归档任务树',
      recordBadges: [],
      leader: 'proj-alpha:implicit',
      isActive: false,
      globalStatus: 'completed',
      globalStatusLabel: '已闭环完成',
      globalStatusBadgeCls: 'pc-biz-completed',
      doneNodes: 1,
      totalNodes: 1,
      criticalPathNodeIds: ['hist-root'],
      nodeIds: ['hist-root'],
    },
  ],
  globalSummary: {
    globalStatus: 'critical_blocked',
    globalStatusLabel: '死上游阻断',
    globalStatusBadgeCls: 'pc-biz-failed',
    activeTrees: 1,
    totalTrees: 2,
    doneNodes: 1,
    totalNodes: 3,
    waitingNodes: 2,
    deadNodes: 1,
    bottleneckTaskId: 'tree-a-leaf',
    bottleneckTitle: '实施渲染批量提交',
  },
}, { rootTaskId: '', showHistorical: false });
assert.ok(richSemanticGraphHtml.includes('data-global-status="critical_blocked"'), 'Global bar reflects backend critical_blocked status');
assert.ok(richSemanticGraphHtml.includes('data-edge-visual="critical_dead"') && richSemanticGraphHtml.includes('data-critical-path="true"'), 'Critical Path edges render dedicated visualKind and critical highlight');
assert.ok(richSemanticGraphHtml.includes('data-critical-socket="true"') && richSemanticGraphHtml.includes('data-socket-in="critical_dead"'), 'Critical Path sockets highlight distinctly');
assert.ok(richSemanticGraphHtml.includes('上游已终止阻断 (0/1)'), 'Local dependency status pill renders exact fraction');
assert.ok(richSemanticGraphHtml.includes('⚠ 关键瓶颈'), 'Critical bottleneck chip renders on bottleneck node');
assert.ok(richSemanticGraphHtml.includes('data-graph-history-toggle="1"'), 'Global view collapses historical trees behind toggle when active trees exist');
assert.equal(richSemanticGraphHtml.includes('data-graph-tree="hist-root"'), false, 'Historical tree is omitted until toggled on');

const richWithHistoryHtml = renderGraphViewHtml({
  nodes: [{ taskId: 'tree-a', title: 'A', status: 'running', businessStatus: 'executing', runtimeStatus: 'running' }, { taskId: 'hist-root', title: 'Hist', status: 'succeeded', businessStatus: 'completed', runtimeStatus: 'released' }],
  edges: [],
  leaders: [
    { rootTaskId: 'tree-a', title: 'A', leader: 'proj-alpha:explicit', isActive: true },
    { rootTaskId: 'hist-root', title: 'Hist', leader: 'proj-alpha:implicit', isActive: false },
  ],
  trees: [
    { rootTaskId: 'tree-a', semanticTitle: 'A', leader: 'proj-alpha:explicit', isActive: true, globalStatus: 'executing', globalStatusLabel: '正在推进', globalStatusBadgeCls: 'pc-biz-executing', doneNodes: 0, totalNodes: 1, nodeIds: ['tree-a'] },
    { rootTaskId: 'hist-root', semanticTitle: 'Hist', leader: 'proj-alpha:implicit', isActive: false, globalStatus: 'completed', globalStatusLabel: '已闭环完成', globalStatusBadgeCls: 'pc-biz-completed', doneNodes: 1, totalNodes: 1, nodeIds: ['hist-root'] },
  ],
}, { rootTaskId: '', showHistorical: true });
assert.ok(richWithHistoryHtml.includes('data-graph-tree="hist-root"'), 'Historical tree renders when showHistorical=true');

const manyLeadersGraphHtml = renderGraphViewHtml({
  ...SAMPLE_CENTER.graph,
  leaders: Array.from({ length: 32 }, (_, idx) => ({
    rootTaskId: `root-${idx}`,
    title: `目标 ${idx}`,
    leader: 'proj-alpha:implicit',
    isActive: idx === 0,
  })),
}, { rootTaskId: '' });
assert.equal(manyLeadersGraphHtml.includes('pc-filter-pills'), false, '32 leaders must stay inside <select>, never a pill button wall');
assert.ok(manyLeadersGraphHtml.includes('value="root-31"'), '32nd leader is selectable in compact dropdown');

assert.equal(resolveGraphNodeFocusTab(SAMPLE_CENTER.graph.nodes[2]), 'dependencies', 'deadProducer/waiting node opens dependencies tab');
assert.equal(resolveGraphNodeFocusTab(SAMPLE_CENTER.graph.nodes[3]), 'deliverable', 'deliverable node opens deliverable tab');
assert.equal(resolveGraphNodeFocusTab(SAMPLE_CENTER.graph.nodes[0]), 'summary', 'normal running node opens summary tab');

// 5. Swarm Board Panel & Hot Model Switch Form in Drawer
const swarmHtml = renderSwarmBoardPanelHtml({
  rootTaskId: 'task-root-1',
  headSeq: 2,
  messages: [
    { seq: 1, fromName: 'Leader', fromRole: 'leader', kind: 'brief', mentions: ['worker'], ts: '2026-12-14T08:00:00Z', text: '@worker build feature' },
    { seq: 2, fromName: 'Worker A', fromRole: 'worker', kind: 'progress', mentions: ['leader'], ts: '2026-12-14T08:01:00Z', text: 'Screenshot: /tmp/bb.png | Verified desktop & narrow view' },
  ],
  screenshots: [
    { seq: 2, fromName: 'Worker A', ts: '2026-12-14T08:01:00Z', path: '/tmp/bb.png', caption: 'Verified desktop & narrow view' },
  ],
  roster: [
    { taskId: 'task-root-1', title: 'Leader', role: 'leader', state: 'working', providerId: 'rcc-codex', model: 'gpt-5.4' },
    { taskId: 'worker-a', title: 'Worker A', role: 'worker', state: 'waiting', providerId: 'rcc-anthropic', model: 'claude-sonnet' },
  ],
}, { projectId: 'proj-alpha', foldKey: 'bb-swarm', showComposer: true });
assert.ok(swarmHtml.includes('data-swarm-board-panel="1"'));
assert.ok(swarmHtml.includes('data-swarm-screenshots="1"') && swarmHtml.includes('/tmp/bb.png'));
assert.ok(swarmHtml.includes('data-swarm-board-form="1"'));

const waitingTaskDrawerHtml = renderTaskDetailDrawerHtml({
  taskId: 'task-wait-switch',
  title: 'Waiting Task',
  status: 'waiting',
  stage: 'open',
  providerId: 'rcc-codex',
  modelOverride: 'gpt-5.4',
}, {
  providers: [{ id: 'rcc-anthropic', name: 'Anthropic RCC', model: 'claude-sonnet-4-6' }],
});
assert.ok(waitingTaskDrawerHtml.includes('data-drawer-model-form="1"'), 'Waiting task drawer renders hot model switch form');

const runningTaskDrawerHtml = renderTaskDetailDrawerHtml({
  taskId: 'task-running-noswitch',
  title: 'Running Task',
  status: 'running',
  stage: 'executing',
}, {
  providers: [{ id: 'rcc-anthropic', name: 'Anthropic RCC', model: 'claude-sonnet-4-6' }],
});
assert.equal(runningTaskDrawerHtml.includes('data-drawer-model-form="1"'), false, 'Running task drawer omits hot model switch form');

// 6. AGY & Live Journal Stream Coalescing (prevents 800-bubble delta fragmentation)
{
  const fragmented = [
    { seq: 1, ts: '2026-12-14T12:00:01Z', kind: 'model.text', data: { text: 'Scre' } },
    { seq: 2, ts: '2026-12-14T12:00:02Z', kind: 'model.text', data: { text: 'eningDesk.swift ' } },
    { seq: 3, ts: '2026-12-14T12:00:03Z', kind: 'model.text', data: { text: 'L220-235 ' } },
    { seq: 4, ts: '2026-12-14T12:00:04Z', kind: 'model.text', data: { text: 'check ' } },
    { seq: 5, ts: '2026-12-14T12:00:05Z', kind: 'model.text', data: { text: 'done.', modelTiming: { durationMs: 800, model: 'gemini-4-neon-medium' } } },
    { seq: 6, ts: '2026-12-14T12:00:06Z', kind: 'tool.call', data: { callId: 'c1', name: 'read_file', arguments: { path: 'ScreeningDesk.swift' } } },
    { seq: 7, ts: '2026-12-14T12:00:07Z', kind: 'model.text', data: { text: 'Next block ' } },
    { seq: 8, ts: '2026-12-14T12:00:08Z', kind: 'model.text', data: { text: 'after tool.' } },
  ];
  const coalesced = coalesceLiveJournalEntries(fragmented);
  assert.equal(coalesced.length, 3, '5 consecutive model.text + tool.call + 2 model.text must coalesce into 3 entries');
  assert.equal(coalesced[0].kind, 'model.text');
  assert.equal(coalesced[0].data.text, 'ScreeningDesk.swift L220-235 check done.');
  assert.equal(coalesced[0].data.modelTiming.durationMs, 800);
  assert.equal(coalesced[1].kind, 'tool.call');
  assert.equal(coalesced[2].data.text, 'Next block after tool.');

  const view = buildTaskJournalStreamView({ taskId: 't-agy-1', status: 'running' }, fragmented);
  assert.equal(view.stepCount, 3, 'Rendered journal stream must count coalesced steps rather than delta chunks');
  assert.equal((view.rowsHtml.match(/class="live-stream-text"/g) || []).length, 2, 'Fragmented deltas render as 2 unified Markdown text blocks around the tool call');
}

// 7. Graph One-Click Dead-Upstream Audit & Single-Source Task Activity Sync
{
  const graphHtmlWithDead = renderGraphViewHtml(SAMPLE_CENTER.graph);
  assert.ok(
    graphHtmlWithDead.includes('pc-dead-alert-banner')
      && graphHtmlWithDead.includes('pc-dead-audit-cta')
      && graphHtmlWithDead.includes('data-graph-audit-dead-upstream="1"')
      && graphHtmlWithDead.includes('data-graph-audit-dead-node="task-wait-dead"')
      && graphHtmlWithDead.includes('pc-dead-node-audit-btn'),
    'Graph alert banner must expose prominent CTA and both project-wide and per-node dead-upstream audit buttons',
  );

  const liveDeadAuditGraph = {
    ...SAMPLE_CENTER.graph,
    nodes: SAMPLE_CENTER.graph.nodes.map((n) => (
      n.taskId === 'task-wait-dead'
        ? {
          ...n,
          deadUpstreamAudit: {
            auditTaskId: 'audit-live-1',
            auditAgentKey: 'proj-alpha:auditor',
            auditOwnerLabel: '深度审计 Auditor',
            phase: 'audit_running',
            phaseLabel: 'Auditor 正在深度审计',
            badgeCls: 'pc-biz-executing',
            ctaLabel: 'Auditor 正在核查 · 进入深度审计会话 →',
            step1Cls: 'is-active',
            step2Cls: '',
            isLive: true,
            auditSummary: '深度审计 Auditor 正在只读核查 1 个死上游节点。',
          },
        }
        : n
    )),
    deadUpstreamAudit: {
      auditTaskId: 'audit-live-1',
      auditAgentKey: 'proj-alpha:auditor',
      auditOwnerLabel: '深度审计 Auditor',
      phase: 'audit_running',
      phaseLabel: 'Auditor 正在深度审计',
      badgeCls: 'pc-biz-executing',
      ctaLabel: 'Auditor 正在核查 · 进入深度审计会话 →',
      step1Cls: 'is-active',
      step2Cls: '',
      isLive: true,
      auditSummary: '深度审计 Auditor 正在只读核查 1 个死上游节点。',
      coveredDeadTaskIds: ['task-wait-dead'],
    },
  };
  const graphHtmlLiveAudit = renderGraphViewHtml(liveDeadAuditGraph);
  assert.ok(
    graphHtmlLiveAudit.includes('pc-dead-audit-status-bar')
      && graphHtmlLiveAudit.includes('pc-dead-audit-step is-active')
      && graphHtmlLiveAudit.includes('pc-dead-audit-summary')
      && graphHtmlLiveAudit.includes('pc-dead-audit-cta is-live')
      && graphHtmlLiveAudit.includes('pc-dead-node-audit-btn is-live')
      && graphHtmlLiveAudit.includes('audit-live-1')
      && graphHtmlLiveAudit.includes('深度审计 Auditor')
      && graphHtmlLiveAudit.includes('Auditor 正在深度审计')
      && graphHtmlLiveAudit.includes('data-graph-open-agent-session="proj-alpha:auditor"')
      && graphHtmlLiveAudit.includes('进入深度审计会话 →'),
    'Live dead-upstream audit state must render stage pipeline, Auditor badge, live CTA, and direct session navigation',
  );

  const stage2CleanupGraph = {
    ...liveDeadAuditGraph,
    deadUpstreamAudit: {
      ...liveDeadAuditGraph.deadUpstreamAudit,
      phase: 'cleanup_running',
      phaseLabel: '交互 Agent 正在清理死上游',
      badgeCls: 'pc-biz-executing',
      step1Cls: 'is-done',
      step2Cls: 'is-active',
      cleanupTaskId: 'task-cleanup-2',
      cleanupAgentKey: 'proj-alpha:explicit',
      cleanupOwnerLabel: '交互 Agent',
      summary: 'Auditor 已完成核查，已交接交互 Agent 执行清理。',
    },
  };
  const graphHtmlStage2 = renderGraphViewHtml(stage2CleanupGraph);
  assert.ok(
    graphHtmlStage2.includes('交互 Agent 正在清理死上游')
      && graphHtmlStage2.includes('task-cleanup-2')
      && graphHtmlStage2.includes('pc-dead-audit-step is-done')
      && graphHtmlStage2.includes('pc-dead-audit-step is-active')
      && graphHtmlStage2.includes('查看清理执行 →'),
    'Stage-2 cleanup handoff state must surface cleanup task, step classes, and direct cleanup link',
  );

  const cleanGraph = {
    ...SAMPLE_CENTER.graph,
    nodes: SAMPLE_CENTER.graph.nodes.map((n) => ({ ...n, deadProducer: false })),
  };
  const graphHtmlClean = renderGraphViewHtml(cleanGraph);
  assert.equal(
    graphHtmlClean.includes('data-graph-audit-dead-upstream="1"'),
    false,
    'Graph must omit dead-upstream audit banner when zero deadProducer nodes exist',
  );

  const staleIso = new Date(Date.now() - 600_000).toISOString();
  const freshIso = new Date(Date.now() - 15_000).toISOString();
  const parentTask = {
    taskId: 't-parent-sync',
    title: 'Planner parent',
    status: 'running',
    lastActivityAt: staleIso,
    liveStats: { lastActivityAt: staleIso, modelCalls: 10 },
    stallDiagnosis: { suspected: true, stalledIdleSecs: 600, stalledSince: staleIso },
  };
  const childTask = {
    taskId: 't-child-sync',
    parentTaskId: 't-parent-sync',
    status: 'running',
    lastActivityAt: freshIso,
  };
  // Must roll up fresh child activity instead of short-circuiting on stale parent.lastActivityAt
  assert.equal(resolveTaskLastActivityAt(parentTask, [parentTask, childTask]), freshIso);

  const stateMock = { tasks: [parentTask], allTasks: [{ ...parentTask }] };
  const changed = patchTaskLiveActivityInState(stateMock, 't-parent-sync', freshIso, { modelCalls: 12, totalTokens: 4200 });
  assert.equal(changed, true);
  assert.equal(stateMock.tasks[0].lastActivityAt, freshIso);
  assert.equal(stateMock.tasks[0].liveStats.modelCalls, 12);
  assert.equal(stateMock.tasks[0].stallDiagnosis, null, 'fresh SSE activity must clear stale stallDiagnosis immediately');
  assert.equal(resolveCallChainStall(stateMock.tasks[0], stateMock.allTasks), null);
}

// Empty board columns emit is-empty-col and attributed card hides noisy released runtime pill
{
  const attributedCard = renderBoardKanbanCardHtml({
    taskId: 't-attr-1',
    title: '收到消息唤醒：[派发协助] 修好网关问题（HA-ERR-EXEC-001）',
    displayTitle: '修好网关问题',
    owner: 'global:ceo',
    sourceProjectName: 'AlphaApp',
    sourceActorLabel: 'AlphaApp · 交互 Agent',
    businessStatus: 'pending_review',
    runtimeStatus: 'released',
    deliveryOutcome: 'executed_pending_review',
    availableOperations: [],
  });
  assert.ok(attributedCard.includes('AlphaApp · 交互 Agent'));
  assert.ok(attributedCard.includes('>修好网关问题<'));
  assert.ok(!attributedCard.includes('已释放'), 'released runtime pill must stay hidden on card');
  assert.ok(!attributedCard.includes('已移交'), 'duplicate delivery pill must stay hidden when pending_review');
  assert.ok(attributedCard.includes('data-board-open-session="t-attr-1"'), 'board card must provide direct 查看会话 action');
  assert.ok(mixedBoardHtml.includes('is-empty-col'), 'empty Kanban columns receive is-empty-col class');

  // Completed DAG node and completed Board card/row expose direct session & topology entry points
  const completedGraphHtml = renderGraphViewHtml({
    ...SAMPLE_CENTER.graph,
    nodes: [
      {
        taskId: 't-hist-done',
        title: '历史完成子节点',
        owner: 'proj-alpha:implicit',
        role: 'worker',
        businessStatus: 'completed',
        runtimeStatus: 'released',
        deliveryOutcome: 'verified_delivered',
      },
    ],
    edges: [],
  });
  assert.ok(
    completedGraphHtml.includes('data-graph-open-agent-session="proj-alpha:implicit"')
      && completedGraphHtml.includes('data-graph-session-task="t-hist-done"')
      && completedGraphHtml.includes('查看会话 →'),
    'Graph node (including completed/historical) must provide direct 查看会话 → button',
  );
  const doneKanbanCard = renderBoardKanbanCardHtml({
    taskId: 't-board-done',
    title: '已结束隐式子任务',
    owner: 'proj-alpha:implicit',
    businessStatus: 'completed',
    runtimeStatus: 'released',
    dependents: ['t-child-1'],
    availableOperations: [],
  });
  assert.ok(
    doneKanbanCard.includes('data-board-open-session="t-board-done"')
      && doneKanbanCard.includes('data-agent-key="proj-alpha:implicit"')
      && doneKanbanCard.includes('data-board-open-graph="t-board-done"'),
    'Board ended card must expose 查看会话 and 拓扑图 actions',
  );
}

console.log('PASS: project-center-blackbox (Board Kanban/List/Dual-Scope/Ops, TaskDetailDrawer, Members Dual-Status, Graph SVG+HTML DAG & Dead-Producer)');
