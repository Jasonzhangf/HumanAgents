/**
 * State layer: sole owner of shared mutable UI state and selection/scope resolution.
 * Exports state, MAIN_TAB_PANELS, findCurrentSelection, and project lookup helpers.
 */

import { resolveAuthoritativeSelection } from '../operators/agent-identity.js';

export const MAIN_TAB_PANELS = new Set([
  'overview',
  'board',
  'members',
  'graph',
  'design',
  'bugs',
  'tickets',
  'patrol',
  'browser',
  'inbox',
]);

// @table:ui object=UiStore kind=store_schema module=ui
const UI_STORE_SCHEMA_TABLE = [
  // Core domain collections & backend authoritative projection
  { key: 'globalProjects', group: 'domain', createDefault: () => [] },
  { key: 'workspaces', group: 'domain', createDefault: () => [] },
  { key: 'messages', group: 'domain', createDefault: () => [] },
  { key: 'tasks', group: 'domain', createDefault: () => [] },
  { key: 'allTasks', group: 'domain', createDefault: () => [] },
  { key: 'tasksVersion', group: 'domain', createDefault: () => 0 },
  { key: 'authoritativeProjection', group: 'domain', createDefault: () => null },
  { key: 'activeIntakes', group: 'domain', createDefault: () => [] },
  { key: 'designsByProject', group: 'domain', createDefault: () => new Map() },
  { key: 'projectCenterCache', group: 'domain', createDefault: () => new Map() },
  { key: 'dirtyProjectCenterIds', group: 'domain', createDefault: () => new Set() },
  { key: 'projectCenterTabs', group: 'domain', createDefault: () => null },
  { key: 'memberBusinessStatuses', group: 'domain', createDefault: () => null },
  { key: 'memberRuntimeStatuses', group: 'domain', createDefault: () => null },

  // Navigation, scope & view routing
  { key: 'viewMode', group: 'navigation', createDefault: () => 'agent' }, // 'project' | 'agent' | 'history' | 'memory-approvals' | 'global-dashboard'
  { key: 'scopeType', group: 'navigation', createDefault: () => 'global' },
  { key: 'projId', group: 'navigation', createDefault: () => null },
  { key: 'agentKey', group: 'navigation', createDefault: () => null },
  { key: 'navEpoch', group: 'navigation', createDefault: () => 0 },
  { key: 'panelEpoch', group: 'navigation', createDefault: () => 0 },
  { key: 'navStack', group: 'navigation', createDefault: () => [] },
  { key: 'historyScope', group: 'navigation', createDefault: () => null },
  { key: 'expandedProjIds', group: 'navigation', createDefault: () => new Set() },
  { key: 'liveWorkspaceProjectId', group: 'navigation', createDefault: () => null },
  { key: 'collapsedProjIds', group: 'navigation', createDefault: () => new Set() },
  { key: 'pinnedWorkspaceIds', group: 'navigation', createDefault: () => null },

  // Active panel, task focus & session timeline UI state
  { key: 'activePanel', group: 'session', createDefault: () => 'overview' },
  { key: 'projectCenterRootTaskId', group: 'session', createDefault: () => null },
  { key: 'projectCenterExpanded', group: 'session', createDefault: () => false },
  { key: 'mobileActivePane', group: 'session', createDefault: () => 'center' }, // 'session' | 'center'
  { key: 'mobileMoreMenuOpen', group: 'session', createDefault: () => false },
  { key: 'activeDesignId', group: 'session', createDefault: () => null },
  { key: 'activeDocPreview', group: 'session', createDefault: () => null },
  { key: 'selectedTaskId', group: 'session', createDefault: () => null },
  { key: 'activeSessionId', group: 'session', createDefault: () => null },
  { key: 'sessionsByAgent', group: 'session', createDefault: () => new Map() },
  { key: 'sessionFilterQuery', group: 'session', createDefault: () => '' },
  { key: 'expandedSessionAgents', group: 'session', createDefault: () => new Set() },
  { key: 'selectedMcpServers', group: 'session', createDefault: () => [] },
  { key: 'techMasterModeByAgent', group: 'session', createDefault: () => new Map() },
  { key: 'mcpServersCatalog', group: 'session', createDefault: () => [] },
  { key: 'focusedTaskLoad', group: 'session', createDefault: () => null },
  { key: 'selectedSeq', group: 'session', createDefault: () => null },
  { key: 'selectedTurnIdx', group: 'session', createDefault: () => null },
  { key: 'selectedUserSeq', group: 'session', createDefault: () => null },
  { key: 'selectedMsgSeq', group: 'session', createDefault: () => null },
  { key: 'editingMsgSeq', group: 'session', createDefault: () => null },
  { key: 'editingMsgDraft', group: 'session', createDefault: () => '' },
  { key: 'moreMenuMsgSeq', group: 'session', createDefault: () => null },
  { key: 'selectedRequestId', group: 'session', createDefault: () => null },
  { key: 'rerunFromSeq', group: 'session', createDefault: () => null },
  { key: 'rerunAgentKey', group: 'session', createDefault: () => '' },
  { key: 'rerunImages', group: 'session', createDefault: () => [] },
  { key: 'pendingRerunSeq', group: 'session', createDefault: () => null },
  { key: 'pendingRerunAgentKey', group: 'session', createDefault: () => '' },
  { key: 'pinnedTaskId', group: 'session', createDefault: () => null },
  { key: 'pinnedReqId', group: 'session', createDefault: () => null },
  { key: 'pendingIntakeStartedAt', group: 'session', createDefault: () => null },
  { key: 'pendingText', group: 'session', createDefault: () => null },
  { key: 'openPillTaskId', group: 'session', createDefault: () => null },
  { key: 'openTopDockTab', group: 'session', createDefault: () => null },
  { key: 'taskPillBarExpanded', group: 'session', createDefault: () => false },
  { key: 'stickToBottom', group: 'session', createDefault: () => true },
  { key: 'pillStickToBottom', group: 'session', createDefault: () => true },
  { key: 'sessionStickToBottom', group: 'session', createDefault: () => true },
  { key: 'sessionStickyBottom', group: 'session', createDefault: () => true },
  { key: 'lastSessionScrollKey', group: 'session', createDefault: () => null },
  { key: 'sessionInitialPinUntil', group: 'session', createDefault: () => 0 },
  { key: 'pendingPrependScroll', group: 'session', createDefault: () => null },
  { key: 'chatHistoryMetaByAgent', group: 'session', createDefault: () => new Map() },
  { key: 'hydratedChatAgentKey', group: 'session', createDefault: () => null },
  { key: 'liveStreamOpenFolds', group: 'session', createDefault: () => new Set() },
  { key: 'liveStreamScrollByTask', group: 'session', createDefault: () => new Map() },
  { key: 'focusedJournalHtmlByTask', group: 'session', createDefault: () => new Map() },
  { key: 'liveIdsBySession', group: 'session', createDefault: () => new Map() },
  { key: 'summaryAnchor', group: 'session', createDefault: () => null },

  // Runtime & model provider bar
  { key: 'sandboxMode', group: 'runtime', createDefault: () => 'turbo' },
  { key: 'runtimeMode', group: 'runtime', createDefault: () => 'turbo' },
  { key: 'roleRouting', group: 'runtime', createDefault: () => null },
  { key: 'ztermInfo', group: 'runtime', createDefault: () => null },
  { key: 'providers', group: 'runtime', createDefault: () => [] },
  { key: 'providerPool', group: 'runtime', createDefault: () => [] },
  { key: 'projectProviderOverrides', group: 'runtime', createDefault: () => ({}) },
  { key: 'defaultProvider', group: 'runtime', createDefault: () => '' },
  { key: 'defaultModel', group: 'runtime', createDefault: () => '' },
  { key: 'selectedProviderId', group: 'runtime', createDefault: () => '' },
  { key: 'selectedModelId', group: 'runtime', createDefault: () => '' },
  { key: 'contextWindowTokens', group: 'runtime', createDefault: () => 262144 },

  // Input queue, approvals & ledger selections
  { key: 'busyInputMode', group: 'composer', createDefault: () => 'steer' },
  { key: 'memoryAuditTriggerMode', group: 'composer', createDefault: () => 'daily' },
  { key: 'contextBudgetByAgent', group: 'composer', createDefault: () => new Map() },
  { key: 'queuedPrompts', group: 'composer', createDefault: () => [] },
  { key: 'editingQueueId', group: 'composer', createDefault: () => null },
  { key: 'composerTargetRef', group: 'composer', createDefault: () => null },
  { key: 'attachments', group: 'composer', createDefault: () => [] },
  { key: 'waitingDrafts', group: 'composer', createDefault: () => new Map() },
  { key: 'customAskOpenTaskIds', group: 'composer', createDefault: () => new Set() },
  { key: 'askMultiSelectedByTask', group: 'composer', createDefault: () => new Map() },
  { key: 'inboxDrafts', group: 'approvals', createDefault: () => new Map() },
  { key: 'inboxCategoryFilter', group: 'approvals', createDefault: () => 'all' },
  { key: 'selectedInboxTicketKey', group: 'approvals', createDefault: () => null },
  { key: 'lastApprovalInboxData', group: 'approvals', createDefault: () => null },
  { key: 'selectedBugIds', group: 'ledger', createDefault: () => new Set() },
  { key: 'archiveSearchQuery', group: 'ledger', createDefault: () => '' },

  // Memory approvals center
  { key: 'memoryApprovalProjId', group: 'memory', createDefault: () => null },
  { key: 'hasUnflushedMemoryRejections', group: 'memory', createDefault: () => false },
  { key: 'memoryCenterTab', group: 'memory', createDefault: () => 'pending' },
  { key: 'memoryCenterSearch', group: 'memory', createDefault: () => '' },
  { key: 'selectedPendingMemoryId', group: 'memory', createDefault: () => null },
  { key: 'selectedStoredMemoryId', group: 'memory', createDefault: () => null },
  { key: 'lastMemoryCenterFlatIds', group: 'memory', createDefault: () => [] },
  { key: 'selectedMemoryReviewIds', group: 'memory', createDefault: () => new Set() },
  { key: 'pendingMemoryTotal', group: 'memory', createDefault: () => 0 },
  { key: 'pendingMemoryByProject', group: 'memory', createDefault: () => new Map() },

  // Debug inspector pane
  { key: 'debug', group: 'debug', createDefault: () => true },
  { key: 'debugOpen', group: 'debug', createDefault: () => true },
  { key: 'debugCollapsed', group: 'debug', createDefault: () => false },
  { key: 'debugAgentKey', group: 'debug', createDefault: () => null },
  { key: 'debugSelectedAgentKey', group: 'debug', createDefault: () => null },
  { key: 'debugSelectedTaskId', group: 'debug', createDefault: () => null },
  { key: 'debugScopeOverride', group: 'debug', createDefault: () => null },
  { key: 'debugSessionFilter', group: 'debug', createDefault: () => 'all' },
  { key: 'debugLocked', group: 'debug', createDefault: () => true },
  { key: 'debugShowDiff', group: 'debug', createDefault: () => true },
  { key: 'debugStickToBottom', group: 'debug', createDefault: () => false },
  { key: 'debugReqIndex', group: 'debug', createDefault: () => null },
  { key: 'debugPaneMode', group: 'debug', createDefault: () => 'callchain' },
  { key: 'debugPaneModeForAgentKey', group: 'debug', createDefault: () => '' },
  { key: 'debugFollowLatest', group: 'debug', createDefault: () => true },

  // Multi-node cluster federation
  { key: 'clusterStatus', group: 'cluster', createDefault: () => null },
  { key: 'clusterNodes', group: 'cluster', createDefault: () => [] },
  { key: 'activeNodeId', group: 'cluster', createDefault: () => null },
  { key: 'expandedRemoteNodes', group: 'cluster', createDefault: () => new Set() },
  { key: 'collapsedRemoteNodes', group: 'cluster', createDefault: () => new Set() },
  { key: 'collapsedRemoteAgents', group: 'cluster', createDefault: () => new Set() },
  { key: 'remoteNodeSnapshots', group: 'cluster', createDefault: () => ({}) },
  { key: 'localGlobalProjects', group: 'cluster', createDefault: () => [] },
  { key: 'localWorkspaces', group: 'cluster', createDefault: () => [] },
  { key: 'localSidebarSnapshot', group: 'cluster', createDefault: () => null },
];

export function createInitialUiStoreState() {
  const initial = {};
  for (const col of UI_STORE_SCHEMA_TABLE) {
    initial[col.key] = col.createDefault();
  }
  return initial;
}

const TECH_MASTER_MODE_STORAGE_KEY = 'ha.techMasterModeByAgent';
let techMasterModeStorageHydrated = false;

function hydrateTechMasterModeStorage() {
  if (techMasterModeStorageHydrated) return;
  techMasterModeStorageHydrated = true;
  if (typeof localStorage === 'undefined') return;
  try {
    const raw = JSON.parse(localStorage.getItem(TECH_MASTER_MODE_STORAGE_KEY) || '{}');
    if (raw && typeof raw === 'object') {
      for (const [key, value] of Object.entries(raw)) {
        if (value === 'tech_master' && key) state.techMasterModeByAgent.set(key, value);
      }
    }
  } catch {
    // Corrupt local preference is ignored and the toggle falls back to off.
  }
}

export function isTechMasterModeEnabled(agentKey = '') {
  hydrateTechMasterModeStorage();
  const key = String(agentKey || '').trim();
  return Boolean(key && state.techMasterModeByAgent.get(key) === 'tech_master');
}

export function setTechMasterModeEnabled(agentKey = '', enabled = false) {
  hydrateTechMasterModeStorage();
  const key = String(agentKey || '').trim();
  if (!key) return false;
  if (enabled) state.techMasterModeByAgent.set(key, 'tech_master');
  else state.techMasterModeByAgent.delete(key);
  if (typeof localStorage !== 'undefined') {
    try {
      localStorage.setItem(TECH_MASTER_MODE_STORAGE_KEY, JSON.stringify(Object.fromEntries(state.techMasterModeByAgent)));
    } catch {
      // Storage quota/privacy failures must not break composer submit.
    }
  }
  return Boolean(enabled);
}

export const state = createInitialUiStoreState();

export function enforceExclusiveSpacePanel(keepPanel) {
  if (keepPanel !== 'pillBar' && keepPanel !== 'pillPopover') {
    state.taskPillBarExpanded = false;
  }
  if (keepPanel !== 'pillPopover') {
    state.openPillTaskId = null;
  }
  if (keepPanel !== 'sidePanel' && typeof document !== 'undefined') {
    document.getElementById('side-panel')?.classList.add('hidden');
  }
  if (keepPanel !== 'debugPane' && typeof window !== 'undefined' && (window.innerWidth <= 1120 || window.innerHeight <= 820)) {
    state.debug = false;
    state.debugCollapsed = false;
    if (typeof document !== 'undefined') {
      document.getElementById('debug-pane')?.classList.add('hidden');
      const btn = document.getElementById('debug-toggle-btn');
      if (btn) btn.textContent = '打开 Debug';
    }
  }
  if (typeof document !== 'undefined') {
    const pillBar = document.getElementById('task-pill-bar');
    if (pillBar) delete pillBar.dataset.lastPillHtml;
  }
}

export function findCurrentSelection() {
  return resolveAuthoritativeSelection(state);
}

export function resolveProjectAgentKey(projectId, role) {
  const allProjects = [
    ...(state.globalProjects || []),
    ...(state.workspaces || []).flatMap((w) => w.projects || []),
  ];
  const proj = allProjects.find((p) => p.id === projectId);
  return proj?.agents?.find((a) => a.role === role)?.key || null;
}

export function resolveProjectName(projectId, fallbackName = null) {
  const allProjects = [
    ...(state.globalProjects || []),
    ...(state.workspaces || []).flatMap((w) => w.projects || []),
  ];
  const found = allProjects.find((p) => p.id === projectId);
  return found?.name || fallbackName || projectId || '项目';
}
