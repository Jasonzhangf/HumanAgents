/**
 * State layer: sole owner of shared mutable UI state and selection/scope resolution.
 * Exports state, MAIN_TAB_PANELS, findCurrentSelection, and project lookup helpers.
 */

export const MAIN_TAB_PANELS = new Set(['board', 'tickets', 'design', 'inbox', 'patrol', 'bugs', 'browser']);

export const state = {
  globalProjects: [],
  workspaces: [],
  messages: [],
  tasks: [],
  allTasks: [],
  viewMode: 'agent', // 'project' | 'agent' | 'history' | 'memory-approvals' | 'global-dashboard'
  scopeType: 'global',
  projId: null,
  agentKey: null,
  selectedTaskId: null,
  selectedSeq: null,
  selectedTurnIdx: null,
  debugShowDiff: false,
  pinnedTaskId: null,
  pinnedReqId: null,
  debugOpen: true,
  activePanel: 'board',
  activeDesignId: null,
  pendingIntakeStartedAt: null,
  pendingText: null,
  openPillTaskId: null,
  openTopDockTab: null,
  taskPillBarExpanded: false,
  stickToBottom: true,
  pillStickToBottom: true,
  sandboxMode: 'turbo',
  busyInputMode: 'steer',
  queuedPrompts: [],
  editingQueueId: null,
  attachments: [],
  navStack: [],
  historyScope: null,
  memoryApprovalProjId: null,
  archiveSearchQuery: '',
  customAskOpenTaskIds: new Set(),
  clusterStatus: null,
  clusterNodes: [],
  activeNodeId: null,
  expandedRemoteNodes: new Set(),
  remoteNodeSnapshots: {},
  localGlobalProjects: [],
  localWorkspaces: [],
};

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
  const allProjects = [
    ...state.globalProjects.map((p) => ({ scopeType: 'global', ws: null, p })),
    ...state.workspaces.flatMap((w) => w.projects.map((p) => ({ scopeType: 'workspace', ws: w, p }))),
  ];
  const ceoEntry = allProjects.find((x) => x.scopeType === 'global' && x.p.agents.some((a) => a.role === 'ceo'));
  const entry = allProjects.find((x) => x.p.id === state.projId) || ceoEntry || allProjects[0];
  if (!entry) return { scopeType: 'global', ws: null, proj: null, agent: null };
  const exactAgent = entry.p.agents.find((a) => a.key === state.agentKey);
  const virtualPeerAgent = !exactAgent && state.agentKey && state.agentKey.startsWith(`${entry.p.id}:`)
    ? (state.agentKey.endsWith(':reviewer')
        ? { key: state.agentKey, role: 'reviewer', name: '独立 Reviewer', live: true }
        : (state.agentKey.endsWith(':auditor')
            ? { key: state.agentKey, role: 'auditor', name: '深度审计 Auditor', live: true }
            : null))
    : null;
  const agent = exactAgent || virtualPeerAgent || entry.p.agents.find((a) => a.role === 'ceo') || entry.p.agents[0] || null;
  return { scopeType: entry.scopeType, ws: entry.ws, proj: entry.p, agent };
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
