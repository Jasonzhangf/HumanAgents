import { element } from './runtime-api.js'
import { renderMarkdown } from './markdown.js'
import { fileSemantics } from './tool-file-semantics.js'
import { shellSemantics } from './tool-shell-semantics.js'
import { taskSemantics } from './tool-task-semantics.js'
import { createDetailDisclosure } from './detail-disclosure.js'
import { explainedToolErrorReason } from './task-blocker.js'
import { isSupersededEvent, supersededEventSet } from './conversation-status.js'

const FILE_TOOLS = new Set(['file.read', 'file.write', 'file.edit', 'file.search', 'file.list', 'web.search'])
const TURN_END_TOOLS = new Set(['humanagent.turn.end', 'humanagent_turn_end', 'humanagent.internal.submit-turn'])
const RAW_TEXT_TOOLS = new Set(['bash', 'file.read'])
const DIFF_TOOLS = new Set(['file.write', 'file.edit'])

// One pure interpretation supplies both the immediate call and loaded result.
// An explicit tool-call purpose takes precedence over the module-derived title.
export function toolSemantics(toolId, args, report) {
  const interpret = FILE_TOOLS.has(toolId) ? fileSemantics : toolId === 'bash' ? shellSemantics : taskSemantics
  const base = interpret(toolId, args, report)
  const purpose = typeof args?.purpose === 'string' ? args.purpose.trim() : ''
  if (!purpose) return base
  const boundedPurpose = purpose.length > 240 ? `${purpose.slice(0, 239)}…` : purpose
  return {
    ...base,
    title: boundedPurpose,
    ...(base.workSummary === boundedPurpose ? { workSummary: undefined } : {}),
  }
}

// Public execution identity only. A missing call identity never joins two facts.
function callKey(event) {
  if (!event.taskId?.value || !event.operationId || !Number.isSafeInteger(event.executionEpoch) || !event.callId) return undefined
  return JSON.stringify([event.taskId.scope, event.taskId.value, event.operationId, event.executionEpoch,
    event.turnId, event.requestId, event.callId])
}

export function toolPresentations(events = []) {
  const rows = new Map()
  for (const event of events) {
    if (event.kind !== 'provider.tool' && event.kind !== 'provider.tool-result') continue
    const key = callKey(event) ?? JSON.stringify(['unmatched', event.eventId, event.seq, rows.size])
    const row = rows.get(key) ?? { key }
    if (event.kind === 'provider.tool') row.call = event
    else row.result = event
    rows.set(key, row)
  }
  return [...rows.values()].map((row) => {
    const result = row.result
    return {
      ...row,
      ...(result?.status === 'succeeded' && result.outputRef && result.outputDigest && callKey(result) !== undefined
        ? { outputTarget: { taskId: result.taskId, operationId: result.operationId, executionEpoch: result.executionEpoch, seq: result.seq } }
        : {}),
    }
  })
}

export function toolOutputText(toolId, report) {
  if (toolId === 'file.read' && typeof report?.content === 'string') return visibleText(report.content)
  if (toolId === 'bash' && report !== null && typeof report === 'object' && !Array.isArray(report)) {
    const exit = Number.isInteger(report.exitCode) ? report.exitCode : undefined
    const interrupted = report.timedOut === true || report.aborted === true || typeof report.signal === 'string'
    const outcome = interrupted ? '命令已中断' : exit === 0 ? '命令退出成功' : exit !== undefined ? '命令退出失败' : '命令退出状态未提供'
    const flag = (value) => value === true ? '是' : value === false ? '否' : '未提供'
    return [
      outcome, `退出码：${exit ?? (report.exitCode === null ? '无（null）' : '未提供')}`,
      `超时：${flag(report.timedOut)}`, `取消：${flag(report.aborted)}`,
      `信号：${typeof report.signal === 'string' ? report.signal : report.signal === null ? '无' : '未提供'}`,
      ...['stdout', 'stderr'].map((name) => {
        const stream = report[name]
        const label = name === 'stdout' ? '标准输出（stdout）' : '标准错误（stderr）'
        const truncation = stream?.truncated === true ? ' · 已截断，仅显示保留部分' : ''
        return `${label}${truncation}\n${typeof stream?.text === 'string' ? visibleText(stream.text) : '（未提供）'}`
      }),
    ].join('\n\n')
  }
  return typeof report === 'string' ? visibleText(report) : JSON.stringify(report, null, 2) ?? '（结果正文未提供）'
}

function visibleText(value) { return value === '' ? '（空字符串）' : value }

const STATUS = Object.freeze({ succeeded: '执行成功', failed: '执行失败', blocked: '执行受阻', cancelled: '已取消', unknown: '结果状态未知' })
const ACTOR = Object.freeze({ orchestration: '编排 Agent', execution: '执行 Agent', reviewer: '审查 Agent', planner: '规划 Agent' })
const bodies = new WeakMap()
const bodyPlaceholders = new Set(['尚无结果正文', '等待结果正文'])

function explainsCompletedResult(value) {
  const usefulSummary = typeof value.summary === 'string'
    && value.summary.trim() !== '' && !bodyPlaceholders.has(value.summary)
  const usefulLine = value.lines?.some(line => line.text && !bodyPlaceholders.has(line.text)
    && !line.text.startsWith('调用参数：'))
  return usefulSummary || usefulLine
}

function toolCard(row, readOutput, previous, finished) {
  const card = previous?.node ?? element('section', undefined, 'tool-card')
  previous?.dispose()
  for (const child of [...card.children]) child.remove()
  let active = true
  let observer
  card.dataset.toolKey = row.key
  const toolId = row.call?.toolId ?? row.result?.toolId
  const argumentsValue = row.call?.arguments ?? row.result?.arguments
  const execution = row.call?.execution ?? row.result?.execution
  card.dataset.toolClass = row.call?.toolClass ?? row.result?.toolClass ?? 'execution'
  if (toolId) card.dataset.toolId = toolId
  if (execution?.runtimeId) card.dataset.runtimeId = execution.runtimeId
  const semantic = element('div', undefined, 'tool-semantic')
  const commandPreview = toolId === 'bash' ? element('pre', '', 'tool-command-preview') : undefined
  if (commandPreview) commandPreview.hidden = true
  let immediateSemantics
  function present(report) {
    const value = toolSemantics(toolId, argumentsValue, report)
    if (report === undefined) immediateSemantics = value
    for (const child of [...semantic.children]) child.remove()
    if (value.title) semantic.append(element('strong', value.title, 'tool-title'))
    if (value.subject) semantic.append(element('p', value.subject, 'tool-path'))
    if (value.workSummary && value.workSummary !== value.subject && value.workSummary !== value.title) {
      semantic.append(element('p', value.workSummary, 'tool-work-summary'))
    }
    if (value.workdir) semantic.append(element('p', `工作目录：${value.workdir}`, 'tool-workdir'))
    if (value.summary && report !== undefined) semantic.append(element('p', value.summary, 'tool-summary'))
    if (commandPreview) {
      if (report !== undefined && value.lines?.length) {
        const stderrLines = value.lines.filter(line => line.text.startsWith('标准错误：'))
        const stdoutLines = value.lines.filter(line => !line.text.startsWith('标准错误：'))
        const previewRows = stderrLines.length && stdoutLines.length
          ? [...stdoutLines.slice(0, 2), ...stderrLines.slice(0, 2)].map(line => line.text)
          : value.lines.slice(0, 4).map(line => line.text)
        const moreCount = value.lines.length > previewRows.length
          ? `\n… 还有 ${value.lines.length - previewRows.length} 行（见完整结果）`
          : ''
        commandPreview.textContent = previewRows.join('\n') + moreCount
        commandPreview.hidden = false
      } else {
        commandPreview.textContent = ''
        commandPreview.hidden = true
      }
    }
    if (!RAW_TEXT_TOOLS.has(toolId) && value.lines?.length) {
      const diff = DIFF_TOOLS.has(toolId)
      const lines = value.lines.filter(line => !bodyPlaceholders.has(line.text)
        && !/^(?:调用参数|工具返回|错误)：/.test(line.text))
      if (!lines.length) return
      const preview = diff ? element('pre', undefined, 'tool-preview') : element('ul', undefined, 'tool-highlights')
      for (const line of diff ? lines : lines.slice(0, 3)) {
        const prefix = diff ? { add: '+ ', remove: '- ', context: '  ' }[line.kind] ?? '' : ''
        const node = element(diff ? 'span' : 'li', prefix + line.text, diff ? 'tool-preview-line' : undefined)
        node.dataset.kind = line.kind
        preview.append(node)
      }
      semantic.append(preview)
    }
  }
  present(undefined)
  let explainedError = false
  if (row.result?.error) {
    const error = row.result.error
    const explainedReason = explainedToolErrorReason(error)
    explainedError = row.call !== undefined && explainedReason !== undefined
    const message = explainedReason ?? (error.code === 'active-turn.non-selection.unreturned'
      ? '执行方尚未返回结果，暂时不能记录取舍。' : error.message)
    card.append(element('p', [error.code, message].filter(Boolean).join(' · '), 'tool-error'))
  }
  if (Object.hasOwn(ACTOR, execution?.role)) card.append(element('span', ACTOR[execution.role], 'tool-actor muted'))
  card.append(semantic)
  if (commandPreview) card.append(commandPreview)
  if (card.dataset.toolClass === 'internal-helper') card.append(element('span', '内部步骤', 'tool-kind-chip'))
  const status = row.result?.status
  const state = row.result
    ? status === 'succeeded'
      ? undefined
      : row.result.error
        ? undefined
        : (STATUS[status] || '结果状态未提供')
    : finished ? '结果未记录' : undefined
  if (!explainedError && state) card.append(element('p', row.call ? state : `${state} · 结果关联缺失`, 'tool-state'))
  else if (!explainedError && !row.call && row.result && status !== 'succeeded') {
    card.append(element('p', '结果关联缺失', 'tool-state'))
  }
  const elapsed = element('time', '', 'tool-elapsed')
  elapsed.hidden = true
  let elapsedTimer
  if (!row.result && !finished && typeof window !== 'undefined' && typeof window.setInterval === 'function') {
    const started = Date.parse(row.call?.occurredAt)
    if (Number.isFinite(started)) {
      const paintElapsed = () => {
        elapsed.textContent = `${Math.max(0, Math.floor((Date.now() - started) / 1000))} 秒`
        elapsed.hidden = false
      }
      paintElapsed()
      elapsedTimer = window.setInterval(paintElapsed, 1000)
    }
  }
  card.append(elapsed)
  card.dataset.status = row.result?.status || (finished ? 'unknown' : 'pending')
  const facts = createDetailDisclosure(element, '调用参数与证据', 'tool-facts')
  const details = facts.content
  facts.onFirstOpen(() => {
    if (toolId === 'bash' && (row.call || argumentsValue)) {
      const args = argumentsValue
      if (typeof args?.description === 'string') details.append(element('p', args.description, 'tool-description'))
      details.append(element('p', '命令（原文，Bash -c）', 'tool-command-label'))
      details.append(element('pre', typeof args?.command === 'string' ? visibleText(args.command) : '（命令未提供）', 'tool-command'))
      details.append(element('p', `工作目录：${typeof args?.workdir === 'string' && args.workdir.trim() !== '' ? args.workdir : '绑定项目目录（实际路径未提供）'}`, 'tool-path'))
    }
    if (argumentsValue !== undefined) details.append(element('pre', JSON.stringify(argumentsValue, null, 2), 'tool-arguments'))
    details.append(element('pre', JSON.stringify({
      taskId: (row.call ?? row.result).taskId, operationId: (row.call ?? row.result).operationId,
      executionEpoch: (row.call ?? row.result).executionEpoch,
      callId: (row.call ?? row.result).callId, calledAt: row.call?.occurredAt,
      returnedAt: row.result?.occurredAt, outputRef: row.result?.outputRef,
      outputRefs: row.result?.outputRefs,
      error: row.result?.error,
      execution,
      evidenceRefs: row.result?.evidenceRefs,
    }, null, 2)))
  })
  card.append(facts.root)
  const targetKey = JSON.stringify(row.outputTarget)
  const stateCache = previous && previous.reader === readOutput && previous.targetKey === targetKey ? previous.stateCache : {}
  if (row.outputTarget) {
    const reportDetail = createDetailDisclosure(element, '读取完整结果', 'tool-result-detail')
    const button = reportDetail.button
    button.className = 'tool-read-output'
    const feedback = element('p', '', 'tool-read-feedback')
    feedback.setAttribute('role', 'status')
    const output = element('pre', '', 'tool-output')
    output.hidden = true
    const rawDetail = createDetailDisclosure(element, '报告原文', 'tool-raw-report')
    const raw = rawDetail.root
    raw.hidden = true
    rawDetail.onFirstOpen(() => {
      rawDetail.content.append(element('pre', typeof stateCache.report === 'string' ? visibleText(stateCache.report) : JSON.stringify(stateCache.report, null, 2) ?? '（结果正文未提供）', 'tool-report-original'))
    })
    let expand = stateCache.expanded ?? false
    function showReport() {
      present(stateCache.report)
      // Structured reports have one full representation, in the raw details.
      // File and shell text keep their useful reader without a second JSON copy.
      const hasText = toolId === 'file.read' && typeof stateCache.report?.content === 'string'
        || toolId === 'bash' && (typeof stateCache.report === 'string' || stateCache.report !== null && typeof stateCache.report === 'object' && !Array.isArray(stateCache.report))
      if (expand && hasText) output.textContent = toolOutputText(toolId, stateCache.report)
      output.hidden = !expand || !hasText
      raw.hidden = !stateCache.loaded
      feedback.textContent = '完整结果已读取'
      button.textContent = '查看完整结果'
    }
    async function load() {
      if (stateCache.loaded) { showReport(); return }
      button.disabled = true
      feedback.textContent = '正在读取完整结果…'
      try {
        // Visibility and explicit expansion share the same in-flight read.
        stateCache.pending ??= Promise.resolve(readOutput(row.outputTarget)).then((report) => {
          stateCache.report = report
          stateCache.loaded = true
        }).finally(() => { stateCache.pending = undefined })
        await stateCache.pending
        if (!active || !card.isConnected) return
        showReport()
        observer?.disconnect()
      } catch (error) {
        if (!active || !card.isConnected) return
        feedback.textContent = `结果不可读：${error?.code ? `${error.code} · ` : ''}${error?.message || String(error)}${error?.nextAction ? `\n恢复提示：${error.nextAction}` : ''}`
        button.textContent = '重试读取完整结果'
      } finally {
        button.disabled = false
      }
    }
    button.addEventListener('click', async () => {
      if (stateCache.loaded) {
        expand = true
        stateCache.expanded = expand
        showReport()
        return
      }
      expand = true
      stateCache.expanded = true
      await load()
    })
    reportDetail.content.append(feedback, output, raw)
    card.append(reportDetail.root)
    if (stateCache.loaded) showReport()
    else if (typeof IntersectionObserver === 'function') {
      observer = new IntersectionObserver((entries) => {
        if (!active || !card.isConnected) { observer.disconnect(); return }
        if (entries.some((entry) => entry.target === card && entry.isIntersecting)) {
          observer.disconnect()
          void load()
        }
      })
      observer.observe(card)
    }
    return {
      node: card, targetKey, stateCache,
      openDialogs() { return { facts: Boolean(facts.dialog.open), report: Boolean(reportDetail.dialog.open), raw: Boolean(rawDetail.dialog.open) } },
      restoreDialogs(state) {
        if (state?.facts) facts.open()
        if (state?.report) reportDetail.open()
        if (state?.raw) rawDetail.open()
      },
      dispose() { active = false; if (elapsedTimer !== undefined && typeof window !== 'undefined') window.clearInterval(elapsedTimer); observer?.disconnect(); rawDetail.dispose(); reportDetail.dispose(); facts.dispose() },
    }
  }
  return {
    node: card, targetKey, stateCache,
    openDialogs() { return { facts: Boolean(facts.dialog.open), report: false, raw: false } },
    restoreDialogs(state) { if (state?.facts) facts.open() },
    dispose() { active = false; if (elapsedTimer !== undefined && typeof window !== 'undefined') window.clearInterval(elapsedTimer); observer?.disconnect(); facts.dispose() },
  }
}

export function disposeToolBody(host) {
  for (const item of bodies.get(host)?.values() ?? []) { item.dispose(); item.node.remove() }
  bodies.delete(host)
}

const IGNORED_STEP_SUMMARIES = new Set(['模型正在输出', '模型正在思考', '内置工具已调用', '内置工具已返回'])

const eventOperationKey = (item) => {
  const isExplicitStep = item?.kind === 'response.streaming' || item?.kind === 'tool.started' || item?.kind === 'tool.finished'
  const opId = item?.operationId || (isExplicitStep ? (item.requestId || 'explicit-intake') : '')
  if (!opId) return ''
  const epoch = Number.isSafeInteger(item?.executionEpoch) ? item.executionEpoch : (isExplicitStep ? 1 : 0)
  return JSON.stringify([opId, epoch])
}

function orderOperations(sources = []) {
  const firstSeen = new Map()
  const minTime = new Map()
  const edges = new Map()
  const addOp = (ok, occurredAt) => {
    if (!ok) return
    if (!firstSeen.has(ok)) firstSeen.set(ok, firstSeen.size)
    const ms = typeof occurredAt === 'string' ? Date.parse(occurredAt) : NaN
    if (Number.isFinite(ms) && (!minTime.has(ok) || ms < minTime.get(ok))) minTime.set(ok, ms)
  }
  const lists = []
  for (const source of sources) {
    const ops = []
    for (const item of Array.isArray(source) ? source : []) {
      const ok = item?.opKey || eventOperationKey(item)
      if (!ok) continue
      addOp(ok, item?.occurredAt)
      if (ops.at(-1) !== ok) ops.push(ok)
    }
    lists.push(ops)
  }
  const indegree = new Map([...firstSeen.keys()].map(ok => [ok, 0]))
  for (const ops of lists) {
    for (let i = 1; i < ops.length; i++) {
      const from = ops[i - 1]
      const to = ops[i]
      if (from === to) continue
      const tf = minTime.get(from)
      const tt = minTime.get(to)
      if (tf !== undefined && tt !== undefined && tf > tt) continue
      let targets = edges.get(from)
      if (!targets) { targets = new Set(); edges.set(from, targets) }
      if (!targets.has(to)) {
        targets.add(to)
        indegree.set(to, (indegree.get(to) ?? 0) + 1)
      }
    }
  }
  const remaining = new Set(firstSeen.keys())
  const ordered = new Map()
  const compareOps = (a, b) => {
    const ta = minTime.get(a)
    const tb = minTime.get(b)
    if (ta !== undefined && tb !== undefined && ta !== tb) return ta - tb
    return (firstSeen.get(a) ?? 0) - (firstSeen.get(b) ?? 0)
  }
  while (remaining.size > 0) {
    const candidates = [...remaining].filter(ok => (indegree.get(ok) ?? 0) === 0)
    const pool = candidates.length > 0 ? candidates : [...remaining]
    pool.sort(compareOps)
    const chosen = pool[0]
    ordered.set(chosen, ordered.size)
    remaining.delete(chosen)
    for (const next of edges.get(chosen) ?? []) {
      if (remaining.has(next)) indegree.set(next, Math.max(0, (indegree.get(next) ?? 0) - 1))
    }
  }
  return ordered
}

/** Collect chronological model prose chunks from execution events and explicit steps. */
export function turnTextEvents(turn = {}) {
  const raw = []
  const seen = new Set()
  const turnText = typeof turn.text === 'string' ? turn.text.trim() : ''
  const skipFinalDuplicate = turn.kind === 'message' || turn.kind === 'result'
  const explicitSteps = turn.explicitSteps?.length ? turn.explicitSteps : (turn.statusFacts?.steps ?? [])
  const opOrder = orderOperations([turn.statusFacts?.events, turn.toolEvents, explicitSteps])
  const toolSeqsByOp = new Map()
  const addToolSeq = (ok, seq) => {
    if (!Number.isSafeInteger(seq)) return
    let set = toolSeqsByOp.get(ok)
    if (!set) { set = []; toolSeqsByOp.set(ok, set) }
    set.push(seq)
  }
  for (const event of turn.toolEvents ?? []) {
    if (TURN_END_TOOLS.has(event?.toolId)) continue
    addToolSeq(eventOperationKey(event), event?.seq)
  }
  for (const event of turn.statusFacts?.events ?? []) {
    if ((event?.kind === 'provider.tool' || event?.kind === 'provider.tool-result') && !TURN_END_TOOLS.has(event?.toolId)) {
      addToolSeq(eventOperationKey(event), event.seq)
    }
  }
  for (const step of explicitSteps) {
    if ((step?.kind === 'tool.started' || step?.kind === 'tool.finished')
      && step.tool?.kind !== 'submit-turn' && step.tool?.kind !== 'select-skills') {
      addToolSeq(eventOperationKey(step), step.seq)
    }
  }

  const push = (source, item, seq, id, text, requestId, turnId) => {
    if (item?.unprojected === true) return
    const rawText = typeof text === 'string' ? text : ''
    if (rawText === '' || (source === 'step' && item?.unprojected !== false && IGNORED_STEP_SUMMARIES.has(rawText.trim()))) return
    const ok = eventOperationKey(item)
    const key = `text:${id}`
    if (seen.has(key)) return
    seen.add(key)
    raw.push({
      key, source, opKey: ok, opRank: ok === '' ? 0 : (opOrder.get(ok) ?? 0),
      seq: Number.isSafeInteger(seq) ? seq : 0, order: raw.length,
      text: rawText, requestId, turnId,
      ...(typeof item?.occurredAt === 'string' ? { occurredAt: item.occurredAt } : {}),
    })
  }
  for (const event of turn.statusFacts?.events ?? []) {
    if (event?.kind !== 'provider.output') continue
    const seqOrId = Number.isSafeInteger(event.seq) ? event.seq : (event.eventId ?? '')
    const ok = eventOperationKey(event)
    const id = Number.isSafeInteger(event.seq) && event.operationId
      ? `event:${ok}:${seqOrId}`
      : `event:${ok}:${seqOrId}:${event.turnId ?? ''}:${event.requestId ?? ''}`
    push('event', event, event.seq, id, event.summary, event.requestId, event.turnId)
  }
  for (const step of explicitSteps) {
    if (step?.kind !== 'response.streaming') continue
    push('step', step, step.seq, `step:${step.seq}:${step.turnId ?? ''}:${step.requestId ?? ''}`, step.summary, step.requestId, step.turnId)
  }
  raw.sort((a, b) => (a.opRank - b.opRank) || (a.seq - b.seq) || (a.order - b.order))
  const coalesced = []
  for (const item of raw) {
    const previous = coalesced.at(-1)
    const opToolSeqs = toolSeqsByOp.get(item.opKey) ?? []
    const toolBetween = previous && opToolSeqs.some(seq => seq > previous.lastSeq && seq < item.seq)
    if (previous
      && !toolBetween
      && previous.source === item.source
      && previous.opKey === item.opKey
      && previous.requestId === item.requestId
      && previous.turnId === item.turnId) {
      previous.text = `${previous.text}${item.text}`
      previous.lastSeq = item.seq
      continue
    }
    coalesced.push({ ...item, lastSeq: item.seq })
  }
  const hasAnyTool = toolSeqsByOp.size > 0
    || (turn.toolEvents?.some(event => !TURN_END_TOOLS.has(event?.toolId)) ?? false)
  return coalesced
    .map(item => ({
      key: item.key,
      opKey: item.opKey,
      seq: item.seq,
      lastSeq: item.lastSeq,
      text: item.text,
      ...(item.occurredAt ? { occurredAt: item.occurredAt } : {}),
    }))
    .filter((item, index, list) => {
      if (item.text.length === 0) return false
      if (!skipFinalDuplicate || hasAnyTool || list.length > 1 || index !== list.length - 1) return true
      return item.text.trim() !== turnText
    })
    .map(({ lastSeq: _lastSeq, ...item }) => item)
}

function hasMarkdownSyntax(text) {
  if (typeof text !== 'string' || text.length === 0) return false
  return /^\s*(?:#{1,6}\s|```|[-*+]\s+|\d+\.\s+|>\s)/m.test(text)
    || /^\s*\|?.+\|.+\n\s*\|?\s*:?-{3,}:?\s*\|/m.test(text)
    || /(`[^`]+`|\*\*[^*]+\*\*|\[[^\]]+\]\([^)]+\))/.test(text)
}

function proseCard(entry, previous) {
  const wantMarkdown = hasMarkdownSyntax(entry.text)
  const expectedTag = wantMarkdown ? 'div' : 'p'
  const reusable = previous?.node && (previous.node.tagName ?? '').toLowerCase() === expectedTag
  if (!reusable && previous?.node) previous.dispose()
  const node = reusable
    ? previous.node
    : element(expectedTag, '', wantMarkdown ? 'mt-live-prose mt-markdown' : 'mt-live-prose')
  if (wantMarkdown) {
    if (node.dataset?.markdownSource !== entry.text) {
      renderMarkdown(node, entry.text, { prefix: 'mt-md' })
      if (node.dataset) node.dataset.markdownSource = entry.text
    }
  } else if (node.textContent !== entry.text) {
    node.textContent = entry.text
  }
  return { node, dispose() { node.remove() } }
}

// Keep open results and details through unchanged polling; no execution state.
export function renderToolBody(host, events, readOutput, { finished = false, isRowFinished, hideTransientErrors = false, taskState, statusEvents, textEvents = [] } = {}) {
  const previous = bodies.get(host) ?? new Map()
  const next = new Map()
  const timeline = Array.isArray(statusEvents) && statusEvents.length > 0 ? statusEvents : events
  const superseded = hideTransientErrors ? supersededEventSet(timeline, taskState) : null
  const rows = toolPresentations(events).filter((row) => {
    if (!superseded || !row.result) return true
    const hasFailure = row.result.status === 'failed' || row.result.error !== undefined
    return !(hasFailure && isSupersededEvent(superseded, row.result))
  })
  const opRank = orderOperations([
    Array.isArray(timeline) ? timeline : [],
    events,
    Array.isArray(textEvents) ? textEvents : [],
  ])
  const rankOf = (ok) => (ok === '' ? 0 : (opRank.get(ok) ?? 0))
  const entries = [
    ...rows.map((row, index) => {
      const ref = row.call ?? row.result
      return {
        kind: 'tool',
        key: row.key,
        opRank: rankOf(eventOperationKey(ref)),
        seq: ref?.seq ?? index,
        order: index,
        row,
      }
    }),
    ...(Array.isArray(textEvents) ? textEvents.map((item, index) => ({
      kind: 'text',
      key: item.key,
      opRank: rankOf(item.opKey ?? ''),
      seq: Number.isSafeInteger(item.seq) ? item.seq : 0,
      order: rows.length + index,
      item,
    })) : []),
  ]
  if ((Array.isArray(textEvents) && textEvents.length > 0) || opRank.size > 1) {
    entries.sort((a, b) => (a.opRank - b.opRank) || (a.seq - b.seq) || (a.order - b.order))
  }
  for (const entry of entries) {
    if (entry.kind === 'text') {
      const signature = JSON.stringify(['text', entry.item.text])
      const old = previous.get(entry.key)
      const item = old?.signature === signature ? old : { signature, ...proseCard(entry.item, old) }
      next.set(entry.key, item)
      const atPosition = host.children[next.size - 1]
      if (atPosition && atPosition !== item.node) host.insertBefore(item.node, atPosition)
      else if (!atPosition) host.append(item.node)
      continue
    }
    const row = entry.row
    const rowFinished = typeof isRowFinished === 'function' ? isRowFinished(row, finished) : finished
    const effectiveFinished = row.result ? true : rowFinished
    // Journal events are immutable; arguments need no eager JSON copy to poll.
    const signature = JSON.stringify([effectiveFinished, { ...row, call: row.call && { ...row.call, arguments: undefined }, result: row.result && { ...row.result, arguments: undefined } }])
    const old = previous.get(row.key)
    let item
    let pendingRestore
    if (old?.signature === signature && old.reader === readOutput) {
      item = old
    } else {
      pendingRestore = old?.openDialogs?.()
      if (old) { old.dispose(); old.node.remove() }
      item = { signature, reader: readOutput, ...toolCard(row, readOutput, old, rowFinished) }
    }
    next.set(row.key, item)
    const atPosition = host.children[next.size - 1]
    if (atPosition && atPosition !== item.node) host.insertBefore(item.node, atPosition)
    else if (!atPosition) host.append(item.node)
    if (pendingRestore) item.restoreDialogs?.(pendingRestore)
  }
  for (const [key, item] of previous) if (!next.has(key)) { item.dispose(); item.node.remove() }
  bodies.set(host, next)
  host.hidden = next.size === 0
}
