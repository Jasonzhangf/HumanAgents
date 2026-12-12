import assert from 'node:assert/strict';
import {
  AUTO_DISPATCH_PHASE_META,
  LIVE_STREAM_BUBBLE_ROLE_TABLE,
  SESSION_HISTORY_WINDOW_POLICY,
  TICKET_KIND_FORM_META,
  findOpEntry,
  isBoardLaneInProgress,
  isBoardLanePending,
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

// Table 4: Board Lane + AutoDispatchPhase + TicketKindForm tables + created/queued decoupling
assert.equal(resolveBoardLane({ status: 'running' }), 'running');
assert.equal(resolveBoardLane({ status: 'created' }), 'waiting');
assert.equal(isTaskQueued({ status: 'created' }), false, 'created must NOT count as queued');
assert.equal(isTaskQueued({ status: 'queued' }), true, 'queued must count as queued');
assert.equal(resolveDebugStatusLabel({ status: 'created' }), '待跑');
assert.equal(resolveSidebarChildStatusLabel({ status: 'created' }), '待启动');
assert.equal(isBoardLaneInProgress({ status: 'running' }), true);
assert.equal(isBoardLanePending({ status: 'ready_for_review' }), true);
assert.equal(isBoardLaneInProgress({ status: 'succeeded', stage: 'closed' }), false);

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

console.log(
  `PASS: UI op-table blackbox matrix (${OP_MATRIX.length} op rows, ${RENDER_MATRIX.length} render rows, ${KNOWN_TASK_STATUSES.length} known + ${UNKNOWN_STATUS_MATRIX.length} unknown status rows, board+form tables verified)`
);
