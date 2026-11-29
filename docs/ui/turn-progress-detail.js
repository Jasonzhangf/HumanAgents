import { element, formatTime } from './runtime-api.js'
import { conversationStatus, conversationStatusTime, createConversationStatusClock } from './conversation-status.js'
import { explicitRequestMetadata, explicitStepsWithToolEvents, explicitToolActivityFinished, isTurnToolActivityFinished } from './explicit-tool-activity.js'
import { sanitizeUserVisibleText } from './step-labels.js'
import { userFacingErrorReason } from './task-blocker.js'
import { disposeToolBody, renderToolBody, turnTextEvents } from './tool-presentation.js'

export function renderTurnProgressDetail(turn, { readOutput, task, now, schedule, cancel } = {}) {
  const content = element('div', undefined, 'stack progress-detail-body')
  const explicitSteps = turn.explicitSteps ?? turn.statusFacts?.steps
  const metadata = explicitRequestMetadata(explicitSteps)
  if (metadata) content.append(element('p', metadata.label, 'progress-request-metadata'))

  let toolBody
  const toolEvents = [...(turn.toolEvents ?? []), ...explicitStepsWithToolEvents(explicitSteps, turn.interactionId)]
  const textEvents = turnTextEvents(turn)
  if (toolEvents.length || textEvents.length) {
    toolBody = element('div', undefined, 'tool-body')
    const execFinished = isTurnToolActivityFinished(turn, task)
    const intakeFinished = explicitToolActivityFinished(turn)
    renderToolBody(toolBody, toolEvents, readOutput, {
      finished: execFinished,
      statusEvents: turn.statusFacts?.events,
      isRowFinished: (row) => (row.call?.toolClass ?? row.result?.toolClass) === 'internal-helper'
        ? intakeFinished
        : execFinished,
      textEvents,
    })
    if (!toolBody.hidden && toolBody.children.length > 0) content.append(toolBody)
  }

  const baseRows = turn.statusFacts && !turn.localStatus?.some(row => row.error)
    ? conversationStatus(turn.statusFacts, { allRequests: true })
    : turn.localStatus ?? []
  const localExecutionRows = turn.statusFacts && !turn.localStatus?.some(row => row.error)
    ? (turn.localStatus ?? []).filter(row => row.phase === 'execution')
    : []
  const freezeDurableRows = localExecutionRows.some(row => row.terminalPhase === 'final' && row.running === false)
  const statusRows = localExecutionRows.length
    ? [...baseRows.filter(row => row.phase !== 'execution').map(row => (freezeDurableRows ? { ...row, running: false } : row)), ...localExecutionRows]
    : baseRows
  let clock
  const nonToolRows = statusRows.filter(row => row.phase !== 'tool')
  if (nonToolRows.length) {
    const list = element('ol', undefined, 'progress-step-list')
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
      list.append(item)
    }
    clock = createConversationStatusClock(content, { now, schedule, cancel })
    clock.update(clockBindings)
    const hasToolContent = Boolean(toolBody && toolBody.children.length > 0)
    const hasProblem = nonToolRows.some(row => row.tone === 'danger' || row.error || row.phase === 'retry')
    if (hasToolContent && !hasProblem) {
      const timings = element('details', undefined, 'progress-timing-details')
      timings.append(element('summary', `查看请求阶段与耗时（${nonToolRows.length} 项）`), list)
      content.append(timings)
    } else {
      content.append(list)
    }
  }
  if (!content.children.length) content.append(element('p', '尚无实际步骤。', 'empty'))
  return { content, dispose() { clock?.dispose(); if (toolBody) disposeToolBody(toolBody) } }
}
