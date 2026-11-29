import assert from 'node:assert/strict'
import test from 'node:test'
import { mainTopicTurnGroups, ownedMainTopicTurns } from '../../docs/ui/main-topic.js'
import { conversationStatus, conversationStatusTime } from '../../docs/ui/conversation-status.js'
import { isTurnToolActivityFinished } from '../../docs/ui/explicit-tool-activity.js'

test('tracking a dispatched task keeps its live execution facts in the conversation', () => {
  const taskId = { scope: 'task', value: 'request' }
  const task = { taskId, sourceInteractionId: 'requester', title: '读取项目文档', state: 'running' }
  const draft = { turnId: 'draft', taskId, interactionId: 'requester', role: 'jenny', kind: 'draft',
    text: '任务说明', statusFacts: { state: 'dispatched', steps: [] } }
  const event = { kind: 'provider.tool', toolId: 'file.read', arguments: { path: 'project.md' } }
  const live = { turnId: 'live', taskId, role: 'jenny', kind: 'status', text: '等待 Provider 事件',
    statusFacts: { state: 'running', events: [{ kind: 'execution.retry', state: 'retrying' }, event] },
    toolEvents: [event] }
  const turns = ownedMainTopicTurns({ tasks: [task], turns: [draft, live] })
  assert.equal(turns[0].kind, 'dispatch')
  assert.equal(turns[0].statusFacts, draft.statusFacts)
  assert.equal(turns[1]?.turnId, 'live')
  assert.equal(turns[1].role, 'task')
  assert.equal(turns[1].statusFacts, live.statusFacts)
  assert.equal(turns[1].toolEvents, live.toolEvents)
  assert.equal(turns[1].text, '')
})

test('model progress names the actual tool and retains earlier requests for round details', () => {
  const request = (kind, second, requestId, extra) => ({
    kind, seq: second, occurredAt: new Date(Date.UTC(2026, 10, 24, 0, 0, second)).toISOString(),
    taskId: { scope: 'task', value: 'work' }, operationId: 'execute', executionEpoch: 1,
    turnId: 'round', requestId, ...extra,
  })
  const facts = { state: 'running', events: [
    request('provider.model', 1, 'first', { state: 'dispatched' }),
    request('provider.tool', 2, 'first', { toolId: 'file.search', callId: 'search' }),
    request('provider.tool', 3, 'first', { toolId: 'file.read', callId: 'read' }),
    request('provider.model', 4, 'second', { state: 'dispatched' }),
  ] }
  const live = conversationStatus(facts)
  assert.equal(live.filter(row => row.phase === 'model-wait').length, 1)
  const detail = conversationStatus(facts, { allRequests: true })
  assert.equal(detail.filter(row => row.phase === 'model-wait').length, 2)
  assert.equal(detail.find(row => row.phase === 'streaming')?.statusLabel, '搜索文件、读取文件')
})

test('a native retry counts down to its recorded deadline and freezes at the actual next request', () => {
  const taskId = { scope: 'task', value: 'work' }
  const at = (seconds) => new Date(Date.UTC(2026, 10, 24, 0, 0, seconds)).toISOString()
  const retry = { taskId, operationId: 'op', executionEpoch: 1, seq: 1, kind: 'execution.retry',
    state: 'retrying', occurredAt: at(1), retryDeadlineAt: at(5), attemptNumber: 3, maxAttempts: 11,
    error: { code: 'http.503', message: 'transport body' } }
  const project = (events) => conversationStatus({ state: 'running', events }).find(row => row.phase === 'retry')
  const waiting = project([retry])
  assert.equal(waiting.label, '第 3 次尝试')
  assert.equal(conversationStatusTime(waiting, Date.parse(at(3))), '已等 2 秒 · 2 秒后重试')
  const reissued = project([retry, { ...retry, seq: 2, kind: 'provider.model', state: 'dispatching', occurredAt: at(5) }])
  assert.equal(reissued.statusLabel, '已发出重试请求')
  assert.equal(conversationStatusTime(reissued, Date.parse(at(20))), '已等 4 秒')
})

test('multi-request explicit turn keeps one monotonic total timer and freezes on turn completion', () => {
  const at = (seconds) => new Date(Date.UTC(2026, 10, 29, 0, 0, seconds)).toISOString()
  const facts = {
    state: 'matching',
    steps: [
      { seq: 1, kind: 'request.dispatching', occurredAt: at(10), turnId: 't1', requestId: 'request-1' },
      { seq: 2, kind: 'request.dispatched', occurredAt: at(12), turnId: 't1', requestId: 'request-1' },
      { seq: 3, kind: 'tool.started', occurredAt: at(25), turnId: 't1', requestId: 'request-1', tool: { kind: 'read-task-result', callId: 'c1' } },
      { seq: 4, kind: 'request.settled', occurredAt: at(28), turnId: 't1', requestId: 'request-1' },
      { seq: 5, kind: 'request.dispatching', occurredAt: at(30), turnId: 't1', requestId: 'request-2' },
      { seq: 6, kind: 'tool.started', occurredAt: at(45), turnId: 't1', requestId: 'request-2', tool: { kind: 'resume-task', callId: 'c2' } },
      { seq: 7, kind: 'request.settled', occurredAt: at(48), turnId: 't1', requestId: 'request-2' },
      { seq: 8, kind: 'request.dispatching', occurredAt: at(50), turnId: 't1', requestId: 'request-3' },
    ],
  }
  const liveRows = conversationStatus(facts)
  const totalRow = liveRows.find(row => row.phase === 'total')
  assert.ok(totalRow)
  assert.equal(totalRow.startedAt, at(10))
  assert.equal(totalRow.endedAt, undefined)
  assert.equal(conversationStatusTime(totalRow, Date.parse(at(70))), '60 秒')

  const settledFacts = {
    state: 'answered',
    steps: [
      ...facts.steps,
      { seq: 9, kind: 'request.settled', occurredAt: at(75), turnId: 't1', requestId: 'request-3' },
      { seq: 10, kind: 'turn.completed', occurredAt: at(80), turnId: 't1', requestId: 'request-3' },
    ],
  }
  const settledTotal = conversationStatus(settledFacts).find(row => row.phase === 'total')
  assert.ok(settledTotal)
  assert.equal(settledTotal.startedAt, at(10))
  assert.equal(settledTotal.endedAt, at(80))
  assert.equal(conversationStatusTime(settledTotal, Date.parse(at(120))), '70 秒')
})

test('explicit turn keeps live tool activity open even when targeting a blocked task, and settles on local error', () => {
  const blockedTask = { taskId: { scope: 'task', value: 'blocked-1' }, state: 'blocked', allowedActions: ['start'] }
  assert.equal(isTurnToolActivityFinished({ interactionId: 'int-1', role: 'jenny', kind: 'status', statusFacts: { state: 'matching', steps: [] } }, blockedTask), false)
  assert.equal(isTurnToolActivityFinished({ interactionId: 'int-1', role: 'jenny', kind: 'status', statusFacts: { state: 'status-checking', steps: [] } }, blockedTask), false)
  assert.equal(isTurnToolActivityFinished({ interactionId: 'int-1', role: 'jenny', kind: 'status', statusFacts: { state: 'awaiting-intent', steps: [] } }, blockedTask), false)
  assert.equal(isTurnToolActivityFinished({
    interactionId: 'int-1', role: 'jenny', kind: 'status',
    statusFacts: { state: 'matching', steps: [] },
    localStatus: [{ phase: 'error', tone: 'danger', error: { code: 'explicit.failed', message: 'timeout' } }],
  }, blockedTask), true)
  assert.equal(isTurnToolActivityFinished({ interactionId: 'int-1', role: 'jenny', kind: 'answer', statusFacts: { state: 'answered', steps: [] } }, blockedTask), true)
})

test('mainTopicTurnGroups classifies history and active lanes consistently for consumers', () => {
  const groups = mainTopicTurnGroups({
    turns: [
      { turnId: 'old-settled', roundKey: 'interaction:i-1', lane: 'history' },
      { turnId: 'old-blocked-user', roundKey: 'interaction:i-2', lane: 'active' },
      { turnId: 'old-blocked-task', roundKey: 'interaction:i-2', lane: 'active' },
      { turnId: 'new-answered-user', roundKey: 'interaction:i-3', lane: 'history' },
      { turnId: 'new-answered-reply', roundKey: 'interaction:i-3', lane: 'history' },
    ],
    rounds: [
      { roundKey: 'interaction:i-1', lane: 'history', messageRefs: ['old-settled'] },
      { roundKey: 'interaction:i-2', lane: 'active', messageRefs: ['old-blocked-user', 'old-blocked-task'] },
      { roundKey: 'interaction:i-3', lane: 'history', messageRefs: ['new-answered-user', 'new-answered-reply'] },
    ],
  })
  assert.deepEqual(groups.history.map(entry => entry.round.roundKey), ['interaction:i-1', 'interaction:i-3'])
  assert.deepEqual(groups.activeTurns.map(turn => turn.turnId), [
    'old-blocked-user',
    'old-blocked-task',
  ])
})
