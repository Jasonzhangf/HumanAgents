import { bindTypedChips, chip } from './typed-chip.js';

/**
 * AppSDK Pure Decision Chip for the Interactive CEO Floating Ball (`ceo-fab-chips.js`).
 *
 * Separates 100% pure, zero-DOM, zero-network, zero-store decision logic from
 * `components/ceo-floating-ball.js`:
 *   - `CEO_FAB_VISUAL_STATE_TABLE`: 4 mutually-exclusive visual states (`problem`, `running`,
 *     `result`, `idle`) with strict priority order, color token, and breathing/pulse motion.
 *   - `evaluateCeoFabState`: consumes the single authoritative `status-selector.js` snapshot
 *     to classify `global:ceo` / `global:implicit` state with zero duplicate status math.
 *   - `clampCeoFabPosition`: deterministic viewport clamping for mouse/touch dragging.
 */

import {
  computeStatusSnapshot,
  isDesignMemberTask,
  isHumanApprovalRequired,
  isMemoryBackgroundTask,
  selectAgentStatus,
} from './status-selector.js';
import {
  isAgentRuntimeBusy,
  isTaskBlocked,
  isTaskFailed,
  isTaskLive,
  isTaskSucceeded,
} from './op-table.js';

/**
 * @table:ui object=CeoFabVisualState kind=ceo_fab_visual_state module=ceo_fab_chips
 */
export const CEO_FAB_VISUAL_STATE_TABLE = [
  {
    id: 'problem',
    priority: 1,
    tone: 'danger',
    motion: 'pulse-fast',
    label: 'CEO 有问题',
    waitingLabel: 'CEO 待你确认',
    colorToken: 'red',
  },
  {
    id: 'running',
    priority: 2,
    tone: 'active',
    motion: 'breathe-slow',
    label: 'CEO 执行中',
    colorToken: 'blue',
  },
  {
    id: 'result',
    priority: 3,
    tone: 'success',
    motion: 'steady-glow',
    label: 'CEO 有新结果',
    colorToken: 'green',
  },
  {
    id: 'idle',
    priority: 4,
    tone: 'idle',
    motion: 'steady',
    label: 'CEO 就绪',
    colorToken: 'neutral',
  },
];

function parseIsoMs(raw) {
  if (typeof raw === 'number' && Number.isFinite(raw)) return raw;
  const ms = Date.parse(String(raw || ''));
  return Number.isFinite(ms) ? ms : 0;
}

function taskActivityIso(t) {
  return String(t?.updatedAt || t?.createdAt || '');
}

function taskActivityMs(t) {
  return parseIsoMs(taskActivityIso(t));
}

function isGlobalCeoDomainTask(t) {
  if (!t || !t.taskId || t.archived) return false;
  if (isDesignMemberTask(t) || isMemoryBackgroundTask(t)) return false;
  return (
    t.projectId === 'global'
    || t.agentKey === 'global:ceo'
    || t.agentKey === 'global:implicit'
  );
}

function pickVisualSpec(id, table = CEO_FAB_VISUAL_STATE_TABLE) {
  return table.find((row) => row.id === id) || table[table.length - 1];
}

function cleanHeadline(task) {
  if (!task) return '';
  return String(task.title || task.waitingQuestion || task.checkpoint?.summary || task.taskId || '')
    .replace(/\s+/g, ' ')
    .trim();
}

export function evaluateCeoFabState(input = {}, tableOverride = null) {
  const table = Array.isArray(tableOverride) && tableOverride.length > 0
    ? tableOverride
    : CEO_FAB_VISUAL_STATE_TABLE;
  const {
    allTasks = [],
    globalProjects = [],
    workspaces = [],
    authoritativeProjection = null,
    activeIntakes = [],
    currentViewMode = '',
    currentAgentKey = '',
    currentActivePanel = '',
    drawerOpen = false,
    seenResultTs = 0,
  } = input;

  const seenMs = parseIsoMs(seenResultTs);
  const snap = computeStatusSnapshot(allTasks, globalProjects, workspaces, authoritativeProjection);
  const ceoStatus = selectAgentStatus(snap, { key: 'global:ceo', role: 'ceo' });
  const implicitStatus = selectAgentStatus(snap, { key: 'global:implicit', role: 'implicit' });
  const globalProjWaiting = Number(snap.projectWaiting?.get?.('global') || 0);

  const globalTasks = (Array.isArray(allTasks) ? allTasks : []).filter(isGlobalCeoDomainTask);
  const waitingApprovals = globalTasks
    .filter((t) => isHumanApprovalRequired(t))
    .sort((a, b) => taskActivityMs(b) - taskActivityMs(a));
  const failedTasks = globalTasks
    .filter((t) => (isTaskFailed(t) || isTaskBlocked(t)) && (taskActivityMs(t) > seenMs || t.stage !== 'closed'))
    .sort((a, b) => taskActivityMs(b) - taskActivityMs(a));
  const runningTasks = globalTasks
    .filter((t) => isTaskLive(t) && !isHumanApprovalRequired(t) && !isTaskBlocked(t) && !isTaskFailed(t))
    .sort((a, b) => taskActivityMs(b) - taskActivityMs(a));

  const succeededTasks = globalTasks
    .filter((t) => isTaskSucceeded(t))
    .sort((a, b) => taskActivityMs(b) - taskActivityMs(a));
  const latestSucceededTask = succeededTasks[0] || null;
  const latestResultIso = latestSucceededTask ? taskActivityIso(latestSucceededTask) : '';
  const latestResultMs = latestSucceededTask ? taskActivityMs(latestSucceededTask) : 0;

  const matchingIntakes = (Array.isArray(activeIntakes) ? activeIntakes : []).filter(
    (it) => it && (it.agentKey === 'global:ceo' || it.projectId === 'global'),
  );

  const hasProblem = waitingApprovals.length > 0 || globalProjWaiting > 0 || failedTasks.length > 0;
  const liveCount = Math.max(
    runningTasks.length + matchingIntakes.length,
    Number(ceoStatus.liveCount || 0) + Number(implicitStatus.liveCount || 0) + matchingIntakes.length,
  );
  const isRunning = (
    liveCount > 0
    || isAgentRuntimeBusy(ceoStatus.runtimeStatus)
    || isAgentRuntimeBusy(implicitStatus.runtimeStatus)
    || matchingIntakes.length > 0
  );
  const hasUnreadResult = Boolean(latestSucceededTask && latestResultMs > seenMs);

  let stateId = 'idle';
  let badgeCount = 0;
  let statusText = '';
  let latestHeadline = '';

  if (hasProblem) {
    stateId = 'problem';
    const probCount = waitingApprovals.length > 0
      ? waitingApprovals.length
      : (globalProjWaiting > 0 ? globalProjWaiting : failedTasks.length);
    badgeCount = probCount;
    const spec = pickVisualSpec('problem', table);
    if (waitingApprovals.length > 0 || globalProjWaiting > 0) {
      statusText = `${spec.waitingLabel || spec.label} ${probCount}`;
      latestHeadline = cleanHeadline(waitingApprovals[0] || failedTasks[0]);
    } else {
      statusText = `${spec.label} ${probCount}`;
      latestHeadline = cleanHeadline(failedTasks[0]);
    }
  } else if (isRunning) {
    stateId = 'running';
    badgeCount = liveCount;
    const spec = pickVisualSpec('running', table);
    statusText = liveCount > 0 ? `${spec.label} ${liveCount}` : spec.label;
    latestHeadline = cleanHeadline(runningTasks[0]) || String(matchingIntakes[0]?.text || '').trim();
  } else if (hasUnreadResult) {
    stateId = 'result';
    badgeCount = 1;
    const spec = pickVisualSpec('result', table);
    statusText = spec.label;
    latestHeadline = cleanHeadline(latestSucceededTask);
  } else {
    const spec = pickVisualSpec('idle', table);
    statusText = spec.label;
    latestHeadline = cleanHeadline(latestSucceededTask);
  }

  const visualState = pickVisualSpec(stateId, table);
  const shouldHideFab = Boolean(
    currentViewMode === 'agent'
    && currentAgentKey === 'global:ceo'
    && !currentActivePanel
    && !drawerOpen,
  );

  return {
    stateId: visualState.id,
    visualState,
    badgeCount,
    statusText,
    latestHeadline,
    latestResultTs: latestResultIso,
    latestResultMs,
    waitingApprovals,
    failedTasks,
    runningTasks,
    matchingIntakes,
    latestSucceededTask,
    shouldHideFab,
  };
}

export function clampCeoFabPosition({
  x = 0,
  y = 0,
  viewportWidth = 1280,
  viewportHeight = 800,
  fabSize = 48,
  margin = 12,
  topInset = 56,
  bottomInset = 56,
} = {}) {
  const vw = Math.max(fabSize + margin * 2, Number(viewportWidth) || 1280);
  const vh = Math.max(fabSize + topInset + bottomInset, Number(viewportHeight) || 800);
  const minX = margin;
  const maxX = Math.max(minX, vw - fabSize - margin);
  const minY = topInset;
  const maxY = Math.max(minY, vh - fabSize - bottomInset);
  const clampedX = Math.min(maxX, Math.max(minX, Math.round(Number(x) || maxX)));
  const clampedY = Math.min(maxY, Math.max(minY, Math.round(Number(y) || maxY)));
  return { x: clampedX, y: clampedY };
}

// cold: &UiProjectionPolicyTable
export const UiCeoFabStateChip = bindTypedChips('UiCeoFabStateChip', 'ui_input', 'ui_output', [chip('ValidateUiCeoFabStateChip', 'ui_input', 'ui_mid', 'Pure', 'evaluateCeoFabState'), chip('ProjectUiCeoFabStateChip', 'ui_mid', 'ui_output', 'Pure', 'evaluateCeoFabState')], {
  id: 'UiCeoFabStateChip',
  consumes: ['AllTasksSnapshot', 'GlobalProjects', 'AuthoritativeProjection', 'ActiveIntakes', 'ViewRoute'],
  produces: ['CeoFabViewPlan', 'ClampedFabPosition'],
  effect: 'Pure',
  tables: {
    CEO_FAB_VISUAL_STATE_TABLE,
  },
  evaluate: evaluateCeoFabState,
  clampPosition: clampCeoFabPosition,});
