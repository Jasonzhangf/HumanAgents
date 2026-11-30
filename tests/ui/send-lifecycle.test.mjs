import { test } from 'node:test'
import assert from 'node:assert/strict'
import { submissionView, canContinueSubmission } from '../../docs/ui/send-lifecycle.js'
import { conversationStatus } from '../../docs/ui/conversation-status.js'
import { explicitStepsWithToolEvents, explicitToolActivityFinished, isTurnToolActivityFinished } from '../../docs/ui/explicit-tool-activity.js'

const user = { turnId: 'user:interaction-2', interactionId: 'interaction-2', role: 'user', kind: 'message', text: 'same text' }
const attempt = { key: 'second', rawInput: 'same text', interactionId: 'interaction-2' }
const phase = p => p.turns.at(-1).localStatus
test('a different interaction with the same text cannot consume the optimistic turn', () => {
  const p = submissionView({ turns: [{ ...user, turnId: 'user:interaction-1', interactionId: 'interaction-1' }] }, attempt)
  assert.equal(p.turns.filter(t => t.role === 'user').length, 2)
  assert.equal(submissionView({ turns: [user] }, attempt).turns.filter(t => t.role === 'user').length, 1)
})
test('legacy receipt with no facts never invents model dispatch or elapsed start', () => {
  const rows = phase(submissionView({ turns: [user] }, attempt))
  assert.equal(rows[0].phase, 'accepted')
  assert.equal(rows[0].startedAt, undefined)
  assert.equal(rows[0].running, false)
})
test('real dispatch time survives rereads; earlier rounds cannot provide it', () => {
  const startedAt = '2026-11-23T15:00:00Z'
  const rows = phase(submissionView({ turns: [user] }, { ...attempt, snapshot: { state: 'matching', steps: [
    { kind: 'request.dispatched', requestId: 'request-2', turnId: 'turn-2', occurredAt: startedAt },
  ] } }))
  assert.equal(rows.find(r => r.phase === 'model-wait').startedAt, startedAt)
})
test('formal draft and finish stop the local spinner even on old services', () => {
  for (const kind of ['draft', 'message', 'error', 'clarification']) {
    const p = submissionView({ turns: [user, { turnId: 'draft:interaction-2', interactionId: 'interaction-2', role: 'jenny', kind, text: 'done' }] }, attempt)
    assert.ok(!p.turns.some(t => t.localStatus))
  }
})
test('only the pending draft for this receipt carries its confirmed task-change target', () => {
  const draft = { turnId: 'draft:interaction-2', interactionId: 'interaction-2', role: 'jenny', kind: 'draft', text: '重试计划' }
  const previous = { ...draft, turnId: 'draft:interaction-1', interactionId: 'interaction-1' }
  const taskId = { scope: 'task', value: 'original' }
  const p = submissionView({ turns: [previous, user, draft] }, { ...attempt, snapshot: {
    state: 'awaiting-confirmation',
    draft: { proposedIntent: 'change', matchedTasks: [{ relation: 'current', taskId }] },
  } })
  assert.equal(p.turns[0].draftReview, undefined)
  assert.deepEqual(p.turns[2].draftReview, { state: 'awaiting-confirmation', intent: 'change', taskId: 'original' })
  assert.equal(p.turns[2].taskId, undefined)
})
test('read failure remains visible and cannot animate away the error', () => {
  const error = { code: 'auth.session.expired', message: '重新配对' }
  const rows = phase(submissionView({ turns: [user] }, { ...attempt, error }))
  assert.equal(rows[0].error, error)
  assert.ok(rows.every(r => !r.running))
})
test('interrupted new-task confirmation can continue on the same draft only', () => {
  const error = { code: 'transport.failed', message: '连接已中断' }
  const onContinue = () => {}
  const draft = { turnId: 'draft:interaction-2', interactionId: 'interaction-2', role: 'jenny', kind: 'draft', text: '任务' }
  for (const [intent, canContinue] of [['create', true], ['change', false], ['append', false], [undefined, false]]) {
    const snapshot = { state: 'awaiting-confirmation', draft: { proposedIntent: intent } }
    assert.equal(canContinueSubmission(snapshot), canContinue)
    const projection = submissionView({ turns: [user, draft] }, { ...attempt, snapshot, error, processError: error, onContinue })
    assert.equal(projection.turns.at(-1).onContinue, canContinue ? onContinue : undefined)
  }
  assert.equal(canContinueSubmission({ state: 'matching' }), false)
  assert.equal(canContinueSubmission({ state: 'matching' }, { code: 'explicit-brain.interaction-scope-busy' }), true)
})
test('C07 partial offers continuation from its current interaction without inventing a send', () => {
  const onContinue = () => {}
  const snapshot = { state: 'partial', partial: { partialRef: 'partial:interaction-2' } }
  assert.equal(canContinueSubmission(snapshot), true)
  assert.equal(canContinueSubmission({ state: 'partial' }), false)
  const projection = submissionView({ turns: [user] }, { ...attempt, snapshot, onContinue })
  assert.equal(projection.turns.at(-1).onContinue, onContinue)
  assert.equal(projection.turns.filter(turn => turn.kind === 'message' && turn.text === 'same text').length, 1)
})
test('a finish read or permission error stops stale official explicit clocks', () => {
  const status = { turnId: 'status:interaction-2', interactionId: 'interaction-2', role: 'jenny', kind: 'status',
    statusFacts: { state: 'matching', steps: [{ kind: 'request.dispatched', requestId: 'r', turnId: 't', occurredAt: '2026-11-23T15:00:00Z' }] } }
  for (const extra of [{ snapshot: { state: 'answered' } }, { error: { code: 'auth.session.invalid' } }]) {
    const p = submissionView({ turns: [user, status] }, { ...attempt, ...extra })
    assert.ok(p.turns.find(t => t.turnId === status.turnId).localStatus.every(row => !row.running))
  }
})

test('an interrupted model request retains the dispatch but labels its response unresolved', () => {
  const status = { turnId: 'status:interaction-2', interactionId: 'interaction-2', role: 'jenny', kind: 'status',
    statusFacts: { state: 'matching', steps: [
      { kind: 'request.dispatching', requestId: 'r', turnId: 't', occurredAt: '2026-11-23T15:00:00Z' },
      { kind: 'request.dispatched', requestId: 'r', turnId: 't', occurredAt: '2026-11-23T15:00:03Z' },
    ] } }
  const error = { code: 'transport.failure' }
  const turns = submissionView({ turns: [user, status] }, { ...attempt, error, processError: error }).turns
  const rows = turns.find((turn) => turn.turnId === status.turnId).localStatus
  assert.equal(rows.find((row) => row.phase === 'sending').label, '请求已发出')
  const model = rows.find((row) => row.phase === 'model-wait')
  assert.equal(model.label, '模型响应中断，结果待核实')
  assert.equal(model.running, false)
  assert.equal(model.endedAt, undefined)
  assert.equal(turns.at(-1).localStatus[0].error.code, error.code)
})

test('accepted inputs keep independent states and tool facts while another request runs', () => {
  const first = { ...attempt, key: 'first', interactionId: 'interaction-a', rawInput: '第一条正在运行',
    snapshot: { state: 'matching' }, toolEvents: [{ eventId: 'a-call', kind: 'provider.tool',
      taskId: { scope: 'task', value: 'task-a' }, operationId: 'operation-a', executionEpoch: 1,
      turnId: 'turn-a', requestId: 'request-a', callId: 'call-a', toolId: 'file.read' }] }
  const second = { ...attempt, key: 'second', interactionId: 'interaction-b', rawInput: '第二条独立判断',
    snapshot: { state: 'awaiting-confirmation', draft: { proposedIntent: 'create' } } }
  const third = { ...attempt, key: 'third', interactionId: 'interaction-c', rawInput: '第三条等待回答',
    snapshot: { state: 'awaiting-clarification', clarifications: [{ question: '需要补充什么？', options: ['范围'] }] } }
  const projection = submissionView({ turns: [] }, [first, second, third])
  assert.deepEqual(projection.turns.filter(turn => turn.role === 'user').map(turn => turn.text),
    ['第一条正在运行', '第二条独立判断', '第三条等待回答'])
  const firstStatus = projection.turns.find(turn => turn.turnId === 'local-status:first')
  const secondStatus = projection.turns.find(turn => turn.turnId === 'local-status:second')
  assert.equal(firstStatus.toolEvents[0].callId, 'call-a')
  assert.equal(secondStatus.toolEvents, undefined)
  const thirdStatus = projection.turns.find(turn => turn.turnId === 'local-status:third')
  assert.equal(thirdStatus.clarification.question, '需要补充什么？')
  assert.equal(thirdStatus.toolEvents, undefined)
  assert.equal(projection.turns.some(turn => turn.localStatus?.some(row => row.phase === 'queued')), false)
})

test('each running receipt owns started and error state without another receipt\'s facts', () => {
  const started = { kind: 'execution.started', occurredAt: '2026-11-25T20:00:00Z' }
  const first = { key: 'running', interactionId: 'interaction-a', rawInput: 'A', snapshot: { state: 'confirmed' },
    executionStarted: started }
  const second = { key: 'error', interactionId: 'interaction-b', rawInput: 'B',
    error: { code: 'request.rejected', message: 'B 未获接受' } }
  const rows = submissionView({ turns: [] }, [first, second]).turns
    .filter(turn => turn.turnId.startsWith('local-status:'))
  assert.equal(rows[0].localStatus[0].phase, 'execution')
  assert.equal(rows[0].localStatus[0].startedAt, started.occurredAt)
  assert.equal(rows[0].localStatus[0].error, undefined)
  assert.equal(rows[1].localStatus[0].error.message, 'B 未获接受')
})

test('official server status turn deduplicates local in-flight duplicate and merges live tool facts', () => {
  const officialStatus = {
    turnId: 'status:interaction-2',
    interactionId: 'interaction-2',
    role: 'jenny',
    kind: 'status',
    statusFacts: { state: 'running', events: [] },
    toolEvents: [{
      kind: 'provider.tool', toolId: 'file.read', callId: 'c1', seq: 1,
      taskId: { scope: 'task', value: 't1' }, operationId: 'op-a', executionEpoch: 1, turnId: 'turn-1', requestId: 'req-a',
      arguments: { path: 'a.txt' },
    }],
  }
  const inFlightAttempt = {
    ...attempt,
    executionStarted: { kind: 'execution.started', occurredAt: '2026-11-28T10:00:00Z' },
    toolEvents: [
      // Distinct operation/epoch with same callId and seq must NOT be dropped.
      {
        kind: 'provider.tool', toolId: 'file.read', callId: 'c1', seq: 1,
        taskId: { scope: 'task', value: 't1' }, operationId: 'op-b', executionEpoch: 2, turnId: 'turn-2', requestId: 'req-b',
        arguments: { path: 'b.txt' },
      },
      // Exact duplicate of existing call must be deduplicated cleanly.
      {
        kind: 'provider.tool', toolId: 'file.read', callId: 'c1', seq: 1,
        taskId: { scope: 'task', value: 't1' }, operationId: 'op-a', executionEpoch: 1, turnId: 'turn-1', requestId: 'req-a',
        arguments: { path: 'a.txt' },
      },
      {
        kind: 'provider.tool-result', toolId: 'file.read', callId: 'c1', seq: 2, status: 'succeeded',
        taskId: { scope: 'task', value: 't1' }, operationId: 'op-a', executionEpoch: 1, turnId: 'turn-1', requestId: 'req-a',
      },
    ],
    snapshot: {
      state: 'awaiting-clarification',
      clarifications: [{ question: '需要确认路径吗？' }],
    },
  }
  const projected = submissionView({ turns: [user, officialStatus] }, inFlightAttempt)
  assert.equal(projected.turns.filter(turn => turn.kind === 'status').length, 1)
  assert.equal(projected.turns.some(turn => turn.turnId.startsWith('local-status:')), false)
  assert.equal(projected.turns[1].turnId, 'status:interaction-2')
  assert.equal(projected.turns[1].localStatus.at(-1).label, '任务已开始执行')
  assert.deepEqual(projected.turns[1].toolEvents.map(e => [e.operationId, e.executionEpoch, e.kind, e.arguments?.path]), [
    ['op-a', 1, 'provider.tool', 'a.txt'],
    ['op-b', 2, 'provider.tool', 'b.txt'],
    ['op-a', 1, 'provider.tool-result', undefined],
  ])
  assert.equal(projected.turns[1].clarification?.question, '需要确认路径吗？')
})

test('local receipt fallback preserves terminalPhase across provider-only and final execution settlements', () => {
  const baseAttempt = {
    ...attempt,
    executionStarted: { kind: 'execution.started', occurredAt: '2026-11-28T10:00:00Z' },
    toolEvents: [{ kind: 'provider.tool', toolId: 'file.read', callId: 'c1', seq: 1 }],
  }
  const providerSettled = submissionView({ turns: [] }, {
    ...baseAttempt,
    executionTerminal: { kind: 'execution.terminal', terminalPhase: 'provider', occurredAt: '2026-11-28T10:00:01Z' },
  }).turns.find(turn => turn.turnId.startsWith('local-status:'))
  assert.equal(providerSettled.localStatus[0].terminalPhase, 'provider')
  assert.equal(isTurnToolActivityFinished(providerSettled), false)

  const finalSettled = submissionView({ turns: [] }, {
    ...baseAttempt,
    executionTerminal: { kind: 'execution.terminal', terminalPhase: 'final', occurredAt: '2026-11-28T10:00:02Z' },
  }).turns.find(turn => turn.turnId.startsWith('local-status:'))
  assert.equal(finalSettled.localStatus[0].terminalPhase, 'final')
  assert.equal(isTurnToolActivityFinished(finalSettled), true)
})

test('official status turn absorbs newer snapshot request steps, finished error state, and resumed clarification', () => {
  const startedAt = '2026-11-28T12:00:00Z'
  const dispatchedStep = { kind: 'request.dispatched', requestId: 'req-2', turnId: 'turn-2', occurredAt: startedAt }

  // Case 1: finished failed snapshot arrives while durable projection is still matching or received; localStatus must reflect merged steps & error.
  for (const durableState of ['received', 'matching']) {
    const failedProjection = submissionView({
      turns: [user, { turnId: 'status:interaction-2', interactionId: 'interaction-2', role: 'jenny', kind: 'status',
        statusFacts: { state: durableState, steps: [] } }],
    }, {
      ...attempt,
      snapshot: {
        state: 'failed',
        steps: [dispatchedStep],
        error: { code: 'provider.failed', message: 'Upstream failed' },
      },
    })
    assert.equal(failedProjection.turns.filter(turn => turn.kind === 'status').length, 1)
    const failedTurn = failedProjection.turns[1]
    assert.equal(failedTurn.statusFacts.state, 'failed')
    const failedRows = failedTurn.localStatus ?? conversationStatus(failedTurn.statusFacts)
    assert.equal(failedRows.some(row => row.phase === 'model-wait' && !row.running), true)
    assert.equal(failedRows.some(row => row.phase === 'terminal' && row.error?.code === 'provider.failed'), true)
  }

  // Case 2: historical clarification turn alongside resumed official status turn keeps active matching running.
  const clarificationTurn = { turnId: 'clarification:interaction-2', interactionId: 'interaction-2', role: 'jenny', kind: 'clarification', text: '请补充说明' }
  const resumedProjection = submissionView({
    turns: [user, clarificationTurn, { turnId: 'status:interaction-2', interactionId: 'interaction-2', role: 'jenny', kind: 'status',
      statusFacts: { state: 'awaiting-clarification', waitingForUser: true, steps: [] } }],
  }, {
    ...attempt,
    snapshot: { state: 'matching', steps: [dispatchedStep] },
  })
  const resumedTurn = resumedProjection.turns[2]
  assert.equal(resumedTurn.statusFacts.state, 'matching')
  assert.equal(resumedTurn.statusFacts.waitingForUser, false)
  assert.equal(resumedTurn.localStatus, undefined)
  const resumedRows = conversationStatus(resumedTurn.statusFacts)
  assert.equal(resumedRows.some(row => row.label === '等待你的回答'), false)
  assert.equal(resumedRows.find(row => row.phase === 'model-wait')?.running, true)
  assert.equal(resumedRows.find(row => row.phase === 'total')?.running, true)
  assert.equal(explicitToolActivityFinished(resumedTurn), false)

  // Case 2b: duplicate busy error does not override newer clarification snapshot
  const busySuperseded = submissionView({
    turns: [user, { turnId: 'status:interaction-2', interactionId: 'interaction-2', role: 'jenny', kind: 'status',
      statusFacts: { state: 'matching', steps: [dispatchedStep], error: { code: 'explicit-brain.interaction-scope-busy', message: 'busy' } } }],
  }, {
    ...attempt,
    error: Object.assign(new Error('busy'), { code: 'explicit-brain.interaction-scope-busy' }),
    snapshot: { state: 'awaiting-clarification', clarifications: [{ question: '哪个目录？' }], steps: [dispatchedStep] },
  })
  const clarifyTurn = busySuperseded.turns[1]
  assert.equal(clarifyTurn.statusFacts.state, 'awaiting-clarification')
  assert.equal(clarifyTurn.statusFacts.error, undefined)

  // Case 2c: stale awaiting-clarification snapshot cannot attach an older question form onto a newer clarification round
  const staleDoubleClarification = submissionView({
    turns: [
      user,
      { turnId: 'clarification:interaction-2:0', interactionId: 'interaction-2', role: 'jenny', kind: 'clarification', text: 'Which directory?' },
      { turnId: 'clarification-answer:interaction-2:0', interactionId: 'interaction-2', role: 'user', kind: 'message', text: 'packages/app' },
      { turnId: 'clarification:interaction-2:1', interactionId: 'interaction-2', role: 'jenny', kind: 'clarification', text: 'Which extension?' },
      { turnId: 'status:interaction-2', interactionId: 'interaction-2', role: 'jenny', kind: 'status', statusFacts: { state: 'awaiting-clarification', waitingForUser: true, steps: [] } },
    ],
  }, {
    ...attempt,
    snapshot: { state: 'awaiting-clarification', clarifications: [{ question: 'Which directory?' }] },
  })
  const newerStatusTurn = staleDoubleClarification.turns.find(t => t.turnId === 'status:interaction-2')
  assert.equal(newerStatusTurn?.clarification, undefined, 'older clarification snapshot must not attach stale form to newer question')

  // Case 2d: equal-count clarification mismatch (same length 1, different question text) must not attach mismatched form.
  const equalCountMismatchedClarification = submissionView({
    turns: [
      user,
      { turnId: 'clarification:interaction-2:0', interactionId: 'interaction-2', role: 'jenny', kind: 'clarification', text: 'Which directory?' },
      { turnId: 'status:interaction-2', interactionId: 'interaction-2', role: 'jenny', kind: 'status', statusFacts: { state: 'awaiting-clarification', waitingForUser: true, steps: [] } },
    ],
  }, {
    ...attempt,
    snapshot: {
      state: 'awaiting-clarification',
      clarifications: [
        { question: 'Which extension?', options: ['.ts', '.js'] },
      ],
    },
  })
  const mismatchedStatusTurn = equalCountMismatchedClarification.turns.find(t => t.turnId === 'status:interaction-2')
  assert.equal(mismatchedStatusTurn?.clarification, undefined, 'equal-count mismatched clarification snapshot must not bind onto durable question')

  // Case 2e: transient explicit-brain.interaction-scope-busy attempt error must not render danger localStatus when clean durable steps exist.
  const busyErrorAttempt = submissionView({
    turns: [
      user,
      { turnId: 'status:interaction-2', interactionId: 'interaction-2', role: 'jenny', kind: 'status',
        statusFacts: { state: 'matching', waitingForUser: false, steps: [dispatchedStep] } },
    ],
  }, {
    ...attempt,
    error: Object.assign(new Error('Explicit Brain scope busy'), { code: 'explicit-brain.interaction-scope-busy' }),
    snapshot: { state: 'matching', steps: [dispatchedStep] },
  })
  const busyTurn = busyErrorAttempt.turns.find(t => t.turnId === 'status:interaction-2')
  assert.equal(Boolean(busyTurn?.localStatus?.some(row => row.tone === 'danger')), false, 'interaction-scope-busy must not surface a danger read-error card')

  // Case 3: cached stale awaiting-clarification snapshot cannot roll back resumed durable matching turn.
  const staleCacheProjection = submissionView({
    turns: [user, clarificationTurn, { turnId: 'status:interaction-2', interactionId: 'interaction-2', role: 'jenny', kind: 'status',
      statusFacts: { state: 'matching', waitingForUser: false, steps: [dispatchedStep] } }],
  }, {
    ...attempt,
    snapshot: { state: 'awaiting-clarification', clarifications: [{ question: '已回答的问题？' }] },
  })
  const cachedTurn = staleCacheProjection.turns[2]
  assert.equal(cachedTurn.statusFacts.state, 'matching')
  assert.equal(cachedTurn.clarification, undefined)
  assert.equal(cachedTurn.localStatus, undefined)
  const cachedRows = conversationStatus(cachedTurn.statusFacts)
  assert.equal(cachedRows.find(row => row.phase === 'model-wait')?.running, true)
  assert.equal(cachedRows.find(row => row.phase === 'total')?.running, true)
  assert.equal(explicitToolActivityFinished(cachedTurn), false)

  // Case 4: legitimate second clarification question from newer snapshot surfaces over resumed matching.
  const secondQuestionProjection = submissionView({
    turns: [user, clarificationTurn, { turnId: 'clarification-answer:interaction-2:0', interactionId: 'interaction-2', role: 'user', kind: 'message', text: 'docs/' },
      { turnId: 'status:interaction-2', interactionId: 'interaction-2', role: 'jenny', kind: 'status',
        statusFacts: { state: 'matching', waitingForUser: false, steps: [dispatchedStep] } }],
  }, {
    ...attempt,
    snapshot: {
      state: 'awaiting-clarification',
      clarifications: [
        { question: '请补充说明', answer: 'docs/' },
        { question: '需要限定哪个扩展名？', options: ['.md', '.ts'] },
      ],
    },
  })
  const secondTurn = secondQuestionProjection.turns[3]
  assert.equal(secondTurn.statusFacts.state, 'awaiting-clarification')
  assert.equal(secondTurn.statusFacts.waitingForUser, true)
  assert.equal(secondTurn.clarification?.question, '需要限定哪个扩展名？')

  // Case 5: stale matching snapshot cannot overwrite newer durable awaiting-clarification.
  const staleMatchingProjection = submissionView({
    turns: [user, clarificationTurn, { turnId: 'status:interaction-2', interactionId: 'interaction-2', role: 'jenny', kind: 'status',
      statusFacts: { state: 'awaiting-clarification', waitingForUser: true, steps: [{ ...dispatchedStep, seq: 1 }] } }],
  }, {
    ...attempt,
    snapshot: { state: 'matching', steps: [{ ...dispatchedStep, seq: 1 }] },
  })
  const preservedClarificationTurn = staleMatchingProjection.turns[2]
  assert.equal(preservedClarificationTurn.statusFacts.state, 'awaiting-clarification')
  assert.equal(preservedClarificationTurn.statusFacts.waitingForUser, true)

  // Case 5b: older snapshot with longer step array (unfiltered repeated steps) cannot beat higher durable seq watermark.
  const olderLongerSnapshotProjection = submissionView({
    turns: [user, clarificationTurn, { turnId: 'status:interaction-2', interactionId: 'interaction-2', role: 'jenny', kind: 'status',
      statusFacts: { state: 'awaiting-clarification', waitingForUser: true, steps: [
        { ...dispatchedStep, seq: 1 },
        { seq: 2, kind: 'response.reasoning', requestId: 'req-2', turnId: 'turn-2', occurredAt: startedAt },
        { seq: 5, kind: 'clarification.requested', requestId: 'req-2', turnId: 'turn-2', occurredAt: startedAt },
      ] } }],
  }, {
    ...attempt,
    snapshot: { state: 'matching', steps: [
      { ...dispatchedStep, seq: 1 },
      { seq: 2, kind: 'response.reasoning', requestId: 'req-2', turnId: 'turn-2', occurredAt: startedAt },
      { seq: 3, kind: 'response.reasoning', requestId: 'req-2', turnId: 'turn-2', occurredAt: startedAt },
      { seq: 4, kind: 'response.streaming', requestId: 'req-2', turnId: 'turn-2', occurredAt: startedAt },
    ] },
  })
  const preservedWatermarkTurn = olderLongerSnapshotProjection.turns[2]
  assert.equal(preservedWatermarkTurn.statusFacts.state, 'awaiting-clarification')
  assert.equal(preservedWatermarkTurn.statusFacts.waitingForUser, true)

  // Case 6: reconciled durable helper steps survive into explicitSteps alongside older snapshot steps.
  const durableHelperProjection = submissionView({
    turns: [user, {
      turnId: 'status:interaction-2', interactionId: 'interaction-2', role: 'jenny', kind: 'status', explicitSteps: [],
      statusFacts: { state: 'matching', steps: [
        { ...dispatchedStep, seq: 1 },
        { seq: 2, kind: 'tool.started', turnId: 'turn-2', requestId: 'req-2', occurredAt: startedAt, tool: { kind: 'read-task-result', callId: 'helper-1' } },
        { seq: 3, kind: 'tool.finished', turnId: 'turn-2', requestId: 'req-2', occurredAt: startedAt, tool: { kind: 'read-task-result', callId: 'helper-1', status: 'succeeded' } },
      ] },
    }],
  }, {
    ...attempt,
    snapshot: { state: 'matching', steps: [{ ...dispatchedStep, seq: 1 }] },
  })
  const helperTurn = durableHelperProjection.turns[1]
  assert.deepEqual(helperTurn.explicitSteps.map(s => s.seq), [1, 2, 3])
  assert.equal(explicitStepsWithToolEvents(helperTurn.explicitSteps, 'interaction-2').length, 2)

  // Case 7: stale clarification snapshot cannot attach an answer form to a durable answered reply.
  const answeredReplyProjection = submissionView({
    turns: [
      user,
      clarificationTurn,
      { turnId: 'clarification-answer:interaction-2:0', interactionId: 'interaction-2', role: 'user', kind: 'message', text: 'docs/' },
      { turnId: 'reply:interaction-2', interactionId: 'interaction-2', role: 'jenny', kind: 'message', text: '已完成检查',
        statusFacts: { state: 'answered', waitingForUser: false, steps: [dispatchedStep] } },
    ],
  }, {
    ...attempt,
    onAnswer: () => { throw new Error('stale clarification submit should not be attached') },
    snapshot: { state: 'awaiting-clarification', clarifications: [{ question: '已回答的问题？' }] },
  })
  const answeredTurn = answeredReplyProjection.turns[3]
  assert.equal(answeredTurn.statusFacts.state, 'answered')
  assert.equal(answeredTurn.clarification, undefined)
})

test('execution overlay prefers landed task over stale confirmation ref, splits helper tools, and avoids error/output duplication', () => {
  const taskId = value => ({ scope: 'task', value })
  const draft = {
    turnId: 'draft:i', interactionId: 'i', role: 'jenny', kind: 'draft', taskId: taskId('new'),
    statusFacts: { state: 'dispatched', steps: [] },
  }
  const oldStatus = {
    turnId: 'status:old', role: 'jenny', kind: 'status', taskId: taskId('old'),
    statusFacts: { state: 'running', events: [] },
  }
  const newStatus = {
    turnId: 'status:new', role: 'jenny', kind: 'status', taskId: taskId('new'),
    statusFacts: { state: 'running', events: [{
      kind: 'provider.output', taskId: taskId('new'), operationId: 'new-op', executionEpoch: 1,
      requestId: 'req-1', turnId: 'turn-1', seq: 4, summary: 'Testing.',
    }] },
  }
  const helperTool = {
    eventId: 'helper-1', kind: 'provider.tool', taskId: { scope: 'interaction', value: 'i' },
    operationId: 'explicit-intake', executionEpoch: 1, turnId: 'turn-1', requestId: 'req-1',
    callId: 'helper-call', toolId: 'humanagent.internal.read-task-result', toolClass: 'internal-helper',
  }
  const execTool = {
    eventId: 'exec-1', kind: 'provider.tool', taskId: taskId('new'),
    operationId: 'new-op', executionEpoch: 1, turnId: 'turn-1', requestId: 'req-1',
    callId: 'exec-call', toolId: 'file.read', arguments: { file_path: 'README.md' },
  }
  const routed = submissionView({ turns: [draft, oldStatus, newStatus] }, {
    ...attempt,
    interactionId: 'i',
    confirmation: { taskRef: taskId('old') },
    executionTaskId: 'new',
    landing: { taskId: 'new' },
    toolEvents: [helperTool, execTool],
    outputEvents: [{
      kind: 'provider.output', taskId: taskId('new'), operationId: 'new-op', executionEpoch: 1,
      requestId: 'req-1', turnId: 'turn-1', eventId: 'new-op-4', seq: 4, summary: 'Testing.',
    }],
  })
  assert.equal(routed.turns.find(t => t.turnId === 'status:old').statusFacts.events.length, 0)
  assert.equal(routed.turns.find(t => t.turnId === 'status:old').toolEvents, undefined)
  assert.deepEqual(routed.turns.find(t => t.turnId === 'status:new').toolEvents.map(e => e.callId), ['exec-call'])
  assert.deepEqual(routed.turns.find(t => t.turnId === 'draft:i').toolEvents.map(e => e.callId), ['helper-call'])
  assert.equal(routed.turns.find(t => t.turnId === 'status:new').statusFacts.events.filter(e => e.kind === 'provider.output').length, 1)

  const stoppedWithError = submissionView({
    turns: [{
      turnId: 'status:new', interactionId: 'i', role: 'jenny', kind: 'status', taskId: taskId('new'),
      toolEvents: [execTool],
      statusFacts: {
        state: 'stopped',
        events: [{ kind: 'provider.output', taskId: taskId('new'), operationId: 'new-op', executionEpoch: 1, seq: 4, summary: 'Stopped prose' }],
      },
    }],
  }, {
    ...attempt,
    interactionId: 'i',
    executionTaskId: 'new',
    toolEvents: [execTool],
    outputEvents: [{ kind: 'provider.output', taskId: taskId('new'), operationId: 'new-op', executionEpoch: 1, seq: 4, summary: 'Stopped prose' }],
    error: { code: 'transport.failed', message: 'read failed' },
  })
  const errorReceipt = stoppedWithError.turns.find(t => t.turnId.startsWith('local-status:'))
  assert.ok(errorReceipt)
  assert.equal(errorReceipt.toolEvents, undefined)
  assert.equal(errorReceipt.statusFacts, undefined)

  // Stopped task without a durable status turn + legacy projection without requestId
  const stoppedNoTurn = submissionView({
    turns: [{ role: 'user', kind: 'message', interactionId: 'i', turnId: 'user:i' }],
    tasks: [{ taskId: taskId('new'), state: 'stopped' }],
  }, {
    ...attempt,
    interactionId: 'i',
    key: 'k-stopped',
    executionTaskId: 'new',
    toolEvents: [execTool],
    executionTerminal: { kind: 'execution.terminal', operationId: 'new-op', taskId: taskId('new'), seq: 5, executionEpoch: 1, terminalPhase: 'final', state: 'stopped' },
    error: { code: 'transport.failed', message: 'read failed' },
  })
  assert.equal(stoppedNoTurn.turns.find(t => t.turnId === 'local-status:k-stopped').toolEvents, undefined)

  const legacyStatus = {
    turnId: 'status:new', role: 'jenny', kind: 'status', taskId: taskId('new'),
    statusFacts: { state: 'running', events: [{
      kind: 'provider.output', taskId: taskId('new'), operationId: 'new-op', executionEpoch: 1,
      seq: 4, summary: 'Testing.',
    }] },
  }
  const dedupedLegacy = submissionView({ turns: [legacyStatus] }, {
    ...attempt,
    executionTaskId: 'new',
    outputEvents: [{
      kind: 'provider.output', taskId: taskId('new'), operationId: 'new-op', executionEpoch: 1,
      requestId: 'req-1', turnId: 'turn-1', eventId: 'new-op-4', seq: 4, summary: 'Testing.',
    }],
  })
  assert.equal(dedupedLegacy.turns[0].statusFacts.events.filter(e => e.kind === 'provider.output').length, 1)

  // Waiting input-request owns execution overlay rather than falling back onto draft
  const inputReq = {
    turnId: 'input-request:q', role: 'jenny', kind: 'input-request', taskId: taskId('new'),
    statusFacts: { state: 'waiting', events: [] },
  }
  const waitingView = submissionView({ turns: [draft, inputReq, {
    turnId: 'detail-read-error:new', role: 'jenny', kind: 'status', taskId: taskId('new'),
    detailReadError: { message: 'detail read failed' },
  }] }, {
    ...attempt,
    interactionId: 'i',
    executionTaskId: 'new',
    executionStarted: { kind: 'execution.started', operationId: 'op-2', executionEpoch: 1, occurredAt: '2026-11-28T22:05:00Z' },
    executionTerminal: { kind: 'execution.terminal', operationId: 'op-1', executionEpoch: 1, terminalPhase: 'final', occurredAt: '2026-11-28T22:01:00Z' },
    outputEvents: [{ kind: 'provider.output', taskId: taskId('new'), operationId: 'op-2', executionEpoch: 1, seq: 2, summary: 'execution prose' }],
  })
  assert.equal(waitingView.turns.find(t => t.turnId === 'draft:i').statusFacts.events, undefined)
  assert.equal(waitingView.turns.find(t => t.turnId === 'detail-read-error:new').statusFacts, undefined)
  const reqTurn = waitingView.turns.find(t => t.turnId === 'input-request:q')
  assert.deepEqual(reqTurn.statusFacts.events.map(e => e.summary), ['execution prose'])
  assert.equal(reqTurn.localStatus.find(r => r.phase === 'execution').running, true)

  // Durable op-B running in projection cannot be frozen by stale cached op-A terminal
  const opBRunning = submissionView({
    turns: [{
      turnId: 'status:new', role: 'jenny', kind: 'status', taskId: taskId('new'),
      statusFacts: {
        state: 'running',
        events: [{ kind: 'execution.started', taskId: taskId('new'), operationId: 'op-B', executionEpoch: 2, occurredAt: '2026-11-28T22:10:00Z' }],
      },
    }],
  }, {
    ...attempt,
    executionTaskId: 'new',
    executionTerminal: { kind: 'execution.terminal', operationId: 'op-A', executionEpoch: 1, terminalPhase: 'final', state: 'succeeded', occurredAt: '2026-11-28T22:01:00Z' },
    outputEvents: [{ kind: 'provider.output', taskId: taskId('new'), operationId: 'op-B', executionEpoch: 2, seq: 1, summary: 'op-B live' }],
  })
  assert.equal(opBRunning.turns[0].localStatus?.find(r => r.phase === 'execution'), undefined)

  // Final blocked local receipt clears unfinished tool.started and helper steps when attempt.error exists
  const blockedLocal = submissionView({
    turns: [{ role: 'user', kind: 'message', interactionId: 'i', turnId: 'user:i' }],
    tasks: [],
  }, {
    ...attempt,
    interactionId: 'i',
    key: 'k-blocked',
    executionTaskId: 'new',
    toolEvents: [execTool],
    steps: [{ kind: 'tool.started', seq: 1, requestId: 'r1', turnId: 't1', tool: { kind: 'read-task-result', callId: 'c1' } }],
    executionTerminal: { kind: 'execution.terminal', operationId: 'new-op', taskId: taskId('new'), seq: 5, executionEpoch: 1, terminalPhase: 'final', state: 'blocked' },
    error: { code: 'transport.failed', message: 'read failed' },
  })
  const blockedReceipt = blockedLocal.turns.find(t => t.turnId === 'local-status:k-blocked')
  assert.equal(blockedReceipt.toolEvents, undefined)
  assert.deepEqual(blockedReceipt.explicitSteps, [])

  // Empty legacy summary and missing requestId backfill from live SSE without losing chunks or splitting coalescing
  const partialLegacy = {
    turnId: 'status:new', role: 'jenny', kind: 'status', taskId: taskId('new'),
    statusFacts: {
      state: 'running',
      events: [{ kind: 'provider.output', taskId: taskId('new'), operationId: 'new-op', executionEpoch: 1, seq: 4, summary: '' }],
    },
  }
  const healedLegacy = submissionView({ turns: [partialLegacy] }, {
    ...attempt,
    executionTaskId: 'new',
    outputEvents: [
      { kind: 'provider.output', taskId: taskId('new'), operationId: 'new-op', executionEpoch: 1, requestId: 'req-1', seq: 4, summary: 'Hello ' },
      { kind: 'provider.output', taskId: taskId('new'), operationId: 'new-op', executionEpoch: 1, requestId: 'req-1', seq: 5, summary: 'world' },
    ],
  })
  assert.deepEqual(healedLegacy.turns[0].statusFacts.events.map(e => [e.requestId, e.summary]), [['req-1', 'Hello '], ['req-1', 'world']])

  // Detail read failure leaving empty durable events still defers to running op-B on task row
  const emptyDurableOpB = submissionView({
    turns: [{ turnId: 'status:new', role: 'jenny', kind: 'status', taskId: taskId('new'), statusFacts: { state: 'running', events: [] } }],
    tasks: [{ taskId: taskId('new'), state: 'running', operationId: { scope: 'operation', value: 'op-B' }, executionEpoch: 2 }],
  }, {
    ...attempt,
    executionTaskId: 'new',
    executionTerminal: { kind: 'execution.terminal', operationId: 'op-A', executionEpoch: 1, terminalPhase: 'final', state: 'succeeded', occurredAt: '2026-11-28T22:01:00Z' },
  })
  assert.equal(emptyDurableOpB.turns[0].localStatus?.find(r => r.phase === 'execution'), undefined)

  // Fresh live op-B terminal survives when durable events still end at running op-A
  const freshOpBTerminal = submissionView({
    turns: [{
      turnId: 'status:new', role: 'jenny', kind: 'status', taskId: taskId('new'),
      statusFacts: { state: 'running', events: [{ kind: 'execution.started', taskId: taskId('new'), operationId: 'op-A', executionEpoch: 1, occurredAt: '2026-11-28T22:01:00Z' }] },
    }],
    tasks: [{ taskId: taskId('new'), state: 'running', operationId: { scope: 'operation', value: 'op-B' }, executionEpoch: 2 }],
  }, {
    ...attempt,
    executionTaskId: 'new',
    executionTerminal: { kind: 'execution.terminal', operationId: 'op-B', executionEpoch: 2, terminalPhase: 'final', state: 'succeeded', occurredAt: '2026-11-28T22:05:00Z' },
  })
  assert.equal(freshOpBTerminal.turns[0].localStatus?.find(r => r.phase === 'execution')?.running, false)

  // Blocked durable task row + cached started clock freezes localStatus clock
  const blockedClock = submissionView({
    turns: [draft, { role: 'user', kind: 'message', interactionId: 'i2', turnId: 'user:i2' }],
    tasks: [{ taskId: taskId('blk'), state: 'blocked' }],
  }, {
    ...attempt,
    interactionId: 'i2',
    key: 'k-blocked-clock',
    executionTaskId: 'blk',
    executionStarted: { kind: 'execution.started', operationId: 'blk-op', executionEpoch: 1, occurredAt: '2026-11-28T22:05:00Z' },
  })
  const blockedClockTurn = blockedClock.turns.find(t => t.turnId === 'local-status:k-blocked-clock')
  assert.equal(blockedClockTurn.localStatus[0].running, false)
  assert.equal(blockedClockTurn.localStatus[0].tone, 'danger')

  // Newer live op-B executionStarted clock is preserved when durableEvents still ends at an older op-A event
  const freshOpBStarted = submissionView({
    turns: [{
      turnId: 'status:new', role: 'jenny', kind: 'status', taskId: taskId('new'),
      statusFacts: { state: 'running', events: [{ kind: 'execution.started', taskId: taskId('new'), operationId: 'op-A', executionEpoch: 1, occurredAt: '2026-11-28T22:01:00Z' }] },
    }],
    tasks: [{ taskId: taskId('new'), state: 'running' }],
  }, {
    ...attempt,
    executionTaskId: 'new',
    executionStarted: { kind: 'execution.started', operationId: 'op-B', executionEpoch: 2, occurredAt: '2026-11-28T22:05:00Z' },
  })
  const execRowOpB = freshOpBStarted.turns[0].localStatus?.find(r => r.phase === 'execution')
  assert.equal(execRowOpB?.startedAt, '2026-11-28T22:05:00Z')
  assert.equal(execRowOpB?.running, true)

  // Late op-A tool-result appended at the end of durableEvents must not erase op-B terminal
  const lateOpAResultVsOpBTerminal = submissionView({
    turns: [{
      turnId: 'status:new', role: 'jenny', kind: 'status', taskId: taskId('new'),
      statusFacts: {
        state: 'running',
        events: [
          { kind: 'execution.started', taskId: taskId('new'), operationId: 'op-B', executionEpoch: 2, occurredAt: '2026-11-28T22:05:00Z' },
          { kind: 'provider.tool-result', taskId: taskId('new'), operationId: 'op-A', executionEpoch: 1, occurredAt: '2026-11-28T22:01:30Z' },
        ],
      },
    }],
    tasks: [{ taskId: taskId('new'), state: 'running', operationId: { scope: 'operation', value: 'op-B' }, executionEpoch: 2 }],
  }, {
    ...attempt,
    executionTaskId: 'new',
    executionStarted: { kind: 'execution.started', operationId: 'op-B', executionEpoch: 2, occurredAt: '2026-11-28T22:05:00Z' },
    executionTerminal: { kind: 'execution.terminal', operationId: 'op-B', executionEpoch: 2, terminalPhase: 'final', state: 'succeeded', occurredAt: '2026-11-28T22:06:00Z' },
  })
  assert.equal(lateOpAResultVsOpBTerminal.turns[0].localStatus?.find(r => r.phase === 'execution')?.running, false)

  // Newer live op-B executionStarted clock wins even when targetTask.operationId still names op-A without higher epoch
  const staleTaskRowOpA = submissionView({
    turns: [{
      turnId: 'status:new', role: 'jenny', kind: 'status', taskId: taskId('new'),
      statusFacts: { state: 'running', events: [{ kind: 'execution.started', taskId: taskId('new'), operationId: 'op-A', executionEpoch: 1, occurredAt: '2026-11-28T22:01:00Z' }] },
    }],
    tasks: [{ taskId: taskId('new'), state: 'running', operationId: { scope: 'operation', value: 'op-A' }, executionEpoch: 1 }],
  }, {
    ...attempt,
    executionTaskId: 'new',
    executionStarted: { kind: 'execution.started', operationId: 'op-B', executionEpoch: 2, occurredAt: '2026-11-28T22:05:00Z' },
  })
  assert.equal(staleTaskRowOpA.turns[0].localStatus?.find(r => r.phase === 'execution')?.startedAt, '2026-11-28T22:05:00Z')

  // Late op-A tool-result with later wall-clock time must not strip op-B start or erase op-B terminal even while task row names op-A
  const lateToolResultWhileTaskOpA = submissionView({
    turns: [{
      turnId: 'status:new', role: 'jenny', kind: 'status', taskId: taskId('new'),
      statusFacts: {
        state: 'running',
        events: [
          { kind: 'execution.started', taskId: taskId('new'), operationId: 'op-B', executionEpoch: 2, occurredAt: '2026-11-28T22:05:00Z' },
          { kind: 'provider.tool-result', taskId: taskId('new'), operationId: 'op-A', executionEpoch: 1, occurredAt: '2026-11-28T22:07:00Z' },
        ],
      },
    }],
    tasks: [{ taskId: taskId('new'), state: 'running', operationId: { scope: 'operation', value: 'op-A' }, executionEpoch: 1 }],
  }, {
    ...attempt,
    executionTaskId: 'new',
    executionStarted: { kind: 'execution.started', operationId: 'op-B', executionEpoch: 2, occurredAt: '2026-11-28T22:05:00Z' },
    executionTerminal: { kind: 'execution.terminal', operationId: 'op-B', executionEpoch: 2, terminalPhase: 'final', state: 'succeeded', occurredAt: '2026-11-28T22:06:00Z' },
  })
  const lateExecRow = lateToolResultWhileTaskOpA.turns[0].localStatus?.find(r => r.phase === 'execution')
  assert.equal(lateExecRow?.running, false)
  assert.equal(lateExecRow?.startedAt, '2026-11-28T22:05:00Z')

  // Clarification submission error must remain visible while snapshot stays awaiting-clarification
  const clarifyFailureView = submissionView({
    turns: [
      user,
      { turnId: 'clarification:interaction-2:0', interactionId: 'interaction-2', role: 'jenny', kind: 'clarification', text: '请补充说明' },
      { turnId: 'status:interaction-2', interactionId: 'interaction-2', role: 'jenny', kind: 'status',
        statusFacts: { state: 'awaiting-clarification', waitingForUser: true, steps: [{ kind: 'request.dispatched', requestId: 'req-2', turnId: 'turn-2', occurredAt: '2026-11-28T22:01:00Z' }] } },
    ],
  }, {
    ...attempt,
    error: Object.assign(new Error('澄清提交失败'), { code: 'clarification.submit-failed' }),
    snapshot: { state: 'awaiting-clarification', clarifications: [{ question: '请补充说明' }] },
  })
  const localErrTurn = clarifyFailureView.turns.find(t => t.turnId === `local-status:${attempt.key}`)
  assert.equal(localErrTurn?.localStatus?.[0]?.error?.message, '澄清提交失败')
})
