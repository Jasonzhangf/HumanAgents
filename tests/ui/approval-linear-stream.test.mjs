import assert from 'node:assert/strict';
import test from 'node:test';

function setupBrowserGlobals() {
  globalThis.window = {
    localStorage: { getItem: () => null, setItem: () => {} },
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
      if (sel === '.approval-inbox-root') {
        return html.includes('class="approval-inbox-root"') ? {} : null;
      }
      if (sel === '.mem-approvals-root') {
        return html.includes('mem-approvals-root') ? {} : null;
      }
      if (sel === 'input[data-mem-search]') {
        return null;
      }
      return null;
    },
  };
}

test('approval-inbox renders linear single-stream vertical cards and updates signature on auditAdvice/draft changes', async () => {
  setupBrowserGlobals();
  const { state } = await import('../../docs/ui/state/store.js');
  const {
    computeInboxSignature,
    renderApprovalInboxFromData,
  } = await import('../../docs/ui/views/approval-inbox.js');

  state.inboxCategoryFilter = 'all';
  state.inboxDrafts = new Map();
  state.allTasks = [];

  const sampleData = {
    tickets: [
      {
        ticketKey: 'tkt-1',
        projectId: 'proj-a',
        projectName: 'ProjectA',
        ticketTitle: '访问受限目录审批',
        requestedBy: 'proj-a:implicit',
        issuedBy: 'proj-a:explicit',
        itemCount: 1,
        items: [
          {
            taskId: 'task-1',
            kind: 'permission',
            status: 'waiting',
            title: '读取外部凭证',
            targetPath: '/Volumes/extension/code/secret',
            reason: '需要授权读取目标目录',
            options: [],
          },
        ],
      },
      {
        ticketKey: 'tkt-2',
        projectId: 'proj-b',
        projectName: 'ProjectB',
        ticketTitle: '架构方案裁决',
        requestedBy: 'proj-b:implicit',
        issuedBy: 'proj-b:explicit',
        itemCount: 1,
        items: [
          {
            taskId: 'task-2',
            kind: 'task',
            status: 'waiting',
            title: '选择表引擎接入方式',
            reason: '请确认两种实现路径',
            options: ['方案 A', '方案 B'],
          },
        ],
      },
    ],
    projects: [
      { projectId: 'proj-a', projectName: 'ProjectA', tickets: [] },
      { projectId: 'proj-b', projectName: 'ProjectB', tickets: [] },
    ],
  };
  sampleData.projects[0].tickets = [sampleData.tickets[0]];
  sampleData.projects[1].tickets = [sampleData.tickets[1]];

  const containerEl = makeFakeContainer();
  renderApprovalInboxFromData(containerEl, sampleData, { forceRedraw: true });

  // Assert no split-pane elements exist and both items are directly rendered in linear stream
  assert.doesNotMatch(containerEl.innerHTML, /inbox-split|inbox-list-pane|inbox-detail-pane/);
  assert.match(containerEl.innerHTML, /class="inbox-stream"/);
  assert.match(containerEl.innerHTML, /访问受限目录审批/);
  assert.match(containerEl.innerHTML, /架构方案裁决/);
  assert.match(containerEl.innerHTML, /data-inbox-refresh="1"/);

  // Verify title appears before content and action buttons inside each card
  const card2Pos = containerEl.innerHTML.indexOf('data-inbox-ticket-card="tkt-2"');
  const titlePos = containerEl.innerHTML.indexOf('选择表引擎接入方式', card2Pos);
  const bodyPos = containerEl.innerHTML.indexOf('请确认两种实现路径', card2Pos);
  const btnPos = containerEl.innerHTML.indexOf('确认所选方案并继续', card2Pos);
  assert.ok(card2Pos >= 0 && titlePos > card2Pos && bodyPos > titlePos && btnPos > bodyPos);

  // Signature sensitivity checks (auditAdvice update + draft selection)
  const sigBefore = computeInboxSignature(sampleData, 'all', state.inboxDrafts);
  sampleData.tickets[1].items[0].auditAdvice = { status: 'succeeded', verdict: 'approve', advice: '同意方案 A', updatedAt: '2026-12-17T04:00:00Z' };
  const sigWithAudit = computeInboxSignature(sampleData, 'all', state.inboxDrafts);
  assert.notEqual(sigWithAudit, sigBefore);

  state.inboxDrafts.set('task-2', { decision: 'approve', selectedOption: '方案 A', note: '' });
  renderApprovalInboxFromData(containerEl, sampleData);
  assert.match(containerEl.innerHTML, /确认方案 1 并继续/);
  assert.match(containerEl.innerHTML, /同意方案 A/);
});

test('memory-approvals renders linear single-stream cards, preserves draft notes, and reacts to audit advice changes', async () => {
  setupBrowserGlobals();
  const { state } = await import('../../docs/ui/state/store.js');
  const {
    computeMemoryRenderSignature,
    renderMemoryApprovalsFromData,
    normalizePendingMemoryGroups,
  } = await import('../../docs/ui/views/memory-approvals.js');

  state.workspaces = [{ id: 'ws-a', name: 'WorkspaceA', projects: [{ id: 'proj-a', name: 'ProjectA' }] }];
  state.globalProjects = [];
  state.memoryCenterTab = 'pending';
  state.memoryCenterSearch = '';
  state.selectedMemoryReviewIds = new Set();
  state.memoryDraftNotes = new Map([['mem-1', '请补充边界条件']]);

  const bundle = {
    pendingData: {
      items: [
        {
          id: 'mem-1',
          scope: 'project_memory',
          projectId: 'proj-a',
          title: '第一条待审记忆',
          content: '第一条正文内容说明',
          status: 'pending',
          createdAt: '2026-12-17T03:00:00Z',
          availableOperations: [
            { op: 'human_approve', enabled: true },
            { op: 'human_reject', enabled: true },
          ],
        },
        {
          id: 'mem-2',
          scope: 'global_memory',
          title: '第二条全局记忆',
          content: '第二条正文内容说明',
          status: 'pending',
          createdAt: '2026-12-17T02:00:00Z',
          availableOperations: [
            { op: 'human_approve', enabled: true },
            { op: 'human_reject', enabled: true },
          ],
        },
      ],
    },
    storedData: { total: 0, items: [] },
    reconcileData: { openCount: 0, conflicts: [] },
  };

  const containerEl = makeFakeContainer();
  renderMemoryApprovalsFromData(containerEl, null, bundle, { forceRedraw: true });

  assert.doesNotMatch(containerEl.innerHTML, /mem-center-split|mem-center-list|mem-center-preview|上一条|下一条/);
  assert.match(containerEl.innerHTML, /class="mem-stream"/);
  assert.match(containerEl.innerHTML, /第一条待审记忆/);
  assert.match(containerEl.innerHTML, /第一条正文内容说明/);
  assert.match(containerEl.innerHTML, /第二条全局记忆/);
  assert.match(containerEl.innerHTML, /第二条正文内容说明/);
  assert.match(containerEl.innerHTML, /value="请补充边界条件"/);
  assert.match(containerEl.innerHTML, /data-mem-refresh="true"/);

  // Verify title appears before body and actions
  const titleIdx = containerEl.innerHTML.indexOf('第一条待审记忆');
  const bodyIdx = containerEl.innerHTML.indexOf('第一条正文内容说明');
  const actionIdx = containerEl.innerHTML.indexOf('data-approve-mem="mem-1"');
  assert.ok(titleIdx > 0 && bodyIdx > titleIdx && actionIdx > bodyIdx);

  // Verify computeMemoryRenderSignature changes when reviewAdvice.reason changes
  const g1 = normalizePendingMemoryGroups(bundle.pendingData, null);
  const s1 = computeMemoryRenderSignature('global', 'pending', '', g1, [], false, bundle.reconcileData, []);
  bundle.pendingData.items[0].reviewAdvice = { status: 'succeeded', verdict: 'revise', reason: '需要精简表达' };
  const g2 = normalizePendingMemoryGroups(bundle.pendingData, null);
  const s2 = computeMemoryRenderSignature('global', 'pending', '', g2, [], false, bundle.reconcileData, []);
  assert.notEqual(s1, s2);
});
