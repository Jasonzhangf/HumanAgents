export type CeoFloatingStateId = 'problem' | 'running' | 'result' | 'idle';
export type CeoFloatingMotion = 'pulse-fast' | 'breathe-slow' | 'steady-glow' | 'steady';

export interface CeoFloatingSnapshot {
  stateId: CeoFloatingStateId;
  motion: CeoFloatingMotion;
  colorToken: string;
  badgeCount: number;
  statusText: string;
  headline: string;
  endpoint: string;
  authToken: string;
  updatedAtMs: number;
}

export interface CeoFloatingVisualSpec {
  id: CeoFloatingStateId;
  accentHex: string;
  haloHex: string;
  bgHex: string;
  orbBgRgba: string;
  textTintHex: string;
  shortLabel: string;
  motion: CeoFloatingMotion;
  durationMs: number;
  defaultTitle: string;
}

export interface CeoPipWindowSpec {
  contentWidth: number;
  contentHeight: number;
  defaultWindowSizeType: number;
  orbOpacity: number;
  edgeSnapEnabled: boolean;
}

export const CEO_PIP_WINDOW_SPEC: CeoPipWindowSpec = {
  contentWidth: 120,
  contentHeight: 120,
  defaultWindowSizeType: 1,
  orbOpacity: 0.84,
  edgeSnapEnabled: true,
};

export const CEO_FLOATING_VISUAL_TABLE: CeoFloatingVisualSpec[] = [
  {
    id: 'problem',
    accentHex: '#ef4444',
    haloHex: '#ff6b6b',
    bgHex: '#1f1012',
    orbBgRgba: 'rgba(42, 16, 20, 0.74)',
    textTintHex: '#fecaca',
    shortLabel: '待办',
    motion: 'pulse-fast',
    durationMs: 480,
    defaultTitle: 'CEO 有问题',
  },
  {
    id: 'running',
    accentHex: '#3b82f6',
    haloHex: '#60a5fa',
    bgHex: '#0f172a',
    orbBgRgba: 'rgba(15, 28, 54, 0.74)',
    textTintHex: '#bfdbfe',
    shortLabel: '运行',
    motion: 'breathe-slow',
    durationMs: 1600,
    defaultTitle: 'CEO 执行中',
  },
  {
    id: 'result',
    accentHex: '#22c55e',
    haloHex: '#4ade80',
    bgHex: '#0d1f16',
    orbBgRgba: 'rgba(14, 40, 26, 0.74)',
    textTintHex: '#bbf7d0',
    shortLabel: '完成',
    motion: 'steady-glow',
    durationMs: 2200,
    defaultTitle: 'CEO 有结果',
  },
  {
    id: 'idle',
    accentHex: '#6b7280',
    haloHex: '#9ca3af',
    bgHex: '#141418',
    orbBgRgba: 'rgba(24, 24, 30, 0.70)',
    textTintHex: '#e4e4e7',
    shortLabel: '就绪',
    motion: 'steady',
    durationMs: 0,
    defaultTitle: 'CEO 就绪',
  },
];

export function createIdleCeoFloatingSnapshot(endpoint: string = ''): CeoFloatingSnapshot {
  return {
    stateId: 'idle',
    motion: 'steady',
    colorToken: 'neutral',
    badgeCount: 0,
    statusText: 'CEO 就绪',
    headline: '',
    endpoint,
    authToken: '',
    updatedAtMs: 0,
  };
}

export function resolveCeoFloatingVisual(stateId: string): CeoFloatingVisualSpec {
  for (let i = 0; i < CEO_FLOATING_VISUAL_TABLE.length; i++) {
    if (CEO_FLOATING_VISUAL_TABLE[i].id === stateId) {
      return CEO_FLOATING_VISUAL_TABLE[i];
    }
  }
  return CEO_FLOATING_VISUAL_TABLE[CEO_FLOATING_VISUAL_TABLE.length - 1];
}

function normalizeStateId(raw: string): CeoFloatingStateId {
  if (raw === 'problem' || raw === 'running' || raw === 'result' || raw === 'idle') {
    return raw;
  }
  return 'idle';
}

interface RawFloatingPayload {
  stateId?: string;
  motion?: string;
  colorToken?: string;
  badgeCount?: number;
  statusText?: string;
  headline?: string;
  endpoint?: string;
  authToken?: string;
}

export function parseCeoFloatingSnapshot(raw: Object | null | undefined, prev?: CeoFloatingSnapshot): CeoFloatingSnapshot {
  const base = prev ?? createIdleCeoFloatingSnapshot('');
  if (!raw || typeof raw !== 'object') {
    return base;
  }
  const obj = raw as RawFloatingPayload;
  const stateId = normalizeStateId(typeof obj.stateId === 'string' ? obj.stateId : base.stateId);
  const spec = resolveCeoFloatingVisual(stateId);
  const badgeCount = typeof obj.badgeCount === 'number' && Number.isFinite(obj.badgeCount)
    ? Math.max(0, Math.floor(obj.badgeCount))
    : base.badgeCount;
  const statusText = typeof obj.statusText === 'string' && obj.statusText.trim().length > 0
    ? obj.statusText.trim().slice(0, 48)
    : spec.defaultTitle;
  const headline = typeof obj.headline === 'string'
    ? obj.headline.replace(/\s+/g, ' ').trim().slice(0, 80)
    : base.headline;
  const endpoint = typeof obj.endpoint === 'string' && obj.endpoint.trim().length > 0
    ? obj.endpoint.trim()
    : base.endpoint;
  const authToken = typeof obj.authToken === 'string' ? obj.authToken : base.authToken;
  const colorToken = typeof obj.colorToken === 'string' && obj.colorToken.trim().length > 0
    ? obj.colorToken.trim()
    : (stateId === 'problem' ? 'red' : stateId === 'running' ? 'blue' : stateId === 'result' ? 'green' : 'neutral');
  return {
    stateId,
    motion: spec.motion,
    colorToken,
    badgeCount,
    statusText,
    headline,
    endpoint,
    authToken,
    updatedAtMs: Date.now(),
  };
}

interface DaemonPendingApproval {
  requiresHuman?: boolean;
  currentApprover?: string;
}

interface DaemonTaskItem {
  taskId?: string;
  projectId?: string;
  agentKey?: string;
  status?: string;
  stage?: string;
  runtimeStatus?: string;
  title?: string;
  waitingQuestion?: string;
  archived?: boolean;
  updatedAt?: string;
  createdAt?: string;
  pendingApproval?: DaemonPendingApproval | null;
}

interface DaemonSnapshotResponse {
  tasks?: DaemonTaskItem[];
}

function parseIsoTimeMs(raw: string | undefined): number {
  if (!raw) {
    return 0;
  }
  const ms = Date.parse(raw);
  return Number.isFinite(ms) ? ms : 0;
}

function isGlobalTask(task: DaemonTaskItem): boolean {
  if (!task.taskId || task.archived === true) {
    return false;
  }
  return task.projectId === 'global'
    || task.agentKey === 'global:ceo'
    || task.agentKey === 'global:implicit';
}

function needsHuman(task: DaemonTaskItem): boolean {
  const approval = task.pendingApproval;
  if (!approval) {
    return false;
  }
  return approval.requiresHuman === true || approval.currentApprover === 'human';
}

function taskHeadline(task: DaemonTaskItem | null): string {
  if (!task) {
    return '';
  }
  const raw = task.title ?? task.waitingQuestion ?? task.taskId ?? '';
  return raw.replace(/\s+/g, ' ').trim().slice(0, 80);
}

export function parseCeoSnapshotFromDaemonResponse(
  rawJson: string,
  endpoint: string,
  seenResultMs: number = 0,
  authToken: string = '',
): CeoFloatingSnapshot {
  const parsed = JSON.parse(rawJson) as DaemonSnapshotResponse | null;
  const tasks = Array.isArray(parsed?.tasks) ? parsed.tasks : [];

  let waitingCount = 0;
  let waitingHead: DaemonTaskItem | null = null;
  let failedCount = 0;
  let failedHead: DaemonTaskItem | null = null;
  let runningCount = 0;
  let runningHead: DaemonTaskItem | null = null;
  let latestSucceeded: DaemonTaskItem | null = null;
  let latestSucceededMs = 0;

  for (let i = 0; i < tasks.length; i++) {
    const task = tasks[i];
    if (!isGlobalTask(task)) {
      continue;
    }
    const status = (task.status ?? '').toLowerCase();
    const stage = (task.stage ?? '').toLowerCase();
    const rt = (task.runtimeStatus ?? '').toLowerCase();
    const tsMs = parseIsoTimeMs(task.updatedAt ?? task.createdAt);

    if (needsHuman(task)) {
      waitingCount += 1;
      if (!waitingHead || tsMs > parseIsoTimeMs(waitingHead.updatedAt ?? waitingHead.createdAt)) {
        waitingHead = task;
      }
      continue;
    }
    if ((status === 'failed' || status === 'blocked') && (stage !== 'closed' || tsMs > seenResultMs)) {
      failedCount += 1;
      if (!failedHead || tsMs > parseIsoTimeMs(failedHead.updatedAt ?? failedHead.createdAt)) {
        failedHead = task;
      }
      continue;
    }
    if (status === 'running' || status === 'queued' || rt === 'running' || rt === 'streaming') {
      runningCount += 1;
      if (!runningHead || tsMs > parseIsoTimeMs(runningHead.updatedAt ?? runningHead.createdAt)) {
        runningHead = task;
      }
      continue;
    }
    if (status === 'succeeded' && tsMs >= latestSucceededMs) {
      latestSucceededMs = tsMs;
      latestSucceeded = task;
    }
  }

  let stateId: CeoFloatingStateId = 'idle';
  let badgeCount = 0;
  let statusText = 'CEO 就绪';
  let headline = taskHeadline(latestSucceeded);
  let colorToken = 'neutral';

  if (waitingCount > 0) {
    stateId = 'problem';
    colorToken = 'red';
    badgeCount = waitingCount;
    statusText = `CEO 待你确认 ${waitingCount}`;
    headline = taskHeadline(waitingHead);
  } else if (failedCount > 0) {
    stateId = 'problem';
    colorToken = 'red';
    badgeCount = failedCount;
    statusText = `CEO 有问题 ${failedCount}`;
    headline = taskHeadline(failedHead);
  } else if (runningCount > 0) {
    stateId = 'running';
    colorToken = 'blue';
    badgeCount = runningCount;
    statusText = `CEO 执行中 ${runningCount}`;
    headline = taskHeadline(runningHead);
  } else if (latestSucceeded && latestSucceededMs > seenResultMs) {
    stateId = 'result';
    colorToken = 'green';
    badgeCount = 1;
    statusText = 'CEO 有结果';
    headline = taskHeadline(latestSucceeded);
  }

  const spec = resolveCeoFloatingVisual(stateId);
  return {
    stateId,
    motion: spec.motion,
    colorToken,
    badgeCount,
    statusText,
    headline,
    endpoint,
    authToken,
    updatedAtMs: Date.now(),
  };
}
