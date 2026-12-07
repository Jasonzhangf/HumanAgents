/**
 * State layer: sole owner of shared mutable UI state and selection/scope resolution.
 * Exports state, MAIN_TAB_PANELS, findCurrentSelection, and project lookup helpers.
 */

export const MAIN_TAB_PANELS = new Set(['board', 'tickets', 'inbox', 'patrol', 'bugs', 'browser']);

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
  pendingIntakeStartedAt: null,
  pendingText: null,
  openPillTaskId: null,
  stickToBottom: true,
  pillStickToBottom: true,
  sandboxMode: 'turbo',
  busyInputMode: 'queue',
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

export function findCurrentSelection() {
  const allProjects = [
    ...state.globalProjects.map((p) => ({ scopeType: 'global', ws: null, p })),
    ...state.workspaces.flatMap((w) => w.projects.map((p) => ({ scopeType: 'workspace', ws: w, p }))),
  ];
  const ceoEntry = allProjects.find((x) => x.scopeType === 'global' && x.p.agents.some((a) => a.role === 'ceo'));
  const entry = allProjects.find((x) => x.p.id === state.projId) || ceoEntry || allProjects[0];
  if (!entry) return { scopeType: 'global', ws: null, proj: null, agent: null };
  const agent = entry.p.agents.find((a) => a.key === state.agentKey) || entry.p.agents.find((a) => a.role === 'ceo') || entry.p.agents[0] || null;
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
