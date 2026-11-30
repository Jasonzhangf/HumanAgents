import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'
import vm from 'node:vm'
import { conversationStatus } from '../../docs/ui/conversation-status.js'
import { explicitRequestMetadata, explicitStepsWithToolEvents, explicitToolActivityFinished, explicitToolRows, isTurnToolActivityFinished } from '../../docs/ui/explicit-tool-activity.js'
import { isTerminalStaleForTarget, startSupersedesDurableTerminal, submissionView } from '../../docs/ui/send-lifecycle.js'
import { renderTurnProgressDetail } from '../../docs/ui/turn-progress-detail.js'

const at = (second) => new Date(Date.UTC(2026, 10, 23, 0, 0, second)).toISOString()
const step = (kind, second, requestId, callId = 'same', tool = {}) => ({
  kind, occurredAt: at(second), requestId, turnId: 'turn',
  tool: { callId, kind: 'read-task-result', ...tool },
})

// Failure mode: a helper reuses a call id in a later request. Impact: the old
// result is overwritten and its duration becomes the later call's duration.
// Cost: pure row construction with two four-field fixtures.
test('explicit rows retain each completed request and its independent timing', () => {
  const rows = explicitToolRows([
    step('tool.started', 1, 'r1'),
    step('tool.finished', 2, 'r1', 'same', { status: 'succeeded' }),
    step('tool.started', 4, 'r2'),
    step('tool.finished', 6, 'r2', 'same', { status: 'failed', errorCode: 'task.read.failed' }),
  ], true)
  assert.deepEqual(rows.map(({ label, startedAt, endedAt, result }) => ({ label, startedAt, endedAt, result })), [
    { label: '读取任务结果', startedAt: at(1), endedAt: at(2), result: 'succeeded' },
    { label: '读取任务结果', startedAt: at(4), endedAt: at(6), result: 'failed' },
  ])
  assert.equal(rows[1].errorCode, 'task.read.failed')
})

test('project snapshots are rendered as scoped project reads in the live tool card', () => {
  const [row] = explicitToolRows([step('tool.started', 1, 'project-request', 'read', { kind: 'project-snapshot' })])
  assert.equal(row?.label, '查看项目进展')
  assert.equal(row.status, '等待工具返回')
  assert.equal(row.running, true)
})

test('all tool calls including skill selection, submit-turn, and unknown internal tools render in live tool cards and events', () => {
  const selection = step('tool.started', 1, 'request', 'skills', { kind: 'select-skills' })
  const selected = step('tool.finished', 2, 'request', 'skills', { kind: 'select-skills', status: 'succeeded', detail: { kind: 'skills', skills: ['task-intake'] } })
  const read = step('tool.started', 3, 'request', 'read', { kind: 'read-task-result', detail: { kind: 'task-result', title: '预算任务', taskState: 'running', publicationState: 'pending' } })
  const end = step('tool.started', 4, 'request', 'end', { kind: 'submit-turn' })
  const custom = step('tool.started', 5, 'request', 'custom', { kind: 'custom-probe' })
  assert.deepEqual(explicitToolRows([selection, selected, read, end, custom], false).map(row => row.label), [
    '加载本轮技能',
    '读取任务结果',
    '提交本轮结果',
    '调用工具：custom-probe',
  ])
  assert.equal(explicitRequestMetadata([selection])?.label, '正在加载本轮技能')
  assert.match(explicitRequestMetadata([selection, selected])?.label, /任务接单/)
  const allConverted = explicitStepsWithToolEvents([selection, selected, read, end, custom], 'interaction-1')
  assert.deepEqual(allConverted.map(item => item.toolId), [
    'humanagent.internal.select-skills',
    'humanagent.internal.select-skills',
    'humanagent.internal.read-task-result',
    'humanagent.internal.submit-turn',
    'humanagent.internal.custom-probe',
  ])
  assert.equal(allConverted[2].kind, 'provider.tool')
  assert.deepEqual(allConverted[2].taskId, { scope: 'interaction', value: 'interaction-1' })
})

test('continuation distinguishes the runtime blocker from a published result and a real release', () => {
  const read = { kind: 'task-result', title: '原任务', taskState: 'blocked', publicationState: 'committed', resultAvailable: false }
  const blocker = { code: 'unknown.event', reason: 'unknown responses wire event type', nextStep: '核实外部变更后恢复' }
  const [readRow, held, released] = explicitToolRows([
    step('tool.finished', 1, 'read', 'same', { status: 'succeeded', detail: read }),
    step('tool.finished', 2, 'hold', 'same', { kind: 'resume-task', status: 'succeeded', detail: { ...read, continuation: 'blocked', blocker } }),
    step('tool.finished', 3, 'release', 'same', { kind: 'resume-task', status: 'succeeded', detail: { kind: 'task-result', continuation: 'released' } }),
  ], true)
  assert.match(readRow.explanation, /暂无可显示的已发布结果/)
  assert.equal(held.result, 'blocked')
  assert.equal(held.blocker.code, blocker.code)
  assert.match(held.blocker.reason, /无法识别的响应事件/)
  assert.equal(held.blocker.next, blocker.nextStep)
  assert.match(released.explanation, /已恢复原任务执行/)
});

// Failure mode: the message card and its progress detail choose different
// completion rules, so an ended call shown as "结果未记录" becomes "等待" in
// the detail. Impact: users cannot distinguish a live call from lost evidence.
// Cost: one pure three-state fixture.
test('message cards and progress details share the explicit-turn completion rule', () => {
  assert.equal(explicitToolActivityFinished({ statusFacts: { state: 'matching', steps: [] } }), false)
  assert.equal(explicitToolActivityFinished({ statusFacts: { state: 'running', steps: [] } }), true)
  assert.equal(explicitToolActivityFinished({ statusFacts: undefined, localStatus: [{ error: { code: 'transport.failure' } }] }), true)
})

class Node {
  constructor(tag) { this.tagName = tag; this.children = []; this.dataset = {}; this.textContent = ''; this.hidden = false; this.isConnected = true; this.listeners = {}; this.style = {} }
  append(...nodes) { for (const node of nodes) { node.remove(); node.parent = this; this.children.push(node) } }
  insertBefore(node, before) {
    node.remove()
    node.parent = this
    const idx = before ? this.children.indexOf(before) : -1
    if (idx === -1) this.children.push(node)
    else this.children.splice(idx, 0, node)
    return node
  }
  replaceChildren(...nodes) { for (const child of [...this.children]) child.remove(); this.append(...nodes) }
  remove() { if (this.parent) { const idx = this.parent.children.indexOf(this); if (idx !== -1) this.parent.children.splice(idx, 1) } this.parent = undefined }
  setAttribute(name, value) { this[name] = value }
  addEventListener(name, fn) {
    const prev = this.listeners[name]
    this.listeners[name] = prev ? async (...args) => { await prev(...args); return fn(...args) } : fn
  }
  showModal() { this.open = true }
  close() { this.open = false; this.listeners.close?.() }
  focus() {}
}

const find = (node, className) => node.className === className ? node
  : node.children.map(child => find(child, className)).find(Boolean)
const nodeText = (node) => [node.textContent, ...node.children.map(nodeText)].join('\n')

// Failure mode: the progress drawer drops provider tool events, turns a closed
// missing result into a live call, or reads a result without its original task
// identity. Impact: the card and detail disagree and tool evidence cannot be
// audited. Cost: one deterministic DOM producer with five typed events.
test('progress detail preserves request, tool, empty-result and missing-result facts', async () => {
  const previousDocument = globalThis.document
  globalThis.document = { createElement: tag => new Node(tag) }
  try {
    const taskId = { scope: 'task', value: 'task-detail' }
    const occurredAt = at(10)
    const event = (kind, extra = {}) => ({ kind, occurredAt, taskId,
      operationId: 'op-detail', executionEpoch: 2, turnId: 'turn-detail', requestId: 'request-detail', ...extra })
    const failedCall = event('provider.tool', { seq: 1, callId: 'call-failed', toolId: 'file.read', arguments: { path: '/tmp/evidence.txt' } })
    const failedResult = event('provider.tool-result', { seq: 2, callId: 'call-failed', toolId: 'file.read',
      status: 'failed', error: { code: 'tool.read.denied', message: '拒绝读取' } })
    const emptyCall = event('provider.tool', { seq: 3, callId: 'call-empty', toolId: 'bash', arguments: { command: ':', description: '空输出' } })
    const emptyResult = event('provider.tool-result', { seq: 4, callId: 'call-empty', toolId: 'bash',
      status: 'succeeded', outputRef: 'asset-empty', outputDigest: 'digest-empty' })
    const turn = { turnId: 'turn-detail', role: 'jenny', kind: 'status', text: '', taskId,
      toolEvents: [failedCall, failedResult, emptyCall, emptyResult],
      statusFacts: { state: 'running', events: [event('provider.model', { state: 'dispatched' })],
        steps: [{ seq: 5, kind: 'tool.started', requestId: 'request-explicit', turnId: 'turn-detail',
          occurredAt, tool: { callId: 'call-missing', kind: 'read-task-result' } }] } }
    let target
    const detail = renderTurnProgressDetail(turn, { readOutput: async (next) => { target = next; return '' } })
    assert.equal(find(detail.content, 'progress-step').dataset.phase, 'model-wait')
    assert.match(nodeText(detail.content), /等待模型响应/)
    const failed = find(detail.content, 'tool-card')
    assert.equal(failed.dataset.status, 'failed')
    assert.match(nodeText(failed), /tool.read.denied.*拒绝读取/)
    assert.match(nodeText(detail.content), /结果未记录/)
    const toolBody = find(detail.content, 'tool-body')
    const emptyCard = toolBody.children.find(card => card.dataset.toolId === 'bash')
    await find(emptyCard, 'tool-read-output').listeners.click()
    assert.equal(find(emptyCard, 'tool-output').textContent, '（空字符串）')
    assert.deepEqual(target, { taskId, operationId: 'op-detail', executionEpoch: 2, seq: 4 })
    detail.dispose()
  } finally { globalThis.document = previousDocument }
})

test('progress detail keeps pending execution calls running even when explicit intake is already dispatched', () => {
  const previousDocument = globalThis.document
  globalThis.document = { createElement: tag => new Node(tag) }
  try {
    const taskId = { scope: 'task', value: 'task-running' }
    const turn = {
      turnId: 'turn-dispatched', role: 'jenny', kind: 'status', text: '', taskId,
      localStatus: [{ key: 'execution-started', phase: 'execution', running: true }],
      toolEvents: [{
        kind: 'provider.tool', toolId: 'file.read', callId: 'call-open', seq: 1,
        taskId, operationId: 'op-1', executionEpoch: 1, turnId: 'turn-1', requestId: 'req-1',
        arguments: { path: 'package.json' },
      }],
      statusFacts: {
        state: 'dispatched',
        steps: [{ seq: 1, kind: 'tool.finished', requestId: 'req-intake', turnId: 'turn-dispatched',
          occurredAt: at(1), tool: { callId: 'skills-1', kind: 'select-skills', status: 'succeeded' } }],
      },
    }
    const detail = renderTurnProgressDetail(turn, { task: { taskId, state: 'running' } })
    const card = find(detail.content, 'tool-card')
    assert.equal(card.dataset.status, 'pending')
    assert.doesNotMatch(nodeText(card), /结果未记录/)
    detail.dispose()
  } finally { globalThis.document = previousDocument }
})

test('progress drawer retains official request phases alongside merged execution started, provider, and final phases', () => {
  const previousDocument = globalThis.document
  globalThis.document = { createElement: tag => new Node(tag) }
  try {
    const baseProjection = {
      turns: [
        { turnId: 'user:interaction-p2', interactionId: 'interaction-p2', role: 'user', kind: 'message', text: '检查' },
        {
          turnId: 'status:interaction-p2', interactionId: 'interaction-p2', role: 'jenny', kind: 'status',
          statusFacts: {
            state: 'dispatched',
            steps: [{ seq: 1, kind: 'tool.finished', requestId: 'req-intake', turnId: 't-intake',
              occurredAt: at(1), tool: { callId: 'skills-1', kind: 'select-skills', status: 'succeeded' } }],
          },
        },
      ],
    }
    const baseAttempt = {
      key: 'p2', interactionId: 'interaction-p2', rawInput: '检查',
      executionStarted: { kind: 'execution.started', occurredAt: at(5) },
      snapshot: { state: 'dispatched', steps: [] },
    }
    for (const [extra, expectedLabel] of [
      [{}, '任务已开始执行'],
      [{ executionTerminal: { kind: 'execution.terminal', terminalPhase: 'provider', occurredAt: at(6) } }, '执行进入收尾'],
      [{ executionTerminal: { kind: 'execution.terminal', terminalPhase: 'final', occurredAt: at(7) } }, '本轮执行完成'],
    ]) {
      const merged = submissionView(baseProjection, { ...baseAttempt, ...extra }).turns[1]
      const detail = renderTurnProgressDetail(merged)
      const listText = nodeText(find(detail.content, 'progress-step-list'))
      assert.match(listText, new RegExp(expectedLabel))
      detail.dispose()
    }

    const proseTurn = {
      turnId: 'turn-prose',
      role: 'jenny',
      kind: 'status',
      text: '',
      toolEvents: [
        {
          kind: 'provider.tool', toolId: 'file.read', callId: 'call-prose', seq: 2,
          taskId: { scope: 'task', value: 't-prose' }, operationId: 'op-prose', executionEpoch: 1,
          turnId: 'turn-prose', requestId: 'req-prose', arguments: { path: 'SKILL.md' },
        },
        {
          kind: 'provider.tool-result', toolId: 'file.read', callId: 'call-prose', seq: 3,
          taskId: { scope: 'task', value: 't-prose' }, operationId: 'op-prose', executionEpoch: 1,
          turnId: 'turn-prose', requestId: 'req-prose', status: 'succeeded',
        },
      ],
      statusFacts: {
        state: 'running',
        events: [
          { kind: 'provider.model', state: 'dispatched', seq: 0, occurredAt: at(0), requestId: 'req-prose', turnId: 'turn-prose' },
          { kind: 'provider.output', seq: 1, occurredAt: at(1), requestId: 'req-prose', turnId: 'turn-prose', summary: '先检查 Skill 定义，' },
          { kind: 'provider.output', seq: 2, occurredAt: at(2), requestId: 'req-prose', turnId: 'turn-prose', summary: '再读取规则文件。' },
        ],
      },
    }
    const proseDetail = renderTurnProgressDetail(proseTurn)
    const bodyChildren = proseDetail.content.children.map((node) => node.className)
    assert.ok(bodyChildren.indexOf('tool-body') !== -1)
    assert.ok(bodyChildren.indexOf('progress-timing-details') > bodyChildren.indexOf('tool-body'),
      'tool and prose timeline must appear above folded request timings')
    const timelineNodes = find(proseDetail.content, 'tool-body').children
    assert.equal(timelineNodes[0].className, 'mt-live-prose')
    assert.equal(timelineNodes[0].textContent, '先检查 Skill 定义，再读取规则文件。')
    assert.equal(timelineNodes[1].className, 'tool-card')
    proseDetail.dispose()

    const mergedOutput = submissionView({
      turns: [{
        turnId: 'status:interaction-p2', interactionId: 'interaction-p2', role: 'jenny', kind: 'status',
        statusFacts: {
          state: 'running',
          events: [{ kind: 'provider.output', eventId: 'ev-1', seq: 1, requestId: 'req-1', turnId: 't-1', summary: 'Hello ' }],
        },
      }],
    }, {
      key: 'p2', interactionId: 'interaction-p2', rawInput: '检查',
      outputEvents: [
        { kind: 'provider.output', eventId: 'ev-1', seq: 1, requestId: 'req-1', turnId: 't-1', summary: 'Hello ' },
        { kind: 'provider.output', eventId: 'ev-2', seq: 2, requestId: 'req-1', turnId: 't-1', summary: 'world {"answer":42}' },
      ],
    }).turns[0]
    const mergedDetail = renderTurnProgressDetail(mergedOutput)
    const mergedProse = find(mergedDetail.content, 'tool-body').children.filter(node => node.className === 'mt-live-prose')
    assert.equal(mergedProse.length, 1)
    assert.equal(mergedProse[0].textContent, 'Hello world {"answer":42}')
    mergedDetail.dispose()

    // Cross-op seq preservation & single execution owner & stale receipt terminal override
    const multiOpProjection = submissionView({
      turns: [
        { turnId: 'draft:i-single', interactionId: 'i-single', role: 'jenny', kind: 'draft', taskId: { scope: 'task', value: 't-single' },
          statusFacts: { state: 'dispatched', steps: [] } },
        { turnId: 'status:t-single', role: 'jenny', kind: 'status', taskId: { scope: 'task', value: 't-single' },
          statusFacts: { state: 'running', events: [
            { kind: 'provider.output', eventId: 'o1-a', operationId: 'op-1', executionEpoch: 1, seq: 10, requestId: 'r1', turnId: 't1', summary: 'old-before' },
          ] } },
      ],
    }, {
      key: 'k-single', interactionId: 'i-single', rawInput: '检查', executionStarted: { kind: 'execution.started', occurredAt: at(1) },
      executionTaskId: 't-single',
      outputEvents: [
        { kind: 'provider.output', eventId: 'o1-b', operationId: 'op-1', executionEpoch: 1, seq: 11, requestId: 'r1', turnId: 't1', summary: ' ' },
        { kind: 'provider.output', eventId: 'o1-c', operationId: 'op-1', executionEpoch: 1, seq: 12, requestId: 'r1', turnId: 't1', summary: 'old-after\nnext' },
        { kind: 'provider.output', eventId: 'o2-a', operationId: 'op-2', executionEpoch: 1, seq: 10, requestId: 'r2', turnId: 't2', summary: 'new-op-ten' },
      ],
    })
    const draftDetail = renderTurnProgressDetail(multiOpProjection.turns[0])
    const draftProse = find(draftDetail.content, 'tool-body')
    assert.equal(draftProse, undefined, 'execution output must not duplicate onto draft turn when status turn owns execution')
    draftDetail.dispose()
    const execDetail = renderTurnProgressDetail(multiOpProjection.turns[1])
    const execTexts = find(execDetail.content, 'tool-body').children.filter(node => node.className === 'mt-live-prose').map(n => n.textContent)
    assert.deepEqual(execTexts, ['old-before old-after\nnext', 'new-op-ten'])
    execDetail.dispose()

    assert.equal(
      isTurnToolActivityFinished({
        turnId: 'status:t-stale',
        localStatus: [{ key: 'execution-started', phase: 'execution', running: true }],
        statusFacts: { state: 'running', events: [] },
      }, { taskId: { scope: 'task', value: 't-stale' }, state: 'stopped' }),
      true,
      'authoritative terminal task state must override stale live execution clock',
    )

    const freshResumedAfterBlocked = submissionView({
      turns: [{
        turnId: 'status:t-rec', role: 'jenny', kind: 'status', taskId: { scope: 'task', value: 't-rec' },
        statusFacts: {
          state: 'blocked',
          events: [
            { kind: 'execution.terminal', taskId: { scope: 'task', value: 't-rec' }, operationId: 'op-1', executionEpoch: 1, seq: 5, terminalPhase: 'final', state: 'blocked', occurredAt: at(1) },
          ],
        },
      }],
      tasks: [{ taskId: { scope: 'task', value: 't-rec' }, state: 'blocked' }],
    }, {
      key: 'k-rec', interactionId: 'i-rec', rawInput: '恢复',
      executionTaskId: 't-rec',
      executionStarted: { kind: 'execution.started', operationId: 'op-1', executionEpoch: 1, seq: 6, occurredAt: at(2) },
    })
    assert.equal(
      isTurnToolActivityFinished(freshResumedAfterBlocked.turns.find(t => t.turnId === 'status:t-rec'), freshResumedAfterBlocked.tasks[0]),
      false,
      'fresh resumed execution.started newer than blocked durable terminal must keep live tool rendering active before refresh',
    )

    const providerPhaseDuringBlocked = submissionView({
      turns: [{
        turnId: 'status:t-rec', role: 'jenny', kind: 'status', taskId: { scope: 'task', value: 't-rec' },
        statusFacts: {
          state: 'blocked',
          events: [
            { kind: 'execution.terminal', taskId: { scope: 'task', value: 't-rec' }, operationId: 'op-1', executionEpoch: 1, seq: 5, terminalPhase: 'final', state: 'blocked', occurredAt: at(1) },
          ],
        },
      }],
      tasks: [{ taskId: { scope: 'task', value: 't-rec' }, state: 'blocked' }],
    }, {
      key: 'k-rec', interactionId: 'i-rec', rawInput: '恢复',
      executionTaskId: 't-rec',
      executionStarted: { kind: 'execution.started', operationId: 'op-1', executionEpoch: 1, seq: 6, occurredAt: at(2) },
      executionTerminal: { kind: 'execution.terminal', operationId: 'op-1', executionEpoch: 1, seq: 7, terminalPhase: 'provider', state: 'succeeded', occurredAt: at(3) },
    })
    assert.equal(
      isTurnToolActivityFinished(providerPhaseDuringBlocked.turns.find(t => t.turnId === 'status:t-rec'), providerPhaseDuringBlocked.tasks[0]),
      false,
      'intermediate provider terminal during fresh recovery must keep live timeline active until final terminal arrives',
    )

    // Second older receipt sharing the same task must not overwrite newer recovery receipt's execution row,
    // and verify winning row identity + same-ms higher-seq final + durable final suppression of stale start
    const multiReceiptRecovery = submissionView({
      turns: [{
        turnId: 'status:t-rec', role: 'jenny', kind: 'status', taskId: { scope: 'task', value: 't-rec' },
        statusFacts: {
          state: 'blocked',
          events: [
            { kind: 'execution.terminal', taskId: { scope: 'task', value: 't-rec' }, operationId: 'op-1', executionEpoch: 1, seq: 5, terminalPhase: 'final', state: 'blocked', occurredAt: at(1) },
          ],
        },
      }],
      tasks: [{ taskId: { scope: 'task', value: 't-rec' }, state: 'blocked' }],
    }, [
      {
        key: 'k-rec-new', interactionId: 'i-rec-new', rawInput: '恢复',
        executionTaskId: 't-rec',
        executionStarted: { kind: 'execution.started', operationId: 'op-1', executionEpoch: 1, seq: 6, occurredAt: at(2) },
        executionTerminal: { kind: 'execution.terminal', operationId: 'op-1', executionEpoch: 1, seq: 7, terminalPhase: 'provider', state: 'succeeded', occurredAt: at(3) },
      },
      {
        key: 'k-rec-old', interactionId: 'i-rec-old', rawInput: '旧输入',
        executionTaskId: 't-rec',
        executionTerminal: { kind: 'execution.terminal', operationId: 'op-1', executionEpoch: 1, seq: 5, terminalPhase: 'final', state: 'blocked', occurredAt: at(1) },
      },
    ])
    const multiReceiptExecRow = multiReceiptRecovery.turns.find(t => t.turnId === 'status:t-rec')?.localStatus?.find(r => r.phase === 'execution')
    assert.equal(multiReceiptExecRow?.terminalPhase, 'provider')
    assert.equal(multiReceiptExecRow?.resumedAfterTerminal, true)
    assert.equal(
      isTurnToolActivityFinished(multiReceiptRecovery.turns.find(t => t.turnId === 'status:t-rec'), multiReceiptRecovery.tasks[0]),
      false,
      'older receipt sharing the task must not revert resumed live execution row back to finished',
    )

    // Same-millisecond higher-seq final must supersede recovery start and stale provider terminal
    const sameMsFinal = submissionView({
      turns: [{
        turnId: 'status:t-rec', role: 'jenny', kind: 'status', taskId: { scope: 'task', value: 't-rec' },
        statusFacts: {
          state: 'blocked',
          events: [
            { kind: 'execution.terminal', taskId: { scope: 'task', value: 't-rec' }, operationId: 'op-1', executionEpoch: 1, seq: 5, terminalPhase: 'final', state: 'blocked', occurredAt: at(1) },
          ],
        },
      }],
      tasks: [{ taskId: { scope: 'task', value: 't-rec' }, state: 'blocked' }],
    }, [
      {
        key: 'k-final', interactionId: 'i-final', rawInput: '新结果',
        executionTaskId: 't-rec',
        executionStarted: { kind: 'execution.started', operationId: 'op-1', executionEpoch: 1, seq: 6, occurredAt: at(2) },
        executionTerminal: { kind: 'execution.terminal', operationId: 'op-1', executionEpoch: 1, seq: 8, terminalPhase: 'final', state: 'succeeded', occurredAt: at(2) },
      },
      {
        key: 'k-stale-provider', interactionId: 'i-stale-provider', rawInput: '旧收尾',
        executionTaskId: 't-rec',
        executionStarted: { kind: 'execution.started', operationId: 'op-1', executionEpoch: 1, seq: 6, occurredAt: at(2) },
        executionTerminal: { kind: 'execution.terminal', operationId: 'op-1', executionEpoch: 1, seq: 7, terminalPhase: 'provider', state: 'succeeded', occurredAt: at(2) },
      },
    ])
    const sameMsExecRow = sameMsFinal.turns.find(t => t.turnId === 'status:t-rec')?.localStatus?.find(r => r.phase === 'execution')
    assert.equal(sameMsExecRow?.terminalPhase, 'final')
    assert.equal(sameMsExecRow?.running, false)
    assert.equal(
      isTurnToolActivityFinished(sameMsFinal.turns.find(t => t.turnId === 'status:t-rec'), sameMsFinal.tasks[0]),
      true,
      'same-ms higher-seq final must win over stale provider terminal and finish activity',
    )

    // Older recovery receipt must not overwrite newer recovery receipt
    const twoRecoveries = submissionView({
      turns: [{
        turnId: 'status:t-rec', role: 'jenny', kind: 'status', taskId: { scope: 'task', value: 't-rec' },
        statusFacts: {
          state: 'blocked',
          events: [
            { kind: 'execution.terminal', taskId: { scope: 'task', value: 't-rec' }, operationId: 'op-1', executionEpoch: 1, seq: 5, terminalPhase: 'final', state: 'blocked', occurredAt: at(1) },
          ],
        },
      }],
      tasks: [{ taskId: { scope: 'task', value: 't-rec' }, state: 'blocked' }],
    }, [
      {
        key: 'k-rec-latest', interactionId: 'i-rec-latest', rawInput: '最新恢复',
        executionTaskId: 't-rec',
        executionStarted: { kind: 'execution.started', operationId: 'op-1', executionEpoch: 1, seq: 10, occurredAt: at(5) },
      },
      {
        key: 'k-rec-earlier', interactionId: 'i-rec-earlier', rawInput: '更早恢复',
        executionTaskId: 't-rec',
        executionStarted: { kind: 'execution.started', operationId: 'op-1', executionEpoch: 1, seq: 6, occurredAt: at(2) },
        executionTerminal: { kind: 'execution.terminal', operationId: 'op-1', executionEpoch: 1, seq: 7, terminalPhase: 'provider', state: 'succeeded', occurredAt: at(3) },
      },
    ])
    const newerRecoveryRow = twoRecoveries.turns.find(t => t.turnId === 'status:t-rec')?.localStatus?.find(r => r.phase === 'execution')
    assert.equal(newerRecoveryRow?.running, true)
    assert.equal(newerRecoveryRow?.startedAt, at(5))

    // Durable final terminal must prevent a stale cached start from spawning a running timer
    const durableFinalView = submissionView({
      turns: [{
        turnId: 'status:t-done', role: 'jenny', kind: 'status', taskId: { scope: 'task', value: 't-done' },
        statusFacts: {
          state: 'blocked',
          events: [
            { kind: 'execution.started', taskId: { scope: 'task', value: 't-done' }, operationId: 'op-done', executionEpoch: 1, seq: 1, occurredAt: at(1) },
            { kind: 'execution.terminal', taskId: { scope: 'task', value: 't-done' }, operationId: 'op-done', executionEpoch: 1, seq: 2, terminalPhase: 'final', state: 'blocked', occurredAt: at(2) },
          ],
        },
      }],
      tasks: [{ taskId: { scope: 'task', value: 't-done' }, state: 'blocked', updatedAt: at(2) }],
    }, {
      key: 'k-done', interactionId: 'i-done', rawInput: '完成',
      executionTaskId: 't-done',
      executionStarted: { kind: 'execution.started', operationId: 'op-done', executionEpoch: 1, seq: 1, occurredAt: at(1) },
    })
    assert.equal(
      Boolean(durableFinalView.turns.find(t => t.turnId === 'status:t-done')?.localStatus?.some(r => r.phase === 'execution' && r.running)),
      false,
      'durable final event must prevent stale cached start from rendering a running timer',
    )

    // Cross-operation same-millisecond tie: old final at seq 5 must never close newer child op at seq 1 in either receipt order
    for (const receipts of [
      [
        { key: 'k-child', interactionId: 'i-child', rawInput: '子任务', executionTaskId: 't-tie', executionStarted: { kind: 'execution.started', operationId: 'op-child', executionEpoch: 1, seq: 1, occurredAt: at(2) } },
        { key: 'k-old', interactionId: 'i-old', rawInput: '旧任务', executionTaskId: 't-tie', executionTerminal: { kind: 'execution.terminal', operationId: 'op-old', executionEpoch: 1, seq: 5, terminalPhase: 'final', state: 'blocked', occurredAt: at(2) } },
      ],
      [
        { key: 'k-old', interactionId: 'i-old', rawInput: '旧任务', executionTaskId: 't-tie', executionTerminal: { kind: 'execution.terminal', operationId: 'op-old', executionEpoch: 1, seq: 5, terminalPhase: 'final', state: 'blocked', occurredAt: at(2) } },
        { key: 'k-child', interactionId: 'i-child', rawInput: '子任务', executionTaskId: 't-tie', executionStarted: { kind: 'execution.started', operationId: 'op-child', executionEpoch: 1, seq: 1, occurredAt: at(2) } },
      ],
    ]) {
      const tieView = submissionView({
        turns: [{
          turnId: 'status:t-tie', role: 'jenny', kind: 'status', taskId: { scope: 'task', value: 't-tie' },
          statusFacts: { state: 'running', events: [{ kind: 'execution.started', taskId: { scope: 'task', value: 't-tie' }, operationId: 'op-child', executionEpoch: 1, seq: 1, occurredAt: at(2) }] },
        }],
        tasks: [{ taskId: { scope: 'task', value: 't-tie' }, state: 'running', operationId: { scope: 'operation', value: 'op-child' }, executionEpoch: 1 }],
      }, receipts)
      const tieExec = tieView.turns.find(t => t.turnId === 'status:t-tie')?.localStatus?.find(r => r.phase === 'execution')
      assert.equal(tieExec?.running, true, 'newer child operation must remain running across same-ms seq comparison in either receipt order')
    }

    // Cached final at seq 5 with no local start must not freeze durably resumed same-operation start at seq 6
    const cachedFinalDurableStart = submissionView({
      turns: [{
        turnId: 'status:t-cold', role: 'jenny', kind: 'status', taskId: { scope: 'task', value: 't-cold' },
        statusFacts: {
          state: 'running',
          events: [
            { kind: 'execution.terminal', taskId: { scope: 'task', value: 't-cold' }, operationId: 'op-cold', executionEpoch: 1, seq: 5, terminalPhase: 'final', state: 'blocked', occurredAt: at(1) },
            { kind: 'execution.started', taskId: { scope: 'task', value: 't-cold' }, operationId: 'op-cold', executionEpoch: 1, seq: 6, occurredAt: at(2) },
          ],
        },
      }],
      tasks: [{ taskId: { scope: 'task', value: 't-cold' }, state: 'running', operationId: { scope: 'operation', value: 'op-cold' }, executionEpoch: 1 }],
    }, {
      key: 'k-cold', interactionId: 'i-cold', rawInput: '恢复',
      executionTaskId: 't-cold',
      executionTerminal: { kind: 'execution.terminal', operationId: 'op-cold', executionEpoch: 1, seq: 5, terminalPhase: 'final', state: 'blocked', occurredAt: at(1) },
    })
    assert.equal(
      isTurnToolActivityFinished(cachedFinalDurableStart.turns.find(t => t.turnId === 'status:t-cold'), cachedFinalDurableStart.tasks[0]),
      false,
      'stale cached final must be ignored when durable same-op start has higher seq',
    )

    // Retained child stream with missing controlTaskId must land on parent task turn rather than spawning running clock on draft
    const childParentView = submissionView({
      turns: [
        { turnId: 'user:i-cp', role: 'user', kind: 'message', interactionId: 'i-cp', text: '任务' },
        { turnId: 'draft:i-cp', role: 'jenny', kind: 'draft', interactionId: 'i-cp', statusFacts: { state: 'confirmed', steps: [] } },
        {
          turnId: 'status:parent-cp', role: 'jenny', kind: 'status', taskId: { scope: 'task', value: 'parent-cp' },
          statusFacts: {
            state: 'blocked',
            events: [
              { kind: 'execution.started', taskId: { scope: 'task', value: 'parent-cp' }, operationId: 'op-p', executionEpoch: 1, seq: 1, occurredAt: at(1) },
              { kind: 'execution.terminal', taskId: { scope: 'task', value: 'parent-cp' }, operationId: 'op-p', executionEpoch: 1, seq: 2, terminalPhase: 'final', state: 'blocked', occurredAt: at(2) },
            ],
          },
        },
      ],
      tasks: [{ taskId: { scope: 'task', value: 'parent-cp' }, state: 'blocked', updatedAt: at(2) }],
    }, {
      key: 'k-cp', interactionId: 'i-cp', rawInput: '任务',
      parentTaskId: 'parent-cp',
      executionTaskId: 'child-cp',
      executionStarted: { kind: 'execution.started', operationId: 'op-p', executionEpoch: 1, seq: 1, occurredAt: at(1) },
    })
    assert.equal(
      Boolean(childParentView.turns.find(t => t.turnId === 'draft:i-cp')?.localStatus?.some(r => r.phase === 'execution' && r.running)),
      false,
      'child receipt must resolve parent task durability rather than appending a running timer on intake draft',
    )

    // Blocked local-status fallback must freeze clock AND finish tool activity consistently
    const blockedFallback = submissionView({
      turns: [{ turnId: 'user:i-bf', role: 'user', kind: 'message', interactionId: 'i-bf', text: '阻断' }],
      tasks: [{ taskId: { scope: 'task', value: 't-bf' }, state: 'blocked', updatedAt: at(1) }],
    }, {
      key: 'k-bf', interactionId: 'i-bf', rawInput: '阻断',
      executionTaskId: 't-bf',
      executionStarted: { kind: 'execution.started', operationId: 'op-bf', executionEpoch: 1, seq: 2, occurredAt: at(2) },
      executionTerminal: { kind: 'execution.terminal', operationId: 'op-bf', executionEpoch: 1, seq: 3, terminalPhase: 'provider', state: 'succeeded', occurredAt: at(3) },
    })
    const blockedFallbackTurn = blockedFallback.turns.find(t => t.turnId === 'local-status:k-bf')
    const blockedFallbackRow = blockedFallbackTurn?.localStatus?.find(r => r.phase === 'execution')
    assert.equal(blockedFallbackRow?.running, false)
    assert.equal(blockedFallbackRow?.terminalPhase, 'final')
    assert.equal(
      isTurnToolActivityFinished(blockedFallbackTurn, blockedFallback.tasks[0]),
      true,
      'frozen blocked local-status fallback must also report finished tool activity',
    )

    // Single cached final for old op vs durable start for current op at exact same timestamp keeps current op running
    const singleCachedOldFinalSameMs = submissionView({
      turns: [{
        turnId: 'status:t-cur', role: 'jenny', kind: 'status', taskId: { scope: 'task', value: 't-cur' },
        statusFacts: {
          state: 'running',
          events: [
            { kind: 'execution.started', taskId: { scope: 'task', value: 't-cur' }, operationId: 'current', executionEpoch: 1, seq: 1, occurredAt: at(2) },
          ],
        },
      }],
      tasks: [{
        taskId: { scope: 'task', value: 't-cur' },
        operationId: { scope: 'operation', value: 'current' },
        executionEpoch: 1,
        state: 'running',
      }],
    }, {
      key: 'k-cur-old', interactionId: 'i-cur-old', rawInput: '旧输入',
      executionTaskId: 't-cur',
      executionTerminal: { kind: 'execution.terminal', operationId: 'old', executionEpoch: 1, seq: 5, terminalPhase: 'final', state: 'blocked', occurredAt: at(2) },
    })
    assert.equal(
      singleCachedOldFinalSameMs.turns.find(t => t.turnId === 'status:t-cur')?.localStatus?.find(r => r.phase === 'execution')?.terminalPhase,
      undefined,
      'stale old final must not override nonterminal current task operation at exact same timestamp',
    )
    assert.equal(
      isTurnToolActivityFinished(singleCachedOldFinalSameMs.turns.find(t => t.turnId === 'status:t-cur'), singleCachedOldFinalSameMs.tasks[0]),
      false,
      'current running task operation must stay unfinished when old final shares timestamp',
    )

    // Epoch-1 durable start on public main-topic task row (without task.executionEpoch) must not erase newer epoch-2 cached final
    const epoch2FinalProtected = submissionView({
      turns: [{
        turnId: 'status:t-ep', role: 'jenny', kind: 'status', taskId: { scope: 'task', value: 't-ep' },
        statusFacts: {
          state: 'running',
          events: [
            { kind: 'execution.started', taskId: { scope: 'task', value: 't-ep' }, operationId: 'op-old', executionEpoch: 1, seq: 1, occurredAt: at(2) },
          ],
        },
      }],
      tasks: [{
        taskId: { scope: 'task', value: 't-ep' },
        operationId: { scope: 'operation', value: 'op-old' },
        state: 'running',
      }],
    }, {
      key: 'k-ep2', interactionId: 'i-ep2', rawInput: '重跑',
      executionTaskId: 't-ep',
      executionTerminal: { kind: 'execution.terminal', operationId: 'op-new', executionEpoch: 2, seq: 1, terminalPhase: 'final', state: 'blocked', occurredAt: at(2) },
    })
    assert.equal(
      epoch2FinalProtected.turns.find(t => t.turnId === 'status:t-ep')?.localStatus?.find(r => r.phase === 'execution')?.terminalPhase,
      'final',
      'epoch-1 durable start without task.executionEpoch must not erase epoch-2 cached final at same timestamp',
    )

    // Stale cached old start at same epoch & timestamp as current durable start must not freeze current op live clocks
    const sameMsStaleStartView = submissionView({
      turns: [{
        turnId: 'status:t-clk', role: 'jenny', kind: 'status', taskId: { scope: 'task', value: 't-clk' },
        statusFacts: {
          state: 'running',
          events: [
            { kind: 'execution.started', taskId: { scope: 'task', value: 't-clk' }, operationId: 'current', executionEpoch: 1, seq: 1, occurredAt: at(2) },
            { kind: 'provider.model', state: 'dispatched', taskId: { scope: 'task', value: 't-clk' }, operationId: 'current', executionEpoch: 1, requestId: 'req-cur', seq: 2, occurredAt: at(3) },
          ],
        },
      }],
      tasks: [{
        taskId: { scope: 'task', value: 't-clk' },
        operationId: { scope: 'operation', value: 'current' },
        state: 'running',
      }],
    }, {
      key: 'k-clk', interactionId: 'i-clk', rawInput: '旧输入',
      executionTaskId: 't-clk',
      executionStarted: { kind: 'execution.started', operationId: 'old', executionEpoch: 1, seq: 1, occurredAt: at(2) },
    })
    const clkTurn = sameMsStaleStartView.turns.find(t => t.turnId === 'status:t-clk')
    const clkRows = clkTurn?.localStatus ?? conversationStatus(clkTurn?.statusFacts)
    assert.equal(clkTurn?.localStatus, undefined, 'stale old start must not emit a freezing execution overlay over current op')
    assert.equal(clkRows.find(r => r.phase === 'total')?.running, true, 'old cached start at same ms must not freeze current total clock')
    assert.equal(clkRows.find(r => r.phase === 'model-wait')?.running, true, 'old cached start at same ms must not freeze current model-wait clock')

    // Exact replay of current execution.started alongside active durable model-wait must keep total & model-wait clocks running
    const sameOpReplayView = submissionView({
      turns: [{
        turnId: 'status:t-same-clk', role: 'jenny', kind: 'status', taskId: { scope: 'task', value: 't-same-clk' },
        statusFacts: {
          state: 'running',
          events: [
            { kind: 'execution.started', taskId: { scope: 'task', value: 't-same-clk' }, operationId: 'op-same', executionEpoch: 1, seq: 1, occurredAt: at(2) },
            { kind: 'provider.model', state: 'dispatched', taskId: { scope: 'task', value: 't-same-clk' }, operationId: 'op-same', executionEpoch: 1, requestId: 'req-same', seq: 2, occurredAt: at(3) },
          ],
        },
      }],
      tasks: [{
        taskId: { scope: 'task', value: 't-same-clk' },
        operationId: { scope: 'operation', value: 'op-same' },
        state: 'running',
      }],
    }, {
      key: 'k-same-clk', interactionId: 'i-same-clk', rawInput: '当前输入',
      executionTaskId: 't-same-clk',
      executionStarted: { kind: 'execution.started', operationId: 'op-same', executionEpoch: 1, seq: 1, occurredAt: at(2) },
    })
    const sameOpReplayTurn = sameOpReplayView.turns.find(t => t.turnId === 'status:t-same-clk')
    const sameClkRows = sameOpReplayTurn?.localStatus ?? []
    assert.equal(sameClkRows.find(r => r.phase === 'total')?.running, true, 'cached current execution.started must not freeze durable total clock')
    assert.equal(sameClkRows.find(r => r.phase === 'model-wait')?.running, true, 'cached current execution.started must not freeze durable model-wait clock')
    const sameOpDetail = renderTurnProgressDetail(sameOpReplayTurn, { task: sameOpReplayView.tasks[0] })
    const detailItems = find(sameOpDetail.content, 'progress-step-list')?.children ?? []
    assert.equal(detailItems.find(node => node.dataset.phase === 'total')?.dataset.running, 'true', 'progress drawer must preserve durable total running clock')
    assert.equal(detailItems.find(node => node.dataset.phase === 'model-wait')?.dataset.running, 'true', 'progress drawer must preserve durable model-wait running clock')
    sameOpDetail.dispose()

    let nowMs = Date.parse(at(10))
    let tickFn
    let cancelled = 0
    const liveDetail = renderTurnProgressDetail(sameOpReplayTurn, {
      task: sameOpReplayView.tasks[0],
      now: () => nowMs,
      schedule: (fn) => { tickFn = fn; return 77 },
      cancel: () => { cancelled++ },
    })
    assert.ok(tickFn, 'open progress drawer with running rows must schedule live clock')
    const timerNode = (phase) => find(liveDetail.content, 'progress-step-list').children.find(node => node.dataset.phase === phase).children[1]
    assert.equal(timerNode('total').textContent, '8 秒')
    assert.equal(timerNode('model-wait').textContent, '7 秒')
    nowMs += 2000
    tickFn()
    assert.equal(timerNode('total').textContent, '10 秒')
    assert.equal(timerNode('model-wait').textContent, '9 秒')
    liveDetail.dispose()
    assert.ok(cancelled >= 1, 'disposing progress drawer must cancel scheduled live clock')

    // Multi-receipt clock preservation and live provider.output status computation must hold regardless of receipt order
    const ordResults = []
    for (const receipts of [
      [
        {
          key: 'k-ord-old', interactionId: 'i-ord-old', rawInput: '旧收据',
          executionTaskId: 't-ord',
          executionTerminal: { kind: 'execution.terminal', operationId: 'op-old', executionEpoch: 1, seq: 5, terminalPhase: 'final', state: 'blocked', occurredAt: at(1) },
        },
        {
          key: 'k-ord-new', interactionId: 'i-ord-new', rawInput: '新恢复',
          executionTaskId: 't-ord',
          executionStarted: { kind: 'execution.started', operationId: 'op-new', executionEpoch: 2, seq: 1, occurredAt: at(2) },
          outputEvents: [{ kind: 'provider.output', eventId: 'ord-out', taskId: { scope: 'task', value: 't-ord' }, operationId: 'op-new', executionEpoch: 2, requestId: 'req-ord', seq: 3, occurredAt: at(6), summary: '实时片段' }],
        },
      ],
      [
        {
          key: 'k-ord-new', interactionId: 'i-ord-new', rawInput: '新恢复',
          executionTaskId: 't-ord',
          executionStarted: { kind: 'execution.started', operationId: 'op-new', executionEpoch: 2, seq: 1, occurredAt: at(2) },
          outputEvents: [{ kind: 'provider.output', eventId: 'ord-out', taskId: { scope: 'task', value: 't-ord' }, operationId: 'op-new', executionEpoch: 2, requestId: 'req-ord', seq: 3, occurredAt: at(6), summary: '实时片段' }],
        },
        {
          key: 'k-ord-old', interactionId: 'i-ord-old', rawInput: '旧收据',
          executionTaskId: 't-ord',
          executionTerminal: { kind: 'execution.terminal', operationId: 'op-old', executionEpoch: 1, seq: 5, terminalPhase: 'final', state: 'blocked', occurredAt: at(1) },
        },
      ],
    ]) {
      const ordView = submissionView({
        turns: [{
          turnId: 'status:t-ord', role: 'jenny', kind: 'status', taskId: { scope: 'task', value: 't-ord' },
          statusFacts: {
            state: 'running',
            events: [
              { kind: 'execution.started', taskId: { scope: 'task', value: 't-ord' }, operationId: 'op-new', executionEpoch: 2, seq: 1, occurredAt: at(2) },
              { kind: 'provider.model', state: 'dispatched', taskId: { scope: 'task', value: 't-ord' }, operationId: 'op-new', executionEpoch: 2, requestId: 'req-ord', seq: 2, occurredAt: at(3) },
            ],
          },
        }],
        tasks: [{ taskId: { scope: 'task', value: 't-ord' }, operationId: { scope: 'operation', value: 'op-new' }, executionEpoch: 2, state: 'running' }],
      }, receipts)
      const ordRows = ordView.turns.find(t => t.turnId === 'status:t-ord')?.localStatus ?? []
      assert.equal(ordRows.find(r => r.phase === 'total')?.running, true, 'earlier final receipt must not leave total clock frozen when newer start wins')
      assert.equal(ordRows.find(r => r.phase === 'model-wait')?.running, false, 'live provider.output on newer receipt must close model-wait regardless of receipt order')
      assert.equal(ordRows.find(r => r.phase === 'model-wait')?.endedAt, at(6))
      ordResults.push(ordRows.map(r => ({ key: r.key, running: r.running, endedAt: r.endedAt })))
    }
    assert.deepEqual(ordResults[0], ordResults[1])

    // Exact reviewer case: newer receipt carries only epoch-2 provider.output while durable projection still holds epoch-1 events
    const epoch2OutputOnlyResults = []
    for (const receipts of [
      [
        {
          key: 'k-ep1', interactionId: 'i-ep1', rawInput: '旧收据',
          executionTaskId: 't-ep2out',
          executionStarted: { kind: 'execution.started', operationId: 'op-1', executionEpoch: 1, seq: 1, occurredAt: at(2) },
          executionTerminal: { kind: 'execution.terminal', operationId: 'op-1', executionEpoch: 1, seq: 5, terminalPhase: 'final', state: 'blocked', occurredAt: at(4) },
        },
        {
          key: 'k-ep2', interactionId: 'i-ep2', rawInput: '新输出先到',
          executionTaskId: 't-ep2out',
          outputEvents: [{ kind: 'provider.output', eventId: 'ep2-out', taskId: { scope: 'task', value: 't-ep2out' }, operationId: 'op-2', executionEpoch: 2, requestId: 'req-2', seq: 1, occurredAt: at(6), summary: 'epoch2' }],
        },
      ],
      [
        {
          key: 'k-ep2', interactionId: 'i-ep2', rawInput: '新输出先到',
          executionTaskId: 't-ep2out',
          outputEvents: [{ kind: 'provider.output', eventId: 'ep2-out', taskId: { scope: 'task', value: 't-ep2out' }, operationId: 'op-2', executionEpoch: 2, requestId: 'req-2', seq: 1, occurredAt: at(6), summary: 'epoch2' }],
        },
        {
          key: 'k-ep1', interactionId: 'i-ep1', rawInput: '旧收据',
          executionTaskId: 't-ep2out',
          executionStarted: { kind: 'execution.started', operationId: 'op-1', executionEpoch: 1, seq: 1, occurredAt: at(2) },
          executionTerminal: { kind: 'execution.terminal', operationId: 'op-1', executionEpoch: 1, seq: 5, terminalPhase: 'final', state: 'blocked', occurredAt: at(4) },
        },
      ],
    ]) {
      const epView = submissionView({
        turns: [{
          turnId: 'status:t-ep2out', role: 'jenny', kind: 'status', taskId: { scope: 'task', value: 't-ep2out' },
          statusFacts: {
            state: 'running',
            events: [
              { kind: 'execution.started', taskId: { scope: 'task', value: 't-ep2out' }, operationId: 'op-1', executionEpoch: 1, seq: 1, occurredAt: at(2) },
              { kind: 'provider.model', state: 'dispatched', taskId: { scope: 'task', value: 't-ep2out' }, operationId: 'op-1', executionEpoch: 1, requestId: 'req-1', seq: 2, occurredAt: at(3) },
            ],
          },
        }],
        tasks: [{ taskId: { scope: 'task', value: 't-ep2out' }, operationId: { scope: 'operation', value: 'op-2' }, executionEpoch: 2, state: 'running' }],
      }, receipts)
      const rows = epView.turns.find(t => t.turnId === 'status:t-ep2out')?.localStatus ?? []
      assert.equal(rows.some(r => r.phase === 'execution' && r.terminalPhase === 'final'), false, 'stale epoch-1 final row must be invalidated once epoch-2 output merges')
      assert.equal(rows.find(r => r.phase === 'total')?.running, true)
      epoch2OutputOnlyResults.push(rows.map(r => ({ key: r.key, running: r.running, endedAt: r.endedAt })))
    }
    assert.deepEqual(epoch2OutputOnlyResults[0], epoch2OutputOnlyResults[1])
  } finally { globalThis.document = previousDocument }
})

test('refreshMainTopic closes stale provisional stream when authoritative sourceInteractionId task arrives in running or terminal state', async () => {
  const entrySource = readFileSync(new URL('../../docs/ui/entry.js', import.meta.url), 'utf8')
  const refreshStart = entrySource.indexOf('async function refreshMainTopic(')
  const refreshEnd = entrySource.indexOf('\nlet latestRuntimeStatus = null', refreshStart)
  const observeStart = entrySource.indexOf('function observeAttemptExecution(')
  const observeEnd = entrySource.indexOf('\nfunction value(', observeStart)
  const mergeStart = entrySource.indexOf('const factOpKey =')
  const mergeEnd = entrySource.indexOf('\n/**\n * Continue an accepted task', mergeStart)
  const refreshSource = entrySource.slice(refreshStart, refreshEnd)
  const observeSource = entrySource.slice(observeStart, observeEnd)
  const mergeSource = entrySource.slice(mergeStart, mergeEnd)

  for (const state of ['running', 'succeeded']) {
    const subscriptions = new Map()
    const closes = []
    const attempt = {
      key: 'k-switch',
      interactionId: 'i-switch',
      rawInput: '检查',
      confirmation: { taskRef: 'provisional' },
      startedAt: at(0),
      toolEvents: [],
      outputEvents: [],
    }
    const taskRef = (value) => ({ scope: 'task', value })
    const projection = {
      tasks: [
        { taskId: taskRef('provisional'), state: 'running', updatedAt: at(1) },
        { taskId: taskRef('authoritative'), sourceInteractionId: 'i-switch', state, updatedAt: at(2) },
      ],
      turns: [
        { turnId: 'status:authoritative', taskId: taskRef('authoritative'), role: 'jenny', kind: 'status', statusFacts: { state, events: [] } },
      ],
    }
    let painted = []
    const ctx = vm.createContext({
      attempt,
      pageLeaving: false,
      conversationScope: {},
      mainTopicUsageForce: false,
      mainTopicRefreshing: null,
      latestMainTopic: { tasks: projection.tasks.slice(0, 1) },
      dispatchTracking: { sync() {} },
      api: { readMainTopic: async () => projection, inspectExplicitInteraction: async () => ({ state: 'confirmed', steps: [] }) },
      window: { history: { replaceState() {} }, location: { href: 'http://localhost/' } },
      submissionAttempts: [attempt],
      executionStepStops: new Map(),
      explicitStepStops: new Map(),
      workspaceShell: { update: () => ({ available: true }) },
      template: { hosts: { composer: {} } },
      mainTopicHost: { replaceChildren() {}, append() {} },
      mainTopicReadSeq: 0,
      mainTopicUsage: { refresh() {}, clear() {} },
      mainTopicReadFailures: 0,
      mainTopicRefreshQueued: false,
      intakeFinished: new Set(['confirmed']),
      canContinueSubmission: () => false,
      draftReviewFromSnapshot: () => undefined,
      pendingDrafts: new Map(),
      taskIdValue: (value) => value?.value ?? value,
      syncComposerIdentity() {},
      refreshEntryDecision() {},
      mainTopicUsageScope() {},
      scheduleMainTopicPoll() {},
      paintSubmission: () => { painted = submissionView(projection, attempt).turns },
      isTerminalStaleForTarget,
      startSupersedesDurableTerminal,
      subscribeTaskStepStream(taskId, callback) {
        const stop = () => closes.push(taskId)
        subscriptions.set(taskId, callback)
        return stop
      },
    })
    vm.runInContext(`${refreshSource}\n${mergeSource}\n${observeSource}`, ctx)
    vm.runInContext("observeAttemptExecution(attempt, { taskId: 'provisional' }, { provisional: true })", ctx)
    const staleStream = subscriptions.get('provisional')
    staleStream({ kind: 'execution.started', taskId: taskRef('provisional'), operationId: 'op-old', seq: 1, occurredAt: at(1) })
    await vm.runInContext('refreshMainTopic()', ctx)
    assert.equal(closes.includes('provisional'), true, `old provisional stream must close when authoritative task arrives (${state})`)
    staleStream({ kind: 'provider.output', taskId: taskRef('provisional'), operationId: 'op-old', seq: 2, summary: 'STALE_PROSE' })
    assert.equal(attempt.executionTaskId, 'authoritative', `late event on closed provisional stream must not overwrite authoritative task (${state})`)
    const authEvents = painted.find(t => t.turnId === 'status:authoritative')?.statusFacts?.events ?? []
    assert.equal(authEvents.some(e => e.summary === 'STALE_PROSE'), false)
  }

  // Cold open without saved receipt must still open an active SSE observer when intake settled via durable draft
  {
    const subscriptions = new Map()
    const submissionAttempts = []
    let inspectedExplicit = 0
    const taskRef = (value) => ({ scope: 'task', value })
    const projection = {
      tasks: [{ taskId: taskRef('t-cold'), controlTaskId: taskRef('c-cold'), sourceInteractionId: 'i-cold', state: 'running', updatedAt: at(2) }],
      turns: [
        { turnId: 'user:i-cold', interactionId: 'i-cold', role: 'user', kind: 'message', text: '运行中' },
        { turnId: 'draft:i-cold', interactionId: 'i-cold', role: 'jenny', kind: 'draft', taskId: taskRef('t-cold') },
        { turnId: 'status:t-cold', taskId: taskRef('t-cold'), role: 'jenny', kind: 'status', statusFacts: { state: 'running', events: [] } },
      ],
    }
    let painted = []
    const ctx = vm.createContext({
      pageLeaving: false,
      conversationScope: {},
      mainTopicUsageForce: false,
      mainTopicRefreshing: null,
      latestMainTopic: null,
      dispatchTracking: { sync() {} },
      api: {
        readMainTopic: async () => projection,
        inspectExplicitInteraction: async () => { inspectedExplicit++; return { state: 'confirmed', steps: [] } },
      },
      window: { history: { state: {}, replaceState() {} }, location: { href: 'http://localhost/' } },
      submissionAttempts,
      attemptRecord: (rawInput, submission, key) => {
        const record = { key, rawInput, rawDraft: rawInput, startedAt: at(0), submission, steps: [], running: true, submitting: false }
        submissionAttempts.push(record)
        return record
      },
      executionStepStops: new Map(),
      explicitStepStops: new Map(),
      workspaceShell: { update: () => ({ available: true }) },
      template: { hosts: { composer: {} } },
      mainTopicHost: { replaceChildren() {}, append() {} },
      mainTopicReadSeq: 0,
      mainTopicUsage: { refresh() {}, clear() {} },
      mainTopicReadFailures: 0,
      mainTopicRefreshQueued: false,
      intakeFinished: new Set(['confirmed']),
      canContinueSubmission: () => false,
      draftReviewFromSnapshot: () => undefined,
      pendingDrafts: new Map(),
      taskIdValue: (value) => value?.value ?? value,
      syncComposerIdentity() {},
      refreshEntryDecision() {},
      mainTopicUsageScope() {},
      scheduleMainTopicPoll() {},
      paintSubmission: () => { painted = submissionView(projection, submissionAttempts).turns },
      isTerminalStaleForTarget,
      startSupersedesDurableTerminal,
      subscribeTaskStepStream(taskId, callback) {
        subscriptions.set(taskId, callback)
        return () => {}
      },
    })
    vm.runInContext(`${refreshSource}\n${mergeSource}\n${observeSource}`, ctx)
    await vm.runInContext('refreshMainTopic()', ctx)
    assert.equal(subscriptions.has('c-cold'), true, 'cold open with settled draft must open SSE stream for active task')
    assert.equal(inspectedExplicit, 0, 'synthetic task observer must not poll explicit interaction endpoint')
    subscriptions.get('c-cold')({ kind: 'provider.output', taskId: taskRef('c-cold'), operationId: 'op-cold', seq: 1, summary: '冷启动实时流' })
    const statusEvents = painted.find(t => t.turnId === 'status:t-cold')?.statusFacts?.events ?? []
    assert.equal(statusEvents.some(e => e.summary === '冷启动实时流'), true)

    // After durable settlement and round removal, observer must be cleaned up without resurrecting ghost local-status cards
    projection.tasks[0].state = 'succeeded'
    await vm.runInContext('refreshMainTopic()', ctx)
    assert.equal(submissionAttempts.length, 0, 'settled synthetic observer must be cleared from submissionAttempts')
    projection.tasks = []
    projection.turns = []
    await vm.runInContext('refreshMainTopic()', ctx)
    assert.equal(painted.length, 0, 'removed round must never come back as a ghost local-status card')

    // Direct submissionView must also ignore settled, blocked (without fresh start), or missing synthetic observers before applying overlays
    for (const staleTasks of [
      [{ taskId: taskRef('t-cold'), state: 'succeeded' }],
      [{ taskId: taskRef('t-cold'), state: 'blocked' }],
      [],
    ]) {
      const targetTurn = staleTasks[0]?.state === 'blocked'
        ? { turnId: 'error:t-cold', taskId: taskRef('t-cold'), role: 'jenny', kind: 'error', statusFacts: { state: 'blocked', events: [{ kind: 'execution.terminal', operationId: 'op-cold', executionEpoch: 1, terminalPhase: 'final', seq: 2, taskId: taskRef('t-cold'), state: 'blocked' }] } }
        : { turnId: 'result:t-cold', taskId: taskRef('t-cold'), role: 'jenny', kind: 'result', statusFacts: { state: 'succeeded', events: [] } }
      const guarded = submissionView({ tasks: staleTasks, turns: [targetTurn] }, [{
        key: 'syn', interactionId: 'i-cold', syntheticRecovery: true,
        parentTaskId: 't-cold', executionTaskId: 't-cold', landing: { taskId: 't-cold' },
        outputEvents: [{ kind: 'provider.output', eventId: 'stale-out', taskId: taskRef('t-cold'), operationId: 'op-cold', seq: 9, summary: 'STALE_CACHED' }],
      }])
      const leaked = (guarded.turns[0]?.statusFacts?.events ?? []).some(e => e.eventId === 'stale-out')
      assert.equal(leaked, false, 'settled, blocked, or missing synthetic observer must not inject cached output')
    }
  }

  // Open progress drawer syncs across status->result turnId changes and keeps expanded tool output open
  {
    const previousDocument = globalThis.document
    globalThis.document = { createElement: tag => new Node(tag) }
    try {
      const detailStart = entrySource.indexOf('let activeProgressDetail = null')
      const detailEnd = entrySource.indexOf('\nfunction paintSubmission(', detailStart)
      const openStart = entrySource.indexOf('function progressDetailSignature(')
      const openEnd = entrySource.indexOf('\n/**\n * Move a confirmed new-task', openStart)
      const detailSource = entrySource.slice(detailStart, detailEnd)
      const openSource = entrySource.slice(openStart, openEnd)
      const intervals = new Map()
      let nextIntervalId = 1
      let nowMs = Date.parse(at(10))
      let modalContent
      const ctx = vm.createContext({
        renderTurnProgressDetail,
        element: (tag, text, className) => {
          const n = new Node(tag)
          if (className) n.className = className
          if (text !== undefined) n.textContent = text
          return n
        },
        api: { readToolOutput: async () => 'FULL_BASH_OUTPUT_LINE' },
        taskDashboardHref: (id) => `#${id}`,
        openTechnicalDetail: ({ content, onClose }) => { modalContent = { content, onClose } },
        mainTopicHost: { querySelector: () => null },
        CSS: { escape: value => value },
      })
      vm.runInContext(`${detailSource}\n${openSource}`, ctx)
      const toolEvents = [
        { kind: 'provider.tool', toolId: 'bash', callId: 'call-b1', seq: 1, taskId: { scope: 'task', value: 't-open' }, operationId: 'op-1', executionEpoch: 1, turnId: 'turn-1', requestId: 'req-1', arguments: { command: 'ls' } },
        { kind: 'provider.tool-result', toolId: 'bash', callId: 'call-b1', seq: 2, taskId: { scope: 'task', value: 't-open' }, operationId: 'op-1', executionEpoch: 1, turnId: 'turn-1', requestId: 'req-1', status: 'succeeded', outputRef: 'asset-b1', outputDigest: 'digest-b1' },
      ]
      const runningTurn = {
        turnId: 'status:t-open', role: 'jenny', kind: 'status', taskId: { scope: 'task', value: 't-open' },
        toolEvents,
        statusFacts: {
          state: 'running',
          events: [
            { kind: 'execution.started', taskId: { scope: 'task', value: 't-open' }, operationId: 'op-1', seq: 1, occurredAt: at(2) },
            { kind: 'provider.model', state: 'dispatched', taskId: { scope: 'task', value: 't-open' }, operationId: 'op-1', requestId: 'req-1', seq: 2, occurredAt: at(3) },
          ],
        },
      }
      ctx.openMainTopicProgressDetail(
        new Node('button'),
        runningTurn,
        { tasks: [{ taskId: { scope: 'task', value: 't-open' }, state: 'running' }] },
        {
          now: () => nowMs,
          schedule: (fn) => { const id = nextIntervalId++; intervals.set(id, fn); return id },
          cancel: (id) => { intervals.delete(id) },
        },
      )
      assert.equal(intervals.size, 1)
      await find(modalContent.content, 'tool-read-output').listeners.click()
      const resultDisclosure = find(modalContent.content, 'tool-result-detail')
      assert.equal(find(resultDisclosure, 'detail-disclosure-dialog').open, true, 'tool result dialog must open on click')
      assert.equal(find(modalContent.content, 'tool-output').hidden, false)
      assert.equal(find(modalContent.content, 'tool-output').textContent, 'FULL_BASH_OUTPUT_LINE')

      const settledTurn = {
        turnId: 'result:t-open', role: 'jenny', kind: 'result', taskId: { scope: 'task', value: 't-open' },
        toolEvents,
        statusFacts: {
          state: 'succeeded',
          events: [
            { kind: 'execution.started', taskId: { scope: 'task', value: 't-open' }, operationId: 'op-1', seq: 1, occurredAt: at(2) },
            { kind: 'provider.model', state: 'dispatched', taskId: { scope: 'task', value: 't-open' }, operationId: 'op-1', requestId: 'req-1', seq: 2, occurredAt: at(3) },
            { kind: 'provider.output', taskId: { scope: 'task', value: 't-open' }, operationId: 'op-1', requestId: 'req-1', seq: 3, occurredAt: at(10), summary: '完成' },
            { kind: 'execution.terminal', terminalPhase: 'final', state: 'succeeded', taskId: { scope: 'task', value: 't-open' }, operationId: 'op-1', seq: 4, occurredAt: at(11) },
          ],
        },
      }
      const diagnosticTurn = {
        turnId: 'detail-read-error:t-open', role: 'jenny', kind: 'error', detailReadError: true,
        taskId: { scope: 'task', value: 't-open' }, text: '诊断读取错误',
      }
      nowMs = Date.parse(at(12))
      ctx.__settledTurn = settledTurn
      ctx.__diagnosticTurn = diagnosticTurn
      vm.runInContext("activeProgressDetail.sync({ turns: [__settledTurn, __diagnosticTurn] }, { tasks: [{ taskId: { scope: 'task', value: 't-open' }, state: 'succeeded' }] })", ctx)
      assert.equal(intervals.size, 0, 'settled result turn transition must cancel open drawer interval immediately')
      const settledText = nodeText(modalContent.content)
      assert.match(settledText, /等待模型响应[\s\S]*7 秒/)
      assert.doesNotMatch(settledText, /尚无实际步骤/)
      assert.equal(find(find(modalContent.content, 'tool-result-detail'), 'detail-disclosure-dialog').open, true, 'open tool result dialog must remain open across settlement')
      assert.equal(find(modalContent.content, 'tool-output').hidden, false, 'already expanded tool output must stay visible across drawer updates')
      assert.equal(find(modalContent.content, 'tool-output').textContent, 'FULL_BASH_OUTPUT_LINE')
      modalContent.onClose()

      // Drawer opened from local-status:* must also transition cleanly when durable reply arrives
      ctx.submissionAttempts = [{ key: 'k-local', interactionId: 'i-local', startedAt: at(1) }]
      const localView = submissionView({ turns: [] }, ctx.submissionAttempts)
      const localTurn = localView.turns.find(t => t.turnId === 'local-status:k-local')
      ctx.openMainTopicProgressDetail(
        new Node('button'),
        localTurn,
        { tasks: [] },
        { now: () => nowMs, schedule: (fn) => { const id = nextIntervalId++; intervals.set(id, fn); return id }, cancel: (id) => { intervals.delete(id) } },
      )
      ctx.__durableReplyTurn = {
        turnId: 'result:i-local', interactionId: 'i-local', role: 'jenny', kind: 'result',
        statusFacts: {
          state: 'succeeded',
          events: [
            { kind: 'provider.model', state: 'dispatched', operationId: 'op-l', requestId: 'req-l', seq: 1, occurredAt: at(3) },
            { kind: 'provider.output', operationId: 'op-l', requestId: 'req-l', seq: 2, occurredAt: at(8), summary: '完成' },
          ],
        },
      }
      vm.runInContext("activeProgressDetail.sync({ turns: [__durableReplyTurn] }, { tasks: [] })", ctx)
      assert.match(nodeText(modalContent.content), /等待模型响应[\s\S]*5 秒/)
      assert.equal(intervals.size, 0)
      modalContent.onClose()

      // Drawer opened from local-status:* carrying control child transitions to durable parent result turn AND keeps facts dialog connected across pending->succeeded card rebuild
      const parentTask = { taskId: { scope: 'task', value: 'visible-parent' }, controlTaskId: { scope: 'task', value: 'control-child' }, state: 'running' }
      ctx.submissionAttempts = [{ key: 'k-child', interactionId: 'i-child', parentTaskId: 'visible-parent', executionTaskId: 'control-child', startedAt: at(1), toolEvents: [toolEvents[0]] }]
      const childView = submissionView({ tasks: [parentTask], turns: [] }, ctx.submissionAttempts)
      const childTurn = childView.turns.find(t => t.turnId === 'local-status:k-child')
      const origShowModal = Node.prototype.showModal
      Node.prototype.showModal = function showModalStrict() {
        let cur = this
        while (cur?.parent) cur = cur.parent
        if (cur !== modalContent?.content) throw new Error('InvalidStateError: dialog not connected')
        this.open = true
      }
      try {
        ctx.openMainTopicProgressDetail(
          new Node('button'),
          childTurn,
          { tasks: [parentTask] },
          { now: () => nowMs, schedule: (fn) => { const id = nextIntervalId++; intervals.set(id, fn); return id }, cancel: (id) => { intervals.delete(id) } },
        )
        const originalToolBody = find(modalContent.content, 'tool-body')
        await find(find(modalContent.content, 'tool-facts'), 'detail-disclosure-trigger').listeners.click()
        assert.equal(find(find(modalContent.content, 'tool-facts'), 'detail-disclosure-dialog').open, true)
        ctx.__parentResultTurn = {
          turnId: 'result:visible-parent', taskId: { scope: 'task', value: 'visible-parent' }, role: 'jenny', kind: 'result',
          toolEvents,
          statusFacts: {
            state: 'succeeded',
            events: [
              { kind: 'provider.model', state: 'dispatched', operationId: 'op-p', requestId: 'req-p', seq: 1, occurredAt: at(3) },
              { kind: 'provider.output', operationId: 'op-p', requestId: 'req-p', seq: 2, occurredAt: at(9), summary: '父任务完成' },
            ],
          },
        }
        ctx.submissionAttempts = []
        vm.runInContext("activeProgressDetail.sync({ turns: [__parentResultTurn] }, { tasks: [{ taskId: { scope: 'task', value: 'visible-parent' }, state: 'succeeded' }] })", ctx)
        assert.equal(find(modalContent.content, 'tool-body'), originalToolBody, 'toolBody must update in place without detaching open dialogs')
        assert.equal(find(find(modalContent.content, 'tool-facts'), 'detail-disclosure-dialog').open, true, 'open facts dialog must stay open without throwing on rebuild')
        assert.match(nodeText(modalContent.content), /等待模型响应[\s\S]*6 秒/)
        assert.equal(intervals.size, 0)
        modalContent.onClose()
      } finally {
        Node.prototype.showModal = origShowModal
      }
    } finally { globalThis.document = previousDocument }
  }
})

test('failed matching turn settles both explicitToolActivityFinished and isTurnToolActivityFinished', () => {
  const failedTurn = {
    turnId: 'explicit-status:i-fail',
    interactionId: 'i-fail',
    role: 'jenny',
    kind: 'status',
    statusFacts: {
      state: 'matching',
      steps: [],
      error: { code: 'explicit-brain.interpret-failed', message: 'provider timed out' },
    },
  }
  assert.equal(explicitToolActivityFinished(failedTurn), true)
  assert.equal(isTurnToolActivityFinished(failedTurn), true)
})

test('explicit manager lifecycle tool steps map cleanly to semantic rows and internal events', () => {
  const managerSteps = [
    step('tool.finished', 1, 'm1', 'c1', {
      kind: 'diagnose-task', status: 'succeeded',
      detail: { kind: 'task-result', title: '评估目录结构', taskState: 'blocked', managerAction: 'diagnose' },
    }),
    step('tool.finished', 2, 'm1', 'c2', {
      kind: 'resolve-blocker', status: 'succeeded',
      detail: { kind: 'task-result', title: '评估目录结构', taskState: 'stopped', resolved: true, managerAction: 'resolve-blocker' },
    }),
    step('tool.finished', 3, 'm1', 'c3', {
      kind: 'close-task', status: 'succeeded',
      detail: { kind: 'task-result', title: '评估目录结构', taskState: 'succeeded', closedOutcome: 'succeeded', managerAction: 'close' },
    }),
    step('tool.finished', 4, 'm1', 'c4', {
      kind: 'remove-task', status: 'succeeded',
      detail: { kind: 'task-result', title: '评估目录结构', managerAction: 'remove' },
    }),
  ]
  const rows = explicitToolRows(managerSteps, true)
  assert.deepEqual(rows.map(row => row.label), ['诊断任务阻塞', '解除任务阻塞', '关闭任务', '移除任务'])
  assert.match(rows[1].explanation, /已解除阻塞/)
  assert.match(rows[2].explanation, /关闭状态：任务已完成/)
  const events = explicitStepsWithToolEvents(managerSteps, 'interaction-mgr')
  assert.deepEqual(events.map(event => event.toolId), [
    'humanagent.internal.diagnose-task',
    'humanagent.internal.resolve-blocker',
    'humanagent.internal.close-task',
    'humanagent.internal.remove-task',
  ])
})
