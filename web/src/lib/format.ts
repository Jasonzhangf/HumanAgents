export type Tone = 'neutral' | 'success' | 'warning' | 'danger' | 'info' | 'waiting';

const STATUS_TONE: Record<string, Tone> = {
  idle: 'neutral',
  normal: 'success',
  running: 'success',
  live: 'success',
  succeeded: 'success',
  completed: 'success',
  warning: 'warning',
  waiting: 'warning',
  blocked: 'waiting',
  approval: 'waiting',
  attention: 'waiting',
  queued: 'info',
  paused: 'info',
  failed: 'danger',
  error: 'danger',
  abnormal: 'danger',
  cancelled: 'neutral',
  closed: 'neutral',
  archived: 'neutral',
  offline: 'neutral',
};

export function statusTone(status: string | null | undefined): Tone {
  if (!status) return 'neutral';
  return STATUS_TONE[status.toLowerCase()] ?? 'neutral';
}

const STATUS_LABEL: Record<string, string> = {
  queued: '排队中',
  running: '执行中',
  waiting: '等待中',
  blocked: '已阻塞',
  paused: '已暂停',
  succeeded: '已完成',
  failed: '失败',
  cancelled: '已取消',
  closed: '已关闭',
  archived: '已归档',
  idle: '空闲',
  offline: '离线',
  live: '在线',
  completed: '已完成',
  normal: '正常',
};

export function statusLabel(status: string | null | undefined): string {
  if (!status) return '未知';
  return STATUS_LABEL[status.toLowerCase()] ?? status;
}

export interface LaneMeta {
  key: string;
  label: string;
  tone: Tone;
}

const LANES: Record<string, LaneMeta> = {
  running: { key: 'running', label: '执行中', tone: 'success' },
  ready_for_review: { key: 'ready_for_review', label: '待验收', tone: 'info' },
  waiting: { key: 'waiting', label: '等待 / 阻塞', tone: 'warning' },
  completed: { key: 'completed', label: '已完成', tone: 'neutral' },
  archived: { key: 'archived', label: '已归档', tone: 'neutral' },
};

export const BOARD_LANE_ORDER = ['running', 'waiting', 'ready_for_review', 'completed', 'archived'];

export function laneMeta(lane: string | null | undefined, fallbackStatus?: string | null): LaneMeta {
  if (lane && LANES[lane]) return LANES[lane];
  return { key: lane ?? 'other', label: '其他', tone: statusTone(fallbackStatus) };
}

const ROLE_LABEL: Record<string, string> = {
  ceo: 'CEO · 总指挥',
  explicit: '交互 Agent',
  implicit: '后台编排 · 隐式只读',
  auditor: '深度审计',
  patrol: '全局巡检',
  memory: '记忆',
  tech_master: 'TechMaster',
};

const ROLE_SHORT: Record<string, string> = {
  ceo: 'CEO',
  explicit: '交互',
  implicit: '隐式',
  auditor: '审计',
  patrol: '巡检',
  memory: '记忆',
  tech_master: 'TechMaster',
};

export function roleLabel(role: string | null | undefined): string {
  if (!role) return 'Agent';
  return ROLE_LABEL[role] ?? role;
}

export function roleShort(role: string | null | undefined): string {
  if (!role) return 'Agent';
  return ROLE_SHORT[role] ?? role;
}

export function canDirectChat(role: string | null | undefined): boolean {
  return role === 'ceo' || role === 'explicit';
}

export function relativeTime(iso?: string | null): string {
  if (!iso) return '';
  const ts = Date.parse(iso);
  if (Number.isNaN(ts)) return '';
  const diff = Date.now() - ts;
  if (diff < 0) return formatClock(iso);
  if (diff < 15_000) return '刚刚';
  if (diff < 60_000) return `${Math.floor(diff / 1000)} 秒前`;
  if (diff < 3_600_000) return `${Math.floor(diff / 60_000)} 分钟前`;
  if (diff < 86_400_000) return `${Math.floor(diff / 3_600_000)} 小时前`;
  if (diff < 7 * 86_400_000) return `${Math.floor(diff / 86_400_000)} 天前`;
  return formatDate(iso);
}

export function formatClock(iso?: string | null): string {
  if (!iso) return '';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '';
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
}

export function formatDate(iso?: string | null): string {
  if (!iso) return '';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '';
  return `${d.getMonth() + 1}/${d.getDate()} ${formatClock(iso)}`;
}

export function formatTokens(n: number | null | undefined): string {
  if (n === null || n === undefined || Number.isNaN(n)) return '—';
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1000) return `${(n / 1000).toFixed(n >= 100_000 ? 0 : 1)}k`;
  return String(Math.round(n));
}

export function truncate(text: string, max: number): string {
  const flat = text.replace(/\s+/g, ' ').trim();
  return flat.length > max ? `${flat.slice(0, max)}…` : flat;
}
