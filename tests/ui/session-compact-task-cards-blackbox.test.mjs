import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import './hydrate-ui-schema.mjs';
import {
  COMPACT_TASK_CARD_STATUS_TABLE,
  COMPACT_TASK_CARTOON_ROLE_RULE_TABLE,
  COMPACT_TASK_CARTOON_ROLE_TABLE,
  COMPACT_TASK_CHILD_BADGE_TABLE,
  COMPACT_TASK_PROGRESS_SOURCE_TABLE,
  COMPACT_TASK_SLOT_POLICY_TABLE,
  COMPACT_TASK_TICKER_CLASS_TABLE,
  COMPACT_TASK_TREE_NODE_TABLE,
  renderCompactSessionTaskCardsHtml,
} from '../../docs/ui/components/live-delegated-feed.js';
import {
  SESSION_COMPACT_DOCK_VISIBILITY_TABLE,
  resolveSessionCompactDockVisibility,
} from '../../docs/ui/operators/session-stream-chips.js';

const ROOT = path.resolve(import.meta.dirname, '../..');
const nowIso = new Date().toISOString();

test('renderCompactSessionTaskCardsHtml renders ALL concurrent subagents (Lead + 7 Workers + Reviewer) in registry tree and caps only above 16', () => {
  assert.ok(COMPACT_TASK_CARTOON_ROLE_TABLE.lead.svg.includes('<svg'));
  assert.ok(COMPACT_TASK_CARTOON_ROLE_TABLE.worker.svg.includes('<svg'));

  const lead = {
    taskId: 'lead-1',
    projectId: 'proj-rc',
    title: '治 CI 测试隔离并依次合 #883->#884',
    status: 'running',
    runtimeStatus: 'busy',
    agentKey: 'proj-rc:implicit',
    currentOwner: 'proj-rc:implicit',
    updatedAt: nowIso,
    liveStats: {
      currentTool: { tool: 'mkdir', intent: '取 main run 与 PR 状态真值', phase: 'running' },
    },
  };
  const workers = Array.from({ length: 7 }, (_, i) => ({
    taskId: `worker-${i + 1}`,
    parentTaskId: 'lead-1',
    rootTaskId: 'lead-1',
    projectId: 'proj-rc',
    subagentRole: 'worker',
    title: `W${i + 1}: 并发子审计`,
    status: 'running',
    runtimeStatus: 'busy',
    agentKey: 'proj-rc:implicit',
    currentOwner: 'proj-rc:implicit',
    updatedAt: nowIso,
    progressNote: i === 0 ? 'Diagnostic confirmed the failing combination' : `Scanning domain ${i + 1}`,
  }));
  const reviewer = {
    taskId: 'rev-1',
    parentTaskId: 'lead-1',
    rootTaskId: 'lead-1',
    projectId: 'proj-rc',
    subagentRole: 'reviewer',
    title: '等待独立审查签发',
    status: 'queued',
    runtimeStatus: 'idle',
    agentKey: 'proj-rc:implicit',
    updatedAt: nowIso,
  };
  const all = [lead, ...workers, reviewer];

  const html = renderCompactSessionTaskCardsHtml(all, all, {
    proj: { id: 'proj-rc' },
  });

  assert.match(html, /v1-task-mini-grid/);
  assert.match(html, /v1-task-mini-tree/);
  assert.match(html, /v1-task-tree-children/);
  assert.match(html, /v1-task-tree-branch/);
  assert.match(html, /edge-live/);
  assert.equal((html.match(/class="v1-task-mini-card /g) || []).length, 9, 'must render Lead + all 7 Workers + Reviewer');
  assert.match(html, /data-enter-task="lead-1"/);
  assert.match(html, /data-compact-task-card="lead-1"/);
  assert.match(html, /data-tree-depth="0"/);
  assert.match(html, /data-dispatched-children="8"/);
  assert.match(html, /data-running-children="7"/);
  assert.match(html, /派发 8 · 运行 7/);
  for (const w of workers) {
    assert.match(html, new RegExp(`data-enter-task="${w.taskId}"`));
    assert.match(html, new RegExp(`data-compact-task-card="${w.taskId}"`));
  }
  assert.match(html, /data-enter-task="rev-1"/);
  assert.equal((html.match(/data-tree-depth="1"/g) || []).length, 8, 'all 8 subagents must render at depth 1');
  assert.equal((html.match(/data-parent-task-id="lead-1"/g) || []).length, 8, 'all 8 subagents must link to lead-1');
  assert.match(html, /data-cartoon-role="lead"/);
  assert.match(html, /data-cartoon-role="worker"/);
  assert.match(html, /v1-task-ticker/);
  assert.match(html, /v1-task-ticker-track/);
  assert.match(html, /mkdir · 取 main run 与 PR 状态真值/);
  assert.match(html, /Diagnostic confirmed the failing combination/);
  assert.match(html, /运行中/);
  assert.ok(!html.includes('个进行中任务 · 前往 Board 查看 ›'), '9 live tasks must NOT be prematurely truncated');

  for (const bloat of ['耗时', '询问交互', '快捷处理', '指示处理', '后台委派推进（实时）']) {
    assert.ok(!html.includes(bloat), `compact entry card must omit bulky text: ${bloat}`);
  }

  // Overflow cap kicks in strictly above maxCards (16).
  const manyWorkers = Array.from({ length: 18 }, (_, i) => ({
    taskId: `bw-${i + 1}`,
    parentTaskId: 'lead-1',
    rootTaskId: 'lead-1',
    projectId: 'proj-rc',
    subagentRole: 'worker',
    title: `BW${i + 1}`,
    status: 'running',
    runtimeStatus: 'busy',
    agentKey: 'proj-rc:implicit',
    updatedAt: nowIso,
  }));
  const manyAll = [lead, ...manyWorkers];
  const overflowHtml = renderCompactSessionTaskCardsHtml(manyAll, manyAll, { proj: { id: 'proj-rc' } });
  assert.equal((overflowHtml.match(/class="v1-task-mini-card /g) || []).length, 16, 'must cap at 16 cards');
  assert.match(overflowHtml, /\+ 3 个进行中任务 · 前往 Board 查看 ›/);
  assert.match(overflowHtml, /data-open-panel="board"/);
});

test('V1 message-list renders compact bottom dock, styles bounded scrollable tree, and sidebar keeps reviewer subagents indented under lead', () => {
  const msgListSrc = fs.readFileSync(path.join(ROOT, 'docs/ui/views/session/message-list.js'), 'utf8');
  assert.ok(msgListSrc.includes('renderCompactSessionTaskCardsHtml'), 'message-list must use renderCompactSessionTaskCardsHtml');
  assert.ok(msgListSrc.includes('session-compact-tasks-dock'), 'message-list must render session-compact-tasks-dock');
  assert.ok(!msgListSrc.includes('renderLiveDelegatedFeedHtml('), 'message-list must NOT render bulky renderLiveDelegatedFeedHtml');

  const eventsSrc = fs.readFileSync(path.join(ROOT, 'docs/ui/events/session/task-action-events.js'), 'utf8');
  assert.ok(eventsSrc.includes("button[data-compact-task-card]"), 'task-action-events must handle clicking compact task card to jump to Board');

  const css = fs.readFileSync(path.join(ROOT, 'docs/ui/styles.css'), 'utf8');
  for (const cls of [
    '.v1-task-mini-grid',
    '.v1-task-mini-tree',
    '.v1-task-tree-children',
    '.v1-task-tree-branch',
    '.v1-task-child-count',
    '.v1-task-mini-card',
    '.v1-task-ticker',
    '@keyframes v1-ticker-scroll',
    '.implicit-rt-row-wrap.is-subagent',
  ]) {
    assert.ok(css.includes(cls), `docs/ui/styles.css must define ${cls}`);
  }
  const treeBlockStart = css.indexOf('.v1-task-mini-grid.v1-task-mini-tree {');
  const treeBlockEnd = css.indexOf('}', treeBlockStart);
  const treeBlock = css.slice(treeBlockStart, treeBlockEnd);
  assert.match(treeBlock, /max-height:\s*248px/, 'compact tree must bound height to 248px');
  assert.match(treeBlock, /overflow-y:\s*auto/, 'compact tree must scroll vertically when many subagents run');

  const sidebarSrc = fs.readFileSync(path.join(ROOT, 'docs/ui/views/sidebar-view.js'), 'utf8');
  assert.ok(
    !sidebarSrc.includes("rt?.subagentRole === 'auditor' || rt?.subagentRole === 'reviewer'"),
    'sidebar must NOT exclude reviewer subagents from implicit agent list',
  );
  assert.ok(sidebarSrc.includes('is-subagent'), 'sidebar must indent subagent rows under parent Lead');
  assert.ok(sidebarSrc.includes('data-parent-task-id='), 'sidebar must emit data-parent-task-id on nested rows');
});

test('V1 compact task cards and dock visibility are driven by complete disjoint declarative tables', () => {
  assert.equal(COMPACT_TASK_SLOT_POLICY_TABLE.maxCards, 16);
  assert.equal(COMPACT_TASK_SLOT_POLICY_TABLE.maxTreeDepth, 3);
  assert.equal(COMPACT_TASK_SLOT_POLICY_TABLE.scrollMinChars, 16);

  // Role rule table: every (subagentRole x isTechMasterAgent) matches exactly 1 rule.
  for (const subagentRole of ['', 'worker', 'reviewer', 'auditor', 'tech_master', 'planner']) {
    for (const isTechMasterAgent of [false, true]) {
      const hits = COMPACT_TASK_CARTOON_ROLE_RULE_TABLE.filter((r) =>
        r.when({ role: subagentRole, isTechMasterAgent }),
      );
      assert.equal(
        hits.length,
        1,
        `COMPACT_TASK_CARTOON_ROLE_RULE_TABLE must match exactly 1 row for role=${subagentRole} tm=${isTechMasterAgent}`,
      );
    }
  }

  // Status table: every (isProblem x isBusy) matches exactly 1 rule.
  for (const isProblem of [false, true]) {
    for (const isBusy of [false, true]) {
      const hits = COMPACT_TASK_CARD_STATUS_TABLE.filter((r) => r.when({ isProblem, isBusy }));
      assert.equal(
        hits.length,
        1,
        `COMPACT_TASK_CARD_STATUS_TABLE must match exactly 1 row for isProblem=${isProblem} isBusy=${isBusy}`,
      );
    }
  }

  // Ticker class table: both booleans match exactly 1 rule.
  for (const scrolling of [false, true]) {
    const hits = COMPACT_TASK_TICKER_CLASS_TABLE.filter((r) => r.when({ scrolling }));
    assert.equal(hits.length, 1);
  }

  // Progress source table: ordered extractors ending in fallback_status.
  assert.equal(COMPACT_TASK_PROGRESS_SOURCE_TABLE.length, 8);
  assert.equal(COMPACT_TASK_PROGRESS_SOURCE_TABLE[0].id, 'current_tool');
  assert.equal(COMPACT_TASK_PROGRESS_SOURCE_TABLE.at(-1).id, 'fallback_status');

  // Child badge table: complete disjoint partition over (hasChildren x hasRunningChildren).
  assert.equal(COMPACT_TASK_CHILD_BADGE_TABLE.length, 3);
  for (const hasChildren of [false, true]) {
    for (const hasRunningChildren of [false, true]) {
      const hits = COMPACT_TASK_CHILD_BADGE_TABLE.filter((r) =>
        r.when({ hasChildren, hasRunningChildren }),
      );
      assert.equal(hits.length, 1);
    }
  }

  // Tree node table: complete disjoint partition over (isChild x hasVisibleChildren x isLastBranch).
  for (const isChild of [false, true]) {
    for (const hasVisibleChildren of [false, true]) {
      for (const isLastBranch of [false, true]) {
        const hits = COMPACT_TASK_TREE_NODE_TABLE.filter((r) =>
          r.when({ isChild, hasVisibleChildren, isLastBranch }),
        );
        assert.equal(hits.length, 1);
      }
    }
  }

  // Dock visibility table: all 8 boolean triples match exactly 1 rule.
  for (const hasCompactCards of [false, true]) {
    for (const showBoardJumpBar of [false, true]) {
      for (const hasBoardJumpParts of [false, true]) {
        const hits = SESSION_COMPACT_DOCK_VISIBILITY_TABLE.filter((r) =>
          r.when({ hasCompactCards, showBoardJumpBar, hasBoardJumpParts }),
        );
        assert.equal(hits.length, 1);
        const res = resolveSessionCompactDockVisibility({
          hasCompactCards,
          showBoardJumpBar,
          hasBoardJumpParts,
        });
        assert.equal(res.renderCompactDock, hasCompactCards);
        assert.equal(res.renderBoardJumpBar, !hasCompactCards && showBoardJumpBar && hasBoardJumpParts);
      }
    }
  }

  // Static invariant: no hand-written role/status if-else chains in compact card renderers.
  const feedSrc = fs.readFileSync(path.join(ROOT, 'docs/ui/components/live-delegated-feed.js'), 'utf8');
  const roleFnStart = feedSrc.indexOf('function resolveCompactTaskCartoonRole(');
  const roleFnEnd = feedSrc.indexOf('function compactSingleLineText(');
  const roleFnBody = feedSrc.slice(roleFnStart, roleFnEnd);
  assert.ok(!roleFnBody.includes('if ('), 'resolveCompactTaskCartoonRole must not contain hand-written if statements');

  const renderFnStart = feedSrc.indexOf('export function renderCompactSessionTaskCardsHtml(');
  const renderFnBody = feedSrc.slice(renderFnStart);
  assert.ok(!renderFnBody.includes("isProblem ? ' is-alert'"), 'renderCompactSessionTaskCardsHtml must not hand-write status ternary');
  assert.ok(!renderFnBody.includes("isProblem ? '异常'"), 'renderCompactSessionTaskCardsHtml must not hand-write status label ternary');
  assert.ok(renderFnBody.includes('COMPACT_TASK_TREE_NODE_TABLE'), 'renderCompactSessionTaskCardsHtml must evaluate COMPACT_TASK_TREE_NODE_TABLE');

  const statusFnStart = feedSrc.indexOf('function resolveCompactTaskStatusVisual(');
  const statusFnEnd = feedSrc.indexOf('function compactSingleLineText(');
  const statusFnBody = feedSrc.slice(statusFnStart, statusFnEnd);
  assert.ok(statusFnBody.includes('COMPACT_TASK_CARD_STATUS_TABLE'), 'resolveCompactTaskStatusVisual must evaluate COMPACT_TASK_CARD_STATUS_TABLE');
});
