// Page-local transport presentation. Never a runtime control source.
import { conversationStatus } from './conversation-status.js'
export const intakeFinished = new Set(['answered', 'status-only', 'awaiting-confirmation', 'awaiting-clarification', 'confirmed', 'dispatched', 'rejected', 'failed', 'stopped', 'cancelled'])

export function draftReviewFromSnapshot(snapshot) {
  if (snapshot?.state !== 'awaiting-confirmation' || !snapshot.draft) return undefined
  const target = snapshot.draft.matchedTasks?.find(task => task.relation === 'current')?.taskId
  return { state: snapshot.state, intent: snapshot.draft.proposedIntent, taskId: target?.value }
}

export function canContinueSubmission(snapshot, processError) {
  return (snapshot?.state === 'partial' && typeof snapshot.partial?.partialRef === 'string'
      && snapshot.partial.partialRef !== '')
    || snapshot?.state === 'received'
    || (snapshot?.state === 'matching' && processError?.code === 'explicit-brain.interaction-scope-busy')
    || (snapshot?.state === 'awaiting-confirmation' && snapshot.draft?.proposedIntent === 'create')
}

function mergeIntakeSteps(recorded = [], live = []) {
  if (!live.length) return recorded
  return [...new Map([...live, ...recorded].map(step => [step.seq, step])).values()].sort((a, b) => a.seq - b.seq)
}

function toolEventIdentityKey(event) {
  const taskValue = typeof event.taskId === 'string' ? event.taskId : event.taskId?.value ?? null
  return JSON.stringify([
    event.kind ?? null,
    event.taskId?.scope ?? null,
    taskValue,
    event.operationId ?? null,
    Number.isSafeInteger(event.executionEpoch) ? event.executionEpoch : null,
    event.turnId ?? null,
    event.requestId ?? null,
    event.callId ?? null,
    event.callId ? null : (event.seq ?? null),
    event.callId ? null : (event.eventId ?? null),
  ])
}

function mergeToolEvents(existing = [], live = []) {
  if (!existing.length && !live.length) return existing
  const seen = new Set()
  const merged = []
  for (const event of existing) {
    const key = toolEventIdentityKey(event)
    if (!seen.has(key)) {
      seen.add(key)
      merged.push(event)
    }
  }
  for (const event of live) {
    const key = toolEventIdentityKey(event)
    if (!seen.has(key)) {
      seen.add(key)
      merged.push(event)
    }
  }
  return merged
}

const activeTerminalStates = new Set(['succeeded', 'completed', 'failed', 'blocked', 'stopped', 'cancelled', 'stale'])

export function isTerminalStaleForTarget(terminal, started, durableEvents = [], targetTask = undefined) {
  if (!terminal) return false
  const terminalEpoch = Number.isSafeInteger(terminal.executionEpoch) ? terminal.executionEpoch : undefined
  const terminalMs = Date.parse(terminal.occurredAt)
  if (started && (
    (started.operationId && terminal.operationId && started.operationId !== terminal.operationId
      && !((Number.isSafeInteger(started.executionEpoch) && terminalEpoch !== undefined && started.executionEpoch < terminalEpoch)
        || (Number.isFinite(Date.parse(started.occurredAt)) && Number.isFinite(terminalMs) && Date.parse(started.occurredAt) < terminalMs)))
    || (Number.isSafeInteger(started.executionEpoch) && terminalEpoch !== undefined && started.executionEpoch > terminalEpoch)
  )) {
    return true
  }
  const terminalOp = terminal.operationId
  const taskOp = typeof targetTask?.operationId === 'string'
    ? targetTask.operationId
    : targetTask?.operationId?.value
  const taskEpoch = Number.isSafeInteger(targetTask?.executionEpoch) ? targetTask.executionEpoch : undefined
  if (terminalEpoch !== undefined && taskEpoch !== undefined && taskEpoch > terminalEpoch) {
    return true
  }
  if (terminalOp && taskOp && taskOp !== terminalOp && !activeTerminalStates.has(targetTask?.state)) {
    const taskOpStart = durableEvents.findLast(e => e?.operationId === taskOp && e?.kind === 'execution.started')
    const effectiveTaskEpoch = taskEpoch ?? (Number.isSafeInteger(taskOpStart?.executionEpoch) ? taskOpStart.executionEpoch : undefined)
    const taskOpStartMs = Date.parse(taskOpStart?.occurredAt)
    const epochOlder = effectiveTaskEpoch !== undefined && terminalEpoch !== undefined && effectiveTaskEpoch < terminalEpoch
    const msOlder = Number.isFinite(taskOpStartMs) && Number.isFinite(terminalMs) && taskOpStartMs < terminalMs
    const taskOpProvedNewer = (effectiveTaskEpoch !== undefined && terminalEpoch !== undefined && effectiveTaskEpoch > terminalEpoch)
      || (!epochOlder && !msOlder && (
        (Number.isFinite(taskOpStartMs) && Number.isFinite(terminalMs) && taskOpStartMs >= terminalMs)
        || taskOpStart !== undefined
      ))
    if (taskOpProvedNewer) return true
  }
  if (!terminalOp || !durableEvents.length) return false
  const terminalIdx = durableEvents.findLastIndex(e => e?.operationId === terminalOp)
  const newerDurable = durableEvents.some((event, index) => {
    if (!event?.operationId) return false
    const eventEpoch = Number.isSafeInteger(event.executionEpoch) ? event.executionEpoch : undefined
    if (eventEpoch !== undefined && terminalEpoch !== undefined) {
      if (eventEpoch > terminalEpoch) return true
      if (eventEpoch < terminalEpoch) return false
    }
    if (event.kind !== 'execution.started') return false
    if (event.operationId === terminalOp) {
      if (Number.isSafeInteger(event.seq) && Number.isSafeInteger(terminal.seq)) {
        return event.seq > terminal.seq
      }
      const eventMs = Date.parse(event.occurredAt)
      if (Number.isFinite(eventMs) && Number.isFinite(terminalMs)) {
        return eventMs > terminalMs
      }
      return false
    }
    const eventMs = Date.parse(event.occurredAt)
    if (Number.isFinite(eventMs) && Number.isFinite(terminalMs)) {
      if (eventMs > terminalMs) return true
      if (eventMs < terminalMs) return false
    }
    return terminalIdx !== -1 && index > terminalIdx
  })
  return newerDurable
}

export function startSupersedesDurableTerminal(started, durableEvents = [], targetTask = undefined) {
  if (!started) return false
  const lastTerminal = durableEvents.findLast(e => e?.kind === 'execution.terminal' && e.terminalPhase === 'final')
  if (!lastTerminal) {
    const startedMs = Date.parse(started.occurredAt)
    const updatedMs = Date.parse(targetTask?.updatedAt)
    return Boolean(targetTask && activeTerminalStates.has(targetTask.state)
      && Number.isFinite(startedMs) && Number.isFinite(updatedMs) && startedMs > updatedMs)
  }
  const sEpoch = Number.isSafeInteger(started.executionEpoch) ? started.executionEpoch : undefined
  const tEpoch = Number.isSafeInteger(lastTerminal.executionEpoch) ? lastTerminal.executionEpoch : undefined
  if (started.operationId && lastTerminal.operationId && started.operationId !== lastTerminal.operationId) {
    if (sEpoch !== undefined && tEpoch !== undefined) {
      if (sEpoch > tEpoch) return true
      if (sEpoch < tEpoch) return false
    }
    return Date.parse(started.occurredAt) > Date.parse(lastTerminal.occurredAt)
  }
  if (sEpoch !== undefined && tEpoch !== undefined && sEpoch !== tEpoch) return sEpoch > tEpoch
  if (Number.isSafeInteger(started.seq) && Number.isSafeInteger(lastTerminal.seq)) {
    return started.seq > lastTerminal.seq
  }
  return Date.parse(started.occurredAt) > Date.parse(lastTerminal.occurredAt)
}

const executionGovernanceByRow = new WeakMap()

function durableFinalSupersedesStart(started, durableEvents = [], targetTask = undefined) {
  if (!started) return false
  const hasDurableFinal = durableEvents.some(e => e?.kind === 'execution.terminal' && e.terminalPhase === 'final')
  if (!hasDurableFinal && !(targetTask && activeTerminalStates.has(targetTask.state))) return false
  return !startSupersedesDurableTerminal(started, durableEvents, targetTask)
}

function hasSupersededStart(started, durableEvents = [], targetTask = undefined) {
  if (!started?.operationId) return false
  const startedMs = Date.parse(started.occurredAt)
  const executionEpoch = Number.isSafeInteger(started.executionEpoch) ? started.executionEpoch : undefined
  const newerDurableOther = durableEvents.some(e => {
    if (!e?.operationId || e.operationId === started.operationId) return false
    const eEpoch = Number.isSafeInteger(e.executionEpoch) ? e.executionEpoch : undefined
    if (executionEpoch !== undefined && eEpoch !== undefined) {
      if (eEpoch > executionEpoch) return true
      if (eEpoch < executionEpoch) return false
    }
    if (e.kind !== 'execution.started') return false
    const eMs = Date.parse(e.occurredAt)
    return Number.isFinite(eMs) && Number.isFinite(startedMs) && eMs > startedMs
  })
  if (newerDurableOther) return true
  const taskOp = typeof targetTask?.operationId === 'string' ? targetTask.operationId : targetTask?.operationId?.value
  if (!taskOp || started.operationId === taskOp || activeTerminalStates.has(targetTask?.state)) return false
  const taskEpoch = Number.isSafeInteger(targetTask?.executionEpoch) ? targetTask.executionEpoch : undefined
  const taskOpStart = durableEvents.findLast(e => e?.operationId === taskOp && e?.kind === 'execution.started')
  const effectiveTaskEpoch = taskEpoch ?? (Number.isSafeInteger(taskOpStart?.executionEpoch) ? taskOpStart.executionEpoch : undefined)
  const taskOpStartMs = Date.parse(taskOpStart?.occurredAt)
  const taskEpochOlder = executionEpoch !== undefined && effectiveTaskEpoch !== undefined && effectiveTaskEpoch < executionEpoch
  const taskMsOlder = Number.isFinite(taskOpStartMs) && Number.isFinite(startedMs) && taskOpStartMs < startedMs
  return Boolean(
    (executionEpoch !== undefined && effectiveTaskEpoch !== undefined && effectiveTaskEpoch > executionEpoch)
    || (!taskEpochOlder && !taskMsOlder && (
      (Number.isFinite(taskOpStartMs) && Number.isFinite(startedMs) && taskOpStartMs >= startedMs)
      || taskOpStart !== undefined
    )),
  )
}

function recordExecutionGovernance(row, event, started, phaseRank, targetTask = undefined) {
  if (!row || !event) return row
  const taskOperationId = typeof targetTask?.operationId === 'string'
    ? targetTask.operationId
    : targetTask?.operationId?.value
  executionGovernanceByRow.set(row, {
    operationId: event.operationId ?? started?.operationId,
    taskOperationId,
    executionEpoch: Number.isSafeInteger(event.executionEpoch)
      ? event.executionEpoch
      : (Number.isSafeInteger(started?.executionEpoch) ? started.executionEpoch : undefined),
    seq: Number.isSafeInteger(event.seq) ? event.seq : undefined,
    occurredAt: event.occurredAt ?? started?.occurredAt,
    phaseRank,
    resumedAfterTerminal: row.resumedAfterTerminal === true,
    sourceEvent: event,
    sourceStarted: started,
  })
  return row
}

function executionGovernanceSupersedes(candidate, existing) {
  if (!existing) return true
  if (!candidate) return false
  if (candidate.executionEpoch !== undefined && existing.executionEpoch !== undefined
    && candidate.executionEpoch !== existing.executionEpoch) {
    return candidate.executionEpoch > existing.executionEpoch
  }
  const sameOp = Boolean(candidate.operationId && existing.operationId && candidate.operationId === existing.operationId)
  if (sameOp) {
    if (candidate.seq !== undefined && existing.seq !== undefined && candidate.seq !== existing.seq) {
      return candidate.seq > existing.seq
    }
    const cMs = Date.parse(candidate.occurredAt)
    const eMs = Date.parse(existing.occurredAt)
    if (Number.isFinite(cMs) && Number.isFinite(eMs) && cMs !== eMs) {
      return cMs > eMs
    }
    if (candidate.phaseRank !== existing.phaseRank) return candidate.phaseRank >= existing.phaseRank
    return candidate.resumedAfterTerminal || !existing.resumedAfterTerminal
  }
  const cMs = Date.parse(candidate.occurredAt)
  const eMs = Date.parse(existing.occurredAt)
  if (Number.isFinite(cMs) && Number.isFinite(eMs) && cMs !== eMs) {
    return cMs > eMs
  }
  if (candidate.resumedAfterTerminal !== existing.resumedAfterTerminal) {
    return candidate.resumedAfterTerminal
  }
  const taskOp = candidate.taskOperationId ?? existing.taskOperationId
  if (taskOp) {
    const cMatchesTask = candidate.operationId === taskOp
    const eMatchesTask = existing.operationId === taskOp
    if (cMatchesTask !== eMatchesTask) return cMatchesTask
  }
  return candidate.phaseRank >= existing.phaseRank
}

function buildExecutionRow(executionStarted, executionTerminal, durableEvents = [], targetTask = undefined, { suppressSupersededStart = false } = {}) {
  const effectiveTerminal = isTerminalStaleForTarget(executionTerminal, executionStarted, durableEvents, targetTask)
    ? undefined
    : executionTerminal
  if (effectiveTerminal) {
    if (suppressSupersededStart && effectiveTerminal.terminalPhase !== 'final' && durableFinalSupersedesStart(effectiveTerminal, durableEvents, targetTask)) {
      return undefined
    }
    const resumedAfterTerminal = effectiveTerminal.terminalPhase !== 'final'
      && startSupersedesDurableTerminal(executionStarted, durableEvents, targetTask)
    return recordExecutionGovernance({
      key: 'execution-terminal', phase: 'execution', running: false,
      ...(resumedAfterTerminal ? { resumedAfterTerminal: true } : {}),
      terminalPhase: effectiveTerminal.terminalPhase,
      label: effectiveTerminal.terminalPhase === 'final' ? '本轮执行完成' : '执行进入收尾',
      startedAt: executionStarted?.occurredAt, endedAt: effectiveTerminal.occurredAt, tone: 'success',
    }, effectiveTerminal, executionStarted, effectiveTerminal.terminalPhase === 'final' ? 3 : 2, targetTask)
  }
  if (executionStarted) {
    if (suppressSupersededStart && durableFinalSupersedesStart(executionStarted, durableEvents, targetTask)) {
      return undefined
    }
    const resumedAfterTerminal = startSupersedesDurableTerminal(executionStarted, durableEvents, targetTask)
    return recordExecutionGovernance({
      key: 'execution-started', phase: 'execution', running: true,
      ...(resumedAfterTerminal ? { resumedAfterTerminal: true } : {}),
      label: '任务已开始执行', startedAt: executionStarted.occurredAt, tone: 'warning',
    }, executionStarted, executionStarted, 1, targetTask)
  }
  return undefined
}

const NON_TERMINAL_INTAKE_STATES = new Set(['received', 'matching', 'awaiting-clarification', 'partial'])

function stepWatermark(steps = []) {
  let maxSeq = 0
  let hasSeq = false
  for (const step of steps) {
    if (Number.isSafeInteger(step?.seq)) {
      hasSeq = true
      if (step.seq > maxSeq) maxSeq = step.seq
    }
  }
  return { count: steps.length, maxSeq, hasSeq }
}

function reconcileStatusFacts(statusFacts, snapshot, mergedSteps, {
  ignoreStaleClarification = false,
  durableClarificationCount = 0,
} = {}) {
  if (!statusFacts) return statusFacts
  const snapshotState = ignoreStaleClarification && snapshot?.state === 'awaiting-clarification'
    ? undefined
    : snapshot?.state
  const snapshotClarifications = snapshot?.clarifications ?? []
  const snapshotHasAnsweredLatest = snapshotClarifications.length >= durableClarificationCount
    && (durableClarificationCount === 0 || snapshotClarifications.at(-1)?.answer !== undefined)
  const durableMark = stepWatermark(statusFacts.steps)
  const snapshotMark = stepWatermark(mergedSteps)
  const snapshotHasNewerSteps = durableMark.hasSeq
    ? (snapshotMark.hasSeq && snapshotMark.maxSeq > durableMark.maxSeq)
    : snapshotMark.hasSeq
      ? true
      : snapshotMark.count > durableMark.count
  const clarificationCanResume = statusFacts.state !== 'awaiting-clarification'
    || (snapshotState !== 'matching' && snapshotState !== 'received')
    || snapshotHasAnsweredLatest
    || snapshotHasNewerSteps
  const canAdvanceState = Boolean(snapshotState)
    && NON_TERMINAL_INTAKE_STATES.has(statusFacts.state)
    && snapshotState !== statusFacts.state
    && snapshotState !== 'received'
    && clarificationCanResume
  const nextState = canAdvanceState ? snapshotState : statusFacts.state
  const nextWaiting = nextState === 'awaiting-clarification'
    ? true
    : snapshotState && canAdvanceState
      ? false
      : statusFacts.waitingForUser
  const nonErrorOutcomes = new Set([
    'answered', 'status-only', 'awaiting-clarification',
    'awaiting-intent', 'awaiting-confirmation', 'confirmed', 'dispatched', 'partial',
  ])
  const settledNonFailed = nonErrorOutcomes.has(nextState)
  const { error: existingError, ...cleanStatusFacts } = statusFacts
  const resolvedError = settledNonFailed
    ? undefined
    : existingError ?? snapshot?.error
  return {
    ...cleanStatusFacts,
    state: nextState,
    ...(statusFacts.waitingForUser !== undefined || nextWaiting ? { waitingForUser: nextWaiting } : {}),
    ...(statusFacts.steps !== undefined || mergedSteps.length > 0
      ? { steps: mergeIntakeSteps(statusFacts.steps ?? [], mergedSteps) }
      : {}),
    ...(resolvedError === undefined ? {} : { error: resolvedError }),
  }
}

export function submissionView(projection, attempts) {
  const pending = (Array.isArray(attempts) ? attempts : attempts ? [attempts] : []).filter(Boolean)
  if (pending.length === 0) return projection
  const turns = [...(projection.turns || [])]
  for (const attempt of pending) {
    const id = attempt.interactionId
    const belongs = turn => id && (turn.interactionId === id || turn.turnId === `user:${id}` || turn.turnId === `draft:${id}`)
    if (!attempt.syntheticRecovery && !turns.some(turn => turn.role === 'user' && belongs(turn))) turns.push({
      turnId: `local-user:${attempt.key}`, role: 'user', kind: 'message', text: attempt.rawInput,
    })
    const snapshot = attempt.snapshot
    const steps = mergeIntakeSteps(snapshot?.steps, attempt.steps)
    const localSteps = steps
    const initialRelated = turns.filter(belongs)
    const durableClarifications = initialRelated.filter(turn => turn.kind === 'clarification')
    const durableClarificationCount = durableClarifications.length
    const latestDurableClarification = durableClarifications.at(-1)
    const snapshotClarificationCount = snapshot?.clarifications?.length ?? 0
    const latestSnapshotClarification = snapshot?.clarifications?.at(-1)
    const snapshotClarificationMismatched = Boolean(
      latestDurableClarification
      && snapshotClarificationCount === durableClarificationCount
      && latestSnapshotClarification?.question
      && latestDurableClarification.text
      && latestDurableClarification.text !== latestSnapshotClarification.question,
    )
    const staleClarificationSnapshot = snapshot?.state === 'awaiting-clarification'
      && durableClarificationCount > 0
      && (
        snapshotClarificationCount < durableClarificationCount
        || snapshotClarificationMismatched
        || (
          snapshotClarificationCount <= durableClarificationCount
          && initialRelated.some(turn =>
            (turn.statusFacts?.state === 'matching' && !turn.statusFacts.waitingForUser)
            || (turn.statusFacts?.state && turn.statusFacts.state !== 'awaiting-clarification' && intakeFinished.has(turn.statusFacts.state)))
        )
      )
    for (const [index, turn] of turns.entries()) {
      if (!belongs(turn) || !turn.statusFacts) continue
      const snapshotAdvanced = Boolean(snapshot?.state) && !['received', 'matching'].includes(snapshot.state) && !snapshot?.error
      const busyDuplicateError = attempt.error?.code === 'explicit-brain.interaction-scope-busy'
      if (!attempt.error || snapshotAdvanced || busyDuplicateError) {
        turns[index] = {
          ...turn,
          statusFacts: reconcileStatusFacts(turn.statusFacts, snapshot, localSteps, {
            ignoreStaleClarification: staleClarificationSnapshot,
            durableClarificationCount,
          }),
        }
      } else if (turn.statusFacts.steps !== undefined && attempt.steps?.length) {
        turns[index] = { ...turn, statusFacts: { ...turn.statusFacts, steps: mergeIntakeSteps(turn.statusFacts.steps, attempt.steps) } }
      }
    }
    const related = turns.filter(belongs)
    const official = related.find(turn => turn.statusFacts)
    // The durable explicit turn is the owner of its interaction helper facts.
    // Do not project the same ExplicitInteractionStep again on the local live
    // receipt. The local receipt still owns execution.started and provider tool
    // facts, so task execution remains visible while the helper card keeps one
    // DOM identity.
    const liveTools = attempt.toolEvents ?? []
    const executionStarted = attempt.executionStarted
    const executionTerminal = attempt.executionTerminal
    const draftReview = draftReviewFromSnapshot(snapshot)
    if (draftReview) {
      const index = turns.findIndex(turn => belongs(turn) && turn.kind === 'draft')
      if (index !== -1) turns[index] = { ...turns[index], draftReview }
    }
    const activeTurnStatus = related.some(turn => turn.statusFacts && !intakeFinished.has(turn.statusFacts.state))
    const activeMatching = snapshot?.state === 'received' || snapshot?.state === 'matching'
    const finished = (!staleClarificationSnapshot && intakeFinished.has(snapshot?.state)) || related.some(turn =>
      ['draft', 'result', 'error'].includes(turn.kind)
      || (turn.role !== 'user' && turn.kind === 'message')
      || (turn.kind === 'clarification' && !activeMatching && !activeTurnStatus))
    const snapshotSettledClean = Boolean(snapshot?.state)
      && !['received', 'matching', 'failed', 'blocked', 'awaiting-clarification', 'partial'].includes(snapshot.state)
      && !snapshot?.error
    const effectiveAttemptError = attempt.error && attempt.error.code !== 'explicit-brain.interaction-scope-busy' && !snapshotSettledClean
      ? attempt.error
      : undefined
    if (effectiveAttemptError || finished) {
      for (let i = 0; i < turns.length; i++) {
        const turn = turns[i]
        if (belongs(turn) && turn.statusFacts && (effectiveAttemptError || turn.statusFacts.steps !== undefined)) {
          const localStatus = conversationStatus(turn.statusFacts).map(row => ({
            ...row,
            running: false,
            ...(effectiveAttemptError && attempt.processError && row.running && ['model-wait', 'streaming'].includes(row.phase)
              ? { label: '模型响应中断，结果待核实' } : {}),
          }))
          turns[i] = { ...turn, localStatus }
        }
      }
    }
    // Official fact clocks stay with the runtime turn. Only a transport failure
    // overlays them; a successful read removes that overlay.
    // A durable turn already rendered by the projection owns its finished
    // state. A receipt that has not reached the projection still needs its
    // own confirmation/clarification status so another input cannot hide it.
    // A confirmed intake turn can already be durable while its task execution
    // stream is still live. Keep that receipt's execution state visible until
    // the task terminal event arrives; otherwise the durable projection hides
    // the started clock and the tool card before the next refresh.
    const officialIndex = turns.findIndex(turn => belongs(turn) && turn.statusFacts)
    const canContinue = canContinueSubmission(snapshot, attempt.processError)
    const latestClarification = snapshot?.clarifications?.at(-1)
    const hasSettledDurableReply = related.some(turn =>
      ['draft', 'result', 'error'].includes(turn.kind)
      || (turn.role !== 'user' && turn.kind === 'message'))
    const buildClarificationControl = () => ({
      question: latestClarification?.question || snapshot.reply || '需要澄清',
      options: latestClarification?.options ?? [],
      submit: (answer) => attempt.onAnswer(answer, {
        ...(latestClarification?.question || snapshot.reply
          ? { expectedQuestion: latestClarification?.question || snapshot.reply }
          : {}),
        ...((snapshot?.clarifications?.length ?? 0) > 0
          ? { expectedClarificationIndex: snapshot.clarifications.length - 1 }
          : {}),
      }),
    })
    const officialTaskValue = officialIndex !== -1 ? turns[officialIndex]?.taskId?.value : undefined
    const landingTaskValue = typeof attempt.landing?.taskId === 'string'
      ? attempt.landing.taskId
      : attempt.landing?.taskId?.value
    const confirmationTaskValue = typeof attempt.confirmation?.taskRef === 'string'
      ? attempt.confirmation.taskRef
      : attempt.confirmation?.taskRef?.value
    const parentTaskValue = typeof attempt.parentTaskId === 'string'
      ? attempt.parentTaskId
      : attempt.parentTaskId?.value
    const attemptTaskValue = attempt.executionTaskId
      ?? landingTaskValue
      ?? officialTaskValue
      ?? parentTaskValue
      ?? confirmationTaskValue
    const matchTaskTurn = (candidateTaskId) => candidateTaskId
      ? turns.findLastIndex(turn => {
        const turnTaskId = typeof turn.taskId === 'string' ? turn.taskId : turn.taskId?.value
        const linkedTask = turnTaskId ? projection.tasks?.find(t => (typeof t?.taskId === 'string' ? t.taskId : t?.taskId?.value) === turnTaskId) : undefined
        const linkedControlId = typeof linkedTask?.controlTaskId === 'string' ? linkedTask.controlTaskId : linkedTask?.controlTaskId?.value
        return turn.role !== 'user'
          && (turnTaskId === candidateTaskId || linkedControlId === candidateTaskId)
          && !turn.detailReadError
          && !String(turn.turnId ?? '').startsWith('detail-read-error:')
          && ['status', 'result', 'error', 'input-request'].includes(turn.kind)
      })
      : -1
    let taskExecutionIndex = matchTaskTurn(attemptTaskValue)
    if (taskExecutionIndex === -1 && parentTaskValue && parentTaskValue !== attemptTaskValue) {
      taskExecutionIndex = matchTaskTurn(parentTaskValue)
    }
    const isExplicitHelperTool = (event) => event?.toolClass === 'internal-helper' || event?.taskId?.scope === 'interaction'
    const explicitLiveTools = liveTools.filter(isExplicitHelperTool)
    const executionLiveTools = liveTools.filter(event => !isExplicitHelperTool(event))
    const applyExecutionOverlay = (turnIndex, overlayTools = executionLiveTools) => {
      const target = turns[turnIndex]
      const outputKey = (event) => {
        const taskVal = typeof event.taskId === 'string' ? event.taskId : event.taskId?.value ?? null
        const epoch = Number.isSafeInteger(event.executionEpoch) ? event.executionEpoch : null
        if (Number.isSafeInteger(event.seq) && event.operationId) {
          return JSON.stringify([taskVal, event.operationId, epoch, event.seq])
        }
        return JSON.stringify([
          taskVal,
          event.operationId ?? null,
          epoch,
          event.turnId ?? null,
          event.requestId ?? null,
          Number.isSafeInteger(event.seq) ? event.seq : (event.eventId ?? null),
        ])
      }
      const existingEvents = target.statusFacts?.events ?? []
      const liveOutputByKey = new Map(
        (attempt.outputEvents ?? []).map(item => [outputKey(item), item]),
      )
      const hasNonEmptyOutput = (event) => typeof event?.summary === 'string' && event.summary.length > 0 && event.summary !== '未投影'
      const mergedStatusEvents = attempt.outputEvents?.length
        ? (() => {
          const enrichedExisting = existingEvents.map(event => {
            if (event?.kind !== 'provider.output') return event
            const liveMatch = liveOutputByKey.get(outputKey(event))
            if (!liveMatch) return event
            return {
              ...event,
              ...(event.requestId === undefined && liveMatch.requestId !== undefined ? { requestId: liveMatch.requestId } : {}),
              ...(event.turnId === undefined && liveMatch.turnId !== undefined ? { turnId: liveMatch.turnId } : {}),
              ...(!hasNonEmptyOutput(event) && hasNonEmptyOutput(liveMatch) ? { summary: liveMatch.summary } : {}),
            }
          })
          const existingOutputKeys = new Set(enrichedExisting.filter(e => e.kind === 'provider.output').map(outputKey))
          const combined = [
            ...enrichedExisting,
            ...attempt.outputEvents.filter(item => !existingOutputKeys.has(outputKey(item))),
          ]
          const opOf = (event) => JSON.stringify([event.operationId ?? null, Number.isSafeInteger(event.executionEpoch) ? event.executionEpoch : null])
          const opFirstOrder = new Map()
          const opMinTime = new Map()
          const noteOp = (event) => {
            const ok = opOf(event)
            if (!opFirstOrder.has(ok)) opFirstOrder.set(ok, opFirstOrder.size)
            const ms = typeof event.occurredAt === 'string' ? Date.parse(event.occurredAt) : NaN
            if (Number.isFinite(ms) && (!opMinTime.has(ok) || ms < opMinTime.get(ok))) opMinTime.set(ok, ms)
          }
          for (const event of enrichedExisting) noteOp(event)
          for (const event of combined) noteOp(event)
          const orderedOps = [...opFirstOrder.keys()].sort((a, b) => {
            const ta = opMinTime.get(a)
            const tb = opMinTime.get(b)
            if (ta !== undefined && tb !== undefined && ta !== tb) return ta - tb
            return opFirstOrder.get(a) - opFirstOrder.get(b)
          })
          const opRank = new Map(orderedOps.map((ok, index) => [ok, index]))
          return combined.sort((a, b) => (opRank.get(opOf(a)) - opRank.get(opOf(b))) || ((a.seq ?? 0) - (b.seq ?? 0)))
        })()
        : target.statusFacts?.events
      const durableEvents = mergedStatusEvents ?? existingEvents
      const targetTaskId = typeof target.taskId === 'string' ? target.taskId : target.taskId?.value
      const lookupTask = (candidateId) => candidateId
        ? projection.tasks?.find(task => {
          const tid = typeof task?.taskId === 'string' ? task.taskId : task?.taskId?.value
          const cid = typeof task?.controlTaskId === 'string' ? task.controlTaskId : task?.controlTaskId?.value
          return tid === candidateId || cid === candidateId
        })
        : undefined
      const targetTask = lookupTask(targetTaskId) ?? lookupTask(attemptTaskValue) ?? lookupTask(parentTaskValue)
      const mergedTools = overlayTools.length ? mergeToolEvents(target.toolEvents, overlayTools) : target.toolEvents
      const effectiveStatusFacts = target.statusFacts
        ? (mergedStatusEvents ? { ...target.statusFacts, events: mergedStatusEvents } : target.statusFacts)
        : undefined
      const baseRows = effectiveStatusFacts ? conversationStatus(effectiveStatusFacts) : (target.localStatus ?? [])
      const startedForTarget = hasSupersededStart(executionStarted, durableEvents, targetTask)
        ? undefined
        : executionStarted
      const execRow = buildExecutionRow(startedForTarget, executionTerminal, durableEvents, targetTask, { suppressSupersededStart: true })
      const existingExecRow = (target.localStatus ?? baseRows).find(row => row.phase === 'execution')
      const existingGov = existingExecRow ? executionGovernanceByRow.get(existingExecRow) : undefined
      const existingStillValid = Boolean(existingGov) && (() => {
        if (existingExecRow.key === 'execution-terminal') {
          if (isTerminalStaleForTarget(existingGov.sourceEvent, existingGov.sourceStarted, durableEvents, targetTask)) return false
          if (existingExecRow.terminalPhase !== 'final' && durableFinalSupersedesStart(existingGov.sourceEvent, durableEvents, targetTask)) return false
          return true
        }
        if (existingExecRow.key === 'execution-started') {
          return !hasSupersededStart(existingGov.sourceStarted, durableEvents, targetTask)
            && !durableFinalSupersedesStart(existingGov.sourceStarted, durableEvents, targetTask)
        }
        return true
      })()
      const candidateGov = execRow ? executionGovernanceByRow.get(execRow) : undefined
      const keepExistingExecRow = Boolean(
        existingStillValid && (!execRow || !executionGovernanceSupersedes(candidateGov, existingGov)),
      )
      const winningExecRow = keepExistingExecRow ? existingExecRow : execRow
      const freezeDurableRows = winningExecRow?.terminalPhase === 'final' && winningExecRow.running === false
      const mergedLocalStatus = winningExecRow
        ? [...baseRows.filter(row => row.phase !== 'execution').map(row => (freezeDurableRows ? { ...row, running: false } : row)), winningExecRow]
        : (effectiveStatusFacts && attempt.outputEvents?.length ? baseRows : (baseRows.length ? target.localStatus : undefined))
      turns[turnIndex] = {
        ...target,
        ...(mergedStatusEvents ? { statusFacts: { ...(target.statusFacts ?? {}), events: mergedStatusEvents } } : {}),
        ...(mergedLocalStatus ? { localStatus: mergedLocalStatus } : {}),
        ...(mergedTools?.length ? { toolEvents: mergedTools } : {}),
      }
    }
    const durableTask = (attemptTaskValue ? projection.tasks?.find(task => {
      const tid = typeof task?.taskId === 'string' ? task.taskId : task?.taskId?.value
      const cid = typeof task?.controlTaskId === 'string' ? task.controlTaskId : task?.controlTaskId?.value
      return tid === attemptTaskValue || cid === attemptTaskValue
    }) : undefined)
      ?? (parentTaskValue ? projection.tasks?.find(task => (typeof task?.taskId === 'string' ? task.taskId : task?.taskId?.value) === parentTaskValue) : undefined)
    const settledStates = new Set(['succeeded', 'completed', 'failed', 'stopped', 'cancelled', 'stale'])
    const durableTaskEvents = durableTask
      ? (projection.turns?.find(turn => {
        const turnTid = typeof turn?.taskId === 'string' ? turn.taskId : turn?.taskId?.value
        const targetTid = typeof durableTask.taskId === 'string' ? durableTask.taskId : durableTask.taskId?.value
        return turnTid === targetTid && turn?.statusFacts?.events
      })?.statusFacts?.events ?? [])
      : []
    const syntheticHasFreshStart = Boolean(
      executionStarted
      && (!executionTerminal
        || executionTerminal.terminalPhase !== 'final'
        || isTerminalStaleForTarget(executionTerminal, executionStarted, durableTaskEvents, durableTask))
      && startSupersedesDurableTerminal(executionStarted, durableTaskEvents, durableTask),
    )
    if (attempt.syntheticRecovery && (!durableTask || settledStates.has(durableTask.state) || (durableTask.state === 'blocked' && !syntheticHasFreshStart))) continue
    if (officialIndex !== -1 && !attempt.error) {
      const target = turns[officialIndex]
      const mergedSteps = target.statusFacts?.steps?.length
        ? target.statusFacts.steps
        : (localSteps.length ? localSteps : target.explicitSteps)
      const showOfficialClarification = (target.statusFacts?.state === 'awaiting-clarification'
          || !intakeFinished.has(target.statusFacts?.state))
        && snapshot?.state === 'awaiting-clarification'
        && !staleClarificationSnapshot
        && !hasSettledDurableReply
        && latestClarification?.answer === undefined
      const officialHelperTools = explicitLiveTools.length
        ? mergeToolEvents(target.toolEvents, explicitLiveTools)
        : target.toolEvents
      turns[officialIndex] = {
        ...target,
        ...(mergedSteps?.length ? { explicitSteps: mergedSteps } : {}),
        ...(officialHelperTools?.length ? { toolEvents: officialHelperTools } : {}),
        ...(showOfficialClarification ? { clarification: buildClarificationControl() } : {}),
        ...(canContinue ? { onContinue: attempt.onContinue } : {}),
      }
      if (taskExecutionIndex !== -1 && taskExecutionIndex !== officialIndex) {
        applyExecutionOverlay(taskExecutionIndex, executionLiveTools)
      } else {
        applyExecutionOverlay(officialIndex, liveTools)
      }
      continue
    }
    if (taskExecutionIndex !== -1 && !attempt.error) {
      applyExecutionOverlay(taskExecutionIndex, executionLiveTools)
      continue
    }
    if (finished && related.length > 0 && !attempt.error && liveTools.length === 0
      && !executionStarted && !executionTerminal && !(attempt.outputEvents?.length)) continue
    if (attempt.syntheticRecovery && !attempt.error && liveTools.length === 0
      && !executionStarted && !executionTerminal && !(attempt.outputEvents?.length)) continue
    const showLocalClarification = snapshot?.state === 'awaiting-clarification'
      && !staleClarificationSnapshot
      && !hasSettledDurableReply
      && !executionStarted
      && !executionTerminal
      && latestClarification?.answer === undefined
      && !related.some(turn => turn.statusFacts && turn.statusFacts.state !== 'awaiting-clarification')
    const explicitActiveIntake = !attemptTaskValue && (!snapshot?.state || !intakeFinished.has(snapshot.state))
    const isBlockedTerminal = !explicitActiveIntake && (durableTask?.state === 'blocked'
      || (executionTerminal?.terminalPhase === 'final' && executionTerminal?.state === 'blocked'))
    const isExecutionTerminallySettled = !explicitActiveIntake && (settledStates.has(durableTask?.state)
      || (executionTerminal?.terminalPhase === 'final' && settledStates.has(executionTerminal.state)))
    const hasDurableTurn = officialIndex !== -1
      || taskExecutionIndex !== -1
      || related.some(turn => turn.role !== 'user')
    const suppressDuplicateDurablePayloads = Boolean(effectiveAttemptError) && hasDurableTurn
    const blockedFailedKeys = isBlockedTerminal
      ? new Set(liveTools.filter(e => e?.kind === 'provider.tool-result'
        && (e.status === 'failed' || e.status === 'blocked' || e.error !== undefined))
        .map(e => JSON.stringify([e?.taskId?.scope ?? '', typeof e?.taskId === 'string' ? e.taskId : e?.taskId?.value ?? '',
          e?.operationId ?? '', Number.isSafeInteger(e?.executionEpoch) ? e.executionEpoch : '', e?.turnId ?? '', e?.requestId ?? '', e?.callId ?? ''])))
      : null
    const localToolEvents = (suppressDuplicateDurablePayloads || isExecutionTerminallySettled)
      ? []
      : (isBlockedTerminal
        ? liveTools.filter(e => blockedFailedKeys.has(JSON.stringify([e?.taskId?.scope ?? '', typeof e?.taskId === 'string' ? e.taskId : e?.taskId?.value ?? '',
          e?.operationId ?? '', Number.isSafeInteger(e?.executionEpoch) ? e.executionEpoch : '', e?.turnId ?? '', e?.requestId ?? '', e?.callId ?? ''])))
        : liveTools)
    const localOutputEvents = suppressDuplicateDurablePayloads ? [] : (attempt.outputEvents ?? [])
    const localExplicitSteps = suppressDuplicateDurablePayloads
      ? []
      : (isExecutionTerminallySettled || isBlockedTerminal
        ? localSteps.filter(step => step?.kind !== 'tool.started' && step?.kind !== 'tool.finished')
        : localSteps)
    const localState = durableTask?.state || executionTerminal?.state || snapshot?.state || 'running'
    const rawLocalExecRow = buildExecutionRow(executionStarted, executionTerminal, [], durableTask)
    const settledLocalExecRow = rawLocalExecRow && (isExecutionTerminallySettled || isBlockedTerminal)
      ? (() => {
        const { resumedAfterTerminal: _ignoredResumed, ...rest } = rawLocalExecRow
        return {
          ...rest,
          running: false,
          terminalPhase: 'final',
          tone: (isBlockedTerminal || localState === 'failed') ? 'danger' : rawLocalExecRow.tone,
          ...(rawLocalExecRow.running ? {
            label: isBlockedTerminal ? '任务已受阻' : (localState === 'failed' ? '任务执行失败' : '任务已结束'),
          } : {}),
        }
      })()
      : rawLocalExecRow
    turns.push({ turnId: `local-status:${attempt.key}`, role: 'jenny', kind: 'status', text: '',
      ...(id ? { attemptInteractionId: id } : {}),
      ...(attemptTaskValue ? { attemptTaskId: attemptTaskValue } : {}),
      explicitSteps: localExplicitSteps,
      ...(localToolEvents.length ? { toolEvents: localToolEvents } : {}),
      ...((localOutputEvents.length || durableTask || executionTerminal?.terminalPhase === 'final')
        ? { statusFacts: { state: localState, ...(localOutputEvents.length ? { events: localOutputEvents } : {}) } } : {}),
      ...(showLocalClarification ? { clarification: buildClarificationControl() } : {}),
      localStatus: effectiveAttemptError ? [{ key: 'read-error', phase: 'error', running: false,
          label: id ? '状态读取或处理已中断' : '尚未确认接收，请先核对状态', tone: 'danger', error: effectiveAttemptError,
          ...(canContinue ? { statusLabel: '可按原回执继续本次处理' } : {}) }]
          : settledLocalExecRow
            ? [settledLocalExecRow]
            : id && steps.length ? [
            { key: 'accepted', phase: 'accepted', label: '服务已接收', running: false, tone: 'success' },
            ...conversationStatus({ state: snapshot?.state || 'matching', steps, error: snapshot?.error }),
          ]
            : [{ key: id ? 'accepted' : 'sending', phase: id ? 'accepted' : 'sending',
              label: id ? '服务已接收，等候最新状态' : '发送中', running: !id,
              startedAt: id ? undefined : attempt.startedAt, tone: 'warning' }],
      onRecover: attempt.onRecover,
      onContinue: canContinue ? attempt.onContinue : undefined,
    })
  }
  return projectionWithTurns(projection, turns)
}

function projectionWithTurns(projection, turns) {
  // Local transport turns have no server round references. Keep them visible
  // without altering authoritative round metadata or persisting fake rounds.
  return { ...projection, turns, localTurnIds: turns.filter(t => t.turnId.startsWith('local-')).map(t => t.turnId) }
}
