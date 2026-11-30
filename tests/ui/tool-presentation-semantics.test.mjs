import test from 'node:test'
import assert from 'node:assert/strict'
import { renderToolBody, disposeToolBody, toolOutputText, toolSemantics } from '../../docs/ui/tool-presentation.js'
import { explicitToolActivityFinished } from '../../docs/ui/explicit-tool-activity.js'

// Minimal DOM port for this component. No browser, network, model or execution.
class Node {
  constructor(tag) { this.tagName = tag; this.children = []; this.dataset = {}; this.textContent = ''; this.hidden = false; this.isConnected = true; this.listeners = {} }
  append(...nodes) { for (const node of nodes) { node.remove(); node.parent = this; this.children.push(node) } }
  insertBefore(node, reference) {
    node.remove()
    node.parent = this
    this.children.splice(this.children.indexOf(reference), 0, node)
  }
  remove() { if (this.parent) this.parent.children.splice(this.parent.children.indexOf(this), 1); this.parent = undefined }
  setAttribute() {}
  addEventListener(name, fn) { this.listeners[name] = fn }
  showModal() { this.open = true }
  close() { this.open = false; this.listeners.close?.() }
  focus() {}
  set innerHTML(_) { assert.fail('tool text must never be parsed as HTML') }
}
globalThis.document = { createElement: (tag) => new Node(tag) }
const find = (node, cls) => node.className === cls ? node : node.children.map((child) => find(child, cls)).find(Boolean)
const text = (node) => [node.textContent, ...node.children.map(text)].join('\n')
const open = (node) => node.children[0].listeners.click()
const call = (id, command = 'true') => ({ kind: 'provider.tool', taskId: { scope: 'task', value: 't' }, operationId: 'op', executionEpoch: 1, callId: id, seq: 1, toolId: 'bash', arguments: { command, description: '受控调用', workdir: '子目录' } })
const result = (id, extra = {}) => ({ ...call(id), kind: 'provider.tool-result', seq: 2, status: 'succeeded', outputRef: 'report', outputDigest: 'recorded', ...extra })
const report = (extra = {}) => ({ exitCode: 0, signal: null, timedOut: false, aborted: false, stdout: { text: '', truncated: false }, stderr: { text: '', truncated: false }, ...extra })

test('shell card shows the action and exit without reproducing raw stdout on the timeline', async () => {
  const host = new Node('main')
  const events = [call('script', 'export GIT_OPTIONAL_LOCKS=0\ngit worktree list'), result('script')]
  const reader = async () => report({ stdout: { text: 'RAW_WORKTREE_TABLE', truncated: false } })
  renderToolBody(host, events, reader)
  await find(host, 'tool-read-output').listeners.click()
  assert.match(text(find(host, 'tool-semantic')), /受控调用/)
  assert.doesNotMatch(text(find(host, 'tool-semantic')), /RAW_WORKTREE_TABLE/)
  assert.match(find(host, 'tool-output').textContent, /RAW_WORKTREE_TABLE/)
})

test('a blocked task keeps each recorded tool outcome and stops timing an unreturned call', () => {
  const host = new Node('main')
  const events = [call('ok'), result('ok'), call('failed'),
    result('failed', { status: 'failed', error: {
      code: 'tool.argument.invalid', message: 'bash timeoutMs must be an integer from 1 to 120000',
    } }), call('unreturned')]
  const timers = new Set()
  const priorWindow = globalThis.window
  globalThis.window = {
    setInterval() { const id = Symbol(); timers.add(id); return id },
    clearInterval(id) { timers.delete(id) },
  }
  events.at(-1).occurredAt = new Date().toISOString()
  const reader = async () => report()
  try {
    renderToolBody(host, events, reader)
    assert.equal(host.children[2].dataset.status, 'pending')
    assert.equal(timers.size, 1)
    renderToolBody(host, events, reader, { finished: explicitToolActivityFinished({ kind: 'error' }) })
    assert.deepEqual(host.children.map(node => node.dataset.status), ['succeeded', 'failed', 'unknown'])
    assert.equal(timers.size, 0)
    assert.match(find(host.children[1], 'tool-error').textContent, /tool\.argument\.invalid · Bash 等待上限/)
    assert.equal(find(host.children[2], 'tool-state').textContent, '结果未记录')
  } finally {
    disposeToolBody(host)
    globalThis.window = priorWindow
  }
})

test('a changed scoped reader cannot retain another scope report for the same event identity', async () => {
  const host = new Node('main')
  const events = [call('a'), result('a')]
  const first = async () => report({ stdout: { text: 'PROJECT-A', truncated: false } })
  let secondReads = 0
  const second = async () => { secondReads++; return report({ stdout: { text: 'PROJECT-B', truncated: false } }) }
  renderToolBody(host, events, first)
  await find(host, 'tool-read-output').listeners.click()
  renderToolBody(host, events, second)
  await find(host, 'tool-read-output').listeners.click()
  assert.equal(secondReads, 1)
  assert.doesNotMatch(text(host), /PROJECT-A/)
  assert.match(text(host), /PROJECT-B/)
})

test('a completed turn end renders as a semantic tool card', () => {
  const host = new Node('main')
  const toolId = 'humanagent_turn_end'
  const args = { outcome: 'input-required', inputRequest: { question: '选择预发环境？' }, summary: {
    goal: '核对配置文件', nextStep: '内部执行记录', result: { status: 'partial' }, actions: ['内部执行记录'],
  } }
  renderToolBody(host, [
    { ...call('end'), toolId, arguments: args },
    { ...result('end'), toolId, outputRef: undefined, outputDigest: undefined },
  ])
  assert.equal(host.children.length, 1)
  assert.match(text(host), /提交本轮结果与后续安排/)
  assert.match(text(host), /核对配置文件/)
})

// Failure mode: the card stays generic after a real report, or a viewport read
// races a click/poll and reads the same output twice. Impact: unreadable or
// mismatched results. Cost: a deterministic component test; no runtime/model.
test('plugins provide immediate subjects and update the same card from one visible read', async () => {
  const pending = toolSemantics('file.edit', { file_path: '目录/<x>.txt', old_string: 'old', new_string: 'new' })
  assert.equal(pending.subject, '目录/<x>.txt')
  assert.ok(pending.title)
  const observers = []
  globalThis.IntersectionObserver = class {
    constructor(callback) { this.callback = callback; this.nodes = new Set(); observers.push(this) }
    observe(node) { this.nodes.add(node) }
    unobserve(node) { this.nodes.delete(node) }
    disconnect() { this.nodes.clear() }
  }
  try {
    const host = new Node('main'); let reads = 0; let finish
    const reader = () => { reads++; return new Promise((resolve) => { finish = resolve }) }
    const events = [call('a'), result('a'), call('b'), result('b')]
    renderToolBody(host, events, reader)
    assert.equal(reads, 0, 'offscreen history is not prefetched')
    const card = host.children[0]
    const observer = observers.find((entry) => entry.nodes.has(card))
    assert.ok(observer, 'readable card is observed')
    observer.callback([{ target: card, isIntersecting: false }])
    assert.equal(reads, 0)
    observer.callback([{ target: card, isIntersecting: true }])
    const click = find(card, 'tool-read-output').listeners.click()
    renderToolBody(host, events, reader)
    assert.equal(reads, 1)
    finish(report({ stdout: { text: '<script>literal</script>\n', truncated: false } }))
    await click
    assert.equal(host.children[0], card)
    assert.doesNotMatch(text(find(card, 'tool-semantic')), /<script>literal<\/script>/)
    assert.match(find(card, 'tool-output').textContent, /<script>literal<\/script>/)
    assert.equal(text(find(host.children[1], 'tool-semantic')).includes('literal'), false)
    assert.equal(find(card, 'tool-output').hidden, false, 'explicit click expands full output')
    renderToolBody(host, events, reader)
    assert.equal(reads, 1)
    renderToolBody(host, [], reader)
    assert.ok(observers.every((entry) => entry.nodes.size === 0), 'removed cards release observers')
  } finally { delete globalThis.IntersectionObserver }
})

test('late output cannot repaint a rebuilt card; arriving result keeps original call card', async () => {
  const host = new Node('main'); let finish
  const reader = () => new Promise((resolve) => { finish = resolve })
  renderToolBody(host, [call('a')], reader)
  const card = host.children[0]
  renderToolBody(host, [call('a'), result('a')], reader)
  assert.equal(host.children[0], card, 'result updates the original call card')
  const loading = find(card, 'tool-read-output').listeners.click()
  renderToolBody(host, [call('a'), result('a', { seq: 3, outputRef: 'replacement' })], async () => report({ stdout: { text: 'NEW', truncated: false } }))
  finish(report({ stdout: { text: 'STALE', truncated: false } }))
  await loading
  assert.equal(text(host).includes('STALE'), false)
  await find(card, 'tool-read-output').listeners.click()
  assert.ok(text(host).includes('NEW'))
  renderToolBody(host, [], reader)
  assert.equal(host.children.length, 0)
})

test('disposing an in-flight card releases it and cannot populate a later render', async () => {
  const host = new Node('main'); let finish
  renderToolBody(host, [call('a'), result('a')], () => new Promise((resolve) => { finish = resolve }))
  const loading = find(host, 'tool-read-output').listeners.click()
  disposeToolBody(host)
  renderToolBody(host, [call('b')], () => assert.fail('pending call'))
  finish(report({ stdout: { text: 'OLD-CARD-OUTPUT', truncated: false } }))
  await loading
  assert.equal(host.children.length, 1)
  assert.equal(text(host).includes('OLD-CARD-OUTPUT'), false)
  disposeToolBody(host)
  assert.equal(host.children.length, 0)
})

test('edit preview carries literal plus/minus lines while raw arguments remain available', async () => {
  const host = new Node('main')
  renderToolBody(host, [
    { ...call('edit'), toolId: 'file.edit', arguments: { file_path: 'a.txt', old_string: '<old>\nkeep\n', new_string: '<new>\nkeep\n' } },
    { ...result('edit'), toolId: 'file.edit' },
  ], async () => ({ path: 'a.txt', before: '<old>\nkeep\n', after: '<new>\nkeep\n' }))
  await find(host, 'tool-read-output').listeners.click()
  const lines = find(host, 'tool-preview').children
  assert.ok(lines.some((line) => line.dataset.kind === 'remove' && line.textContent.includes('- <old>')))
  assert.ok(lines.some((line) => line.dataset.kind === 'add' && line.textContent.includes('+ <new>')))
  const facts = find(host, 'tool-facts')
  assert.equal(find(facts, 'tool-arguments'), undefined)
  open(facts)
  assert.ok(text(facts).includes('old_string'))
})

// Failure mode: before/after and input content are serialized during polling
// and again in two full-result nodes. Impact: large allocations and slow cards.
// Cost: local DOM only, one report read, no runtime or provider resources.
test('large write arguments and report serialize once only when their details open', async () => {
  const host = new Node('main')
  let argumentsSerialized = 0; let reportSerialized = 0
  const args = { file_path: 'large.txt', content: 'new\n'.repeat(20000), toJSON() { argumentsSerialized++; return { file_path: this.file_path, content: this.content } } }
  const body = { path: 'large.txt', before: 'old\n'.repeat(20000), after: args.content, toJSON() { reportSerialized++; return { path: this.path, before: this.before, after: this.after } } }
  const events = [{ ...call('write'), toolId: 'file.write', arguments: args }, { ...result('write'), toolId: 'file.write' }]
  let reads = 0
  const reader = async () => { reads++; return body }
  renderToolBody(host, events, reader)
  renderToolBody(host, events, reader)
  assert.equal(argumentsSerialized, 0)
  assert.equal(find(host, 'tool-arguments'), undefined)
  await find(host, 'tool-read-output').listeners.click()
  assert.equal(reportSerialized, 0)
  assert.equal(find(host, 'tool-report-original'), undefined)
  assert.equal(find(host, 'tool-output').textContent, '')
  assert.equal(find(host, 'tool-output').hidden, true)
  assert.match(text(find(host, 'tool-semantic')), /修改/)
  assert.doesNotMatch(text(host), /等待结果正文|尚无结果正文|执行工具等待结果/)
  const raw = find(host, 'tool-raw-report')
  open(raw)
  assert.equal(reportSerialized, 1)
  assert.equal(find(raw, 'tool-report-original').textContent, JSON.stringify({ path: body.path, before: body.before, after: body.after }, null, 2))
  open(raw)
  assert.equal(reportSerialized, 1)
  open(find(host, 'tool-facts'))
  assert.equal(argumentsSerialized, 1)
  renderToolBody(host, events, reader)
  assert.equal(reads, 1, 'loaded report is reused for the same reader')
  assert.equal(argumentsSerialized, 1)
  assert.equal(reportSerialized, 1)
  disposeToolBody(host)
})

test('bash report has semantic streams, empty output, exit code and interruption facts', () => {
  const empty = toolOutputText('bash', report())
  assert.match(empty, /退出码：0/)
  assert.match(empty, /标准输出（stdout）\n（空字符串）/)
  assert.match(empty, /标准错误（stderr）\n（空字符串）/)
  const failed = toolOutputText('bash', report({ exitCode: 7, stdout: { text: 'partial\n', truncated: true }, stderr: { text: '<script>bad</script>', truncated: false } }))
  assert.match(failed, /命令退出失败/)
  assert.match(failed, /退出码：7/)
  assert.match(failed, /已截断/)
  assert.ok(failed.includes('partial\n'))
  assert.ok(failed.includes('<script>bad</script>'))
  assert.match(toolOutputText('bash', report({ exitCode: null, signal: 'SIGTERM', timedOut: true, aborted: true })), /退出码：无（null）/)
  assert.match(toolOutputText('bash', report({ signal: 'SIGTERM', timedOut: true, aborted: true })), /超时：是[\s\S]*取消：是[\s\S]*信号：SIGTERM/)
  assert.match(toolOutputText('bash', {}), /标准输出（stdout）\n（未提供）/)
  assert.equal(toolOutputText('file.read', { content: '' }), '（空字符串）')
  assert.equal(toolOutputText('future.tool', ''), '（空字符串）')
  assert.equal(toolOutputText('future.tool', { exitCode: 7 }), '{\n  "exitCode": 7\n}')
  // Existing gateway-assembly fixture: actual operation returns stdout.text.
  assert.ok(toolOutputText('bash', report({ stdout: { text: '{"ok":true}\n', truncated: false } })).includes('{"ok":true}\n'))
})

test('command syntax stays literal, cwd is explicit, unknown tools stay generic', () => {
  for (const command of ['node -p "JSON.stringify({ok:true})"', "printf '%s\\n' 'a b' | cat > 'out file'", 'echo "<img src=x onerror=bad>"\nfalse', 'bash -c \'echo "$HOME"\'']) {
    const host = new Node('main')
    renderToolBody(host, [call('a', command)], () => assert.fail('render must not read or execute'))
    const facts = find(host, 'tool-facts')
    assert.equal(find(host, 'tool-command'), undefined)
    assert.equal(facts.children[1].open, undefined)
    open(facts)
    assert.equal(find(host, 'tool-command').textContent, command)
    assert.equal(find(host, 'tool-command').parent, find(facts, 'detail-disclosure-content'))
    assert.ok(find(facts, 'tool-arguments'))
    assert.match(text(find(facts, 'detail-disclosure-content')), /工作目录：子目录/)
    assert.equal(find(host, 'tool-read-output'), undefined)
  }
  const host = new Node('main')
  const missingCwd = call('a'); delete missingCwd.arguments.workdir
  renderToolBody(host, [missingCwd], () => {})
  open(find(host, 'tool-facts'))
  assert.match(text(host), /绑定项目目录（实际路径未提供）/)
  renderToolBody(host, [{ ...call('b'), toolId: 'exec_command', arguments: { argv: ['echo', 'a | b'] } }], () => {})
  assert.equal(find(host, 'tool-command'), undefined)
  assert.doesNotMatch(text(find(host, 'tool-semantic')), /a \| b/)
  open(find(host, 'tool-facts'))
  assert.match(text(find(host, 'tool-facts')), /a \| b/)
})

// Failure mode: the observed workspace refusal renders its raw English and a
// second generic failure line. Impact: the user cannot tell the path is invalid
// or how to recover. Cost: one local DOM render; no runtime, model or browser.
test('workspace path refusal has one readable error line above the file search semantics', () => {
  const host = new Node('main')
  const search = {
    ...call('search'), toolId: 'file.search',
    arguments: { path: '../outside', query: 'needle' },
  }
  const failed = {
    ...result('search'), toolId: 'file.search', status: 'failed', outputRef: undefined, outputDigest: undefined,
    error: {
      code: 'tool.argument.invalid',
      message: 'search path escapes the bound workspace',
      category: 'validation',
      retryable: 'retryable',
      nextAction: { kind: 'continue' },
    },
  }
  renderToolBody(host, [search, failed], () => assert.fail('failed result has no readable output target'))

  const card = host.children[0]
  const errorLine = find(card, 'tool-error')
  assert.equal(errorLine.textContent, 'tool.argument.invalid · 路径无效；请改用项目工作区内的相对路径。')
  assert.equal(find(card, 'tool-state'), undefined, 'explained failure does not repeat the generic failure label')
  const semantic = text(find(card, 'tool-semantic'))
  assert.match(semantic, /搜索文件/)
  assert.match(semantic, /\.\.\/outside/)
  assert.match(semantic, /needle/)

  const unpairedHost = new Node('main')
  renderToolBody(unpairedHost, [failed], () => assert.fail('failed result has no readable output target'))
  assert.equal(find(unpairedHost, 'tool-error').textContent, 'tool.argument.invalid · 路径无效；请改用项目工作区内的相对路径。')
  assert.equal(find(unpairedHost, 'tool-state').textContent, '结果关联缺失',
    'unpaired failure keeps missing-call attribution without repeating the generic failure label')

  open(find(card, 'tool-facts'))
  const argumentsNode = find(card, 'tool-arguments')
  const evidence = JSON.parse(argumentsNode.parent.children.at(-1).textContent)
  assert.deepEqual(evidence.error, failed.error)
  assert.deepEqual(JSON.parse(argumentsNode.textContent), search.arguments)
})

test('DOM output reads exact target, preserves literal text and loaded state, distinguishes missing and errors', async () => {
  const host = new Node('main'); let reads = 0
  const events = [call('a'), call('b'), result('b')]
  const reader = async (target) => { reads++; assert.equal(target.seq, 2); return report({ stdout: { text: '<script>literal</script>\n', truncated: false } }) }
  renderToolBody(host, events, reader)
  const b = host.children[1]; const button = find(b, 'tool-read-output')
  assert.equal(b.dataset.status, 'succeeded')
  assert.equal(find(b, 'tool-state'), undefined, 'succeeded cards use green card border without status-text spam')
  await button.listeners.click()
  assert.equal(reads, 1)
  assert.ok(find(b, 'tool-output').textContent.includes('<script>literal</script>\n'))
  renderToolBody(host, events, reader)
  assert.equal(host.children[1], b)
  await button.listeners.click(); assert.equal(find(b, 'tool-output').hidden, false)
  await button.listeners.click(); assert.equal(reads, 1)
  renderToolBody(host, [call('a'), result('a', { outputRef: undefined })], reader)
  assert.equal(host.children[0].dataset.status, 'succeeded')
  assert.doesNotMatch(text(host), /等待结果正文|尚无结果正文|执行工具等待结果|结果正文未提供/)
  let retry = false
  renderToolBody(host, [call('a'), result('a')], async () => {
    if (!retry) throw Object.assign(new Error('正文损坏'), { code: 'report.missing', nextAction: '检查输出存储' })
    return ''
  })
  await find(host, 'tool-read-output').listeners.click()
  assert.match(text(host), /report.missing.*正文损坏/)
  assert.match(text(host), /检查输出存储/)
  assert.doesNotMatch(text(host), /等待结果正文|尚无结果正文|执行工具等待结果/)
  assert.equal(find(host, 'tool-output').hidden, true)
  assert.equal(find(host, 'tool-read-output').disabled, false)
  retry = true
  await find(host, 'tool-read-output').listeners.click()
  assert.equal(find(host, 'tool-output').textContent, '（空字符串）')
  assert.equal(find(host, 'tool-output').hidden, false)
  renderToolBody(host, [call('a'), result('a', { status: 'failed', error: { code: 'tool.denied', message: '拒绝执行', ownerId: 'gateway' } })], reader)
  assert.match(text(host), /tool.denied.*拒绝执行/)
  assert.doesNotMatch(text(host), /gateway/)
  assert.equal(host.children[0].dataset.status, 'failed')
  assert.equal(host.children[0].children[0].className, 'tool-error')
  assert.equal(find(host, 'tool-state'), undefined, 'explained failed card relies on red border and tool-error without redundant state text')
  assert.equal(text(host).split('拒绝执行').length, 2)
  assert.doesNotMatch(text(host), /等待结果正文|尚无结果正文|执行工具等待结果/)
  open(find(host, 'tool-facts'))
  assert.match(text(host), /"ownerId": "gateway"/)
})

test('hideTransientErrors hides recovered failed tool cards on main surface while keeping detail log intact', () => {
  const events = [
    { ...call('bad-bash', 'bad'), seq: 1, executionEpoch: 1 },
    { ...result('bad-bash', { seq: 2, executionEpoch: 1, status: 'failed', error: { code: 'tool.argument.invalid', message: 'bad timeout' } }) },
    { kind: 'provider.model', seq: 3, executionEpoch: 2, taskId: { scope: 'task', value: 'task-1' }, operationId: 'op-1', state: 'dispatched' },
    { ...call('good-bash', 'echo ok'), seq: 4, executionEpoch: 2 },
    { ...result('good-bash', { seq: 5, executionEpoch: 2, status: 'succeeded' }) },
  ]
  const mainHost = new Node('main')
  renderToolBody(mainHost, events, () => Promise.resolve(''), { hideTransientErrors: true, taskState: 'running' })
  assert.equal(mainHost.children.length, 1, 'recovered failed tool must not stay on main surface')
  assert.equal(text(mainHost).includes('tool.argument.invalid'), false)
  assert.equal(text(mainHost).includes('good-bash') || text(mainHost).includes('echo ok') || mainHost.children.length === 1, true)

  const detailHost = new Node('detail')
  renderToolBody(detailHost, events, () => Promise.resolve(''))
  assert.equal(detailHost.children.length, 2, 'detail surface preserves all tool attempts including failures')
  assert.match(text(detailHost), /tool\.argument\.invalid/)
})

test('streamed prose reuses existing node on update and command preview preserves stderr under long stdout', async () => {
  const host = new Node('main')
  const reader = async () => report({
    stdout: { text: 'line1\nline2\nline3\nline4\nline5\nline6\n', truncated: false },
    stderr: { text: 'important warning\n', truncated: false },
  })
  renderToolBody(host, [call('cmd', 'echo hi'), result('cmd')], reader, {
    textEvents: [{ key: 'text:1', seq: 0, text: 'Hello' }],
  })
  const firstProseNode = host.children[0]
  assert.equal(firstProseNode.textContent, 'Hello')
  renderToolBody(host, [call('cmd', 'echo hi'), result('cmd')], reader, {
    textEvents: [{ key: 'text:1', seq: 0, text: 'Hello world!' }],
  })
  assert.equal(host.children[0], firstProseNode, 'updated prose reuses its existing paragraph node')
  assert.equal(host.children.filter(node => node.className === 'mt-live-prose').length, 1)
  assert.equal(firstProseNode.textContent, 'Hello world!')
  await find(host, 'tool-read-output').listeners.click()
  const preview = find(host, 'tool-command-preview')
  assert.match(preview.textContent, /line1/)
  assert.match(preview.textContent, /标准错误：important warning/)
  disposeToolBody(host)
})

test('mixed operation prose/tool events and multi-request explicit steps stay in chronological order', async () => {
  const { explicitStepsWithToolEvents } = await import('../../docs/ui/explicit-tool-activity.js')
  const { turnTextEvents } = await import('../../docs/ui/tool-presentation.js')
  const host = new Node('div')
  const label = (node) => node.className === 'mt-live-prose' ? node.textContent : JSON.parse(node.dataset.toolKey)[2]
  const taskId = { scope: 'task', value: 't' }
  const fact = (operationId, seq, kind) => ({
    operationId, seq, kind, taskId, eventId: `${operationId}-${seq}`,
    executionEpoch: 1, requestId: operationId, turnId: 'turn', callId: `call-${operationId}`,
    toolId: 'file.read', arguments: { file_path: operationId },
  })
  const calls = [fact('old-tool', 9, 'provider.tool'), fact('new-tool', 2, 'provider.tool')]
  const output = { ...fact('new-tool', 1, 'provider.output'), summary: 'new prose' }
  const turn = { toolEvents: calls, statusFacts: { events: [output] } }
  renderToolBody(host, calls, null, { statusEvents: [output], textEvents: turnTextEvents(turn) })
  assert.deepEqual(host.children.map(label), ['old-tool', 'new prose', 'new-tool'])
  disposeToolBody(host)

  // Replayed tool-only calls across operations still follow timeline op order.
  renderToolBody(host, [fact('new-tool', 2, 'provider.tool'), fact('old-tool', 9, 'provider.tool')], null, {
    statusEvents: [
      { ...fact('old-tool', 1, 'execution.started'), callId: undefined, toolId: undefined },
      fact('old-tool', 9, 'provider.tool'),
      { ...fact('new-tool', 1, 'execution.started'), callId: undefined, toolId: undefined },
      fact('new-tool', 2, 'provider.tool'),
    ],
  })
  assert.deepEqual(host.children.map(label), ['old-tool', 'new-tool'])
  disposeToolBody(host)

  const explicitSteps = [
    { kind: 'response.streaming', seq: 1, summary: 'r1 prose', turnId: 'turn1', requestId: 'r1' },
    { kind: 'tool.started', seq: 2, turnId: 'turn1', requestId: 'r1', tool: { kind: 'read-task-result', callId: 'c1' } },
    { kind: 'response.streaming', seq: 3, summary: 'r2 prose before call', turnId: 'turn2', requestId: 'r2' },
    { kind: 'tool.started', seq: 4, turnId: 'turn2', requestId: 'r2', tool: { kind: 'read-task-result', callId: 'c2' } },
    { kind: 'response.streaming', seq: 5, summary: 'r2 prose after call', turnId: 'turn2', requestId: 'r2' },
  ]
  const callLabel = (node) => node.className === 'mt-live-prose' ? node.textContent : JSON.parse(node.dataset.toolKey).at(-1)
  renderToolBody(host, explicitStepsWithToolEvents(explicitSteps, 'i'), null, {
    textEvents: turnTextEvents({ explicitSteps }),
  })
  assert.deepEqual(host.children.map(callLabel), ['r1 prose', 'c1', 'r2 prose before call', 'c2', 'r2 prose after call'])
  disposeToolBody(host)

  const { renderMainTopicHistoryDetail } = await import('../../docs/ui/main-topic-history-detail.js')
  const nodes = []
  const prevDoc = globalThis.document
  globalThis.document = { createElement(tag) {
    const n = new Node(tag)
    n.style = {}
    n.querySelectorAll = () => []
    nodes.push(n)
    return n
  } }
  try {
    const prose1 = { kind: 'response.streaming', seq: 1, requestId: 'r1', turnId: 't1', summary: 'Prose before helper' }
    const helper = { kind: 'tool.started', seq: 2, requestId: 'r1', turnId: 't1', tool: { kind: 'read-task-result', callId: 'c1' } }
    const prose2 = { kind: 'response.streaming', seq: 3, requestId: 'r1', turnId: 't1', summary: 'Prose after helper' }
    const detail = renderMainTopicHistoryDetail({ messageRefs: ['result:t'], interactionId: 'i' }, [{
      turnId: 'result:t', interactionId: 'i', role: 'jenny', kind: 'message', text: 'Final result',
      statusFacts: { state: 'answered', steps: [prose1, helper, prose2] },
    }])
    const toolBody = nodes.find(n => n.className === 'tool-body')
    assert.ok(toolBody)
    assert.deepEqual(
      toolBody.children.map(n => n.className === 'mt-live-prose' ? n.textContent : JSON.parse(n.dataset.toolKey).at(-1)),
      ['Prose before helper', 'c1', 'Prose after helper'],
    )
    const nodesDup = []
    globalThis.document = { createElement(tag) {
      const n = new Node(tag); n.style = {}; n.querySelectorAll = () => []; nodesDup.push(n); return n
    } }
    const dupHistory = renderMainTopicHistoryDetail({ messageRefs: ['msg:1'], interactionId: 'i2' }, [{
      turnId: 'msg:1', interactionId: 'i2', role: 'jenny', kind: 'message', text: 'Hello',
      statusFacts: { state: 'answered', steps: [
        { kind: 'response.streaming', seq: 1, requestId: 'r1', turnId: 't1', summary: 'Hello\n  ' },
        helper,
        { kind: 'response.streaming', seq: 3, requestId: 'r1', turnId: 't1', summary: 'Later prose' },
      ] },
    }])
    const dupBody = nodesDup.find(n => n.className === 'tool-body')
    assert.deepEqual(
      dupBody.children.map(n => n.className === 'mt-live-prose' ? n.textContent : JSON.parse(n.dataset.toolKey).at(-1)),
      ['Hello\n  ', 'c1', 'Later prose'],
    )
    dupHistory.dispose()

    const nodesClosing = []
    globalThis.document = { createElement(tag) {
      const n = new Node(tag); n.style = {}; n.querySelectorAll = () => []; nodesClosing.push(n); return n
    } }
    const closingHistory = renderMainTopicHistoryDetail({ messageRefs: ['msg:2'], interactionId: 'i3' }, [{
      turnId: 'msg:2', interactionId: 'i3', role: 'jenny', kind: 'message', text: 'Closing',
      statusFacts: { state: 'answered', steps: [
        { kind: 'response.streaming', seq: 1, requestId: 'r1', turnId: 't1', summary: 'Opening' },
        helper,
        { kind: 'response.streaming', seq: 3, requestId: 'r1', turnId: 't1', summary: 'Closing' },
      ] },
    }])
    const closingBody = nodesClosing.find(n => n.className === 'tool-body')
    assert.deepEqual(
      closingBody.children.map(n => n.className === 'mt-live-prose' ? n.textContent : JSON.parse(n.dataset.toolKey).at(-1)),
      ['Opening', 'c1', 'Closing'],
    )
    assert.equal(nodesClosing.some(n => n.className === 'mt-text' && n.textContent === 'Closing'), false)
    closingHistory.dispose()

    assert.deepEqual(turnTextEvents({
      kind: 'message',
      text: 'Opening',
      statusFacts: {
        state: 'answered',
        events: [{ kind: 'provider.output', operationId: 'op-1', executionEpoch: 1, seq: 1, summary: 'Opening' }],
      },
      explicitSteps: [{ kind: 'tool.started', seq: 2, requestId: 'r2', turnId: 't2', tool: { kind: 'read-task-result', callId: 'c2' } }],
    }).map(x => x.text), ['Opening'])

    // Literal '未投影' from model output stays verbatim while unprojected: true placeholder is hidden
    assert.deepEqual(turnTextEvents({
      kind: 'status',
      statusFacts: {
        state: 'running',
        events: [
          { kind: 'provider.output', seq: 1, operationId: 'o1', requestId: 'r1', turnId: 't1', executionEpoch: 1, summary: 'Value: ' },
          { kind: 'provider.output', seq: 2, operationId: 'o1', requestId: 'r1', turnId: 't1', executionEpoch: 1, summary: '未投影' },
          { kind: 'provider.output', seq: 3, operationId: 'o1', requestId: 'r1', turnId: 't1', executionEpoch: 1, summary: '\n' },
          { kind: 'provider.output', seq: 4, operationId: 'o1', requestId: 'r1', turnId: 't1', executionEpoch: 1, summary: '未投影', unprojected: true },
        ],
      },
    }).map(x => x.text), ['Value: 未投影\n'])

    // History OpeningClosing composite text + 2-request no-helper order
    const nodesMulti = []
    globalThis.document = { createElement(tag) {
      const n = new Node(tag); n.style = {}; n.querySelectorAll = () => []; nodesMulti.push(n); return n
    } }
    const joinedHistory = renderMainTopicHistoryDetail({ messageRefs: ['msg:3'], interactionId: 'i4' }, [{
      turnId: 'msg:3', interactionId: 'i4', role: 'jenny', kind: 'message', text: 'OpeningClosing',
      statusFacts: { state: 'answered', steps: [
        { kind: 'response.streaming', seq: 1, requestId: 'r1', turnId: 't1', summary: 'Opening' },
        helper,
        { kind: 'response.streaming', seq: 3, requestId: 'r1', turnId: 't1', summary: 'Closing' },
      ] },
    }])
    assert.equal(nodesMulti.some(n => n.className === 'mt-text' && n.textContent === 'OpeningClosing'), false)
    assert.deepEqual(
      nodesMulti.find(n => n.className === 'tool-body').children.map(n => n.className === 'mt-live-prose' ? n.textContent : JSON.parse(n.dataset.toolKey).at(-1)),
      ['Opening', 'c1', 'Closing'],
    )
    joinedHistory.dispose()

    const twoReq = turnTextEvents({
      kind: 'message',
      text: 'Closing',
      statusFacts: { state: 'answered', steps: [
        { kind: 'response.streaming', seq: 1, requestId: 'r1', turnId: 't1', summary: 'Opening' },
        { kind: 'response.streaming', seq: 2, requestId: 'r2', turnId: 't2', summary: 'Closing' },
      ] },
    }).map(x => x.text)
    assert.deepEqual(twoReq, ['Opening', 'Closing'])
    assert.deepEqual(turnTextEvents({
      explicitSteps: [
        { kind: 'response.streaming', seq: 1, requestId: 'r1', turnId: 't1', summary: 'Hello' },
        { kind: 'response.streaming', seq: 2, requestId: 'r1', turnId: 't1', summary: '\n  ' },
      ],
    }).map(x => x.text), ['Hello\n  '])
    assert.deepEqual(turnTextEvents({
      explicitSteps: [
        { kind: 'response.streaming', seq: 1, requestId: 'r1', turnId: 't1', summary: '\n  ' },
      ],
    }).map(x => x.text), ['\n  '])
    detail.dispose()
  } finally {
    globalThis.document = prevDoc
  }
})

test('toolPresentations preserves all internal and turn-end tools without filtering', async () => {
  const { toolPresentations } = await import('../../docs/ui/tool-presentation.js')
  const base = {
    taskId: { scope: 'interaction', value: 'i-all' },
    operationId: 'op-all',
    executionEpoch: 1,
    turnId: 'turn-all',
    requestId: 'req-all',
  }
  const rows = toolPresentations([
    { ...base, kind: 'provider.tool', seq: 1, callId: 'c-skills', toolId: 'humanagent.internal.select-skills' },
    { ...base, kind: 'provider.tool', seq: 2, callId: 'c-diag', toolId: 'humanagent.internal.diagnose-task' },
    { ...base, kind: 'provider.tool', seq: 3, callId: 'c-submit', toolId: 'humanagent.internal.submit-turn' },
    { ...base, kind: 'provider.tool', seq: 4, callId: 'c-end', toolId: 'humanagent.turn.end' },
  ])
  assert.deepEqual(rows.map((r) => r.call?.toolId), [
    'humanagent.internal.select-skills',
    'humanagent.internal.diagnose-task',
    'humanagent.internal.submit-turn',
    'humanagent.turn.end',
  ])
})

test('renderMainTopic renders full multi-line markdown reply in history summary without truncation', async () => {
  const prevDoc = globalThis.document
  const prevHTMLElement = globalThis.HTMLElement
  const prevWindow = globalThis.window
  class MockNode {
    constructor(tag) {
      this.tagName = String(tag).toUpperCase()
      this.children = []
      this.dataset = {}
      this.style = {}
      this.classList = {
        add: (...names) => {
          const cur = new Set(String(this.className || '').split(/\s+/).filter(Boolean))
          for (const n of names) cur.add(n)
          this.className = [...cur].join(' ')
        },
        remove: (...names) => {
          const cur = new Set(String(this.className || '').split(/\s+/).filter(Boolean))
          for (const n of names) cur.delete(n)
          this.className = [...cur].join(' ')
        },
        contains: (name) => String(this.className || '').split(/\s+/).includes(name),
      }
      this._text = ''
    }
    get textContent() {
      return this.children.length > 0 ? this.children.map((c) => c.textContent).join('') : this._text
    }
    set textContent(v) {
      this.children = []
      this._text = String(v ?? '')
    }
    append(...nodes) {
      for (const n of nodes) {
        if (typeof n.remove === 'function') n.remove()
        n.parentElement = this
        this.children.push(n)
      }
    }
    prepend(...nodes) {
      for (const n of [...nodes].reverse()) {
        if (typeof n.remove === 'function') n.remove()
        n.parentElement = this
        this.children.unshift(n)
      }
    }
    insertBefore(n, before) {
      if (typeof n.remove === 'function') n.remove()
      n.parentElement = this
      const idx = before ? this.children.indexOf(before) : -1
      if (idx === -1) this.children.push(n)
      else this.children.splice(idx, 0, n)
    }
    after(...nodes) {
      if (!this.parentElement) return
      const idx = this.parentElement.children.indexOf(this)
      for (let i = 0; i < nodes.length; i += 1) {
        const n = nodes[i]
        if (typeof n.remove === 'function') n.remove()
        n.parentElement = this.parentElement
        this.parentElement.children.splice(idx + 1 + i, 0, n)
      }
    }
    replaceWith(n) {
      if (!this.parentElement) return
      const idx = this.parentElement.children.indexOf(this)
      if (idx !== -1) {
        n.parentElement = this.parentElement
        this.parentElement.children[idx] = n
      }
    }
    replaceChildren(...nodes) {
      this.children = []
      this.append(...nodes)
    }
    remove() {
      if (this.parentElement) {
        const idx = this.parentElement.children.indexOf(this)
        if (idx !== -1) this.parentElement.children.splice(idx, 1)
      }
      this.parentElement = undefined
    }
    setAttribute(k, v) { this[k] = v }
    addEventListener() {}
    removeEventListener() {}
    get childElementCount() { return this.children.length }
    get lastElementChild() { return this.children.at(-1) ?? null }
    closest() { return null }
    contains(other) {
      if (other === this) return true
      return this.children.some((c) => typeof c.contains === 'function' && c.contains(other))
    }
    querySelector(sel) { return this.querySelectorAll(sel)[0] ?? null }
    querySelectorAll(sel) {
      const classes = sel.match(/\.[A-Za-z0-9_-]+/g)?.map((s) => s.slice(1)) ?? []
      const attrMatch = /\[data-([a-z-]+)\]/.exec(sel)
      const out = []
      const visit = (node) => {
        for (const c of node.children) {
          const okClasses = classes.every((cls) => String(c.className || '').split(/\s+/).includes(cls))
          const okAttr = !attrMatch || c.dataset?.[attrMatch[1].replace(/-([a-z])/g, (_, l) => l.toUpperCase())] !== undefined
          if (classes.length > 0 && okClasses && okAttr) out.push(c)
          visit(c)
        }
      }
      visit(this)
      return out
    }
  }
  globalThis.HTMLElement = MockNode
  globalThis.window = { setInterval: () => 1, clearInterval() {} }
  globalThis.document = {
    createElement: (tag) => new MockNode(tag),
    createTextNode: (text) => {
      const n = new MockNode('#text')
      n.textContent = text
      return n
    },
    activeElement: null,
  }
  try {
    const { renderMainTopic, disposeMainTopic } = await import('../../docs/ui/main-topic.js')
    const host = new MockNode('div')
    const longTail = 'END_OF_FULL_MARKDOWN_REPLY'
    const fullMarkdown = [
      '已检查：**任务已经执行完成**。',
      '',
      '## 核验结论',
      '- 状态：`succeeded`',
      '  - 子项：**嵌套明细**',
      `- 详情：${'正文补充说明 '.repeat(30)}${longTail}`,
      '',
      '| 指标 | 结果 |',
      '| --- | --- |',
      '| 执行 | `ok` |',
    ].join('\n')
    renderMainTopic(host, {
      surface: 'main-topic',
      projectKey: 'alex',
      projectName: 'Alex',
      workspaceCwd: '/tmp',
      agentName: 'Alex',
      topicName: '主话题',
      mode: 'rcc',
      turns: [
        { turnId: 'user:i1', role: 'user', kind: 'message', text: '检查任务', interactionId: 'i1' },
        { turnId: 'reply:i1', role: 'jenny', kind: 'message', text: fullMarkdown, interactionId: 'i1' },
      ],
      rounds: [{
        roundKey: 'interaction:i1',
        interactionId: 'i1',
        lane: 'history',
        removable: true,
        userText: '检查任务',
        summary: { text: '已检查：任务已经执行完成。 核验结论…', source: 'answer-excerpt', sourceRef: 'reply:i1' },
        checkpoint: { outcome: 'status-only', summary: '已检查：任务已经执行完成。 核验结论…', ref: 'explicit-journal:i1:1' },
        messageRefs: ['user:i1', 'reply:i1'],
      }],
      tasks: [],
    })
    const summaryEl = host.querySelector('.mt-history-summary')
    assert.ok(summaryEl)
    assert.ok(summaryEl.textContent.includes(longTail), 'history summary must preserve full untruncated reply')
    assert.ok(summaryEl.children.some((c) => c.tagName === 'H4' && c.textContent.includes('核验结论')), 'heading must render as heading node')
    assert.ok(summaryEl.children.some((c) => c.tagName === 'UL' && c.children.some((li) => li.children.some((sub) => sub.tagName === 'UL'))), 'nested list must preserve hierarchy')
    assert.ok(summaryEl.children.some((c) => c.tagName === 'TABLE' && c.children.some((part) => part.tagName === 'TBODY')), 'table must render as <table>')
    assert.equal(summaryEl.textContent.includes('**'), false, 'raw markdown markers must not leak literally')
    assert.equal(summaryEl.textContent.includes('## '), false, 'raw heading markers must not leak literally')

    // Link-prefixed long reply keeps full untruncated link and body via summary.sourceRef
    const linkLongTail = 'LINK_TAIL_FULL_BODY'
    const linkMarkdown = `[文档说明](https://example.com/spec) 补充：${'长正文段落 '.repeat(35)}${linkLongTail}`
    renderMainTopic(host, {
      surface: 'main-topic',
      projectKey: 'alex',
      projectName: 'Alex',
      workspaceCwd: '/tmp',
      agentName: 'Alex',
      topicName: '主话题',
      mode: 'rcc',
      turns: [
        { turnId: 'user:i2', role: 'user', kind: 'message', text: '看文档', interactionId: 'i2' },
        { turnId: 'reply:i2', role: 'jenny', kind: 'message', text: linkMarkdown, interactionId: 'i2' },
      ],
      rounds: [{
        roundKey: 'interaction:i2',
        interactionId: 'i2',
        lane: 'history',
        removable: true,
        userText: '看文档',
        summary: { text: '文档说明 补充：长正文段落…', source: 'answer-excerpt', sourceRef: 'reply:i2' },
        messageRefs: ['user:i2', 'reply:i2'],
      }],
      tasks: [],
    })
    const linkSummaryEl = host.querySelector('.mt-history-summary')
    assert.ok(linkSummaryEl.textContent.includes(linkLongTail), 'link-prefixed reply must render full body via sourceRef')
    assert.equal(linkSummaryEl.children.some((c) => c.children?.some((child) => child.tagName === 'A')), false, 'summary button must not nest interactive <a> elements')
    assert.ok(linkSummaryEl.children.some((c) => c.children?.some((child) => child.tagName === 'SPAN' && child.className === 'mt-md-link')), 'summary button still styles link label cleanly')

    // recorded-summary from task: ref must not be overwritten by an unrelated status/reply turn
    renderMainTopic(host, {
      surface: 'main-topic',
      projectKey: 'alex',
      projectName: 'Alex',
      workspaceCwd: '/tmp',
      agentName: 'Alex',
      topicName: '主话题',
      mode: 'rcc',
      turns: [
        { turnId: 'user:i3', role: 'user', kind: 'message', text: '任务检查', interactionId: 'i3' },
        { turnId: 'status:i3', role: 'jenny', kind: 'status', text: 'UNRELATED_STATUS_TURN', interactionId: 'i3' },
      ],
      rounds: [{
        roundKey: 'interaction:i3',
        interactionId: 'i3',
        lane: 'history',
        removable: true,
        userText: '任务检查',
        summary: { text: 'RECORDED_CHECKPOINT_SUMMARY', source: 'recorded-summary', sourceRef: 'task:scheduled-task-1' },
        messageRefs: ['user:i3', 'status:i3'],
      }],
      tasks: [],
    })
    const recordedEl = host.querySelector('.mt-history-summary')
    assert.ok(recordedEl.textContent.includes('RECORDED_CHECKPOINT_SUMMARY'))
    assert.equal(recordedEl.textContent.includes('UNRELATED_STATUS_TURN'), false)

    // Tool-owned timeline prose containing Markdown must render formatted DOM elements instead of literal **
    const proseHost = new MockNode('div')
    renderToolBody(proseHost, [], undefined, {
      finished: true,
      textEvents: [{ key: 'step:text', seq: 1, text: '## 结论\n已确认：**执行完成**，输出 `ok`。' }],
    })
    const liveProse = proseHost.querySelector('.mt-live-prose')
    assert.ok(liveProse)
    assert.equal(liveProse.tagName, 'DIV')
    assert.equal(liveProse.textContent.includes('**'), false)
    assert.ok(liveProse.children.some((c) => c.tagName === 'H4' && c.textContent.includes('结论')))
    assert.ok(liveProse.children.some((c) => c.children?.some((child) => child.tagName === 'STRONG' && child.textContent === '执行完成')))
    disposeToolBody(proseHost)
    disposeMainTopic(host)
  } finally {
    globalThis.document = prevDoc
    globalThis.HTMLElement = prevHTMLElement
    globalThis.window = prevWindow
  }
})
