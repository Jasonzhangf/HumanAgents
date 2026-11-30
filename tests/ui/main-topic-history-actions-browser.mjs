import assert from 'node:assert/strict'
import { createServer } from 'node:http'
import { readFile } from 'node:fs/promises'
import { resolve, extname } from 'node:path'

const root = resolve(import.meta.dirname, '../../docs/ui')
const server = createServer(async (req, res) => {
  const path = new URL(req.url, 'http://localhost').pathname
  if (path === '/') {
    res.setHeader('content-type', 'text/html; charset=utf-8')
    res.end('<html><head><link rel="stylesheet" href="/main-topic.css"></head><body><div id="host"></div></body></html>')
    return
  }
  const file = resolve(root, `.${path}`)
  if (!file.startsWith(`${root}/`)) { res.writeHead(403).end(); return }
  try {
    const body = await readFile(file)
    const contentType = extname(file) === '.js'
      ? 'text/javascript'
      : extname(file) === '.html'
        ? 'text/html; charset=utf-8'
        : 'text/css'
    res.setHeader('content-type', contentType)
    res.end(body)
  } catch { res.writeHead(404).end() }
})

await new Promise((done) => server.listen(0, '127.0.0.1', done))
const port = server.address().port
const playwright = await import('/opt/homebrew/lib/node_modules/playwright/index.js')
const { chromium } = playwright.default ?? playwright
let browser
try {
  browser = await chromium.launch({ headless: true })
  const page = await browser.newPage({ viewport: { width: 1280, height: 900 } })
  const pageErrors = []
  page.on('pageerror', (error) => pageErrors.push(error.message))
  await page.goto(`http://127.0.0.1:${port}`)

  const result = await page.evaluate(async () => {
    const { renderMainTopic, disposeMainTopic } = await import('/main-topic.js')
    const { renderTurnProgressDetail } = await import('/turn-progress-detail.js')
    const host = document.querySelector('#host')
    const base = {
      surface: 'main-topic',
      projectKey: 'proj-browser',
      projectName: 'HumanAgent',
      workspaceCwd: '/tmp/proj',
      mode: 'rcc',
      agentName: 'Jenny',
      topicName: '主话题',
    }
    const taskId = { scope: 'task', value: 't-blocked' }
    const controlTaskId = { scope: 'task', value: 'child-blocked' }
    const operationId = { scope: 'operation', value: 'op-blocked' }
    const ev = (seq, kind, extra = {}) => ({
      eventId: `e-${seq}`,
      seq,
      occurredAt: new Date(Date.UTC(2026, 10, 27, 0, 0, seq)).toISOString(),
      taskId: controlTaskId,
      operationId: operationId.value,
      executionEpoch: extra.executionEpoch ?? 1,
      kind,
      summary: extra.summary || '',
      evidenceRefs: [],
      ...extra,
    })

    const blockedEvents = [
      ev(1, 'execution.started', { state: 'running' }),
      ev(2, 'provider.model', { state: 'dispatching', requestId: 'r1', turnId: 't1' }),
      ev(3, 'provider.tool', { callId: 'c1', toolId: 'bash', requestId: 'r1', turnId: 't1', arguments: { command: 'ls' } }),
      ev(4, 'provider.tool-result', { callId: 'c1', toolId: 'bash', requestId: 'r1', turnId: 't1', status: 'failed', error: { code: 'tool.result.failure', message: 'tool failed' } }),
      ev(5, 'provider.error', { requestId: 'r1', turnId: 't1', error: { code: 'http.429', message: 'rate limit' } }),
    ]
    const blockedTask = {
      taskId,
      controlTaskId,
      operationId,
      allowedActions: ['recover', 'stop'],
      title: '审计任务',
      state: 'blocked',
      stateLabel: '受阻',
      currentNode: '',
      currentStepLabel: '受阻',
      nextStep: '恢复继续或停止任务',
      output: '',
      updatedAt: '2026-11-27T00:00:05.000Z',
      error: { code: 'cold-execution.provider-settlement-unverified', message: '缺少收拢记录', nextAction: '恢复继续' },
      sourceInteractionId: 'i-active',
    }
    const removedCalls = []
    const actionCalls = []
    const blockedProjection = {
      ...base,
      agentName: 'Alex',
      tasks: [blockedTask],
      rounds: [
        { roundKey: 'interaction:i-1', interactionId: 'i-1', lane: 'history', removable: true, userText: '问题 1', summary: { text: '回答 1', source: 'answer-excerpt', sourceRef: 'reply:i-1' }, messageRefs: ['user:i-1', 'reply:i-1'] },
        { roundKey: 'interaction:i-2', interactionId: 'i-2', lane: 'history', removable: true, userText: '问题 2', summary: { text: '回答 2', source: 'answer-excerpt', sourceRef: 'reply:i-2' }, messageRefs: ['user:i-2', 'reply:i-2'] },
        { roundKey: 'interaction:i-active', interactionId: 'i-active', taskId, lane: 'active', removable: false, userText: '执行审计', messageRefs: ['user:i-active', 'error:t-blocked'] },
      ],
      turns: [
        { turnId: 'user:i-1', interactionId: 'i-1', role: 'user', kind: 'message', text: '问题 1' },
        { turnId: 'reply:i-1', interactionId: 'i-1', role: 'jenny', kind: 'message', text: '回答 1' },
        { turnId: 'user:i-2', interactionId: 'i-2', role: 'user', kind: 'message', text: '问题 2' },
        { turnId: 'reply:i-2', interactionId: 'i-2', role: 'jenny', kind: 'message', text: '回答 2' },
        { turnId: 'user:i-active', interactionId: 'i-active', role: 'user', kind: 'message', text: '执行审计' },
        {
          turnId: 'error:t-blocked',
          taskId,
          role: 'jenny',
          kind: 'error',
          text: '缺少收拢记录',
          toolEvents: blockedEvents.filter(e => e.kind === 'provider.tool' || e.kind === 'provider.tool-result'),
          statusFacts: { state: 'blocked', events: blockedEvents, waitingForUser: false, error: blockedTask.error },
        },
      ],
    }

    let detailTurn
    renderMainTopic(host, blockedProjection, {
      onOpenDetail: (_t, turn) => { detailTurn = turn },
      onRemoveHistory: async (payload) => { removedCalls.push(payload) },
      onTaskAction: async (action, task) => { actionCalls.push({ action, controlTaskId: task.controlTaskId?.value }) },
    })

    const hasClearBtn = Boolean(host.querySelector('[data-clear-main-topic-history="true"]'))
    const removeButtonsCount = host.querySelectorAll('[data-remove-round-key]').length
    const statusErrorEl = host.querySelector('.conversation-status-row[data-phase="error"] .conversation-status-error')
    const hasBlockedErrorOnMain = Boolean(statusErrorEl) && !statusErrorEl.textContent.includes('cold-execution.provider-settlement-unverified')
    const taskBarRoute = host.querySelector('.jenny-task-bar-route')?.textContent || ''
    const taskBarFollowsAlex = taskBarRoute.includes('Alex 交办 · 编排 Agent 执行') && !taskBarRoute.includes('Jenny 交办')
    const hasRecoverBtn = Boolean(host.querySelector('[data-task-action="recover"]'))
    const hasStopBtn = Boolean(host.querySelector('[data-task-action="stop"]'))
    const blockedToolErrorVisible = host.querySelectorAll('.tool-error').length === 1
      && host.querySelectorAll('.tool-card').length === 0

    host.querySelector('[data-remove-round-key="interaction:i-1"]').click()
    host.querySelector('[data-clear-main-topic-history="true"]').click()

    const blockedFeedbackMsg = '当前仍缺少安全结束记录，无法从断点接续；可先点“停止任务”再重新发起。'
    const blockedHandlersWithRefresh = {
      onOpenDetail: (_t, turn) => { detailTurn = turn },
      onRemoveHistory: async (payload) => { removedCalls.push(payload) },
      onTaskAction: async (action, task) => {
        actionCalls.push({ action, controlTaskId: task.controlTaskId?.value })
        renderMainTopic(host, blockedProjection, blockedHandlersWithRefresh)
        return { tone: 'danger', message: blockedFeedbackMsg }
      },
    }
    renderMainTopic(host, blockedProjection, blockedHandlersWithRefresh)
    host.querySelector('[data-task-action="recover"]').click()
    await new Promise(r => setTimeout(r, 15))
    const statusAfterRefreshEl = host.querySelector('.mt-task-action-status')
    const blockedFeedbackVisibleAfterRefresh = Boolean(
      statusAfterRefreshEl
      && !statusAfterRefreshEl.hidden
      && statusAfterRefreshEl.dataset.tone === 'danger'
      && statusAfterRefreshEl.textContent === blockedFeedbackMsg,
    )

    // Invalidate late pending recover feedback when actions disappear, turn moves to history, OR stream clears (turns: [])
    let finishLateRecover
    renderMainTopic(host, blockedProjection, {
      onOpenDetail: (_t, turn) => { detailTurn = turn },
      onRemoveHistory: async (payload) => { removedCalls.push(payload) },
      onTaskAction: () => new Promise((resolve) => { finishLateRecover = resolve }),
    })
    host.querySelector('[data-task-action="recover"]').click()
    renderMainTopic(host, {
      ...blockedProjection,
      tasks: [{ ...blockedTask, state: 'waiting', allowedActions: [] }],
    }, { onOpenDetail: () => {} })
    finishLateRecover({ tone: 'danger', message: 'stale recover error' })
    await new Promise(r => setTimeout(r, 15))
    renderMainTopic(host, blockedProjection, { onOpenDetail: () => {}, onTaskAction: async () => {} })
    const statusAfterEmptyActionsEl = host.querySelector('.mt-task-action-status')
    const staleEmptyActionsRecoverHidden = statusAfterEmptyActionsEl?.hidden === true
      && statusAfterEmptyActionsEl?.textContent === ''

    let finishRemovedTurnRecover
    renderMainTopic(host, blockedProjection, {
      onOpenDetail: () => {},
      onTaskAction: () => new Promise((resolve) => { finishRemovedTurnRecover = resolve }),
    })
    host.querySelector('[data-task-action="recover"]').click()
    renderMainTopic(host, {
      ...blockedProjection,
      rounds: blockedProjection.rounds.map((round) =>
        round.roundKey === 'interaction:i-active' ? { ...round, lane: 'history' } : round),
    }, { onOpenDetail: () => {} })
    finishRemovedTurnRecover({ tone: 'danger', message: 'stale history-removed recover error' })
    await new Promise(r => setTimeout(r, 15))
    renderMainTopic(host, blockedProjection, { onOpenDetail: () => {}, onTaskAction: async () => {} })
    const statusAfterHistoryRemovedEl = host.querySelector('.mt-task-action-status')
    const staleHistoryRemovedRecoverHidden = statusAfterHistoryRemovedEl?.hidden === true
      && statusAfterHistoryRemovedEl?.textContent === ''

    let finishEmptyStreamRecover
    renderMainTopic(host, blockedProjection, {
      onOpenDetail: () => {},
      onTaskAction: () => new Promise((resolve) => { finishEmptyStreamRecover = resolve }),
    })
    host.querySelector('[data-task-action="recover"]').click()
    renderMainTopic(host, {
      ...blockedProjection,
      turns: [],
    }, { onOpenDetail: () => {} })
    finishEmptyStreamRecover({ tone: 'danger', message: 'stale empty-stream recover error' })
    await new Promise(r => setTimeout(r, 15))
    renderMainTopic(host, blockedProjection, { onOpenDetail: () => {}, onTaskAction: async () => {} })
    const statusAfterEmptyStreamEl = host.querySelector('.mt-task-action-status')
    const staleEmptyStreamRecoverHidden = statusAfterEmptyStreamEl?.hidden === true
      && statusAfterEmptyStreamEl?.textContent === ''

    // Transition to recovered running state (epoch 2 model dispatched)
    const recoveredEvents = [
      ...blockedEvents,
      ev(6, 'execution.started', { executionEpoch: 2, state: 'running' }),
      ev(7, 'provider.model', { executionEpoch: 2, state: 'dispatched', requestId: 'r2', turnId: 't2' }),
    ]
    const recoveredTask = {
      ...blockedTask,
      state: 'running',
      stateLabel: '执行中',
      allowedActions: ['stop'],
      error: undefined,
    }
    renderMainTopic(host, {
      ...base,
      tasks: [recoveredTask],
      rounds: [
        { roundKey: 'interaction:i-active', interactionId: 'i-active', taskId, lane: 'active', removable: false, userText: '执行审计', messageRefs: ['user:i-active', 'status:t-blocked'] },
      ],
      turns: [
        { turnId: 'user:i-active', interactionId: 'i-active', role: 'user', kind: 'message', text: '执行审计' },
        {
          turnId: 'status:t-blocked',
          taskId,
          role: 'jenny',
          kind: 'status',
          text: '执行中',
          toolEvents: recoveredEvents.filter(e => e.kind === 'provider.tool' || e.kind === 'provider.tool-result'),
          statusFacts: { state: 'running', events: recoveredEvents, waitingForUser: false },
        },
      ],
    }, {
      onOpenDetail: (_t, turn) => { detailTurn = turn },
      onRemoveHistory: async (payload) => { removedCalls.push(payload) },
      onTaskAction: async (action, task) => { actionCalls.push({ action, controlTaskId: task.controlTaskId?.value }) },
    })

    const recoveredErrorOnMain = host.querySelectorAll('.conversation-status-row[data-phase="error"]').length
    const recoveredToolErrorOnMain = host.querySelectorAll('.tool-error').length
    const recoveredHasClearBtn = Boolean(host.querySelector('[data-clear-main-topic-history="true"]'))
    const recoveredHasRecoverBtn = Boolean(host.querySelector('[data-task-action="recover"]'))
    const recoveredHasStopBtn = Boolean(host.querySelector('[data-task-action="stop"]'))

    host.querySelector('[data-open-turn-detail]').click()
    const detail = renderTurnProgressDetail(detailTurn)
    const detailText = detail.content.textContent
    const detailErrorStepCount = detail.content.querySelectorAll('.progress-step[data-phase="error"]').length
    const detailErrorVisible = detailText.includes('模型服务请求过于频繁或配额受限')
      && detailText.includes('tool.result.failure')
      && detailErrorStepCount === 1
    detail.dispose()

    renderMainTopic(host, {
      ...blockedProjection,
      tasks: [{ ...blockedTask, state: 'stopped', stateLabel: '已停止', allowedActions: [] }],
      turns: blockedProjection.turns.map((t) =>
        t.turnId === 'error:t-blocked'
          ? { ...t, statusFacts: { ...t.statusFacts, state: 'stopped' } }
          : t),
    }, { onOpenDetail: () => {} })
    const stoppedCardsOnMain = host.querySelectorAll('.mt-stream .tool-card').length

    const continueActionCalls = []
    renderMainTopic(host, {
      ...blockedProjection,
      tasks: [{ ...blockedTask, state: 'blocked', stateLabel: '已阻塞', allowedActions: ['start'] }],
      turns: [
        {
          turnId: 'round-blocked-user',
          roundKey: 'task:t-blocked',
          taskId,
          role: 'user',
          kind: 'request',
          text: '继续完成任务',
          occurredAt: '2026-11-27T00:00:01.000Z',
          lane: 'active',
        },
        {
          turnId: 'round-blocked-status',
          roundKey: 'task:t-blocked',
          taskId,
          role: 'task',
          kind: 'status',
          text: '',
          occurredAt: '2026-11-27T00:00:02.000Z',
          statusFacts: { state: 'blocked', summary: 'review gate is waiting', steps: [] },
          lane: 'active',
        },
      ],
      rounds: [
        {
          roundKey: 'task:t-blocked',
          taskId,
          lane: 'active',
          messageRefs: ['round-blocked-user', 'round-blocked-status'],
          summary: { source: 'failure-excerpt', text: 'review gate is waiting', sourceRef: 'ckpt:t-blocked:1' },
          checkpoint: { outcome: 'blocked', summary: 'review gate is waiting', ref: 'ckpt:t-blocked:1' },
        },
      ],
    }, {
      onTaskAction: async (action, targetTask) => {
        continueActionCalls.push({ action, controlTaskId: targetTask?.controlTaskId?.value })
      },
      onOpenDetail: () => {},
    })
    const continueBtn = host.querySelector('.mt-task-action[data-task-action="start"]')
    const hasContinueBtn = continueBtn?.textContent?.trim() === '继续执行'
    if (continueBtn) {
      continueBtn.click()
      await new Promise((r) => setTimeout(r, 20))
    }
    const checkpointText = host.querySelector('.mt-round-checkpoint')?.textContent?.trim() || ''
    const hasRoundCheckpoint = checkpointText.includes('本轮总结：review gate is waiting') && checkpointText.includes('已受阻 · 已做 checkpoint')

    renderMainTopic(host, {
      ...blockedProjection,
      tasks: [],
      turns: [
        { turnId: 'u-old', roundKey: 'interaction:r-old', interactionId: 'r-old', role: 'user', kind: 'message', text: '旧已完成输入' },
        { turnId: 'a-old', roundKey: 'interaction:r-old', interactionId: 'r-old', role: 'jenny', kind: 'message', text: '旧回复' },
        { turnId: 'u-mid', roundKey: 'interaction:r-mid', interactionId: 'r-mid', role: 'user', kind: 'message', text: '阻塞中任务' },
        { turnId: 'a-mid', roundKey: 'interaction:r-mid', interactionId: 'r-mid', role: 'jenny', kind: 'error', text: '等待放行' },
        { turnId: 'u-new', roundKey: 'interaction:r-new', interactionId: 'r-new', role: 'user', kind: 'message', text: '最新继续问题' },
        { turnId: 'a-new', roundKey: 'interaction:r-new', interactionId: 'r-new', role: 'jenny', kind: 'message', text: '已确认最新状态' },
      ],
      rounds: [
        { roundKey: 'interaction:r-old', interactionId: 'r-old', lane: 'history', removable: true, userText: '旧已完成输入', summary: { text: '旧回复' }, messageRefs: ['u-old', 'a-old'] },
        { roundKey: 'interaction:r-mid', interactionId: 'r-mid', lane: 'active', removable: false, userText: '阻塞中任务', summary: { text: '等待放行' }, messageRefs: ['u-mid', 'a-mid'] },
        { roundKey: 'interaction:r-new', interactionId: 'r-new', lane: 'history', removable: true, userText: '最新继续问题', summary: { text: '已确认最新状态' }, messageRefs: ['u-new', 'a-new'] },
      ],
    }, { onOpenDetail: () => {}, onOpenHistoryDetail: () => {}, onRemoveHistory: async () => {} })
    const chronologicalStreamOrder = [...host.querySelector('.mt-stream').children].map((node) =>
      node.classList.contains('mt-history-round')
        ? `history:${node.dataset.historyRoundKey}`
        : node.tagName === 'HR'
          ? 'divider'
          : `turn:${node.dataset.turnId}`,
    )
    const trailingHistoryHasRemove = Boolean(
      host.querySelector('.mt-history-round[data-history-round-key="interaction:r-new"] .mt-history-remove'),
    )
    const uncheckpointedLegacyHasBadge = Boolean(
      host.querySelector('.mt-history-round[data-history-round-key="interaction:r-old"] .mt-round-checkpoint-badge'),
    )
    disposeMainTopic(host)

    return {
      hasClearBtn,
      removeButtonsCount,
      hasBlockedErrorOnMain,
      taskBarFollowsAlex,
      blockedFeedbackVisibleAfterRefresh,
      hasRecoverBtn,
      hasStopBtn,
      blockedToolErrorVisible,
      removedCalls,
      actionCalls,
      recoveredErrorOnMain,
      recoveredToolErrorOnMain,
      recoveredHasClearBtn,
      recoveredHasRecoverBtn,
      recoveredHasStopBtn,
      staleEmptyActionsRecoverHidden,
      staleHistoryRemovedRecoverHidden,
      staleEmptyStreamRecoverHidden,
      stoppedCardsOnMain,
      detailErrorVisible,
      detailErrorStepCount,
      detailText,
      hasContinueBtn,
      continueActionCalls,
      hasRoundCheckpoint,
      checkpointText,
      chronologicalStreamOrder,
      trailingHistoryHasRemove,
      uncheckpointedLegacyHasBadge,
    }
  })

  assert.deepEqual(pageErrors, [])
  assert.equal(result.hasClearBtn, true)
  assert.equal(result.removeButtonsCount, 2)
  assert.equal(result.hasBlockedErrorOnMain, true)
  assert.equal(result.taskBarFollowsAlex, true, 'top task bar must use projection.agentName (Alex) without hardcoding Jenny')
  assert.equal(result.blockedFeedbackVisibleAfterRefresh, true, 'action feedback must stay visible on replaced DOM after refreshMainTopic')
  assert.equal(result.hasRecoverBtn, true)
  assert.equal(result.hasStopBtn, true)
  assert.equal(result.blockedToolErrorVisible, true)
  assert.deepEqual(result.removedCalls, [{ roundKey: 'interaction:i-1' }, { action: 'clear-history' }])
  assert.deepEqual(result.actionCalls, [{ action: 'recover', controlTaskId: 'child-blocked' }])
  assert.equal(result.recoveredErrorOnMain, 0, 'recovered main surface must hide prior transient error rows')
  assert.equal(result.recoveredToolErrorOnMain, 0, 'recovered main surface must hide superseded failed tool card')
  assert.equal(result.recoveredHasClearBtn, false)
  assert.equal(result.recoveredHasRecoverBtn, false)
  assert.equal(result.recoveredHasStopBtn, true)
  assert.equal(result.staleEmptyActionsRecoverHidden, true, 'late pending recover feedback invalidated by actions-empty render must stay hidden')
  assert.equal(result.staleHistoryRemovedRecoverHidden, true, 'late pending recover feedback invalidated by turn moving to history must stay hidden')
  assert.equal(result.staleEmptyStreamRecoverHidden, true, 'late pending recover feedback invalidated by empty stream (turns: []) must stay hidden')
  assert.equal(result.stoppedCardsOnMain, 0, 'settled stopped rounds must not render persistent tool cards on main conversation')
  assert.equal(result.detailErrorVisible, true, 'detail drawer preserves historical errors and failed tools')
  assert.equal(result.hasContinueBtn, true, 'blocked task with start action renders 继续执行 button')
  assert.deepEqual(result.continueActionCalls, [{ action: 'start', controlTaskId: 'child-blocked' }])
  assert.equal(result.hasRoundCheckpoint, true, 'active blocked round renders summary and checkpoint badge')
  assert.deepEqual(result.chronologicalStreamOrder, [
    'history:interaction:r-old',
    'divider',
    'turn:u-mid',
    'turn:a-mid',
    'history:interaction:r-new',
  ])
  assert.equal(result.trailingHistoryHasRemove, true)
  assert.equal(result.uncheckpointedLegacyHasBadge, false)

  // Real entry.js two-tab localStorage isolation test:
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 900 } })
  try {
    let tabATargetIdem
    let tabARetryIdem
    const installApiMock = async (targetPage, mode) => {
      await targetPage.route('**/api/**', async (route) => {
        const url = new URL(route.request().url())
        const path = url.pathname
        if (path === '/api/status') {
          await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ providerState: 'ready', mode: 'rcc' }) })
          return
        }
        if (path === '/api/tasks') {
          await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ surface: 'task-list', mode: 'rcc', running: [], waiting: [], completed: [], stopped: [], draft: [], failed: [], counts: {} }) })
          return
        }
        if (path === '/api/system') {
          await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ scope: { kind: 'system' }, alex: { scope: { kind: 'alex' }, label: 'Alex · CEO' }, projects: [] }) })
          return
        }
        if (path === '/api/projects') {
          await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ projects: [] }) })
          return
        }
        if (path === '/api/main-topic') {
          await route.fulfill({
            status: 200,
            contentType: 'application/json',
            body: JSON.stringify({
              surface: 'main-topic',
              scope: { kind: 'alex' },
              agentId: 'alex',
              canonicalAddress: 'agent://alex',
              role: 'ceo',
              agentName: 'Alex',
              mode: 'rcc',
              turns: [],
              rounds: [],
              tasks: [],
            }),
          })
          return
        }
        if (path === '/api/explicit/inputs' && route.request().method() === 'POST') {
          const payload = JSON.parse(route.request().postData() || '{}')
          if (mode.kind === 'hang-first' && (payload.rawInput === 'tabA unconfirmed msg' || payload.rawInput === 'tabC ephemeral pending')) {
            if (!tabATargetIdem) tabATargetIdem = payload.idempotencyKey
            else tabARetryIdem = payload.idempotencyKey
            if (mode.abortNow) {
              await route.abort('failed')
            } else {
              await new Promise(() => {})
            }
            return
          }
          await route.fulfill({ status: 201, contentType: 'application/json', body: JSON.stringify({ interactionId: `int-${payload.rawInput}` }) })
          return
        }
        if (path.endsWith('/interpret') && route.request().method() === 'POST') {
          await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ state: 'answered', reply: 'ok' }) })
          return
        }
        await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({}) })
      })
    }
    const modeA = { kind: 'hang-first', abortNow: false }
    const pageA = await ctx.newPage()
    const pageB = await ctx.newPage()
    await installApiMock(pageA, modeA)
    await installApiMock(pageB, { kind: 'ack' })
    await pageA.goto(`http://127.0.0.1:${port}/index.html?scope=alex`)
    await pageB.goto(`http://127.0.0.1:${port}/index.html?scope=alex`)
    await pageA.waitForSelector('#entry-form textarea')
    await pageB.waitForSelector('#entry-form textarea')

    await pageA.fill('#entry-form textarea', 'tabA unconfirmed msg')
    await pageA.click('#entry-form button[type="submit"]')
    await pageA.waitForTimeout(80)

    await pageB.fill('#entry-form textarea', 'tabB confirmed msg')
    await pageB.click('#entry-form button[type="submit"]')
    await pageB.waitForTimeout(120)

    modeA.abortNow = true
    await pageA.reload()
    const retryBtn = pageA.locator('button:has-text("重新读取本轮状态")')
    await retryBtn.waitFor({ state: 'visible' })
    const persistedText = await pageA.textContent('.mt-stream')
    assert.ok(persistedText?.includes('tabA unconfirmed msg'), 'Tab B ack must not erase Tab A pending submission')
    await retryBtn.click()
    await pageA.waitForTimeout(80)
    assert.ok(tabATargetIdem && tabARetryIdem === tabATargetIdem, 'Tab A reload retry must reuse original idempotencyKey')

    // Second-tab resurrection regression:
    // Tab C creates pending msg-C, Tab D opens and restores msg-C in memory,
    // Tab C acknowledges msg-C (deleting key-C), Tab D submits & acknowledges msg-D ->
    // reloading Tab D must NOT resurrect msg-C.
    let resolveHoldEntered
    const pageCPosted = {
      hold: true,
      fulfillHold: null,
      entered: new Promise((resolve) => { resolveHoldEntered = resolve }),
    }
    const pageDPosts = []
    const pageC = await ctx.newPage()
    await installApiMock(pageC, { kind: 'ack' })
    await pageC.route('**/api/**', async (route) => {
      const url = new URL(route.request().url())
      if (url.pathname === '/api/explicit/inputs' && route.request().method() === 'POST') {
        const payload = JSON.parse(route.request().postData() || '{}')
        if (pageCPosted.hold && payload.rawInput === 'tabC ephemeral pending') {
          resolveHoldEntered?.()
          await new Promise((resolve) => {
            pageCPosted.fulfillHold = () => resolve()
          })
          await route.fulfill({ status: 201, contentType: 'application/json', body: JSON.stringify({ interactionId: 'int-tabC' }) })
          return
        }
        await route.fulfill({ status: 201, contentType: 'application/json', body: JSON.stringify({ interactionId: `int-${payload.rawInput}` }) })
        return
      }
      await route.fallback()
    })
    await pageC.goto(`http://127.0.0.1:${port}/index.html?scope=alex`)
    await pageC.waitForSelector('#entry-form textarea')
    await pageC.fill('#entry-form textarea', 'tabC ephemeral pending')
    await pageC.click('#entry-form button[type="submit"]')
    await pageCPosted.entered

    const pageD = await ctx.newPage()
    await installApiMock(pageD, { kind: 'ack' })
    await pageD.route('**/api/**', async (route) => {
      const url = new URL(route.request().url())
      if (url.pathname === '/api/explicit/inputs' && route.request().method() === 'POST') {
        pageDPosts.push(JSON.parse(route.request().postData() || '{}').rawInput)
      }
      await route.fallback()
    })
    await pageD.goto(`http://127.0.0.1:${port}/index.html?scope=alex`)
    await pageD.waitForSelector('#entry-form textarea')
    const retryOnD = pageD.locator('button:has-text("重新读取本轮状态")').last()
    await retryOnD.waitFor({ state: 'visible' })

    // Even while Tab C still holds the unacknowledged first submission, another tab clicking retry after ACK removes key-C
    // AND Tab C submitting a second message must NOT resurrect key-C via initialPendingSaved.
    await pageD.evaluate(() => {
      for (let i = localStorage.length - 1; i >= 0; i -= 1) {
        const k = localStorage.key(i)
        if (k?.startsWith('humanagent.pending-input:scope:alex:') && localStorage.getItem(k)?.includes('tabC ephemeral pending')) {
          localStorage.removeItem(k)
        }
      }
    })
    await pageC.fill('#entry-form textarea', 'tabC during-hold second')
    await pageC.click('#entry-form button[type="submit"]')
    await pageC.waitForTimeout(80)
    const afterMidHoldSubmit = await pageD.evaluate(() => {
      const keys = []
      for (let i = 0; i < localStorage.length; i += 1) {
        const k = localStorage.key(i)
        if (k?.startsWith('humanagent.pending-input:scope:alex:')) keys.push(localStorage.getItem(k))
      }
      return keys.join('\n')
    })
    assert.equal(afterMidHoldSubmit.includes('tabC ephemeral pending'), false, 'second submit while held must not resurrect removed initial key')

    // Complete pageC's held POST naturally -> acceptSubmission in Tab C acknowledges and deletes key-C.
    pageCPosted.hold = false
    pageCPosted.fulfillHold?.()
    await pageC.waitForTimeout(120)

    // Clicking retry on Tab D after Tab C completed must drop the stale card cleanly and send ZERO duplicate POST.
    await retryOnD.click()
    await pageD.waitForTimeout(80)
    assert.equal(pageDPosts.includes('tabC ephemeral pending'), false, 'tab D retry after tab C ack must send zero duplicate POST')
    assert.equal((await pageD.textContent('.mt-stream'))?.includes('tabC ephemeral pending'), false, 'stale tab C card must vanish from tab D')

    // Submitting new messages in BOTH Tab C and Tab D must never resurrect the acknowledged key-C.
    await pageC.fill('#entry-form textarea', 'tabC second msg')
    await pageC.click('#entry-form button[type="submit"]')
    await pageD.fill('#entry-form textarea', 'tabD own msg')
    await pageD.click('#entry-form button[type="submit"]')
    await pageD.waitForTimeout(120)
    await pageD.reload()
    await pageD.waitForSelector('#entry-form textarea')
    const afterResurrectCheck = await pageD.evaluate(() => {
      const keys = []
      for (let i = 0; i < localStorage.length; i += 1) {
        const k = localStorage.key(i)
        if (k?.startsWith('humanagent.pending-input:scope:alex:')) keys.push(localStorage.getItem(k))
      }
      return keys.join('\n')
    })
    assert.equal(afterResurrectCheck.includes('tabC ephemeral pending'), false, 'neither tab may resurrect an acknowledged submission')

  } finally {
    await ctx.close()
  }

  // Legacy pending-inputs array recovery in an isolated context: retry must still dispatch POST with preserved idempotencyKey and clear legacy entry.
  const ctxE = await browser.newContext({ viewport: { width: 1280, height: 900 } })
  try {
    const pageE = await ctxE.newPage()
    const legacyPosts = []
    await pageE.route('**/api/**', async (route) => {
      const url = new URL(route.request().url())
      const path = url.pathname
      if (path === '/api/status') {
        await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ providerState: 'ready', mode: 'rcc' }) })
        return
      }
      if (path === '/api/tasks') {
        await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ surface: 'task-list', mode: 'rcc', running: [], waiting: [], completed: [], stopped: [], draft: [], failed: [], counts: {} }) })
        return
      }
      if (path === '/api/system') {
        await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ scope: { kind: 'system' }, alex: { scope: { kind: 'alex' }, label: 'Alex · CEO' }, projects: [] }) })
        return
      }
      if (path === '/api/projects') {
        await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ projects: [] }) })
        return
      }
      if (path === '/api/main-topic') {
        await route.fulfill({
          status: 200,
          contentType: 'application/json',
          body: JSON.stringify({
            surface: 'main-topic',
            scope: { kind: 'alex' },
            agentId: 'alex',
            canonicalAddress: 'agent://alex',
            role: 'ceo',
            agentName: 'Alex',
            mode: 'rcc',
            turns: [],
            rounds: [],
            tasks: [],
          }),
        })
        return
      }
      if (path === '/api/explicit/inputs' && route.request().method() === 'POST') {
        const payload = JSON.parse(route.request().postData() || '{}')
        legacyPosts.push(payload)
        await route.fulfill({ status: 201, contentType: 'application/json', body: JSON.stringify({ interactionId: `int-${payload.rawInput}` }) })
        return
      }
      if (path.endsWith('/interpret') && route.request().method() === 'POST') {
        await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ state: 'answered', reply: 'ok' }) })
        return
      }
      await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({}) })
    })
    await pageE.addInitScript(() => {
      if (window.sessionStorage.getItem('legacySeeded')) return
      window.sessionStorage.setItem('legacySeeded', '1')
      window.localStorage.setItem('humanagent.pending-inputs:scope:alex', JSON.stringify([
        {
          rawInput: 'legacy raw-only item',
          startedAt: '2026-11-28T00:00:00.000Z',
        },
        {
          rawInput: 'legacy raw-only item',
          startedAt: '2026-11-28T00:00:05.000Z',
        },
      ]))
    })
    await pageE.goto(`http://127.0.0.1:${port}/index.html?scope=alex`)
    await pageE.waitForSelector('#entry-form textarea')
    const legacyRetry = pageE.locator('button:has-text("重新读取本轮状态")')
    assert.equal(await legacyRetry.count(), 2, 'both duplicate-text unkeyed legacy items must render')
    const persistedKeysFirstLoad = await pageE.evaluate(() =>
      JSON.parse(window.localStorage.getItem('humanagent.pending-inputs:scope:alex') || '[]').map(item => ({
        key: item.key,
        idempotencyKey: item.submission?.idempotencyKey,
      })))
    assert.equal(persistedKeysFirstLoad.length, 2)
    assert.ok(persistedKeysFirstLoad[0].key && persistedKeysFirstLoad[1].key && persistedKeysFirstLoad[0].key !== persistedKeysFirstLoad[1].key, 'unkeyed legacy items must persist distinct stable keys')
    await pageE.reload()
    await pageE.waitForSelector('#entry-form textarea')
    const persistedKeysAfterReload = await pageE.evaluate(() =>
      JSON.parse(window.localStorage.getItem('humanagent.pending-inputs:scope:alex') || '[]').map(item => item.key))
    assert.deepEqual(persistedKeysAfterReload, persistedKeysFirstLoad.map(x => x.key), 'persisted keys must survive reload unchanged')
    await pageE.locator('button:has-text("重新读取本轮状态")').first().click()
    await pageE.waitForTimeout(120)
    assert.ok(
      legacyPosts.some(p => p.rawInput === 'legacy raw-only item' && typeof p.idempotencyKey === 'string' && p.idempotencyKey.length > 0),
      `legacy pending-inputs raw-only item must synthesize submission and dispatch POST on retry (got ${JSON.stringify(legacyPosts)})`,
    )
    const remainingLegacy = await pageE.evaluate(() => JSON.parse(window.localStorage.getItem('humanagent.pending-inputs:scope:alex') || '[]'))
    assert.equal(remainingLegacy.length, 1, 'accepting first legacy item must remove only that item and keep identical-text sibling')
    assert.equal(remainingLegacy[0].key, persistedKeysFirstLoad[1].key, 'remaining sibling must preserve its exact persisted key')
  } finally {
    await ctxE.close()
  }
  console.log(JSON.stringify(result, null, 2))
} finally {
  if (browser) await browser.close()
  await new Promise((done) => server.close(done))
}
