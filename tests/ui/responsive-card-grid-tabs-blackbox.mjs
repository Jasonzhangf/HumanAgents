import assert from 'node:assert/strict';
import fs from 'node:fs';
import {
  UI_RESPONSIVE_LAYOUT_TABLE,
  isSidebarDrawerViewport,
  isCompactHeaderViewport,
  resolveResponsiveLayoutMode,
} from '../../docs/ui/operators/ui-route-table.js';
import {
  BOARD_LANE_TAB_TABLE,
  normalizeBoardProjection,
  renderBoardViewHtml,
} from '../../docs/ui/views/board-view.js';
import {
  MEMBERS_GROUP_TAB_TABLE,
  renderMembersViewHtml,
} from '../../docs/ui/views/members-view.js';
import {
  OVERVIEW_SECTION_TAB_TABLE,
  renderProjectCenterOverview,
} from '../../docs/ui/views/project-overview.js';

// 1. Single source of truth responsive layout table across phone, split desktop, desktop, ultrawide
assert.equal(UI_RESPONSIVE_LAYOUT_TABLE.cardUnitPx, 320);
assert.equal(isSidebarDrawerViewport(390), true);
assert.equal(isSidebarDrawerViewport(759), true);
assert.equal(isSidebarDrawerViewport(760), false);
assert.equal(isSidebarDrawerViewport(950), false);
assert.equal(isSidebarDrawerViewport(1024), false);
assert.equal(isSidebarDrawerViewport(1025), false);
assert.equal(isCompactHeaderViewport(759), true);
assert.equal(isCompactHeaderViewport(950), false);

const phoneMode = resolveResponsiveLayoutMode(390);
assert.equal(phoneMode.sidebarIsDrawer, true);
assert.equal(phoneMode.estimatedCardCols, 1);

const splitDesktopMode = resolveResponsiveLayoutMode(950);
assert.equal(splitDesktopMode.sidebarIsDrawer, false);
assert.equal(splitDesktopMode.splitCollapsed, true);
assert.equal(splitDesktopMode.estimatedCardCols, 2);

const desktopMode = resolveResponsiveLayoutMode(1280);
assert.equal(desktopMode.sidebarIsDrawer, false);
assert.equal(desktopMode.estimatedCardCols, 3);

const ultrawideMode = resolveResponsiveLayoutMode(1680);
assert.equal(ultrawideMode.sidebarIsDrawer, false);
assert.equal(ultrawideMode.estimatedCardCols, 4);

// 2. Board View uses full-width lanes + .ha-card-grid + lane tabs across all widths
assert.deepEqual(
  BOARD_LANE_TAB_TABLE.map((t) => t.id),
  ['all', 'in_progress', 'pending', 'pending_review', 'done'],
);
const sampleBoard = normalizeBoardProjection({
  scope: 'project',
  counts: { all: 3, mine: 1, pendingReview: 1, done: 1, failed: 0, stopped: 0, ended: 1 },
  columns: {
    pending: [{ taskId: 't-pend', title: 'Pending Task', status: 'queued', availableOperations: [] }],
    in_progress: [{ taskId: 't-run', title: 'Running Task', status: 'running', availableOperations: [] }],
    pending_review: [{ taskId: 't-rev', title: 'Review Task', status: 'ready_for_review', availableOperations: [] }],
    done: [{ taskId: 't-done', title: 'Done Task', status: 'succeeded', availableOperations: [] }],
  },
});

const allLanesHtml = renderBoardViewHtml(
  { projId: 'p1', projDisplayName: 'Project', board: sampleBoard, leaders: [] },
  { filter: 'all', viewMode: 'kanban', laneTab: 'all' },
);
assert.match(allLanesHtml, /data-board-lane-tabs="1"/);
assert.match(allLanesHtml, /class="pc-kanban-col-body ha-card-grid"/);
assert.match(allLanesHtml, /data-board-col="in_progress"/);
assert.match(allLanesHtml, /data-board-col="pending"/);
assert.match(allLanesHtml, /data-board-col="pending_review"/);
assert.match(allLanesHtml, /data-board-col="done"/);

const runningOnlyHtml = renderBoardViewHtml(
  { projId: 'p1', projDisplayName: 'Project', board: sampleBoard, leaders: [] },
  { filter: 'all', viewMode: 'kanban', laneTab: 'in_progress' },
);
assert.match(runningOnlyHtml, /data-board-col="in_progress"/);
assert.doesNotMatch(runningOnlyHtml, /data-board-col="pending"/);
assert.doesNotMatch(runningOnlyHtml, /data-board-col="pending_review"/);
assert.doesNotMatch(runningOnlyHtml, /data-board-col="done"/);

// 3. Overview renders card grids and supports section tab filtering
assert.deepEqual(
  OVERVIEW_SECTION_TAB_TABLE.map((t) => t.id),
  ['all', 'human', 'internal', 'running', 'completed'],
);
const ovContainer = {
  innerHTML: '',
  dataset: {},
  scrollTop: 0,
  querySelector: () => null,
  querySelectorAll: () => [],
};
const nowIso = new Date().toISOString();
const sampleOverview = {
  proj: { id: 'p1', name: 'Project One' },
  center: {
    projectId: 'p1',
    overview: {
      goal: { title: 'Goal', currentStage: '执行中', source: 'active_root_task' },
      kpis: { inProgress: 1, pendingReview: 0, waiting: 0, needsAttention: 0 },
      executingNow: [{ taskId: 'e1', title: 'Exec 1', owner: 'p1:implicit', isRuntimeBusy: true, lastActivityAt: nowIso, updatedAt: nowIso }],
      workGoals: [{ rootTaskId: 'g1', title: 'Goal 1', leader: 'p1:implicit', inProgressCount: 1, pendingReviewCount: 0, waitingCount: 0, doneNodes: 0, totalNodes: 2, hasBusyNode: true, lastActivityAt: nowIso }],
      recentDeliverables: [{ taskId: 'd1', title: 'Done 1', owner: 'p1:worker-1', deliveryOutcome: 'verified_delivered', completedAt: nowIso }],
      needsAttention: [],
    },
  },
};
renderProjectCenterOverview(ovContainer, sampleOverview);
assert.match(ovContainer.innerHTML, /data-pc-overview-tabs="1"/);
assert.match(ovContainer.innerHTML, /class="pc-list ha-card-grid"/);
assert.match(ovContainer.innerHTML, /data-pc-section="executing-now"/);
assert.match(ovContainer.innerHTML, /data-pc-section="recent-deliverables"/);

renderProjectCenterOverview(ovContainer, { ...sampleOverview, overviewTab: 'completed' });
assert.doesNotMatch(ovContainer.innerHTML, /data-pc-section="executing-now"/);
assert.match(ovContainer.innerHTML, /data-pc-section="recent-deliverables"/);

// 4. Members view renders group tabs and filters Management vs Execution cleanly
assert.deepEqual(MEMBERS_GROUP_TAB_TABLE.map((t) => t.id), ['all', 'management', 'execution']);
const membersPayload = {
  management: [{ agentKey: 'p1:explicit', role: 'explicit', businessStatus: 'idle', runtimeStatus: 'idle' }],
  execution: [{ taskId: 'w1', role: 'worker', businessStatus: 'executing', runtimeStatus: 'running', taskTitle: 'Worker 1' }],
};
const allMembersHtml = renderMembersViewHtml(membersPayload, { projectName: 'Project', groupTab: 'all' });
assert.match(allMembersHtml, /data-members-tabs="1"/);
assert.match(allMembersHtml, /data-members-section="management"/);
assert.match(allMembersHtml, /data-members-section="execution"/);

const execOnlyMembersHtml = renderMembersViewHtml(membersPayload, { projectName: 'Project', groupTab: 'execution' });
assert.doesNotMatch(execOnlyMembersHtml, /data-members-section="management"/);
assert.match(execOnlyMembersHtml, /data-members-section="execution"/);

// 5. CSS defines unified card-unit tokens, grid, auto-drawer @1024px, and removes 4-column squeeze
const cssText = fs.readFileSync(new URL('../../docs/ui/styles.css', import.meta.url), 'utf8');
assert.match(cssText, /--ha-card-unit:\s*320px/);
assert.match(cssText, /\.ha-card-grid\s*\{/);
assert.match(cssText, /@media\s*\(max-width:\s*1024px\)[\s\S]*?\.sidebar\s*\{[\s\S]*?position:\s*fixed/);
assert.doesNotMatch(cssText, /grid-template-columns:\s*repeat\(4,\s*minmax\(220px/);

console.log('responsive-card-grid-tabs-blackbox OK');
