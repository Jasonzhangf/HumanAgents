import test from 'node:test';
import assert from 'node:assert/strict';
import './../ui/hydrate-ui-schema.mjs';

function setupBrowserGlobals() {
  globalThis.localStorage = { getItem: () => null, setItem: () => {} };
  globalThis.window = {
    localStorage: globalThis.localStorage,
    addEventListener: () => {},
    dispatchEvent: () => {},
  };
  globalThis.document = {
    getElementById: () => null,
    addEventListener: () => {},
    activeElement: null,
    querySelector: () => null,
  };
}

function makeFakeContainer() {
  let html = '';
  return {
    dataset: {},
    scrollTop: 0,
    scrollLeft: 0,
    get innerHTML() {
      return html;
    },
    set innerHTML(val) {
      html = String(val);
    },
    querySelector: (sel) => {
      if (sel === '.mem-approvals-root') {
        return html.includes('mem-approvals-root') ? {} : null;
      }
      return null;
    },
  };
}

test('batch 7: memory-approvals fail-closed when availableOperations is missing', async () => {
  setupBrowserGlobals();
  const { state } = await import('../../docs/ui/state/store.js');
  const { renderMemoryApprovalsFromData } = await import('../../docs/ui/views/memory-approvals.js');

  state.workspaces = [{ id: 'ws-a', name: 'WorkspaceA', projects: [{ id: 'proj-a', name: 'ProjectA' }] }];
  state.globalProjects = [];
  state.memoryCenterTab = 'pending';
  state.memoryCenterSearch = '';
  state.selectedMemoryReviewIds = new Set();
  state.memoryDraftNotes = new Map();

  const containerEl = makeFakeContainer();
  renderMemoryApprovalsFromData(containerEl, null, {
    pendingData: {
      items: [
        {
          id: 'mem-no-ops',
          scope: 'project_memory',
          projectId: 'proj-a',
          title: '缺少操作投影的记忆',
          content: '不得凭空显示批准或拒绝按钮',
          status: 'pending',
          createdAt: '2026-12-17T03:00:00Z',
          reviewAdvice: { status: 'succeeded', verdict: 'approve', reason: '建议批准' },
        },
      ],
    },
    storedData: { total: 0, items: [] },
    reconcileData: { openCount: 0, conflicts: [] },
  }, { forceRedraw: true });

  assert.doesNotMatch(containerEl.innerHTML, /data-approve-mem="mem-no-ops"/);
  assert.doesNotMatch(containerEl.innerHTML, /data-remove-mem="mem-no-ops"/);
});

test('batch 7: memory-approvals renders only operations enabled by authoritative availableOperations', async () => {
  setupBrowserGlobals();
  const { state } = await import('../../docs/ui/state/store.js');
  const { renderMemoryApprovalsFromData } = await import('../../docs/ui/views/memory-approvals.js');

  state.workspaces = [];
  state.globalProjects = [];
  state.memoryCenterTab = 'pending';
  state.memoryCenterSearch = '';
  state.selectedMemoryReviewIds = new Set();
  state.memoryDraftNotes = new Map();

  const containerEl = makeFakeContainer();
  renderMemoryApprovalsFromData(containerEl, null, {
    pendingData: {
      items: [
        {
          id: 'mem-explicit-ops',
          scope: 'global_memory',
          title: '显式操作投影的记忆',
          content: '只允许批准',
          status: 'pending',
          createdAt: '2026-12-17T03:00:00Z',
          availableOperations: [
            { op: 'human_approve', enabled: true },
            { op: 'human_reject', enabled: false, reason: '不允许拒绝' },
          ],
        },
      ],
    },
    storedData: { total: 0, items: [] },
    reconcileData: { openCount: 0, conflicts: [] },
  }, { forceRedraw: true });

  assert.match(containerEl.innerHTML, /data-approve-mem="mem-explicit-ops"/);
  assert.doesNotMatch(containerEl.innerHTML, /data-remove-mem="mem-explicit-ops"/);
});

test('batch 7: task history fail-closed when availableOperations is missing', async () => {
  setupBrowserGlobals();
  const { renderTaskHistoryTreeNode } = await import('../../docs/ui/views/task-history-view.js');

  const baseTask = {
    taskId: 'task-no-ops',
    title: '缺少操作投影的历史任务',
    status: 'succeeded',
    isTerminal: true,
    agentKey: 'proj-1:explicit',
    creatorId: 'user',
    projectId: 'proj-1',
    createdAt: '2026-12-20T01:00:00Z',
    updatedAt: '2026-12-20T01:02:15Z',
  };

  const noOpsHtml = renderTaskHistoryTreeNode(baseTask, new Map());
  assert.doesNotMatch(noOpsHtml, /data-archive-task="task-no-ops"/);
  assert.doesNotMatch(noOpsHtml, /data-remove-task="task-no-ops"/);

  const archiveOnlyHtml = renderTaskHistoryTreeNode({
    ...baseTask,
    taskId: 'task-archive-only',
    availableOperations: [
      { op: 'archive', enabled: true },
      { op: 'remove', enabled: false, reason: '不可移除' },
    ],
  }, new Map());
  assert.match(archiveOnlyHtml, /data-archive-task="task-archive-only"/);
  assert.doesNotMatch(archiveOnlyHtml, /data-remove-task="task-archive-only"/);
});