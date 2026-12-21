import test from 'node:test';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';

// Minimal DOM globals required before importing UI modules
const listeners = new Map();
function createMockDocument() {
  return {
    activeElement: null,
    body: {
      dataset: {},
      contains: () => false,
      appendChild: () => {},
    },
    addEventListener(type, fn) {
      const list = listeners.get(type) || [];
      list.push(fn);
      listeners.set(type, list);
    },
    querySelector: () => null,
    querySelectorAll: () => [],
    getElementById: () => null,
    createElement: () => ({
      id: '',
      className: '',
      style: {},
      classList: { add() {}, remove() {}, contains: () => true, toggle() {} },
      setAttribute() {},
      getAttribute: () => null,
      addEventListener() {},
      querySelector: () => null,
    }),
  };
}

globalThis.document = createMockDocument();
globalThis.window = {
  location: { origin: 'http://127.0.0.1:10086', protocol: 'http:', host: '127.0.0.1:10086', pathname: '/' },
  localStorage: { getItem: () => null, setItem() {}, removeItem() {} },
  sessionStorage: { getItem: () => null, setItem() {}, removeItem() {}, length: 0, key: () => null },
  addEventListener() {},
  removeEventListener() {},
  alertCalls: [],
  alert(msg) { this.alertCalls.push(String(msg)); },
};
globalThis.CSS = { escape: (s) => String(s) };

const { hydrateUiSchemaFromBackend } = await import('../../docs/ui/operators/op-table.js');
const UI_SCHEMA_FIXTURE = JSON.parse(
  await readFile(new URL('../fixtures/ui-schema.json', import.meta.url), 'utf8'),
);
hydrateUiSchemaFromBackend(UI_SCHEMA_FIXTURE);

const { state } = await import('../../docs/ui/state/store.js');
const { renderTaskCardHtml } = await import('../../docs/ui/components/task-card.js');
const { createTaskActionEvents } = await import('../../docs/ui/events/session/task-action-events.js');

const HUMAN_WAITING_TASK = {
  taskId: 'task-60d48fc9',
  projectId: 'proj-cb4a27fd',
  agentKey: 'proj-cb4a27fd:tech_master',
  status: 'waiting',
  title: '修复CU感知按钮提议框塌缩与粗分类失效',
  proxyAgent: 'human',
  creatorId: 'user',
  pendingAsk: {
    askedBy: 'proj-cb4a27fd:tech_master',
    multiSelect: false,
    question: '请选择修复路线',
    options: [
      { label: 'A. 先修红点标签' },
      { label: 'B. 先补样本' },
    ],
  },
  pendingApproval: {
    approvalId: 'apr-1',
    kind: 'feedback',
    currentApprover: 'human',
    requiresHuman: true,
    reason: '请选择修复路线',
  },
  availableOperations: [
    { op: 'stop', enabled: true },
    { op: 'resume', enabled: true },
    { op: 'close', enabled: true },
    { op: 'accept_human_reply', enabled: true },
  ],
};

test('waiting approval card hides redundant footer buttons by default and collapses debug links when debugOpen=true', () => {
  state.debugOpen = false;
  state.agentKey = 'proj-cb4a27fd:tech_master';
  state.projId = 'proj-cb4a27fd';

  const normalHtml = renderTaskCardHtml(HUMAN_WAITING_TASK, false, { allowUserAction: true });
  assert.match(normalHtml, /<form class="waiting-form"/);
  assert.match(normalHtml, /class="waiting-reply-textarea"/);
  assert.match(normalHtml, /class="waiting-submit-error"/);
  assert.match(normalHtml, /type="submit"/);
  assert.match(normalHtml, /data-reject-task="task-60d48fc9"/);
  for (const forbidden of [
    'data-open-task-tree',
    'data-open-callchain-task',
    'data-trace-task',
    'data-ckpt-task',
    'data-close-task',
    'data-stop-task',
    'data-resume-task',
    'data-remove-task',
    '<div class="task-actions">',
  ]) {
    assert.ok(!normalHtml.includes(forbidden), `normal waiting approval card must not render ${forbidden}:\n${normalHtml}`);
  }

  state.debugOpen = true;
  const debugHtml = renderTaskCardHtml(HUMAN_WAITING_TASK, false, { allowUserAction: true });
  for (const forbidden of ['data-close-task', 'data-stop-task', 'data-resume-task', 'data-remove-task']) {
    assert.ok(!debugHtml.includes(forbidden), `debug waiting approval card must not render ${forbidden}:\n${debugHtml}`);
  }
  const foldMatch = debugHtml.match(/<details\b[^>]*task-card-debug-fold[^>]*>/);
  assert.ok(foldMatch, `debug waiting approval card must wrap diagnostic buttons inside .task-card-debug-fold:\n${debugHtml}`);
  assert.ok(!/\bopen\b/.test(foldMatch[0]), `debug fold must start collapsed (no open attribute): ${foldMatch[0]}`);
  assert.match(debugHtml, /data-open-task-tree="task-60d48fc9"/);

  state.debugOpen = false;
  const nonHumanWaitingTask = {
    taskId: 'task-wait-nonhuman',
    projectId: 'proj-cb4a27fd',
    agentKey: 'proj-cb4a27fd:explicit',
    status: 'waiting',
    title: '等待子任务回调',
    pendingAsk: null,
    pendingApproval: null,
    availableOperations: [
      { op: 'stop', enabled: true },
      { op: 'resume', enabled: true },
    ],
  };
  const nonHumanHtml = renderTaskCardHtml(nonHumanWaitingTask, false, { allowUserAction: true });
  assert.match(nonHumanHtml, /data-stop-task="task-wait-nonhuman"/);
  assert.match(nonHumanHtml, /data-resume-task="task-wait-nonhuman"/);
  for (const forbidden of ['data-open-task-tree', 'data-open-callchain-task', 'data-trace-task', 'data-ckpt-task', 'data-remove-task']) {
    assert.ok(!nonHumanHtml.includes(forbidden), `non-human waiting card (debug off) must not render ${forbidden}:\n${nonHumanHtml}`);
  }
});

test('custom waiting submit routes TechMaster to tech_master and preserves draft + shows error on failure', async () => {
  listeners.clear();
  window.alertCalls = [];

  state.globalProjects = [{ id: 'global', agents: [{ key: 'global:ceo', role: 'ceo', name: 'CEO' }] }];
  state.workspaces = [{
    id: 'ws-1',
    projects: [{
      id: 'proj-cb4a27fd',
      name: 'NNAnything',
      agents: [
        { key: 'proj-cb4a27fd:explicit', role: 'explicit', name: 'Explicit' },
        { key: 'proj-cb4a27fd:tech_master', role: 'tech_master', name: 'TechMaster' },
      ],
    }],
  }];
  state.projId = 'proj-cb4a27fd';
  state.agentKey = 'proj-cb4a27fd:tech_master';
  state.tasks = [HUMAN_WAITING_TASK];
  state.allTasks = [HUMAN_WAITING_TASK];
  state.waitingDrafts = new Map([['task-60d48fc9', '自定义方案：先修红点标签并重跑细层']]);

  let refreshCalls = 0;
  createTaskActionEvents(
    {
      els: { debugSummaryEl: {}, debugPaneEl: {}, chatInput: {}, panelContentEl: {} },
      refreshAll: async () => { refreshCalls += 1; },
      renderChat: () => {},
      renderTaskPills: () => {},
      openPanel: () => {},
      closePanel: () => {},
    },
    { autoGrowChatInput: () => {} },
  );

  const submitHandlers = listeners.get('submit') || [];
  assert.ok(submitHandlers.length > 0, 'submit listener must be registered');

  const submitBtn = { disabled: false, textContent: '提交' };
  const errorEl = { hidden: true, textContent: '' };
  const textareaEl = { value: '自定义方案：先修红点标签并重跑细层' };
  const waitingForm = {
    getAttribute: (k) => (k === 'data-waiting-task' ? 'task-60d48fc9' : (k === 'data-ask-multi' ? '0' : null)),
    querySelector: (sel) => {
      if (sel.includes('textarea')) return textareaEl;
      if (sel.includes('submit')) return submitBtn;
      return null;
    },
    parentElement: {
      querySelector: (sel) => (sel === '.waiting-submit-error' ? errorEl : null),
    },
    closest: (sel) => (sel === 'form[data-waiting-task]' ? waitingForm : null),
  };

  const sentRequests = [];
  const origFetch = globalThis.fetch;
  try {
    // 1) Failure path: HTTP 400 preserves draft, re-enables button, shows inline error, does not refresh
    globalThis.fetch = async (url, init) => {
      sentRequests.push({ url, body: JSON.parse(init.body) });
      return {
        ok: false,
        status: 400,
        headers: { get: () => 'application/json' },
        text: async () => JSON.stringify({ error: 'forbidden target agent' }),
        json: async () => ({ error: 'forbidden target agent' }),
      };
    };

    const failEvent = { target: waitingForm, preventDefault() {} };
    for (const h of submitHandlers) await h(failEvent);

    assert.equal(sentRequests.length, 1);
    assert.equal(sentRequests[0].body.agentKey, 'proj-cb4a27fd:tech_master', 'must route to tech_master, not explicit');
    assert.equal(sentRequests[0].body.taskId, 'task-60d48fc9');
    assert.equal(sentRequests[0].body.input, '自定义方案：先修红点标签并重跑细层');
    assert.equal(state.waitingDrafts.get('task-60d48fc9'), '自定义方案：先修红点标签并重跑细层', 'draft must be preserved on error');
    assert.equal(submitBtn.disabled, false, 'submit button must be re-enabled on error');
    assert.equal(submitBtn.textContent, '提交', 'submit button label must be restored on error');
    assert.equal(errorEl.hidden, false, 'inline error must be shown on failure');
    assert.match(errorEl.textContent, /forbidden target agent/);
    assert.equal(refreshCalls, 0);

    // 2) Success path: clears draft ONLY after ok response, hides error, refreshes view
    globalThis.fetch = async (url, init) => {
      sentRequests.push({ url, body: JSON.parse(init.body) });
      return {
        ok: true,
        status: 200,
        headers: { get: () => 'application/json' },
        text: async () => JSON.stringify({ ok: true, decision: { kind: 'resumed', taskId: 'task-60d48fc9' } }),
        json: async () => ({ ok: true, decision: { kind: 'resumed', taskId: 'task-60d48fc9' } }),
      };
    };

    const okEvent = { target: waitingForm, preventDefault() {} };
    for (const h of submitHandlers) await h(okEvent);

    assert.equal(sentRequests.length, 2);
    assert.equal(sentRequests[1].body.agentKey, 'proj-cb4a27fd:tech_master');
    assert.equal(state.waitingDrafts.has('task-60d48fc9'), false, 'draft must clear after success');
    assert.equal(errorEl.hidden, true, 'inline error must clear on success');
    assert.equal(refreshCalls, 1);
  } finally {
    globalThis.fetch = origFetch;
  }
});
