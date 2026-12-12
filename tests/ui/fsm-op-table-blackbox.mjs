import assert from 'node:assert/strict';
import {
  AUTO_DISPATCH_PHASE_META,
  LIVE_STREAM_BUBBLE_ROLE_TABLE,
  SESSION_HISTORY_WINDOW_POLICY,
  TICKET_KIND_FORM_META,
  findOpEntry,
  isBoardLaneInProgress,
  isBoardLanePending,
  isBugDispatchable,
  isOpEnabled,
  isTaskQueued,
  getOpDisabledReason,
  renderOpButtons,
  resolveAutoDispatchPhaseMeta,
  resolveBoardLane,
  resolveDebugStatusLabel,
  resolveSidebarChildStatusLabel,
  resolveLiveStreamBubbleMeta,
  resolveStatusMeta,
  resolveTicketKindFormMeta,
  TASK_STATUS_META,
} from '../../docs/ui/operators/op-table.js';

// Table 1: isOpEnabled + getOpDisabledReason Fail-Closed Matrix
const OP_MATRIX = [
  {
    name: 'enabled op returns true and empty reason',
    entity: { availableOperations: [{ op: 'pause', enabled: true }] },
    op: 'pause',
    expectEnabled: true,
    expectReason: '',
  },
  {
    name: 'disabled op returns false and preserves backend reason',
    entity: { availableOperations: [{ op: 'close', enabled: false, reason: 'open ticket' }] },
    op: 'close',
    expectEnabled: false,
    expectReason: 'open ticket',
  },
  {
    name: 'unlisted op is strictly Fail-Closed (false)',
    entity: { availableOperations: [{ op: 'pause', enabled: true }] },
    op: 'delete_all',
    expectEnabled: false,
    expectReason: '',
  },
  {
    name: 'missing availableOperations is strictly Fail-Closed (false)',
    entity: {},
    op: 'pause',
    expectEnabled: false,
    expectReason: '',
  },
  {
    name: 'null entity is strictly Fail-Closed (false)',
    entity: null,
    op: 'pause',
    expectEnabled: false,
    expectReason: '',
  },
  {
    name: 'non-boolean truthy enabled value is rejected (strict === true)',
    entity: { availableOperations: [{ op: 'pause', enabled: 'true' }] },
    op: 'pause',
    expectEnabled: false,
    expectReason: '',
  },
];

for (const row of OP_MATRIX) {
  assert.equal(isOpEnabled(row.entity, row.op), row.expectEnabled, `isOpEnabled: ${row.name}`);
  assert.equal(
    getOpDisabledReason(row.entity, row.op),
    row.expectReason,
    `getOpDisabledReason: ${row.name}`
  );
}
assert.equal(findOpEntry({ availableOperations: 'invalid' }, 'pause'), null);

// Table 2: renderOpButtons Pure Table-Driven Matrix
const uiTable = [
  { op: 'reopen', label: '重新打开', cls: 'primary-btn', id: 'btn-reopen' },
  { op: 'resolve', label: '标记解决', showDisabled: true },
  { op: 'dispatch_ticket', label: '派发工单' },
];

const RENDER_MATRIX = [
  {
    name: 'renders enabled button, renders disabled button when showDisabled=true, omits disabled hidden button',
    entity: {
      availableOperations: [
        { op: 'reopen', enabled: true },
        { op: 'resolve', enabled: false, reason: 'unknown state <blocked>' },
        { op: 'dispatch_ticket', enabled: false, reason: 'unknown state' },
      ],
    },
    mustInclude: [
      'id="btn-reopen"',
      '>重新打开</button>',
      'disabled title="unknown state &lt;blocked&gt;">标记解决</button>',
    ],
    mustExclude: ['派发工单'],
  },
  {
    name: 'missing availableOperations renders zero enabled buttons (Fail-Closed)',
    entity: {},
    mustInclude: ['disabled>标记解决</button>'],
    mustExclude: ['重新打开', '派发工单'],
  },
];

for (const row of RENDER_MATRIX) {
  const html = renderOpButtons(row.entity, uiTable);
  for (const snippet of row.mustInclude) {
    assert.ok(html.includes(snippet), `renderOpButtons [${row.name}] missing: ${snippet}\nactual: ${html}`);
  }
  for (const snippet of row.mustExclude) {
    assert.ok(!html.includes(snippet), `renderOpButtons [${row.name}] must exclude: ${snippet}\nactual: ${html}`);
  }
}

// Table 3: resolveStatusMeta Known States + Explicit Fail-Visible Unknown Matrix
const KNOWN_TASK_STATUSES = [
  'running',
  'queued',
  'created',
  'waiting',
  'blocked',
  'ready_for_review',
  'succeeded',
  'failed',
  'stopped',
];

for (const status of KNOWN_TASK_STATUSES) {
  const meta = resolveStatusMeta(status, TASK_STATUS_META);
  assert.notEqual(meta.unknown, true, `known status ${status} must not be marked unknown`);
  assert.ok(meta.terminalLabel && meta.terminalLabel.length > 0, `known status ${status} needs label`);
}

const UNKNOWN_STATUS_MATRIX = [
  { raw: 'corrupted_v99', expectLabel: '⚠ 未知状态 (corrupted_v99)' },
  { raw: 'unknown', expectLabel: '⚠ 未知状态 (unknown)' },
  { raw: '', expectLabel: '⚠ 未知状态 (empty)' },
  { raw: null, expectLabel: '⚠ 未知状态 (empty)' },
  { raw: undefined, expectLabel: '⚠ 未知状态 (empty)' },
  { raw: 'toString', expectLabel: '⚠ 未知状态 (toString)' },
  { raw: '__proto__', expectLabel: '⚠ 未知状态 (__proto__)' },
];

for (const row of UNKNOWN_STATUS_MATRIX) {
  const meta = resolveStatusMeta(row.raw, TASK_STATUS_META);
  assert.equal(meta.unknown, true, `unknown status ${String(row.raw)} must set unknown=true`);
  assert.equal(meta.borderClass, 'failed', `unknown status ${String(row.raw)} must highlight failed`);
  assert.equal(meta.terminalLabel, row.expectLabel, `unknown status ${String(row.raw)} label mismatch`);
}

// Table 4: Board Lane + Bug Dispatchability pure API-projection consumption + created/queued decoupling
assert.equal(resolveBoardLane({ status: 'running', boardLane: 'running' }), 'running');
assert.equal(resolveBoardLane({ status: 'created', boardLane: 'waiting' }), 'waiting');
assert.equal(resolveBoardLane({ status: 'queued', boardLane: 'waiting' }), 'waiting');
assert.equal(resolveBoardLane({ status: 'running' }), '', 'missing backend boardLane must fail closed without frontend status inference');
assert.equal(isTaskQueued({ status: 'created' }), false, 'created must NOT count as queued');
assert.equal(isTaskQueued({ status: 'queued' }), true, 'queued must count as queued');
assert.equal(resolveDebugStatusLabel({ status: 'created' }), '待跑');
assert.equal(resolveSidebarChildStatusLabel({ status: 'created' }), '待启动');
assert.equal(isBoardLaneInProgress({ status: 'running', boardLane: 'running' }), true);
assert.equal(isBoardLaneInProgress({ status: 'created', boardLane: 'waiting' }), false);
assert.equal(isBoardLanePending({ status: 'created', boardLane: 'waiting' }), true);
assert.equal(isBoardLanePending({ status: 'queued', boardLane: 'waiting' }), true);
assert.equal(isBoardLanePending({ status: 'ready_for_review', boardLane: 'ready_for_review' }), true);
assert.equal(isBoardLaneInProgress({ status: 'succeeded', stage: 'closed', boardLane: 'completed' }), false);
assert.equal(isBugDispatchable({ status: 'open' }), false, 'isBugDispatchable must strictly consume availableOperations without BUG_STATUS_META fallback');
assert.equal(
  isBugDispatchable({ status: 'open', availableOperations: [{ op: 'dispatch_ticket', enabled: true }] }),
  true,
);

for (const phase of Object.keys(AUTO_DISPATCH_PHASE_META)) {
  const m = resolveAutoDispatchPhaseMeta(phase);
  assert.ok(m.bg && m.border && m.fg);
}
assert.equal(resolveAutoDispatchPhaseMeta('unknown_phase'), AUTO_DISPATCH_PHASE_META.no_candidates);

assert.equal(resolveTicketKindFormMeta('simple').requireBugIds, false);
assert.equal(resolveTicketKindFormMeta('bug').requireBugIds, true);
assert.equal(resolveTicketKindFormMeta('feature').requireBugIds, true);
assert.ok(Object.keys(TICKET_KIND_FORM_META).length >= 6);

// Table 5: Live-Stream Bubble Role Separation (model ask vs human reply vs internal wakeup)
assert.equal(resolveLiveStreamBubbleMeta('task.waiting'), LIVE_STREAM_BUBBLE_ROLE_TABLE.assistant_ask);
assert.ok(!resolveLiveStreamBubbleMeta('task.waiting').bubbleCls.includes('live-stream-steer'));
assert.equal(
  resolveLiveStreamBubbleMeta('task.input', { isHumanOrigin: true }),
  LIVE_STREAM_BUBBLE_ROLE_TABLE.human_input,
);
assert.equal(
  resolveLiveStreamBubbleMeta('task.input', { isHumanOrigin: false, isInternal: true }),
  LIVE_STREAM_BUBBLE_ROLE_TABLE.internal_wakeup,
);

// Table 6: Session History Window Policy (latest-first tail load + progressive upward chunks)
assert.ok(SESSION_HISTORY_WINDOW_POLICY.initialTailLimit > 0);
assert.ok(SESSION_HISTORY_WINDOW_POLICY.chunkSize > 0);
assert.ok(SESSION_HISTORY_WINDOW_POLICY.autoPrependBatches >= 1);
assert.ok(
  SESSION_HISTORY_WINDOW_POLICY.maxCachedMessages
    >= SESSION_HISTORY_WINDOW_POLICY.initialTailLimit
      + SESSION_HISTORY_WINDOW_POLICY.chunkSize * SESSION_HISTORY_WINDOW_POLICY.autoPrependBatches,
);

// Table 7: Default Board Shell -> Session Navigation + Read-Only Trace Zero-<button> Invariant (Gate 5)
const { UI_VIEW_SHELL_TABLE, resolveUiViewShell } = await import('../../docs/ui/operators/ui-route-table.js');
const { renderTaskCardHtml } = await import('../../docs/ui/components/task-card.js');
const { buildTaskJournalStreamView } = await import('../../docs/ui/views/session/message-list.js');

const defaultBoardShell = resolveUiViewShell({ viewMode: 'agent', activePanel: 'board', agentRole: 'ceo' });
assert.equal(defaultBoardShell.shell, UI_VIEW_SHELL_TABLE.tab_panel.shell);
assert.equal(defaultBoardShell.showTabPanel, true, 'default Board entry must show #agent-tab-panel');
assert.equal(defaultBoardShell.showAgentSession, false, 'default Board entry must hide #agent-session');

const interactiveSessionShell = resolveUiViewShell({ viewMode: 'agent', activePanel: null, agentRole: 'ceo' });
assert.equal(interactiveSessionShell.shell, UI_VIEW_SHELL_TABLE.agent_session_interactive.shell);
assert.equal(interactiveSessionShell.showAgentSession, true, 'clicking Session tab must show #agent-session');
assert.equal(interactiveSessionShell.showComposer, true, 'CEO/Explicit Session must enable composer');

const childPool = [
  {
    taskId: 'sub-worker-1',
    parentTaskId: 'trace-task-1',
    title: 'Subtask worker implementation',
    status: 'running',
    subagentRole: 'worker',
    currentOwner: 'proj:implicit',
    checkpoint: { title: 'ckpt child', summary: 'child summary' },
  },
];
const READONLY_TRACE_TASKS = [
  {
    taskId: 'trace-task-1',
    title: 'Succeeded task with checkpoints, diffs, failed branch & child tree',
    status: 'succeeded',
    createdAt: '2026-12-12T00:00:00Z',
    updatedAt: '2026-12-12T00:01:00Z',
    checkpoints: [
      {
        checkpointId: 'ckpt-1',
        title: 'Checkpoint 1',
        summary: 'Implemented docs/architecture/plan.md',
        detailRef: { detailId: 'det-1' },
        editedFiles: [{ path: 'src/lib.rs', added: 5, removed: 2, diff: '@@ -1 +1 @@\n-old\n+new' }],
      },
    ],
    failedAttempts: [
      { checkpointId: 'fail-1', parentCheckpointId: 'ckpt-1', reason: 'rollback', detailRef: { detailId: 'det-f1' } },
    ],
    availableOperations: [
      { op: 'reopen', enabled: true },
      { op: 'archive', enabled: true },
      { op: 'close', enabled: true },
    ],
  },
  {
    taskId: 'trace-task-1',
    title: 'Running task with stall diagnosis & live subtask pill',
    status: 'running',
    createdAt: '2026-12-01T00:00:00Z',
    updatedAt: '2026-12-01T00:00:00Z',
    lastActivityAt: '2026-12-01T00:00:00Z',
    availableOperations: [{ op: 'stop', enabled: true }],
  },
  {
    taskId: 'trace-task-waiting',
    title: 'Waiting ask.user task',
    status: 'waiting',
    waitingQuestion: '请确认 docs/plan.md 方案',
    pendingAsk: { question: '请确认', options: [{ label: '选项 A' }, { label: '自定义' }] },
    pendingApproval: { kind: 'feedback', requiresHuman: true, currentApprover: 'human', reason: '需人工拍板' },
    auditAdvice: { status: 'succeeded', advice: '建议通过' },
  },
  {
    taskId: 'trace-task-blocked',
    title: 'Blocked permission task',
    status: 'blocked',
    pendingApproval: { kind: 'permission', requiresHuman: true, currentApprover: 'human', reason: '越界写入' },
  },
];

for (const sampleTask of READONLY_TRACE_TASKS) {
  const html = renderTaskCardHtml(sampleTask, false, {
    expandLatestSummary: true,
    allowUserAction: false,
    taskPool: childPool,
  });
  assert.ok(!/<button\b/i.test(html), `readOnly renderTaskCardHtml (${sampleTask.status}) must emit 0 <button> tags:\n${html}`);
}

const journalStream = buildTaskJournalStreamView(
  READONLY_TRACE_TASKS[0],
  [
    { seq: 1, kind: 'tool.call', ts: '2026-12-12T00:00:01Z', data: { callId: 'c1', name: 'edit_file', arguments: { path: 'src/lib.rs', purpose: '更新状态表' } } },
    { seq: 2, kind: 'tool.result', ts: '2026-12-12T00:00:02Z', data: { callId: 'c1', ok: true, fileChange: { path: 'src/lib.rs', added: 3, removed: 1, diff: '@@ -1 +1 @@\n-a\n+b' } } },
    { seq: 3, kind: 'tool.call', ts: '2026-12-12T00:00:03Z', data: { callId: 'c2', name: 'read_file', arguments: { path: 'README.md' } } },
    { seq: 4, kind: 'tool.result', ts: '2026-12-12T00:00:04Z', data: { callId: 'c2', ok: true, output: 'line1\n'.repeat(40), readInfo: { lines: 40 } } },
    { seq: 5, kind: 'task.waiting', ts: '2026-12-12T00:00:05Z', data: { question: '请确认' } },
  ],
  { readOnly: true },
);
assert.ok(!/<button\b/i.test(journalStream.rowsHtml), `readOnly buildTaskJournalStreamView must emit 0 <button> tags:\n${journalStream.rowsHtml}`);

console.log(
  `PASS: UI op-table blackbox matrix (${OP_MATRIX.length} op rows, ${RENDER_MATRIX.length} render rows, ${KNOWN_TASK_STATUSES.length} known + ${UNKNOWN_STATUS_MATRIX.length} unknown status rows, board+form+readonly-trace tables verified)`
);
