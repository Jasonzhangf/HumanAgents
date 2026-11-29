import { element, formatTime } from './runtime-api.js'
import { conversationStatus, conversationStatusTime, createConversationStatusClock } from './conversation-status.js'
import { explicitRequestMetadata, explicitStepsWithToolEvents, explicitToolActivityFinished, isTurnToolActivityFinished } from './explicit-tool-activity.js'
import { sanitizeUserVisibleText } from './step-labels.js'
import { userFacingErrorReason } from './task-blocker.js'
import { disposeToolBody, renderToolBody, turnTextEvents } from './tool-presentation.js'

export function renderTurnProgressDetail(turn, { readOutput, task, now, schedule, cancel } = {}) {
  const content = element('div', undefined, 'stack progress-detail-body')
  const toolBody = element('div', undefined, 'tool-body')
  const list = element('ol', undefined, 'progress-step-list')
  const timings = element('details', undefined, 'progress-timing-details')
  const timingsSummary = element('summary', '')
  timings.append(timingsSummary, list)
  const clock = createConversationStatusClock(content, { now, schedule, cancel })
  let renderedToolBody = false

  const paint = (targetTurn, targetTask) => {
    const nodes = []
    const explicitSteps = targetTurn.explicitSteps ?? targetTurn.statusFacts?.steps
    const metadata = explicitRequestMetadata(explicitSteps)
    if (metadata) nodes.push(element('p', metadata.label, 'progress-request-metadata'))

    const toolEvents = [...(targetTurn.toolEvents ?? []), ...explicitStepsWithToolEvents(explicitSteps, targetTurn.interactionId)]
    const textEvents = turnTextEvents(targetTurn)
    if (toolEvents.length || textEvents.length) {
      renderedToolBody = true
      const execFinished = isTurnToolActivityFinished(targetTurn, targetTask)
      const intakeFinished = explicitToolActivityFinished(targetTurn)
      renderToolBody(toolBody, toolEvents, readOutput, {
        finished: execFinished,
        statusEvents: targetTurn.statusFacts?.events,
        isRowFinished: (row) => (row.call?.toolClass ?? row.result?.toolClass) === 'internal-helper'
          ? intakeFinished
          : execFinished,
        textEvents,
      })
      if (!toolBody.hidden && toolBody.children.length > 0) nodes.push(toolBody)
    } else if (renderedToolBody) {
      disposeToolBody(toolBody)
      toolBody.replaceChildren()
      renderedToolBody = false
    }

    const baseRows = targetTurn.statusFacts && !targetTurn.localStatus?.some(row => row.error)
      ? conversationStatus(targetTurn.statusFacts, { allRequests: true })
      : targetTurn.localStatus ?? []
    const localExecutionRows = targetTurn.statusFacts && !targetTurn.localStatus?.some(row => row.error)
      ? (targetTurn.localStatus ?? []).filter(row => row.phase === 'execution')
      : []
    const freezeDurableRows = localExecutionRows.some(row => row.terminalPhase === 'final' && row.running === false)
    const statusRows = localExecutionRows.length
      ? [...baseRows.filter(row => row.phase !== 'execution').map(row => (freezeDurableRows ? { ...row, running: false } : row)), ...localExecutionRows]
      : baseRows
    const nonToolRows = statusRows.filter(row => row.phase !== 'tool')
    if (nonToolRows.length) {
      const items = []
      const clockBindings = []
      for (const row of nonToolRows) {
        const item = element('li', undefined, 'progress-step')
        item.dataset.phase = row.phase
        item.dataset.tone = row.tone
        item.dataset.running = String(row.running)
        item.append(element('span', row.label))
        const timeNode = element('span', conversationStatusTime(row))
        item.append(timeNode)
        clockBindings.push({ row, node: timeNode })
        if (row.statusLabel) item.append(element('span', row.statusLabel))
        if (row.error) {
          const reason = userFacingErrorReason(row.error)
          const message = reason || sanitizeUserVisibleText([row.error.code, row.error.message].filter(Boolean).join('：'))
          if (message) item.append(element('span', message))
        }
        if (row.startedAt) item.append(element('time', formatTime(row.startedAt)))
        items.push(item)
      }
      list.replaceChildren(...items)
      clock.update(clockBindings)
      const hasToolContent = Boolean(renderedToolBody && !toolBody.hidden && toolBody.children.length > 0)
      const hasProblem = nonToolRows.some(row => row.tone === 'danger' || row.error || row.phase === 'retry')
      if (hasToolContent && !hasProblem) {
        timingsSummary.textContent = `查看请求阶段与耗时（${nonToolRows.length} 项）`
        timings.replaceChildren(timingsSummary, list)
        nodes.push(timings)
      } else {
        nodes.push(list)
      }
    } else {
      clock.update([])
    }
    if (!nodes.length) nodes.push(element('p', '尚无实际步骤。', 'empty'))
    const keep = new Set(nodes)
    for (const child of [...content.children]) {
      if (!keep.has(child)) child.remove()
    }
    nodes.forEach((node, index) => {
      const current = content.children[index]
      if (current && current !== node) content.insertBefore(node, current)
      else if (!current) content.append(node)
    })
  }

  paint(turn, task)
  return {
    content,
    update(nextTurn, { task: nextTask } = {}) { if (nextTurn) paint(nextTurn, nextTask) },
    dispose() { clock.dispose(); if (renderedToolBody) disposeToolBody(toolBody) },
  }
}
