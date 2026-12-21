import { bindTypedChips, chip } from './typed-chip.js';

/**
 * AppSDK Four-Slot Pure Decision Circuit for Session Task Actions & Overlays (`task-action-chips.js`).
 *
 * Separates 100% pure, zero-DOM, zero-network, zero-global-store interaction planning from
 * `events/session/task-action-events.js`:
 *   1. `UiWaitingAnswerRouteChip`: `ask.user` single/multi-choice answer assembly, multi-option toggle
 *      glyph/counter calculation, and Explicit/CEO target agent resolution.
 *   2. `UiOverlayAndPopoverChip`: viewport-clamped diff/timing popover coordinates, encoded file-diff
 *      attribute parsing, image lightbox gallery normalization & cyclic stepping, exclusive top-dock /
 *      pill-bar toggles, and Escape dismiss priority.
 *   3. `UiSessionCardFocusAndBatchChip`: Board batch-review token partitioning & summary formatting,
 *      declarative 8-row simple task operation spec, session card click routing (implicit drill-down vs
 *      debug focus lock), live explicit composer target reference synthesis, rerun banner synthesis,
 *      and cross-scope navigation payload construction.
 */

/**
 * @table:ui object=UiWaitingAnswerRoute kind=ui_waiting_answer_route module=task_action_chips
 * Candidate role priority and formatting rules for `ask.user` replies.
 */
export const UI_WAITING_ANSWER_ROUTE_TABLE = {
  isolatedDirectSessionRoles: ['tech_master'],
  preferredCandidateRoles: ['tech_master', 'ceo', 'explicit'],
  fallbackProjectRoles: ['explicit', 'ceo'],
  multiHeaderLine: '已选择：',
  multiBulletPrefix: '- ',
  submitButtonBaseLabel: '提交已选',
};

/**
 * @table:ui object=UiPopoverLayoutConfig kind=ui_popover_layout_config module=task_action_chips
 * Tunable viewport clamping parameters for diff & timing popovers.
 */
export const UI_POPOVER_LAYOUT_CONFIG_TABLE = {
  marginPx: 10,
  maxWidthPx: 560,
  fallbackHeightPx: 260,
  verticalGapPx: 8,
  hideDelayMs: 180,
};

/**
 * @table:ui object=UiSimpleTaskOpSpec kind=ui_simple_task_op_spec module=task_action_chips
 * Declarative 8-row task lifecycle button specification.
 */
export const UI_SIMPLE_TASK_OP_SPEC_TABLE = [
  { attr: 'data-close-task', method: 'closeTask', passActorAgent: true, disableBtn: true },
  { attr: 'data-stop-task', method: 'stopTask', passActorAgent: false, disableBtn: false },
  { attr: 'data-resume-task', method: 'resumeTask', passActorAgent: false, disableBtn: false },
  { attr: 'data-reopen-task', method: 'reopenTask', passActorAgent: false, disableBtn: true },
  { attr: 'data-start-task', method: 'startTask', passActorAgent: false, disableBtn: false },
  { attr: 'data-archive-task', method: 'archiveTask', passActorAgent: false, disableBtn: true },
  { attr: 'data-unarchive-task', method: 'unarchiveTask', passActorAgent: false, disableBtn: true },
  { attr: 'data-remove-task', method: 'removeTask', passActorAgent: false, disableBtn: false },
];

/**
 * @table:ui object=UiBoardBatchTokenPrefix kind=ui_board_batch_token_prefix module=task_action_chips
 */
export const UI_BOARD_BATCH_TOKEN_PREFIX_TABLE = {
  taskPrefix: 'task:',
  ticketPrefix: 'ticket:',
};

/**
 * @table:ui object=UiSessionCardClickPolicy kind=ui_session_card_click_policy module=task_action_chips
 * Ordered session-feed click routing rules.
 */
export const UI_SESSION_CARD_CLICK_POLICY_TABLE = [
  {
    id: 'ignore_interactive_control',
    when: (hot) => Boolean(hot.isInteractiveControl),
    decision: 'ignore',
  },
  {
    id: 'navigate_subtask',
    when: (hot) => Boolean(hot.subtaskId),
    decision: 'navigate_subtask',
  },
  {
    id: 'allow_native_summary',
    when: (hot) => Boolean(hot.isSummaryElement),
    decision: 'native_summary',
  },
  {
    id: 'ignore_outside_card',
    when: (hot) => !hot.hasFocusHolder,
    decision: 'ignore',
  },
  {
    id: 'enter_implicit_worker_head',
    when: (hot) => Boolean(
      hot.clickedTaskId
      && hot.inTaskHead
      && hot.clickedTaskAgentKey
      && hot.clickedTaskAgentRole === 'implicit'
      && hot.currentAgentKey !== hot.clickedTaskAgentKey,
    ),
    decision: 'enter_implicit_session',
  },
  {
    id: 'lock_debug_selection',
    when: () => true,
    decision: 'lock_debug_selection',
  },
];

/**
 * Pure evaluator for `UiWaitingAnswerRouteChip`.
 */
function evaluateWaitingAnswerPlan(hotInput = {}, coldOverride = null) {
  const cfg = coldOverride?.waitingRouteTable || UI_WAITING_ANSWER_ROUTE_TABLE;
  const taskId = String(hotInput.taskId || '').trim();
  const rawInput = String(hotInput.rawInput || '').trim();
  const isMulti = Boolean(hotInput.isMulti);

  let finalInput = rawInput;
  if (isMulti) {
    const picked = Array.isArray(hotInput.multiSelected)
      ? hotInput.multiSelected.map((s) => String(s || '').trim()).filter(Boolean)
      : [];
    if (rawInput) picked.push(rawInput);
    if (picked.length === 0) {
      return {
        shouldSubmit: false,
        focusInput: true,
        clearMultiSelection: false,
        taskId,
        input: '',
        targetAgentKey: null,
      };
    }
    finalInput = picked.length === 1
      ? picked[0]
      : `${cfg.multiHeaderLine}\n${picked.map((x) => `${cfg.multiBulletPrefix}${x}`).join('\n')}`;
  }

  if (!taskId || !finalInput) {
    return {
      shouldSubmit: false,
      focusInput: false,
      clearMultiSelection: false,
      taskId,
      input: '',
      targetAgentKey: null,
    };
  }

  const roleByKey = hotInput.roleByAgentKey || {};
  const resolveCandidateRole = (agentKey) => {
    const key = String(agentKey || '').trim();
    if (!key) return '';
    if (roleByKey[key]) return roleByKey[key];
    const colonIdx = key.lastIndexOf(':');
    return colonIdx >= 0 ? key.slice(colonIdx + 1).trim() : '';
  };
  const isolatedRoles = Array.isArray(cfg.isolatedDirectSessionRoles)
    ? cfg.isolatedDirectSessionRoles
    : [];
  const preferredRoles = Array.isArray(cfg.preferredCandidateRoles)
    ? cfg.preferredCandidateRoles
    : [];
  const taskOwnedCandidates = [
    hotInput.isolatedDirectSessionOwner,
    hotInput.targetTaskAgentKey,
    hotInput.askedBy,
    hotInput.proxyAgent,
    hotInput.creatorId,
  ].filter(Boolean);
  let targetAgentKey = taskOwnedCandidates.find((k) => {
    const role = resolveCandidateRole(k);
    return isolatedRoles.includes(role) && preferredRoles.includes(role);
  }) || null;

  if (!targetAgentKey) {
    const currentRole = resolveCandidateRole(hotInput.currentAgentKey);
    const currentIsIsolated = isolatedRoles.includes(currentRole);
    const sharedCandidates = [
      hotInput.targetTaskAgentKey,
      hotInput.askedBy,
      hotInput.proxyAgent,
      currentIsIsolated ? null : hotInput.currentAgentKey,
      hotInput.creatorId,
    ].filter(Boolean);
    targetAgentKey = sharedCandidates.find((k) => preferredRoles.includes(resolveCandidateRole(k))) || null;
  }

  if (!targetAgentKey) {
    const projectRoleAgents = hotInput.projectRoleAgents || {};
    for (const fallbackRole of cfg.fallbackProjectRoles) {
      if (projectRoleAgents[fallbackRole]) {
        targetAgentKey = projectRoleAgents[fallbackRole];
        break;
      }
    }
    if (!targetAgentKey) {
      const currentRole = resolveCandidateRole(hotInput.currentAgentKey);
      targetAgentKey = isolatedRoles.includes(currentRole) ? null : (hotInput.currentAgentKey || null);
    }
  }

  return {
    shouldSubmit: true,
    focusInput: false,
    clearMultiSelection: isMulti,
    taskId,
    input: finalInput,
    targetAgentKey,
    payload: {
      input: finalInput,
      taskId,
      ...(targetAgentKey ? { agentKey: targetAgentKey } : {}),
    },
  };
}

function evaluateAskOptionTogglePlan({
  currentSelected = [],
  optionLabel = '',
} = {}, coldOverride = null) {
  const cfg = coldOverride?.waitingRouteTable || UI_WAITING_ANSWER_ROUTE_TABLE;
  const set = new Set(Array.isArray(currentSelected) ? currentSelected : []);
  const label = String(optionLabel || '');
  if (set.has(label)) set.delete(label);
  else if (label) set.add(label);
  const isSelected = set.has(label);
  const count = set.size;
  return {
    nextSelected: Array.from(set),
    isSelected,
    count,
    ariaPressed: isSelected ? 'true' : 'false',
    checkGlyph: isSelected ? '☑' : '☐',
    arrowGlyph: isSelected ? '✓' : '+',
    submitButtonText: `${cfg.submitButtonBaseLabel}${count > 0 ? ` (${count})` : ''}`,
  };
}

/**
 * Pure evaluators for `UiOverlayAndPopoverChip`.
 */
function decodeUriJsonPayload(raw = '') {
  if (!raw) return null;
  try {
    return JSON.parse(decodeURIComponent(String(raw)));
  } catch {
    return null;
  }
}

function parseEditedCardFilesAttrs({ changesPayloadAttr = '', filesJsonAttr = '' } = {}) {
  for (const [raw, decode] of [
    [changesPayloadAttr, decodeURIComponent],
    [filesJsonAttr, (x) => x],
  ]) {
    if (!raw) continue;
    try {
      const parsed = JSON.parse(decode(String(raw)));
      if (Array.isArray(parsed)) return parsed;
    } catch {}
  }
  return [];
}

function evaluateDiffPopoverPlacement(hotInput = {}, coldOverride = null) {
  const cfg = coldOverride?.popoverConfig || UI_POPOVER_LAYOUT_CONFIG_TABLE;
  const vw = Number(hotInput.viewportWidth || 1280);
  const vh = Number(hotInput.viewportHeight || 800);
  const margin = cfg.marginPx;
  const gap = cfg.verticalGapPx;

  const anchorLeft = Number(hotInput.anchorLeft || 0);
  const anchorTop = Number(hotInput.anchorTop || 0);
  const anchorBottom = Number(hotInput.anchorBottom || anchorTop);
  const popW = Number(hotInput.popoverWidth || 0) || Math.min(cfg.maxWidthPx, vw - margin * 2);
  const popH = Number(hotInput.popoverHeight || 0) || cfg.fallbackHeightPx;

  const left = Math.max(margin, Math.min(anchorLeft, vw - margin - popW));
  let placement = 'above';
  let top = anchorTop - popH - gap;
  if (top < margin) {
    const belowTop = anchorBottom + gap;
    placement = 'below';
    top = (belowTop + popH <= vh - margin || vh - belowTop > anchorTop)
      ? Math.min(belowTop, Math.max(margin, vh - popH - margin))
      : margin;
  }

  return {
    placement,
    leftPx: Math.round(left),
    topPx: Math.round(top),
    hideDelayMs: cfg.hideDelayMs,
  };
}

function evaluateLightboxStepPlan({
  src = '',
  name = 'image',
  gallery = null,
  currentIndex = 0,
  delta = 0,
  zoomed = false,
} = {}) {
  const validGallery = Array.isArray(gallery) && gallery.length > 0
    ? gallery.filter((g) => g?.src)
    : (src ? [{ src, name }] : []);
  if (validGallery.length === 0) {
    return { valid: false, gallery: [] };
  }
  const clampedBase = Math.max(0, Math.min(Number(currentIndex || 0), validGallery.length - 1));
  const nextIndex = delta !== 0 && validGallery.length > 1
    ? (clampedBase + delta + validGallery.length) % validGallery.length
    : clampedBase;
  const nextZoomed = delta !== 0 ? false : Boolean(zoomed);
  const activeItem = validGallery[nextIndex] || validGallery[0];
  const hasMultiple = validGallery.length > 1;
  return {
    valid: true,
    gallery: validGallery,
    index: nextIndex,
    zoomed: nextZoomed,
    activeSrc: activeItem.src || '',
    activeTitle: activeItem.name || '图片预览',
    countLabel: hasMultiple ? `${nextIndex + 1} / ${validGallery.length}` : '',
    hasMultiple,
    zoomButtonLabel: nextZoomed ? '适应屏幕' : '原图大小',
  };
}

function evaluateTopDockAndPillPlan(hotInput = {}) {
  const action = String(hotInput.action || '');
  const curTopDock = hotInput.openTopDockTab || null;
  const curExpanded = Boolean(hotInput.taskPillBarExpanded);
  const curPillTask = hotInput.openPillTaskId || null;

  if (action === 'toggle_top_dock') {
    const tab = hotInput.tab || null;
    const nextTab = curTopDock === tab ? null : tab;
    return {
      changed: true,
      exclusivePanel: nextTab ? 'pillPopover' : null,
      openTopDockTab: nextTab,
      taskPillBarExpanded: curExpanded,
      openPillTaskId: curPillTask,
      renderPills: true,
    };
  }
  if (action === 'close_top_dock') {
    return {
      changed: curTopDock !== null,
      exclusivePanel: null,
      openTopDockTab: null,
      taskPillBarExpanded: curExpanded,
      openPillTaskId: curPillTask,
      renderPills: true,
    };
  }
  if (action === 'toggle_pill_bar') {
    const nextExpanded = !curExpanded;
    return {
      changed: true,
      exclusivePanel: nextExpanded ? 'pillBar' : null,
      openTopDockTab: curTopDock,
      taskPillBarExpanded: nextExpanded,
      openPillTaskId: nextExpanded ? curPillTask : null,
      renderPills: true,
    };
  }
  if (action === 'toggle_pill_task') {
    const tid = hotInput.taskId || null;
    const nextOpen = curPillTask === tid ? null : tid;
    return {
      changed: true,
      exclusivePanel: nextOpen ? 'pillPopover' : null,
      openTopDockTab: curTopDock,
      taskPillBarExpanded: nextOpen ? true : curExpanded,
      openPillTaskId: nextOpen,
      renderPills: true,
    };
  }
  if (action === 'open_drawer_task') {
    return {
      changed: Boolean(curTopDock || curPillTask),
      exclusivePanel: null,
      openTopDockTab: null,
      taskPillBarExpanded: curExpanded,
      openPillTaskId: null,
      renderPills: true,
    };
  }
  if (action === 'outside_pill_click') {
    const shouldClose = Boolean((curPillTask || curTopDock) && !hotInput.insidePillBar);
    return {
      changed: shouldClose,
      exclusivePanel: null,
      openTopDockTab: shouldClose ? null : curTopDock,
      taskPillBarExpanded: curExpanded,
      openPillTaskId: shouldClose ? null : curPillTask,
      renderPills: shouldClose,
    };
  }
  return {
    changed: false,
    exclusivePanel: null,
    openTopDockTab: curTopDock,
    taskPillBarExpanded: curExpanded,
    openPillTaskId: curPillTask,
    renderPills: false,
  };
}

function evaluateEscapeDismissPlan(hotInput = {}) {
  if (hotInput.lightboxOpen) {
    return {
      mode: 'close_lightbox_only',
      closeLightbox: true,
      hideDiffPopover: false,
      closePillOverlays: false,
      closeModals: false,
    };
  }
  return {
    mode: 'dismiss_overlays_and_modals',
    closeLightbox: false,
    hideDiffPopover: true,
    closePillOverlays: Boolean(hotInput.openPillTaskId || hotInput.openTopDockTab),
    closeModals: true,
  };
}

/**
 * Pure evaluators for `UiSessionCardFocusAndBatchChip`.
 */
function evaluateBoardBatchAuditTokens(tokens = [], coldOverride = null) {
  const prefixes = coldOverride?.batchPrefixes || UI_BOARD_BATCH_TOKEN_PREFIX_TABLE;
  const clean = (Array.isArray(tokens) ? tokens : []).map((t) => String(t || '').trim()).filter(Boolean);
  const taskIds = clean
    .filter((tok) => tok.startsWith(prefixes.taskPrefix))
    .map((tok) => tok.slice(prefixes.taskPrefix.length))
    .filter(Boolean);
  const ticketIds = clean
    .filter((tok) => tok.startsWith(prefixes.ticketPrefix))
    .map((tok) => tok.slice(prefixes.ticketPrefix.length))
    .filter(Boolean);
  return {
    empty: clean.length === 0,
    totalCount: clean.length,
    taskIds: taskIds,
    ticketIds: ticketIds,
    pendingButtonLabel: `解析锚点并派发中 (${clean.length})...`,
    pendingStatusText: `正在按 Bug/Feature 锚点解析并派发 ${clean.length} 项独立 Review...`,
  };
}

function formatBoardBatchAuditSummary({
  bugAnchored = [],
  unlinkedTasks = [],
  failedCount = 0,
  ticketTotal = 0,
  ticketFulfilled = 0,
} = {}) {
  const lines = [];
  if (Array.isArray(bugAnchored) && bugAnchored.length > 0) {
    lines.push(
      `已按关联 Bug/Feature 锚点派发 Review（${bugAnchored.length} 项）：${bugAnchored.map((b) => `${b.bugId}（${b.title}）`).join('、')}`,
    );
  }
  if (Array.isArray(unlinkedTasks) && unlinkedTasks.length > 0) {
    lines.push(
      `未关联 Bug/Feature，已单独按任务派发 Review（${unlinkedTasks.length} 项）：${unlinkedTasks.map((u) => `「${u.title}」`).join('、')}`,
    );
  }
  if (Number(failedCount || 0) > 0) {
    lines.push(`失败 ${failedCount} 项。`);
  }
  if (Number(ticketTotal || 0) > 0) {
    lines.push(`已按 Ticket 派发 Review（${ticketFulfilled}/${ticketTotal} 项）。`);
  }
  return lines.length > 0
    ? `${lines.join('\n')}\n请在左侧「深度审计 Auditor」查看进度。`
    : '已派发独立 Review，请在左侧「深度审计 Auditor」查看进度。';
}

function buildLiveExplicitComposerRef({
  mode = 'ask',
  taskId = '',
  rootTaskId = '',
  ticketId = '',
  title = '',
  agentKey = '',
} = {}) {
  const tid = String(taskId || '').trim();
  if (!tid) return null;
  return {
    mode: mode === 'instruct' ? 'instruct' : 'ask',
    taskId: tid,
    rootTaskId: rootTaskId || tid,
    ticketId: ticketId || '',
    title: title || tid,
    agentKey: agentKey || '',
  };
}

function evaluateTaskNavPayload({
  navAction = 'enter_implicit_session',
  taskId = null,
  targetProjId = '',
  targetAgentKey = '',
  currentProjId = '',
  currentScopeType = 'workspace',
  globalProjectIds = [],
  activeNodeId = '',
  mobilePane = null,
} = {}) {
  const globalSet = globalProjectIds instanceof Set ? globalProjectIds : new Set(globalProjectIds || []);
  const nextProjId = targetProjId || currentProjId || '';
  const nextScope = targetProjId
    ? (targetProjId === 'global' || globalSet.has(targetProjId) ? 'global' : 'workspace')
    : currentScopeType;
  return {
    navAction,
    payload: {
      ...(taskId ? { taskId } : {}),
      ...(targetAgentKey ? { agentKey: targetAgentKey } : {}),
      ...(nextProjId ? { projId: nextProjId, scopeType: nextScope } : {}),
      keepRemoteNode: Boolean(activeNodeId),
      ...(mobilePane ? { mobilePane } : {}),
    },
  };
}

function evaluateAuditCreatedTaskNav({ createdTask = null, activeNodeId = '' } = {}) {
  if (!createdTask?.taskId) return { shouldNavigate: false };
  return {
    shouldNavigate: true,
    navAction: 'enter_implicit_session',
    payload: {
      taskId: createdTask.taskId,
      ...(createdTask.agentKey ? { agentKey: createdTask.agentKey } : {}),
      ...(createdTask.projectId ? { projId: createdTask.projectId } : {}),
      scopeType: (!createdTask.projectId || createdTask.projectId === 'global') ? 'global' : 'workspace',
      keepRemoteNode: Boolean(activeNodeId),
    },
  };
}

function evaluateCallchainAgentDrillNav({
  targetAgentKey = '',
  globalProjectIds = [],
  activeNodeId = '',
} = {}) {
  const cleanKey = String(targetAgentKey || '').trim();
  if (!cleanKey) return { shouldNavigate: false };
  const pid = cleanKey.split(':')[0] || '';
  const globalSet = globalProjectIds instanceof Set ? globalProjectIds : new Set(globalProjectIds || []);
  const isGlobalProj = Boolean(pid && (pid === 'global' || globalSet.has(pid)));
  return {
    shouldNavigate: true,
    navAction: 'drill_agent_session',
    payload: {
      agentKey: cleanKey,
      ...(pid ? { projId: pid, scopeType: isGlobalProj ? 'global' : 'workspace' } : {}),
      keepRemoteNode: Boolean(activeNodeId),
    },
  };
}

function evaluateSessionCardClickPlan(hotInput = {}, coldOverride = null) {
  const policyTable = coldOverride?.clickPolicyTable || UI_SESSION_CARD_CLICK_POLICY_TABLE;
  const row = policyTable.find((r) => r.when(hotInput)) || policyTable[policyTable.length - 1];

  if (row.decision === 'ignore') {
    return { ruleId: row.id, decision: 'ignore', handled: false };
  }
  if (row.decision === 'native_summary') {
    return { ruleId: row.id, decision: 'native_summary', handled: true };
  }
  if (row.decision === 'navigate_subtask') {
    return {
      ruleId: row.id,
      decision: 'navigate_subtask',
      handled: true,
      subtaskId: hotInput.subtaskId,
    };
  }
  if (row.decision === 'enter_implicit_session') {
    const targetProjId = hotInput.clickedTaskProjId || hotInput.currentProjId || '';
    return {
      ruleId: row.id,
      decision: 'enter_implicit_session',
      handled: true,
      navPayload: {
        agentKey: hotInput.clickedTaskAgentKey,
        ...(targetProjId ? { projId: targetProjId } : {}),
        taskId: hotInput.clickedTaskId,
        keepRemoteNode: Boolean(hotInput.activeNodeId),
      },
    };
  }

  const clickedTid = hotInput.clickedTaskId || null;
  const clickedUserSeq = typeof hotInput.clickedUserSeq === 'number' && !Number.isNaN(hotInput.clickedUserSeq)
    ? hotInput.clickedUserSeq
    : null;
  const debugSummaryText = clickedUserSeq !== null
    ? `Debug · 已锁定请求 #${clickedUserSeq}${clickedTid ? ` (${clickedTid})` : ''}`
    : (clickedTid ? `Debug · 已锁定任务 ${clickedTid}` : 'Debug · 已锁定当前请求');

  return {
    ruleId: row.id,
    decision: 'lock_debug_selection',
    handled: false,
    statePatch: {
      debugLocked: true,
      debugSelectedTaskId: clickedTid,
      selectedUserSeq: clickedUserSeq,
      selectedRequestId: hotInput.clickedReqId || null,
      debugReqIndex: null,
    },
    debugSummaryText,
  };
}

function evaluateRerunBannerPlan({ seq = 0, message = null, currentAgentKey = '' } = {}) {
  const numSeq = Number(seq);
  if (!message || !Number.isFinite(numSeq)) {
    return { admitted: false };
  }
  const content = String(message.data?.content || '');
  const imgs = Array.isArray(message.data?.images) ? message.data.images.slice() : [];
  if (!content && imgs.length === 0) {
    return { admitted: false };
  }
  const imgHint = imgs.length > 0 ? `（附带 ${imgs.length} 张原图）` : '';
  return {
    admitted: true,
    rerunFromSeq: numSeq,
    rerunAgentKey: currentAgentKey || '',
    rerunImages: imgs,
    draftContent: content,
    bannerText: `重跑自 #${numSeq}${imgHint}（将回退 #${numSeq} 及之后的上下文与显示，可直接发送或编辑后发送）`,
  };
}

// cold: &UiProjectionPolicyTable
export const UiWaitingAnswerRouteChip = bindTypedChips('UiWaitingAnswerRouteChip', 'ui_input', 'ui_output', [chip('ValidateUiWaitingAnswerRouteChip', 'ui_input', 'ui_mid', 'Pure', 'evaluateWaitingAnswerPlan'), chip('ProjectUiWaitingAnswerRouteChip', 'ui_mid', 'ui_output', 'Pure', 'evaluateWaitingAnswerPlan')], {
  id: 'UiWaitingAnswerRouteChip',
  consumes: ['WaitingFormSubmission', 'MultiChoiceSelectionSet', 'ProjectAgentDirectory'],
  produces: ['WaitingAnswerSendPlan', 'MultiChoiceToggleViewPlan'],
  effect: 'Pure',
  tables: {
    UI_WAITING_ANSWER_ROUTE_TABLE,
  },
  evaluate: evaluateWaitingAnswerPlan,
  evaluateOptionToggle: evaluateAskOptionTogglePlan,});

// cold: &UiProjectionPolicyTable
export const UiOverlayAndPopoverChip = bindTypedChips('UiOverlayAndPopoverChip', 'ui_input', 'ui_output', [chip('ValidateUiOverlayAndPopoverChip', 'ui_input', 'ui_mid', 'Pure', 'evaluateDiffPopoverPlacement'), chip('ProjectUiOverlayAndPopoverChip', 'ui_mid', 'ui_output', 'Pure', 'evaluateDiffPopoverPlacement')], {
  id: 'UiOverlayAndPopoverChip',
  consumes: ['AnchorAndViewportRects', 'EncodedDiffAttributes', 'LightboxGalleryState', 'TopDockAndPillState'],
  produces: ['PopoverPlacementPlan', 'ParsedFileChanges', 'LightboxStepPlan', 'TopDockPillStatePlan', 'EscapeDismissPlan'],
  effect: 'Pure',
  tables: {
    UI_POPOVER_LAYOUT_CONFIG_TABLE,
    UI_SIMPLE_TASK_OP_SPEC_TABLE,
  },
  evaluate: evaluateDiffPopoverPlacement,
  decodePayload: decodeUriJsonPayload,
  parseCardFiles: parseEditedCardFilesAttrs,
  evaluateLightbox: evaluateLightboxStepPlan,
  evaluateTopDockPill: evaluateTopDockAndPillPlan,
  evaluateEscape: evaluateEscapeDismissPlan,});

// cold: &UiProjectionPolicyTable
export const UiSessionCardFocusAndBatchChip = bindTypedChips('UiSessionCardFocusAndBatchChip', 'ui_input', 'ui_output', [chip('ValidateUiSessionCardFocusAndBatchChip', 'ui_input', 'ui_mid', 'Pure', 'evaluateSessionCardClickPlan'), chip('ProjectUiSessionCardFocusAndBatchChip', 'ui_mid', 'ui_output', 'Pure', 'evaluateSessionCardClickPlan')], {
  id: 'UiSessionCardFocusAndBatchChip',
  consumes: ['BoardBatchSelectionTokens', 'SessionFeedClickFacts', 'ChatMessageSnapshot', 'AuditCreatedTask'],
  produces: ['BoardBatchAuditPlan', 'SessionCardClickPlan', 'RerunBannerPlan', 'TaskNavigationPayload', 'ComposerTargetRef'],
  effect: 'Pure',
  tables: {
    UI_BOARD_BATCH_TOKEN_PREFIX_TABLE,
    UI_SESSION_CARD_CLICK_POLICY_TABLE,
  },
  evaluate: evaluateSessionCardClickPlan,
  evaluateBatchTokens: evaluateBoardBatchAuditTokens,
  formatBatchSummary: formatBoardBatchAuditSummary,
  buildComposerRef: buildLiveExplicitComposerRef,
  evaluateRerun: evaluateRerunBannerPlan,
  evaluateNav: evaluateTaskNavPayload,
  evaluateAuditNav: evaluateAuditCreatedTaskNav,
  evaluateAgentDrillNav: evaluateCallchainAgentDrillNav,});

