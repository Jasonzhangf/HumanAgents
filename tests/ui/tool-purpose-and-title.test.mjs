import assert from 'node:assert/strict'
import test from 'node:test'
import { resolve } from 'node:path'
import { readFile } from 'node:fs/promises'
import playwright from '/opt/homebrew/lib/node_modules/playwright/index.js'
import { toolSemantics } from '../../docs/ui/tool-presentation.js'
import { validateStandardTurnEndPayload } from '../../dist/app/contracts/src/standard-turn-end.js'
import { RESPONSES_FILE_READ_TOOL, RESPONSES_WEB_SEARCH_TOOL } from '../../dist/app/app/src/provider-tool-execution.js'
import { STANDARD_TURN_END_TOOL } from '../../dist/app/app/src/ui-runtime/standard-turn-control.js'
import { RuntimeTaskCoordinator } from '../../dist/app/runtime/src/ui-runtime/coordinator.js'
import { id } from '../../dist/app/contracts/src/index.js'

test('toolSemantics prioritizes returned purpose over semantic module title and falls back when absent', () => {
  const fileCardWithPurpose = toolSemantics('file.read', { path: 'src/index.ts', purpose: '读取入口配置' })
  assert.equal(fileCardWithPurpose.title, '读取入口配置')
  assert.equal(fileCardWithPurpose.subject, 'src/index.ts')
  assert.equal(fileCardWithPurpose.workSummary, undefined)

  const fileCardFallback = toolSemantics('file.read', { path: 'src/index.ts' })
  assert.equal(fileCardFallback.title, '读取文件')
  assert.equal(fileCardFallback.subject, 'src/index.ts')

  const shellCardWithPurpose = toolSemantics('bash', { command: 'ls -la', purpose: '列出目录结构' })
  assert.equal(shellCardWithPurpose.title, '列出目录结构')

  const taskCardWithPurpose = toolSemantics('todo_write', { todos: [], purpose: '同步当前任务清单' })
  assert.equal(taskCardWithPurpose.title, '同步当前任务清单')
  assert.equal(taskCardWithPurpose.workSummary, undefined)

  const taskCardFallback = toolSemantics('todo_write', { todos: [] })
  assert.equal(taskCardFallback.title, '更新行动清单')
})

test('tool schemas declare optional purpose and standard turn end declares optional taskTitle', () => {
  assert.ok(RESPONSES_FILE_READ_TOOL.inputSchema.properties.purpose)
  assert.ok(RESPONSES_WEB_SEARCH_TOOL.inputSchema.properties.purpose)
  assert.ok(STANDARD_TURN_END_TOOL.inputSchema.properties.taskTitle)

  const valid = {
    outcome: 'completed',
    taskTitle: '修复登录跳转',
    summary: {
      goal: '修复登录跳转',
      actions: ['更新路由守卫'],
      result: { status: 'completed', text: '已修复' },
      nextStep: '无',
    },
    deliveryRefs: [],
  }
  assert.doesNotThrow(() => validateStandardTurnEndPayload(valid))
  assert.throws(() => validateStandardTurnEndPayload({ ...valid, taskTitle: '   ' }))
})

test('RuntimeTaskCoordinator.updateTaskTitle updates title capped at 50 chars without changing directive', () => {
  const coordinator = new RuntimeTaskCoordinator({ now: () => new Date('2026-11-28T00:00:00Z') })
  const taskId = id('task', 'title-test-1')
  const created = coordinator.createTask({ taskId, title: '原始很长的任务标题', directive: '原始任务指令' })
  const longTitle = '这是一个超过五十个字符的任务标题用于验证运行时会自动截断到五十个字符以内而不改变任务指令内容对吧是的'
  const updated = coordinator.updateTaskTitle(taskId, `  ${longTitle}  `)
  assert.equal(Array.from(updated.title).length, 50)
  assert.equal(updated.directive, created.directive)
  assert.equal(updated.directiveRevision, created.directiveRevision)
})

test('Chromium renders returned purpose as primary tool-title and falls back to semantic module when absent', async () => {
  const uiRoot = resolve(import.meta.dirname, '../../docs/ui')
  const origin = 'http://127.0.0.1:19099'
  const base = { taskId: { scope: 'task', value: 'purpose-e2e' }, operationId: 'op-1', executionEpoch: 1, turnId: 't-1', requestId: 'r-1' }
  const events = [
    { ...base, eventId: 'e1', kind: 'provider.tool', seq: 1, callId: 'c1', toolId: 'file.read', arguments: { path: 'src/app.ts', purpose: '检查应用启动入口' } },
    { ...base, eventId: 'e2', kind: 'provider.tool-result', seq: 2, callId: 'c1', toolId: 'file.read', status: 'succeeded' },
    { ...base, eventId: 'e3', kind: 'provider.tool', seq: 3, callId: 'c2', toolId: 'file.read', arguments: { path: 'src/config.ts' } },
    { ...base, eventId: 'e4', kind: 'provider.tool-result', seq: 4, callId: 'c2', toolId: 'file.read', status: 'succeeded' },
  ]
  const browser = await playwright.chromium.launch({ headless: true })
  try {
    const page = await browser.newPage()
    await page.route(`${origin}/**`, async route => {
      const path = new URL(route.request().url()).pathname
      if (path === '/') return route.fulfill({ status: 200, contentType: 'text/html; charset=utf-8', body: '<!doctype html><html><body><div id="host"></div></body></html>' })
      if (path.endsWith('.js')) {
        const body = await readFile(resolve(uiRoot, path.slice(1)), 'utf8')
        return route.fulfill({ status: 200, contentType: 'application/javascript; charset=utf-8', body })
      }
      return route.fulfill({ status: 404, body: 'not found' })
    })
    await page.goto(origin)
    const titles = await page.evaluate(async (evts) => {
      const { renderToolBody } = await import('/tool-presentation.js')
      const host = document.querySelector('#host')
      renderToolBody(host, evts, async () => ({}), { finished: true })
      return [...host.querySelectorAll('.tool-card .tool-title')].map(el => el.textContent)
    }, events)
    assert.deepEqual(titles, ['检查应用启动入口', '读取文件'])
  } finally {
    await browser.close()
  }
})
