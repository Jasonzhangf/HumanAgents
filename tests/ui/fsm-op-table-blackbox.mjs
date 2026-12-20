import { readFile } from 'node:fs/promises';
import assert from 'node:assert/strict';
import {
  AUTO_DISPATCH_PHASE_META,
  LIVE_STREAM_BUBBLE_ROLE_TABLE,
  SESSION_HISTORY_WINDOW_POLICY,
  TICKET_KIND_FORM_META,
  findOpEntry,
  hydrateUiSchemaFromBackend,
  isUiStatusSchemaHydrated,
  isBoardLaneInProgress,
  isBoardLanePending,
  isBugDispatchable,
  isCrossProjectScopeAgent,
  isOpEnabled,
  isTaskQueued,
  isTaskRuntimeBusy,
  getOpDisabledReason,
  renderOpButtons,
  resolveAutoDispatchPhaseMeta,
  resolveBoardLane,
  resolveDebugStatusLabel,
  resolveDesignQueryScope,
  resolveJournalStreamState,
  resolveSidebarChildStatusLabel,
  resolveLiveStreamBubbleMeta,
  resolveStatusMeta,
  resolveTaskTimelineBannerMeta,
  resolveTicketKindFormMeta,
  TASK_STATUS_META,
} from '../../docs/ui/operators/op-table.js';
import {
  isTaskOpEnabled,
  getTaskOpDisabledReason,
  renderLastActivityIsoSpanHtml,
  renderLastActivitySpanHtml,
  resolveActivityTimerMode,
  tickLiveActivityTimers,
} from '../../docs/ui/operators/task-activity.js';
import {
  renderRoleChipHtml,
  resolveTaskRoleKey,
} from '../../docs/ui/operators/task-tree.js';
import {
  canEditDesignModels,
  renderDesignControlBarHtml,
  resolveDesignMessageSubmitPlan,
} from '../../docs/ui/views/design-view.js';


// U5: zero local status copy — the frontend starts unhydrated and consumes the backend projection
// checked in at `tests/fixtures/ui-schema.json` (drift-guarded by
// `crates/ha-server/tests/ui_schema_fixture.rs`).
const UI_SCHEMA_FIXTURE = JSON.parse(
  await readFile(new URL('../fixtures/ui-schema.json', import.meta.url), 'utf8'),
);
assert.equal(isUiStatusSchemaHydrated(), false, 'status tables must start unhydrated (zero local copy)');
assert.equal(Object.keys(TASK_STATUS_META).length, 0, 'TASK_STATUS_META must not carry a local copy before hydration');
const preHydrationMeta = resolveStatusMeta('running', TASK_STATUS_META);
assert.equal(preHydrationMeta.loading, true, 'pre-hydration lookup must render explicit loading state');
assert.equal(preHydrationMeta.unknown, false, 'pre-hydration lookup must not claim an unknown status');
hydrateUiSchemaFromBackend(UI_SCHEMA_FIXTURE);
assert.equal(isUiStatusSchemaHydrated(), true, 'fixture hydration must succeed');
assert.equal(Object.keys(TASK_STATUS_META).length > 0, true, 'hydration fills task status meta from backend');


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
  assert.equal(isTaskOpEnabled(row.entity, row.op), row.expectEnabled, `isTaskOpEnabled parity: ${row.name}`);
  assert.equal(
    getOpDisabledReason(row.entity, row.op),
    row.expectReason,
    `getOpDisabledReason: ${row.name}`
  );
  assert.equal(
    getTaskOpDisabledReason(row.entity, row.op),
    row.expectReason,
    `getTaskOpDisabledReason parity: ${row.name}`
  );
}
assert.equal(findOpEntry({ availableOperations: 'invalid' }, 'pause'), null);
assert.equal(
  isTaskOpEnabled({ availableOperations: [] }, 'archive'),
  false,
  'empty availableOperations must be Fail-Closed (identical to isOpEnabled)',
);
assert.equal(
  isTaskOpEnabled({ availableOperations: [] }, 'archive', true),
  false,
  'legacyFallback third argument must be ablated (always Fail-Closed)',
);
assert.equal(
  isTaskOpEnabled({ status: 'blocked' }, 'resume', true),
  false,
  'missing availableOperations must never infer resume from status',
);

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

// Table 7: Split-Pane Overview/Board Shell -> Fullscreen / Mobile Toggle / Session Navigation + Read-Only Trace Zero-<button> Invariant (Gate 5)
const { UI_VIEW_SHELL_TABLE, resolveUiViewShell } = await import('../../docs/ui/operators/ui-route-table.js');
const {
  renderTaskCardHtml,
  renderBoardKanbanCardHtml,
  renderBoardListRowHtml,
} = await import('../../docs/ui/components/task-card.js');
const { state: uiStateForBlackbox } = await import('../../docs/ui/state/store.js');
const { buildTaskJournalStreamView } = await import('../../docs/ui/views/session/message-list.js');

// A source label or a stale legacy flag must never override the server's projection.
for (const [source, isHumanOrigin, uiTagLabel] of [
  ['user', true, '用户输入 / 补充'],
  ['swarm_board', false, 'Swarm Board 通知'],
  ['swarm_directed', false, 'Agent 定向任务指令'],
  ['legacy_untagged', false, '任务输入 / 唤醒'],
  ['swarm_board', true, '服务端变更来源'],
  ['user', false, '服务端内部消息'],
]) {
  const data = { source, isHumanOrigin, uiTagLabel, isSteer: !isHumanOrigin, text: '同一段文本' };
  const { rowsHtml } = buildTaskJournalStreamView({}, [{ kind: 'task.input', seq: 2, data }]);
  assert.ok(rowsHtml.includes(uiTagLabel), rowsHtml);
  assert.equal(rowsHtml.includes('is-human'), isHumanOrigin, rowsHtml);
  assert.equal(rowsHtml.includes('is-internal'), !isHumanOrigin, rowsHtml);
}

const defaultOverviewFlatShell = resolveUiViewShell({ viewMode: 'agent', activePanel: 'overview', agentRole: 'ceo', isMobile: false, centerExpanded: false });
assert.equal(defaultOverviewFlatShell.shell, UI_VIEW_SHELL_TABLE.tab_panel_expanded.shell);
assert.equal(defaultOverviewFlatShell.showTabPanel, true, 'default Overview flat 2-pane entry must show #agent-tab-panel');
assert.equal(defaultOverviewFlatShell.showAgentSession, false, 'default Overview flat 2-pane entry must hide #agent-session (no 3-pane split)');
assert.equal(defaultOverviewFlatShell.showSplitResizer, false, 'flat 2-pane UI has no split resizer');

const expandedProjectCenterShell = resolveUiViewShell({ viewMode: 'agent', activePanel: 'board', agentRole: 'ceo', isMobile: false, centerExpanded: true });
assert.equal(expandedProjectCenterShell.shell, UI_VIEW_SHELL_TABLE.tab_panel_expanded.shell);
assert.equal(expandedProjectCenterShell.showTabPanel, true, 'Project Center Board tab must show #agent-tab-panel');
assert.equal(expandedProjectCenterShell.showAgentSession, false, 'Project Center Board tab must hide #agent-session');

const mobileCenterShell = resolveUiViewShell({ viewMode: 'agent', activePanel: 'overview', agentRole: 'ceo', isMobile: true, mobilePane: 'center' });
assert.equal(mobileCenterShell.shell, UI_VIEW_SHELL_TABLE.tab_panel_expanded.shell);
assert.equal(mobileCenterShell.showTabPanel, true, 'mobile Project Center mode must show #agent-tab-panel');
assert.equal(mobileCenterShell.showAgentSession, false, 'mobile Project Center mode must hide #agent-session');

const sessionTabShell = resolveUiViewShell({ viewMode: 'agent', activePanel: 'session', agentRole: 'ceo', isMobile: true, mobilePane: 'session' });
assert.equal(sessionTabShell.shell, UI_VIEW_SHELL_TABLE.agent_session_interactive.shell);
assert.equal(sessionTabShell.showAgentSession, true, 'Session tab must show #agent-session');
assert.equal(sessionTabShell.showTabPanel, false, 'Session tab must hide #agent-tab-panel');

const interactiveSessionShell = resolveUiViewShell({ viewMode: 'agent', activePanel: null, agentRole: 'ceo' });
assert.equal(interactiveSessionShell.shell, UI_VIEW_SHELL_TABLE.agent_session_interactive.shell);
assert.equal(interactiveSessionShell.showAgentSession, true, 'clicking Session tab must show #agent-session');
assert.equal(interactiveSessionShell.showTabPanel, false, 'Session-only mode hides #agent-tab-panel');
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
        branchStatus: 'active',
        detailRef: { detailId: 'det-1' },
        editedFiles: [{ path: 'src/lib.rs', added: 5, removed: 2, diff: '@@ -1 +1 @@\n-old\n+new' }],
      },
      {
        checkpointId: 'ckpt-ab-1',
        parentCheckpointId: 'ckpt-1',
        branchStatus: 'abandoned',
        abandonedReason: 'Dead end',
        abandonedLesson: 'Use B instead',
        summary: 'Use B instead',
      },
    ],
    activeCheckpointId: 'ckpt-1',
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

// Table 8: Task Card Action Buttons Strict Backend Projection (zero legacyFallback, zero extra status exclusion)
for (const status of ['running', 'blocked', 'failed', 'stopped', 'ready_for_review', 'succeeded']) {
  const htmlEmptyOps = renderTaskCardHtml(
    { taskId: `t-empty-${status}`, title: `Empty ops ${status}`, status, availableOperations: [] },
    false,
    { allowUserAction: true },
  );
  for (const attr of ['data-stop-task', 'data-resume-task', 'data-reopen-task', 'data-close-task', 'data-archive-task']) {
    assert.ok(
      !htmlEmptyOps.includes(attr),
      `renderTaskCardHtml(${status}) with empty availableOperations must not emit ${attr}`,
    );
  }
}
const succeededReopenHtml = renderTaskCardHtml(
  {
    taskId: 't-reopen-allowed',
    title: 'Backend-enabled reopen on succeeded',
    status: 'succeeded',
    availableOperations: [{ op: 'reopen', enabled: true }, { op: 'archive', enabled: false, reason: 'locked' }],
  },
  false,
  { allowUserAction: true },
);
assert.ok(succeededReopenHtml.includes('data-reopen-task="t-reopen-allowed"'), 'explicit backend reopen must not be excluded by frontend status');
assert.ok(!succeededReopenHtml.includes('data-archive-task='), 'explicit backend disabled archive must not render');

// Table 9: Design Query Scope Projection (single authoritative resolver)
assert.equal(resolveDesignQueryScope({ role: 'ceo', designQueryProjectId: '' }, 'global'), '', 'CEO backend projection queries all projects');
assert.equal(resolveDesignQueryScope({ role: 'explicit', designQueryProjectId: 'proj-red' }, 'proj-blue'), 'proj-red', 'backend designQueryProjectId takes precedence');
assert.equal(resolveDesignQueryScope({ role: 'ceo' }, 'global'), '', 'CEO role visibility queries all projects');
assert.equal(resolveDesignQueryScope({ role: 'explicit' }, 'proj-red'), 'proj-red', 'explicit agent stays isolated to its project');
assert.equal(isCrossProjectScopeAgent({ role: 'explicit', canQueryForeignProjectScope: false }), false);
assert.equal(isCrossProjectScopeAgent({ role: 'ceo', canQueryForeignProjectScope: true }), true);
hydrateUiSchemaFromBackend({
  roleVisibility: {
    auditor: { canSeeForeignProjects: true, canQueryForeignProjectScope: true },
  },
});
assert.equal(resolveDesignQueryScope({ role: 'auditor' }, 'proj-red'), '', 'hydrated backend roleVisibility drives scope resolution');
hydrateUiSchemaFromBackend({
  roleVisibility: {
    auditor: { canSeeForeignProjects: false, canQueryForeignProjectScope: false },
  },
});
assert.equal(resolveDesignQueryScope({ role: 'auditor' }, 'proj-red'), 'proj-red', 'restored auditor scope stays project-isolated');

// Table 10: Design Control Bar & Message Submit strictly driven by availableOperations + controlProjection
const emptyOpsPaused = {
  designId: 'd-empty',
  status: 'paused_for_human',
  controlProjection: { barMode: 'paused', canEditModels: true, messageSubmitTarget: 'interject', defaultContinueRounds: 3 },
  availableOperations: [],
};
assert.equal(renderDesignControlBarHtml(emptyOpsPaused, 2), '', 'empty availableOperations renders empty control bar (Fail-Closed)');
assert.equal(canEditDesignModels(emptyOpsPaused), false, 'empty availableOperations disables model editing');
assert.equal(resolveDesignMessageSubmitPlan(emptyOpsPaused).disabled, true, 'empty availableOperations disables message submission');

const pausedNoDraft = {
  designId: 'd-paused-nodraft',
  status: 'paused_for_human',
  controlProjection: { barMode: 'paused', canEditModels: true, messageSubmitTarget: 'interject', defaultContinueRounds: 3 },
  availableOperations: [
    { op: 'resume', enabled: true },
    { op: 'revise', enabled: true },
    { op: 'approve', enabled: false, reason: '尚未产出可批准的设计草稿' },
    { op: 'stop', enabled: true },
    { op: 'delete', enabled: true },
  ],
};
const pausedNoDraftBar = renderDesignControlBarHtml(pausedNoDraft, 1);
assert.ok(pausedNoDraftBar.includes('id="design-continue-btn"'), 'resume enabled renders continue button');
assert.ok(pausedNoDraftBar.includes('id="design-toggle-edit-models-bar-btn"'), 'paused with resume allows model edit');
assert.ok(!pausedNoDraftBar.includes('id="design-finalize-btn"'), 'approve disabled omits finalize button');
assert.equal(resolveDesignMessageSubmitPlan(pausedNoDraft).action, 'interject');

const pausedWithDraft = {
  ...pausedNoDraft,
  availableOperations: [
    { op: 'resume', enabled: true },
    { op: 'approve', enabled: true },
  ],
};
const pausedWithDraftBar = renderDesignControlBarHtml(pausedWithDraft, 2);
assert.ok(pausedWithDraftBar.includes('id="design-finalize-btn"'), 'approve enabled renders finalize button');

const runningDesign = {
  designId: 'd-running',
  status: 'running',
  controlProjection: { barMode: 'running', canEditModels: false, messageSubmitTarget: 'interject', defaultContinueRounds: null },
  availableOperations: [{ op: 'stop', enabled: true }],
};
const runningBar = renderDesignControlBarHtml(runningDesign, 1);
assert.ok(runningBar.includes('id="design-stop-bar-btn"'), 'running with stop renders stop button');
assert.ok(!runningBar.includes('id="design-continue-btn"'), 'running without resume omits continue button');
assert.equal(canEditDesignModels(runningDesign), false);
assert.equal(resolveDesignMessageSubmitPlan(runningDesign).action, 'interject');

const failedDesign = {
  designId: 'd-failed',
  status: 'failed',
  controlProjection: { barMode: 'failed', canEditModels: true, messageSubmitTarget: 'interject', defaultContinueRounds: null },
  availableOperations: [
    { op: 'resume', enabled: true },
    { op: 'approve', enabled: false },
    { op: 'delete', enabled: true },
  ],
};
const failedBar = renderDesignControlBarHtml(failedDesign, 1);
assert.ok(failedBar.includes('id="design-continue-btn"') && failedBar.includes('↻ 重试当前轮'));
assert.ok(failedBar.includes('id="design-delete-bar-btn"'), 'failed with delete enabled renders delete button');
assert.ok(!failedBar.includes('id="design-finalize-btn"'), 'failed without approve omits finalize button');

const approvedDesign = {
  designId: 'd-approved',
  status: 'approved',
  controlProjection: { barMode: 'none', canEditModels: false, messageSubmitTarget: 'revise', defaultContinueRounds: 6 },
  availableOperations: [{ op: 'revise', enabled: true }, { op: 'delete', enabled: true }],
};
assert.equal(renderDesignControlBarHtml(approvedDesign, 3), '', 'approved controlProjection barMode=none renders no bar');
assert.equal(canEditDesignModels(approvedDesign), false);
const approvedSubmit = resolveDesignMessageSubmitPlan(approvedDesign);
assert.equal(approvedSubmit.action, 'revise');
assert.equal(approvedSubmit.rounds, 6);
assert.equal(approvedSubmit.disabled, false);

// Table 11: Session Runtime Execution vs Task Lifecycle Liveness Decoupling
{
  const RUNTIME_BUSY_MATRIX = [
    { input: { status: 'running', runtimeStatus: 'busy' }, expect: true },
    { input: { status: 'running', runtimeStatus: 'idle' }, expect: false },
    { input: { status: 'waiting', runtimeStatus: 'idle' }, expect: false },
    { input: { status: 'queued', runtimeStatus: 'idle' }, expect: false },
    { input: { status: 'queued', runtimeStatus: 'not_started' }, expect: false },
    { input: { status: 'waiting', runtimeStatus: 'released' }, expect: false },
    { input: { status: 'succeeded', runtimeStatus: 'offline' }, expect: false },
    { input: { status: 'running' }, expect: true },
    { input: { status: 'queued' }, expect: false },
    { input: { status: 'waiting' }, expect: false },
  ];
  for (const row of RUNTIME_BUSY_MATRIX) {
    assert.equal(isTaskRuntimeBusy(row.input), row.expect, `isTaskRuntimeBusy(${JSON.stringify(row.input)})`);
  }

  const execState = resolveJournalStreamState({ status: 'running', runtimeStatus: 'busy' });
  assert.equal(execState.key, 'executing');
  assert.equal(execState.showPulse, true);
  assert.equal(execState.activityMode, 'live');
  assert.equal(execState.sessionTitle, '执行过程（实时）');

  const queuedState = resolveJournalStreamState({ status: 'queued', runtimeStatus: 'idle' });
  assert.equal(queuedState.key, 'queued');
  assert.equal(queuedState.showPulse, false);
  assert.equal(queuedState.activityMode, 'static');
  assert.equal(queuedState.sessionTitle, '执行过程（排队待执行）');

  const releasedState = resolveJournalStreamState({ status: 'waiting', runtimeStatus: 'idle' });
  assert.equal(releasedState.key, 'released');
  assert.equal(releasedState.showPulse, false);
  assert.equal(releasedState.activityMode, 'static');
  assert.equal(releasedState.sessionTitle, '执行过程（已停止 · 运行时已释放）');

  const closedState = resolveJournalStreamState({ status: 'succeeded', runtimeStatus: 'offline' });
  assert.equal(closedState.key, 'closed');
  assert.equal(closedState.showPulse, false);
  assert.equal(closedState.activityMode, 'static');

  assert.equal(resolveTaskTimelineBannerMeta({ status: 'running', runtimeStatus: 'busy' }, false).key, 'executing');
  assert.equal(resolveTaskTimelineBannerMeta({ status: 'waiting', runtimeStatus: 'idle' }, true).key, 'waiting_human');
  assert.equal(resolveTaskTimelineBannerMeta({ status: 'queued', runtimeStatus: 'idle' }, false).key, 'queued');
  const relBanner = resolveTaskTimelineBannerMeta({ status: 'waiting', runtimeStatus: 'idle', semanticStage: '等待中' }, false);
  assert.equal(relBanner.key, 'released');
  assert.ok(!relBanner.dotHtml.includes('pulse-dot'), 'released timeline banner must not pulse');

  // Waiting/idle parent task with a running child must keep own static timestamp and NOT pulse/tick
  const oldIso = '2026-12-15T08:36:56.734Z';
  const newerChildIso = new Date(Date.now() - 5000).toISOString();
  const waitingIdleParent = {
    taskId: 't-idle-parent',
    title: 'Handed off task',
    status: 'waiting',
    runtimeStatus: 'idle',
    createdAt: oldIso,
    updatedAt: oldIso,
    lastActivityAt: oldIso,
    liveStats: { model: 'deepseek-v4.1-flash', modelCalls: 4, totalTokens: 9000 },
  };
  const runningChild = {
    taskId: 't-busy-child',
    parentTaskId: 't-idle-parent',
    title: 'Running child',
    status: 'running',
    runtimeStatus: 'busy',
    createdAt: newerChildIso,
    updatedAt: newerChildIso,
    lastActivityAt: newerChildIso,
    liveStats: { model: 'deepseek-v4.1-flash', modelCalls: 5, totalTokens: 12000, cachedInputTokens: 6000, inputTokens: 8000 },
  };
  const releasedStream = buildTaskJournalStreamView(
    waitingIdleParent,
    [{ seq: 1, kind: 'model.text', ts: oldIso, data: { text: '已交接给隐式 Leader' } }],
    { readOnly: true },
  );
  assert.equal(releasedStream.streamState.key, 'released');
  assert.equal(releasedStream.streamState.showPulse, false);
  assert.ok(releasedStream.metaText.startsWith('止于 '), `released trace meta must start with 止于 timestamp: ${releasedStream.metaText}`);
  assert.ok(releasedStream.metaText.endsWith('deepseek-v4.1-flash'), `released trace meta must place model last: ${releasedStream.metaText}`);
  assert.ok(releasedStream.metaText.indexOf('止于 ') < releasedStream.metaText.indexOf('共 '), 'released meta must place timestamp before step count');
  assert.ok(!releasedStream.metaText.includes('前'), `released trace meta must NOT show ticking relative time: ${releasedStream.metaText}`);
  assert.ok(!releasedStream.metaHtml.includes('live-activity-timer'), 'released metaHtml must emit zero live-activity-timer spans');

  const liveBusyStream = buildTaskJournalStreamView(
    runningChild,
    [{ seq: 1, kind: 'model.text', ts: newerChildIso, data: { text: '正在分析源码' } }],
    { readOnly: false },
  );
  assert.equal(liveBusyStream.streamState.key, 'executing');
  assert.ok(liveBusyStream.metaText.startsWith('最近活动 '), `live trace meta must start with 最近活动: ${liveBusyStream.metaText}`);
  assert.ok(liveBusyStream.metaText.indexOf('最近活动 ') < liveBusyStream.metaText.indexOf('共 1 步'), 'live meta must place 最近活动 before step count');
  assert.ok(liveBusyStream.metaText.indexOf('共 1 步') < liveBusyStream.metaText.indexOf('deepseek-v4.1-flash'), 'live meta must place step count before model');
  assert.ok(liveBusyStream.metaText.endsWith('deepseek-v4.1-flash'), `live trace meta must place model last: ${liveBusyStream.metaText}`);
  assert.ok(liveBusyStream.metaHtml.includes('live-activity-timer'), 'live busy stream metaHtml must include .live-activity-timer');

  // Task card & activity timer gating (verify normal mode shows last activity time cleanly)
  const prevDebugOpen = uiStateForBlackbox.debugOpen;
  uiStateForBlackbox.debugOpen = false;
  try {
    const queuedCardHtml = renderTaskCardHtml({
      taskId: 't-q',
      title: 'Queued task',
      status: 'queued',
      runtimeStatus: 'idle',
      createdAt: oldIso,
    });
    assert.ok(!queuedCardHtml.includes('pulse-dot'), 'queued task card must not pulse');
    assert.ok(!queuedCardHtml.includes('live-timer'), 'queued task card must not render ticking live-timer');

    const waitingCardHtml = renderTaskCardHtml(waitingIdleParent);
    assert.ok(!waitingCardHtml.includes('pulse-dot'), 'waiting idle task card must not pulse');
    assert.ok(!waitingCardHtml.includes('live-timer'), 'waiting idle task card must not render ticking live-timer');

    const busyCardHtml = renderTaskCardHtml({
      ...runningChild,
      steps: [{ id: 's1', title: 'Inspect repository', kind: 'tool', ok: true }],
    });
    assert.ok(busyCardHtml.includes('codex-live-spinner'), 'busy running task card must render spinner');
    assert.ok(busyCardHtml.includes('live-timer'), 'busy running task card must render live-timer');
    const rightIdx = busyCardHtml.indexOf('class="codex-live-right"');
    const summaryEndIdx = busyCardHtml.indexOf('</summary>');
    const rightSlice = busyCardHtml.slice(rightIdx, summaryEndIdx);
    assert.ok(rightSlice.includes('live-activity-timer') && rightSlice.includes('最近执行 '), 'normal-mode .codex-live-right must show 最近执行 live-activity-timer');
    const statsIdx = busyCardHtml.indexOf('class="task-live-stats-bar"');
    const statsSlice = busyCardHtml.slice(statsIdx, busyCardHtml.indexOf('</div>', statsIdx));
    assert.ok(
      statsSlice.indexOf('最近执行：') >= 0 && statsSlice.indexOf('模型：') > statsSlice.indexOf('最近执行：'),
      'task-live-stats-bar must show 最近执行： before 模型：',
    );
  } finally {
    uiStateForBlackbox.debugOpen = prevDebugOpen;
  }

  const busyKanbanHtml = renderBoardKanbanCardHtml(runningChild);
  const doneKanbanHtml = renderBoardKanbanCardHtml({ ...waitingIdleParent, status: 'succeeded', runtimeStatus: 'idle' });
  const busyListHtml = renderBoardListRowHtml(runningChild);
  const queuedListHtml = renderBoardListRowHtml({ taskId: 't-q', title: 'Queued task', status: 'queued', runtimeStatus: 'idle', createdAt: oldIso });
  assert.ok(busyKanbanHtml.includes('live-activity-timer') && busyKanbanHtml.includes('最近执行 '), 'board kanban running card must show 最近执行 timer');
  assert.ok(!doneKanbanHtml.includes('live-activity-timer'), 'board kanban done card must omit live-activity-timer');
  assert.ok(busyListHtml.includes('live-activity-timer') && busyListHtml.includes('最近执行 '), 'board list running row must show 最近执行 timer');
  assert.ok(!queuedListHtml.includes('live-activity-timer'), 'board list queued row must omit live-activity-timer');

  assert.equal(renderLastActivitySpanHtml({ taskId: 't-q', status: 'queued', runtimeStatus: 'idle', lastActivityAt: oldIso }), '');
  assert.equal(renderLastActivitySpanHtml(waitingIdleParent, [waitingIdleParent, runningChild]), '');
  assert.ok(renderLastActivitySpanHtml(runningChild, [waitingIdleParent, runningChild]).includes('live-activity-timer'));

  // Activity timer modes & stall isolation
  assert.equal(resolveActivityTimerMode({ status: 'running', runtimeStatus: 'busy' }), 'executing');
  assert.equal(resolveActivityTimerMode({ status: 'waiting', runtimeStatus: 'idle', stage: 'ready_for_review' }, { milestoneKind: 'handoff' }), 'waiting');
  assert.equal(resolveActivityTimerMode({ status: 'succeeded', runtimeStatus: 'idle', stage: 'closed' }, { milestoneKind: 'completed' }), 'completed');
  assert.equal(resolveActivityTimerMode({ status: 'failed', runtimeStatus: 'idle', stage: 'closed' }, { milestoneKind: 'problem' }), 'problem');

  const execStalledHtml = renderLastActivityIsoSpanHtml(oldIso, { taskId: 't-exec-old', mode: 'executing', compact: true });
  assert.ok(execStalledHtml.includes('is-stalled') && execStalledHtml.includes('最近执行 ') && execStalledHtml.includes('前') && execStalledHtml.includes('data-allow-stall="1"'));

  const waitOldHtml = renderLastActivityIsoSpanHtml(oldIso, { taskId: 't-wait-old', mode: 'waiting', compact: true });
  assert.ok(waitOldHtml.includes('is-waiting') && waitOldHtml.includes('已等待 ') && !waitOldHtml.includes('前') && !waitOldHtml.includes('is-stalled') && waitOldHtml.includes('data-allow-stall="0"'));

  const settledHtml = renderLastActivityIsoSpanHtml(oldIso, { taskId: 't-done-old', mode: 'completed', compact: true });
  assert.ok(settledHtml.includes('is-settled') && settledHtml.includes('完成于 ') && !settledHtml.includes('is-stalled') && !settledHtml.includes('data-last-activity-at='));

  const mkMockTimerEl = (attrs, initiallyStalled = false) => {
    const map = new Map(Object.entries(attrs));
    const classes = new Set(initiallyStalled ? ['live-activity-timer', 'is-stalled'] : ['live-activity-timer']);
    return {
      textContent: '',
      getAttribute: (k) => (map.has(k) ? map.get(k) : null),
      classList: {
        contains: (c) => classes.has(c),
        toggle: (c, force) => (force ? classes.add(c) : classes.delete(c)),
        remove: (c) => classes.delete(c),
      },
    };
  };
  const mockWaitEl = mkMockTimerEl({
    'data-last-activity-at': oldIso,
    'data-activity-prefix': '已等待 ',
    'data-suffix-ago': '0',
    'data-show-clock': '0',
    'data-waiting-timer': '0',
    'data-allow-stall': '0',
    'data-stall-threshold': '300',
  }, true);
  const mockExecEl = mkMockTimerEl({
    'data-last-activity-at': oldIso,
    'data-activity-prefix': '最近执行 ',
    'data-suffix-ago': '1',
    'data-show-clock': '0',
    'data-waiting-timer': '0',
    'data-allow-stall': '1',
    'data-stall-threshold': '300',
  }, false);
  tickLiveActivityTimers({ querySelectorAll: () => [mockWaitEl, mockExecEl] });
  assert.equal(mockWaitEl.classList.contains('is-stalled'), false, 'tickLiveActivityTimers must strip/never add is-stalled on waiting timer');
  assert.ok(mockWaitEl.textContent.startsWith('已等待 ') && !mockWaitEl.textContent.endsWith('前'), `waiting tick text expected 已等待 <dur>, got ${mockWaitEl.textContent}`);
  assert.equal(mockExecEl.classList.contains('is-stalled'), true, 'tickLiveActivityTimers must still mark stalled executing timers');
  assert.ok(mockExecEl.textContent.startsWith('最近执行 ') && mockExecEl.textContent.endsWith('前'));

  // Sidebar standby status label & color-coded Role Chip tests
  assert.equal(resolveSidebarChildStatusLabel({ status: 'waiting', semanticStage: '等待内部交付' }), '等待内部交付');
  assert.equal(resolveSidebarChildStatusLabel({ status: 'waiting' }), '待命中');
  assert.equal(
    resolveSidebarChildStatusLabel({ status: 'waiting', pendingApproval: { requiresHuman: true, currentApprover: 'human' } }),
    '待审批',
  );
  assert.equal(resolveTaskRoleKey({ currentOwner: 'proj-1:implicit' }), 'lead');
  assert.equal(resolveTaskRoleKey({ subagentRole: 'worker', currentOwner: 'proj-1:implicit' }), 'worker');
  for (const [roleInput, expectedCls, expectedText] of [
    [{ currentOwner: 'proj-1:implicit' }, 'role-chip-lead', 'lead'],
    [{ subagentRole: 'worker' }, 'role-chip-worker', 'worker'],
    [{ subagentRole: 'reviewer' }, 'role-chip-reviewer', 'reviewer'],
    [{ subagentRole: 'auditor' }, 'role-chip-auditor', 'auditor'],
  ]) {
    const html = renderRoleChipHtml(roleInput);
    assert.ok(html.includes(expectedCls), `role chip must include ${expectedCls}: ${html}`);
    assert.ok(html.includes(`>${expectedText}</span>`), `role chip must render ${expectedText}: ${html}`);
  }
  assert.ok(renderRoleChipHtml({ currentOwner: 'proj-1:implicit' }, { labelMode: 'short' }).includes('>Lead</span>'));
  assert.ok(renderRoleChipHtml({ currentOwner: 'proj-1:implicit' }, { labelMode: 'full' }).includes('>执行负责人 (Lead)</span>'));
}

console.log(
  `PASS: UI op-table blackbox matrix (${OP_MATRIX.length} op rows, ${RENDER_MATRIX.length} render rows, ${KNOWN_TASK_STATUSES.length} known + ${UNKNOWN_STATUS_MATRIX.length} unknown status rows, task-card+design-scope+design-control+readonly-trace+runtime-decoupling verified)`
);
