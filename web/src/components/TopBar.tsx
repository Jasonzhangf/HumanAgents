import {
  History,
  ListTodo,
  Menu,
  MessageSquareText,
  Moon,
  RefreshCw,
  Settings,
  ShieldCheck,
  Sun,
} from 'lucide-react';
import { useAppStore, type ViewKey } from '../store/appStore';
import { findAgentRef } from '../lib/agents';
import { roleLabel } from '../lib/format';
import { IconButton, Pill, Spinner, StatusDot } from './ui';

const VIEW_TITLES: Record<Exclude<ViewKey, 'session'>, string> = {
  board: '任务板',
  approvals: '审批中心',
  settings: '设置',
};

export function TopBar() {
  const view = useAppStore((s) => s.view);
  const setView = useAppStore((s) => s.setView);
  const selectedAgentKey = useAppStore((s) => s.selectedAgentKey);
  const workspaces = useAppStore((s) => s.workspaces);
  const projection = useAppStore((s) => s.projection);
  const approvals = useAppStore((s) => s.approvals);
  const activeTasks = useAppStore((s) => s.activeTasks);
  const theme = useAppStore((s) => s.theme);
  const toggleTheme = useAppStore((s) => s.toggleTheme);
  const switchUiMode = useAppStore((s) => s.switchUiMode);
  const switchingUi = useAppStore((s) => s.switchingUi);
  const setSidebarOpen = useAppStore((s) => s.setSidebarOpen);
  const refreshAll = useAppStore((s) => s.refreshAll);
  const sseStatus = useAppStore((s) => s.sseStatus);

  const agentRef = findAgentRef(workspaces, selectedAgentKey);
  const agentName = agentRef?.agent.name ?? selectedAgentKey;
  const title = view === 'session' ? agentName : VIEW_TITLES[view];
  const subtitle = view === 'session' ? roleLabel(agentRef?.agent.role) : undefined;

  const liveCount = projection?.global.liveCount ?? 0;
  const waitingCount = projection?.global.waitingCount ?? 0;
  const approvalCount = approvals?.totalItems ?? 0;
  const activeCount = activeTasks.filter((t) => t.isLive).length || liveCount;

  const tabs: Array<{ key: ViewKey; label: string; icon: React.ReactNode; badge?: number; tone?: 'danger' }> = [
    { key: 'session', label: '会话', icon: <MessageSquareText size={14} /> },
    { key: 'board', label: '任务板', icon: <ListTodo size={14} />, badge: activeCount || undefined },
    { key: 'approvals', label: '审批', icon: <ShieldCheck size={14} />, badge: approvalCount || undefined, tone: 'danger' },
    { key: 'settings', label: '设置', icon: <Settings size={14} /> },
  ];

  return (
    <header className="flex flex-wrap items-center gap-x-3 gap-y-2 border-b border-edge bg-bg/80 px-4 py-2.5 backdrop-blur">
      <button
        type="button"
        className="rounded-lg p-1.5 text-muted hover:bg-surface-raised hover:text-text lg:hidden"
        onClick={() => setSidebarOpen(true)}
        aria-label="打开侧栏"
      >
        <Menu size={18} />
      </button>

      <div className="min-w-0 flex-1">
        <div className="flex items-center gap-2">
          <h1 className="truncate text-[15px] font-semibold tracking-tight text-text">{title}</h1>
          {subtitle ? <span className="shrink-0 truncate text-[12px] text-muted">{subtitle}</span> : null}
        </div>
      </div>

      <div className="hidden items-center gap-2 md:flex">
        <Pill tone={liveCount > 0 ? 'success' : 'neutral'} title="正在执行的任务">
          <StatusDot tone={liveCount > 0 ? 'success' : 'neutral'} pulse={liveCount > 0} size={6} />
          执行 {liveCount}
        </Pill>
        <Pill tone={waitingCount > 0 ? 'warning' : 'neutral'} title="等待回答或待审批的任务">
          <StatusDot tone={waitingCount > 0 ? 'warning' : 'neutral'} pulse={waitingCount > 0} size={6} />
          等待 {waitingCount}
        </Pill>
      </div>

      <div
        className="flex items-center gap-1 rounded-xl border border-edge bg-surface p-0.5"
        role="tablist"
        aria-label="主导航"
      >
        {tabs.map((tab) => {
          const active = view === tab.key;
          return (
            <button
              key={tab.key}
              type="button"
              role="tab"
              aria-selected={active}
              onClick={() => setView(tab.key)}
              className={`flex h-7 items-center gap-1.5 rounded-[9px] px-2.5 text-[12.5px] font-medium transition-colors ${
                active ? 'bg-surface-raised text-text shadow-sm ring-1 ring-edge' : 'text-muted hover:text-text'
              }`}
            >
              {tab.icon}
              <span>{tab.label}</span>
              {tab.badge ? (
                <span
                  className={`rounded-full px-1.5 py-[1px] text-[10px] font-semibold leading-none ${
                    tab.tone === 'danger' ? 'bg-status-warning/20 text-status-warning' : 'bg-status-success/15 text-status-success'
                  }`}
                >
                  {tab.badge}
                </span>
              ) : null}
            </button>
          );
        })}
      </div>

      <div className="flex items-center gap-1">
        <span
          className="hidden items-center gap-1.5 rounded-lg px-2 py-1 text-[11.5px] text-muted sm:flex"
          title={`SSE: ${sseStatus}`}
        >
          {sseStatus === 'connecting' || sseStatus === 'reconnecting' ? (
            <Spinner size={11} />
          ) : (
            <StatusDot tone={sseStatus === 'live' ? 'success' : 'danger'} pulse={sseStatus === 'live'} size={6} />
          )}
          {sseStatus === 'live' ? '实时' : sseStatus === 'connecting' ? '连接中' : sseStatus === 'reconnecting' ? '重连中' : '离线'}
        </span>
        <IconButton title="刷新状态" onClick={() => void refreshAll(false)}>
          <RefreshCw size={15} />
        </IconButton>
        <IconButton title={theme === 'dark' ? '切换到浅色主题' : '切换到深色主题'} onClick={toggleTheme}>
          {theme === 'dark' ? <Sun size={16} /> : <Moon size={16} />}
        </IconButton>
        <button
          type="button"
          onClick={() => void switchUiMode('legacy')}
          disabled={switchingUi}
          title="切回旧版 WASM 界面（/v2/），随时可再切回来"
          className="ml-1 flex h-8 items-center gap-1.5 rounded-lg border border-edge bg-surface px-2.5 text-[12px] font-medium text-muted transition-colors hover:bg-surface-raised hover:text-text disabled:opacity-50"
        >
          {switchingUi ? <Spinner size={12} /> : <History size={14} />}
          <span className="hidden sm:inline">旧版 UI</span>
        </button>
      </div>
    </header>
  );
}
