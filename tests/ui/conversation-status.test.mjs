import assert from 'node:assert/strict'
import test from 'node:test'
import { conversationStatus, elapsedSeconds, createConversationStatusClock, supersededEventSet, isSupersededEvent } from '../../docs/ui/conversation-status.js'

const at = (s) => new Date(Date.UTC(2026, 10, 23, 0, 0, s)).toISOString()
const event = (kind, s, extra = {}) => ({ kind, occurredAt: at(s), seq: s, taskId: { value: 'task' }, operationId: 'op', executionEpoch: 1, ...extra })
test('public events keep first response time and freeze model wait separately from task', () => {
  const facts = { state: 'running', events: [event('provider.model', 1), event('provider.output', 4), event('provider.output', 6)] }
  const rows = conversationStatus(facts)
  assert.equal(rows.find((r) => r.phase === 'model-wait').endedAt, at(4))
  const stream = rows.find((r) => r.phase === 'streaming')
  assert.equal(stream.startedAt, at(4))
  assert.equal(elapsedSeconds(stream, Date.parse(at(9))), 5)
  assert.equal(conversationStatus(facts).some((r) => r.label === '任务已完成'), false)
})
test('terminal without a matching boundary omits duration; foreign execution cannot close a phase', () => {
  const rows = conversationStatus({ state: 'succeeded', events: [event('provider.model', 1), event('provider.output', 4, { operationId: 'other' })] })
  assert.equal(rows.find((r) => r.phase === 'model-wait').endedAt, undefined)
  assert.equal(elapsedSeconds(rows.find((r) => r.phase === 'model-wait'), Date.parse(at(30))), undefined)
  assert.equal(elapsedSeconds({ startedAt: at(1), running: false }, Date.parse(at(30))), undefined)
})
test('a confirmed restart of the same execution key creates its own timing range', () => {
  const events = [
    event('execution.started', 1),
    event('execution.started', 2),
    event('execution.terminal', 6, { terminalPhase: 'final', state: 'blocked' }),
    event('execution.started', 25),
  ]
  const recent = conversationStatus({ state: 'blocked', events }).find(row => row.phase === 'total')
  assert.equal(recent.startedAt, at(25))
  assert.equal(elapsedSeconds(recent), undefined, 'a missing final boundary must not borrow elapsed time from an earlier attempt')
  assert.equal(recent.running, false)
  assert.equal(recent.tone, 'warning')
  assert.equal(recent.label, '本次执行结束时间未记录')
  const finished = conversationStatus({ state: 'succeeded', events: [
    ...events, event('execution.terminal', 29, { terminalPhase: 'final', state: 'succeeded' }),
  ] }, { allRequests: true }).filter(row => row.phase === 'total')
  assert.deepEqual(finished.map(row => elapsedSeconds(row)), [5, 4])
  assert.notEqual(finished[0].key, finished[1].key)
})
test('tool identity includes call, task, operation and epoch; failure and retry are facts', () => {
  const events = [event('provider.tool', 1, { callId: 'a' }), event('provider.tool', 2, { callId: 'b' }), event('provider.tool-result', 3, { callId: 'a', executionEpoch: 2 }), event('provider.tool-result', 4, { callId: 'b', status: 'failed', error: { code: 'tool.failed', message: '读取失败' } })]
  const rows = conversationStatus({ state: 'running', events })
  const tools = rows.filter((row) => row.phase === 'tool')
  assert.equal(tools.length, 2)
  assert.equal(tools[0].endedAt, undefined)
  assert.equal(tools[1].tone, 'danger')
  assert.equal(rows.some((r) => r.phase === 'retry'), false)
  assert.equal(conversationStatus({ state: 'running', events: [...events, event('execution.retry', 5)] }).some((r) => r.phase === 'retry'), true)
})
// Failure mode: completed tools disappear behind later activity or reused call ids
// close another request's row. Impact: users lose a real execution action.
// Cost: one pure event list, no model or browser resource.
test('completed tools remain visible and reused call ids stay request-scoped', () => {
  const events = [
    event('provider.model', 1, { state: 'dispatched', requestId: 'r1', turnId: 'turn' }),
    event('provider.tool', 2, { callId: 'same', requestId: 'r1', turnId: 'turn', toolId: 'file.read' }),
    event('provider.tool-result', 3, { callId: 'same', requestId: 'r1', turnId: 'turn', status: 'succeeded' }),
    event('provider.model', 4, { state: 'dispatched', requestId: 'r2', turnId: 'turn' }),
    event('provider.tool', 5, { callId: 'same', requestId: 'r2', turnId: 'turn', toolId: 'bash' }),
    event('provider.tool-result', 6, { callId: 'same', requestId: 'r2', turnId: 'turn', status: 'succeeded' }),
  ]
  const tools = conversationStatus({ state: 'running', events }).filter((row) => row.phase === 'tool')
  assert.deepEqual(tools.map(({ label, startedAt, endedAt }) => ({ label, startedAt, endedAt })), [
    { label: '读取文件', startedAt: at(2), endedAt: at(3) },
    { label: '执行命令', startedAt: at(5), endedAt: at(6) },
  ])
  assert.notEqual(tools[0].key, tools[1].key)
})
test('a later model request keeps each prior tool action with its own labels and timing', () => {
  const events = [
    event('provider.model', 1, { state: 'dispatched', requestId: 'r1', turnId: 't' }),
    event('provider.tool', 2, { callId: 'read', toolId: 'file.read' }),
    event('provider.tool-result', 4, { callId: 'read', status: 'succeeded' }),
    event('provider.tool', 5, { callId: 'shell', toolId: 'bash' }),
    event('provider.tool-result', 7, { callId: 'shell', status: 'succeeded' }),
    event('provider.model', 8, { state: 'dispatching', requestId: 'r2', turnId: 't' }),
    event('provider.model', 9, { state: 'dispatched', requestId: 'r2', turnId: 't' }),
  ]
  const rows = conversationStatus({ state: 'running', events })
  const tools = rows.filter((row) => row.phase === 'tool')
  assert.deepEqual(tools.map(({ label, startedAt, endedAt }) => ({ label, startedAt, endedAt })), [
    { label: '读取文件', startedAt: at(2), endedAt: at(4) },
    { label: '执行命令', startedAt: at(5), endedAt: at(7) },
  ])
  assert.equal(rows.filter((row) => row.phase === 'tool').every((row) => row.running === false), true)
  assert.equal(rows.find((row) => row.phase === 'model-wait').startedAt, at(9))
})
test('explicit request has sourced wait before a task exists and settles without task completion', () => {
  const perRequest = conversationStatus({ state: 'matching', steps: [
    { kind: 'request.dispatched', occurredAt: at(1), requestId: 'r', turnId: 't' },
    { kind: 'response.streaming', occurredAt: at(3), requestId: 'r', turnId: 't' },
    { kind: 'request.settled', occurredAt: at(7), requestId: 'r', turnId: 't' },
  ] }, { allRequests: true })
  assert.equal(elapsedSeconds(perRequest.find((r) => r.phase === 'model-wait')), 2)
  assert.equal(elapsedSeconds(perRequest.find((r) => r.phase === 'streaming')), 4)
  assert.equal(elapsedSeconds(perRequest.find((r) => r.phase === 'total')), 6)
  assert.equal(perRequest.some((r) => r.label === '任务已完成'), false)

  const liveRound = conversationStatus({ state: 'matching', steps: [
    { kind: 'request.dispatched', occurredAt: at(1), requestId: 'r', turnId: 't' },
    { kind: 'response.streaming', occurredAt: at(3), requestId: 'r', turnId: 't' },
    { kind: 'request.settled', occurredAt: at(5), requestId: 'r', turnId: 't' },
  ] })
  const liveTotal = liveRound.find((r) => r.phase === 'total')
  assert.equal(liveTotal.endedAt, undefined, 'round total stays live after request.settled until turn.completed')
  assert.equal(liveTotal.running, true)

  const finishedRound = conversationStatus({ state: 'answered', steps: [
    { kind: 'request.dispatched', occurredAt: at(1), requestId: 'r', turnId: 't' },
    { kind: 'response.streaming', occurredAt: at(3), requestId: 'r', turnId: 't' },
    { kind: 'request.settled', occurredAt: at(5), requestId: 'r', turnId: 't' },
    { kind: 'turn.completed', occurredAt: at(12), requestId: 'r', turnId: 't' },
  ] })
  assert.equal(elapsedSeconds(finishedRound.find((r) => r.phase === 'total')), 11)
})
// The RCC task journal reached planner.aligning and stayed there after the
// provider response settled. The chat needs an active row during that wait.
test('task finishing and result verification each use their own observed timing', () => {
  const events = [
    event('provider.model', 1, { state: 'dispatched', requestId: 'r', turnId: 't' }),
    event('provider.output', 3, { requestId: 'r', turnId: 't' }),
    event('provider.model', 5, { state: 'settled', requestId: 'r', turnId: 't' }),
    event('execution.settling', 6, { state: 'settling' }),
    event('provider.model', 10, { state: 'planner.aligning' }),
  ]
  const live = conversationStatus({ state: 'settling', events }, { allRequests: true })
  const finishing = live.find(row => row.phase === 'task-settling')
  const verification = live.find(row => row.phase === 'task-verification')
  assert.equal(elapsedSeconds(finishing), 4)
  assert.equal(verification.running, true)
  assert.equal(verification.startedAt, at(10))
  assert.equal(conversationStatus({ state: 'settling', events }).find(row => row.phase === 'task-verification').running, true)
  assert.equal(live.find(row => row.phase === 'streaming').running, false)
  const completed = conversationStatus({ state: 'succeeded', events: [
    ...events,
    event('provider.model', 18, { state: 'planner.aligned' }),
    event('execution.terminal', 19, { state: 'succeeded', terminalPhase: 'final' }),
  ] })
  assert.equal(elapsedSeconds(completed.find(row => row.phase === 'task-verification')), 8)
  assert.equal(completed.some(row => row.running), false)
})
test('request lifecycle updates preserve dispatch time and use settled time, not next polling time', () => {
  const rows = conversationStatus({ state: 'running', events: [
    event('provider.model', 1, { state: 'dispatching', requestId: 'r', turnId: 't' }),
    event('provider.model', 2, { state: 'dispatched', requestId: 'r', turnId: 't' }),
    event('provider.model', 3, { state: 'waiting', requestId: 'r', turnId: 't' }),
    event('provider.output', 5, { requestId: 'r', turnId: 't' }),
    event('provider.model', 8, { state: 'settled', requestId: 'r', turnId: 't' }),
  ] })
  assert.equal(rows.find((r) => r.phase === 'model-wait').startedAt, at(2))
  assert.equal(elapsedSeconds(rows.find((r) => r.phase === 'model-wait')), 3)
  assert.equal(elapsedSeconds(rows.find((r) => r.phase === 'streaming')), 3)
})
test('returning a tool closes the corresponding model response before tool execution', () => {
  const step = (kind, time) => ({ kind, occurredAt: at(time), requestId: 'r', turnId: 't' })
  const tool = { kind: 'read-task-result', callId: 'c' }
  const rows = conversationStatus({ state: 'matching', steps: [
    step('request.dispatching', 1),
    step('request.dispatched', 2),
    step('response.reasoning', 3),
    { ...step('tool.started', 4), tool },
    { ...step('tool.finished', 8), tool: { ...tool, status: 'succeeded' } },
    step('request.settled', 9),
  ] })
  const model = rows.find(row => row.phase === 'streaming')
  assert.equal(model.label, '模型已返回工具调用')
  assert.equal(model.running, false)
  assert.equal(elapsedSeconds(model), 1)
})
test('clock uses wall time, cancels on terminal update and disposes on page teardown', () => {
  let tick, active = 0, time = Date.parse(at(5))
  const clock = createConversationStatusClock({ isConnected: true }, { now: () => time, schedule: (fn) => { tick = fn; active++; return 1 }, cancel: () => active-- })
  const node = {}
  clock.update([{ row: { startedAt: at(1), running: true }, node }])
  assert.equal(node.textContent, '4 秒')
  time += 2000; tick()
  assert.equal(node.textContent, '6 秒')
  clock.update([{ row: { startedAt: at(1), endedAt: at(5), running: false }, node }])
  assert.equal(node.textContent, '4 秒')
  assert.equal(active, 0)
  clock.update([{ row: { startedAt: at(1), running: true }, node }])
  clock.dispose()
  assert.equal(active, 0)
})

test('retrying shows the real attempt summary and typed error; blocked stays terminal', () => {
  const retry = event('execution.retry', 1, {
    state: 'retrying',
    summary: '第 2 次尝试（重试原因：HTTP 503）',
    error: { code: 'http.503', message: 'HTTP 503' },
  })
  const rows = conversationStatus({ state: 'running', events: [retry] })
  const retryRow = rows.find((row) => row.phase === 'retry')
  assert.equal(retryRow.label, retry.summary)
  assert.deepEqual(retryRow.error, retry.error)

  const blocked = event('execution.retry', 2, {
    state: 'blocked',
    summary: '已达尝试上限（2 次），保留首次失败原因：HTTP 503',
    error: { code: 'http.503', message: 'HTTP 503' },
  })
  const terminalRows = conversationStatus({
    state: 'blocked',
    events: [retry, blocked],
    error: { code: 'http.503', message: 'HTTP 503' },
  })
  assert.equal(terminalRows.filter((row) => row.phase === 'retry').length, 1)
  assert.equal(terminalRows.find((row) => row.phase === 'retry').label, blocked.summary)
  assert.equal(terminalRows.find((row) => row.phase === 'terminal').error.code, 'http.503')
  assert.equal(conversationStatus({ state: 'blocked', events: [blocked] }).some((row) => row.phase === 'retry'), false)
})

test('provider.error closes the active sending row as well as wait and response', () => {
  const rows = conversationStatus({
    state: 'blocked',
    events: [
      event('provider.model', 1, { state: 'dispatching', requestId: 'req-429' }),
      event('provider.error', 2, {
        requestId: 'req-429',
        error: { code: 'http.429', message: 'RCC v3 returned HTTP 429' },
      }),
    ],
  })
  const sending = rows.find((row) => row.phase === 'sending')
  assert.ok(sending, 'sending row must stay visible with its closed duration')
  assert.equal(sending.running, false)
  assert.equal(sending.endedAt, at(2))
  assert.equal(rows.some((row) => row.phase === 'error'), true)
})

test('recovered execution hides prior transient errors and retries from main view while allRequests keeps them', () => {
  const events = [
    event('execution.started', 1),
    event('provider.model', 2, { state: 'dispatching', requestId: 'r1' }),
    event('provider.error', 3, { requestId: 'r1', error: { code: 'http.429', message: 'rate limited' } }),
    event('execution.retry', 4, { state: 'retrying', attemptNumber: 1, summary: '第 1 次尝试（HTTP 429）', error: { code: 'http.429', message: 'rate limited' } }),
    event('provider.model', 5, { state: 'dispatched', requestId: 'r2' }),
    event('provider.output', 7, { requestId: 'r2' }),
  ]
  const runningMain = conversationStatus({ state: 'running', events })
  assert.equal(runningMain.some((row) => row.phase === 'error'), false, 'superseded provider.error must hide once next request dispatches')
  assert.equal(runningMain.some((row) => row.phase === 'retry'), false, 'superseded retry row must hide once execution resumes')

  const succeededMain = conversationStatus({
    state: 'succeeded',
    events: [...events, event('execution.terminal', 9, { state: 'succeeded', terminalPhase: 'final' })],
  })
  assert.equal(succeededMain.some((row) => row.phase === 'error' || row.phase === 'retry'), false)

  const detail = conversationStatus({ state: 'running', events }, { allRequests: true })
  assert.equal(detail.some((row) => row.phase === 'error' && row.error?.code === 'http.429'), true)
  assert.equal(detail.some((row) => row.phase === 'retry' && row.error?.code === 'http.429'), true)
})

test('supersededEventSet isolates transient failures by operationId even when seq and callId repeat', () => {
  const op1Fail = event('provider.tool-result', 2, { operationId: 'op-1', requestId: 'r1', turnId: 't1', callId: 'c1', status: 'failed' })
  const op1Recover = event('provider.model', 3, { operationId: 'op-1', state: 'dispatched', requestId: 'r2', turnId: 't1' })
  const op2Fail = event('provider.tool-result', 2, { operationId: 'op-2', requestId: 'r1', turnId: 't1', callId: 'c1', status: 'blocked', error: { code: 'tool.blocked', message: 'blocked' } })
  const superseded = supersededEventSet([op1Fail, op1Recover, op2Fail], 'blocked')
  assert.equal(isSupersededEvent(superseded, op1Fail), true)
  assert.equal(isSupersededEvent(superseded, op2Fail), false)
  assert.equal(isSupersededEvent(superseded, { ...op2Fail, eventId: 'copy' }), false)
  assert.equal(isSupersededEvent(superseded, { ...op1Fail, taskId: { scope: 'interaction', value: 'task' } }), false)
})

test('clarification follow-up starts a fresh live turn total timer and failed matching turns settle cleanly', () => {
  const rows = conversationStatus({
    state: 'matching',
    steps: [
      { seq: 1, kind: 'request.dispatching', turnId: 'turn-1', requestId: 'req-1', occurredAt: at(1) },
      { seq: 2, kind: 'turn.completed', turnId: 'turn-1', requestId: 'req-1', occurredAt: at(6) },
      { seq: 3, kind: 'request.dispatching', turnId: 'turn-2', requestId: 'req-2', occurredAt: at(12) },
    ],
  })
  const latestTotal = rows.find((row) => row.phase === 'total')
  assert.ok(latestTotal, 'follow-up turn must expose its own total row')
  assert.equal(latestTotal.running, true)
  assert.equal(latestTotal.startedAt, at(12))
  assert.equal(latestTotal.endedAt, undefined)

  const failedRows = conversationStatus({
    state: 'matching',
    error: { code: 'provider.timeout', message: 'timeout', occurredAt: at(31) },
    steps: [
      { seq: 1, kind: 'request.dispatching', turnId: 'turn-1', requestId: 'req-1', occurredAt: at(1) },
    ],
  })
  assert.equal(failedRows.some((row) => row.running), false, 'failed matching turn must stop active timers')
  const failedTotal = failedRows.find((row) => row.phase === 'total')
  assert.equal(failedTotal?.endedAt, at(31), 'failed total must close at recorded error occurredAt instead of dispatch time')
  const multiDetailRows = conversationStatus({
    state: 'matching',
    error: { code: 'provider.timeout', message: 'timeout', occurredAt: at(12) },
    steps: [
      { seq: 1, kind: 'request.dispatching', turnId: 'turn-1', requestId: 'req-1', occurredAt: at(1) },
      { seq: 2, kind: 'request.settled', turnId: 'turn-1', requestId: 'req-1', occurredAt: at(4) },
      { seq: 3, kind: 'request.dispatching', turnId: 'turn-1', requestId: 'req-2', occurredAt: at(6) },
    ],
  }, { allRequests: true }).filter((row) => row.phase === 'total')
  assert.equal(multiDetailRows[0]?.endedAt, at(4), 'settled request in allRequests must keep its original end time')
  assert.equal(multiDetailRows[1]?.endedAt, at(12), 'only open failed request closes at error.occurredAt')
  const mixedRows = conversationStatus({
    state: 'matching',
    error: { code: 'provider.timeout', message: 'timeout', occurredAt: at(12) },
    events: [
      { kind: 'execution.started', taskId: { value: 'task-1' }, operationId: 'op-1', executionEpoch: 1, occurredAt: at(1) },
    ],
    steps: [
      { seq: 1, kind: 'request.dispatching', turnId: 'turn-1', requestId: 'req-1', occurredAt: at(2) },
      { seq: 2, kind: 'request.settled', turnId: 'turn-1', requestId: 'req-1', occurredAt: at(5) },
      { seq: 3, kind: 'request.dispatching', turnId: 'turn-1', requestId: 'req-2', occurredAt: at(7) },
    ],
  }, { allRequests: true })
  const mixedTaskRow = mixedRows.find((row) => String(row.key).includes('"op-1"') && row.phase === 'total')
  const mixedTotals = mixedRows.filter((row) => row.label === '本次请求总耗时')
  assert.ok(mixedTaskRow, 'open task execution total row must exist')
  assert.equal(mixedTaskRow.endedAt, undefined, 'open task execution row must keep endedAt undefined when explicit request error occurs')
  assert.equal(mixedTaskRow.running, true, 'open task execution row must stay running when explicit request error occurs')
  assert.equal(mixedTaskRow.label, '本次执行耗时', 'open task execution row must retain task label instead of explicit missing-end relabel')
  assert.equal(mixedTotals[0]?.endedAt, at(5), 'settled explicit request keeps original end time')
  assert.equal(mixedTotals[1]?.endedAt, at(12), 'open failed explicit request closes at error occurredAt')

  const partialRows = conversationStatus({
    state: 'partial',
    steps: [
      { seq: 1, kind: 'request.dispatching', turnId: 'turn-p1', requestId: 'req-p1', occurredAt: at(2) },
      { seq: 2, kind: 'response.streaming', turnId: 'turn-p1', requestId: 'req-p1', occurredAt: at(8) },
    ],
  })
  const partialTotal = partialRows.find((row) => row.phase === 'total')
  assert.ok(partialTotal, 'settled C07 partial must expose request total row')
  assert.equal(partialTotal.running, false, 'settled C07 partial must stop running timer without turn.completed')
  assert.equal(partialTotal.endedAt, at(8), 'settled C07 partial must freeze at latest step occurredAt')
  const failedTerminal = failedRows.find((row) => row.phase === 'terminal')
  assert.equal(failedTerminal?.tone, 'danger')
  assert.equal(failedTerminal?.error?.code, 'provider.timeout')

  const multiRequestAll = conversationStatus({
    state: 'answered',
    steps: [
      { seq: 1, kind: 'request.dispatching', turnId: 'turn-m1', requestId: 'req-early', occurredAt: at(0) },
      { seq: 2, kind: 'request.dispatched', turnId: 'turn-m1', requestId: 'req-early', occurredAt: at(2) },
      { seq: 3, kind: 'request.dispatching', turnId: 'turn-m1', requestId: 'req-late', occurredAt: at(20) },
      { seq: 4, kind: 'request.settled', turnId: 'turn-m1', requestId: 'req-late', occurredAt: at(25) },
      { seq: 5, kind: 'turn.completed', turnId: 'turn-m1', occurredAt: at(26) },
    ],
  }, { allRequests: true })
  const multiTotals = multiRequestAll.filter((row) => row.phase === 'total')
  assert.equal(multiTotals.length, 2, 'allRequests mode renders both request total rows')
  assert.equal(multiTotals[0]?.endedAt, undefined, 'earlier unsettled request must not borrow later request settlement timestamp')
  assert.equal(multiTotals[0]?.running, false, 'earlier unsettled request stops running when turn completes')
  assert.equal(multiTotals[0]?.label, '本次请求结束时间未记录')
  assert.equal(multiTotals[1]?.endedAt, at(25), 'settled later request keeps its own settlement timestamp')

  const waitingClarificationRows = conversationStatus({
    state: 'awaiting-clarification',
    waitingForUser: true,
    steps: [
      { seq: 1, kind: 'request.dispatching', turnId: 'turn-clarify-1', requestId: 'req-clarify-1', occurredAt: at(1) },
      { seq: 2, kind: 'request.settled', turnId: 'turn-clarify-1', requestId: 'req-clarify-1', occurredAt: at(5) },
    ],
  })
  const clarifyTotal = waitingClarificationRows.find((row) => row.phase === 'total')
  assert.ok(clarifyTotal, 'awaiting-clarification exposes settled explicit total row')
  assert.equal(clarifyTotal.running, false, 'awaiting-clarification must freeze explicit request total timer')
  assert.equal(clarifyTotal.endedAt, at(5), 'awaiting-clarification explicit total ends at request.settled')
})
