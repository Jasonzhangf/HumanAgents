import { FolderGit2, Globe2, Lock, Plus, RefreshCw, X } from 'lucide-react';
import { useAppStore } from '../store/appStore';
import { roleShort, statusTone } from '../lib/format';
import type { AgentNode, ProjectNode } from '../api/types';
import { SectionTitle, StatusDot } from './ui';

function AgentButton({
  agent,
  selected,
  onSelect,
}: {
  agent: AgentNode;
  selected: boolean;
  onSelect: (key: string) => void;
}) {
  const projection = useAppStore((s) => s.projection?.agents?.[agent.key]);
  const liveCount = projection?.liveCount ?? agent.liveTaskCount ?? 0;
  const waiting = (projection?.waitingCount ?? 0) > 0;
  const tone = liveCount > 0 ? 'success' : waiting ? 'waiting' : statusTone(agent.runtimeStatus ?? 'idle');
  return (
    <button
      type="button"
      onClick={() => onSelect(agent.key)}
      className={`group flex w-full items-center gap-2 rounded-lg px-2 py-[7px] text-left transition-colors ${
        selected ? 'bg-surface-raised text-text ring-1 ring-edge-strong' : 'text-muted hover:bg-surface-raised/70 hover:text-text'
      }`}
      title={`${agent.name} · ${agent.key}`}
    >
      <StatusDot tone={tone} pulse={liveCount > 0} size={7} />
      <span className="min-w-0 flex-1 truncate text-[13px] font-medium">{agent.name}</span>
      {agent.role === 'implicit' ? <Lock size={11} className="shrink-0 text-muted opacity-60" aria-label="只读" /> : null}
      <span className="shrink-0 text-[10.5px] text-muted opacity-80">{roleShort(agent.role)}</span>
      {liveCount > 0 ? (
        <span className="flex h-[17px] min-w-[17px] items-center justify-center rounded-full bg-status-success/15 px-1 text-[10.5px] font-semibold text-status-success">
          {liveCount}
        </span>
      ) : null}
    </button>
  );
}

function ProjectBlock({ project, indent = false }: { project: ProjectNode; indent?: boolean }) {
  const selectedAgentKey = useAppStore((s) => s.selectedAgentKey);
  const selectAgent = useAppStore((s) => s.selectAgent);
  const projectProj = useAppStore((s) => s.projection?.projects?.[project.id]);
  const liveCount = projectProj?.liveCount ?? project.liveTaskCount ?? 0;
  return (
    <div className={indent ? 'pl-1' : ''}>
      <div className="flex items-center gap-1.5 px-2 py-1">
        <span className="min-w-0 flex-1 truncate text-[12px] font-medium text-muted" title={project.cwd || project.id}>
          {project.name}
        </span>
        {liveCount > 0 ? (
          <span className="flex items-center gap-1 text-[10.5px] font-medium text-status-success">
            <StatusDot tone="success" pulse size={5} />
            {liveCount}
          </span>
        ) : null}
      </div>
      <div className={`flex flex-col gap-0.5 ${indent ? 'ml-3 border-l border-edge pl-1.5' : ''}`}>
        {(project.agents ?? []).map((agent) => (
          <AgentButton key={agent.key} agent={agent} selected={selectedAgentKey === agent.key} onSelect={selectAgent} />
        ))}
      </div>
    </div>
  );
}

export function Sidebar() {
  const workspaces = useAppStore((s) => s.workspaces);
  const sidebarOpen = useAppStore((s) => s.sidebarOpen);
  const setSidebarOpen = useAppStore((s) => s.setSidebarOpen);
  const refreshWorkspaces = useAppStore((s) => s.refreshWorkspaces);
  const meta = useAppStore((s) => s.meta);
  const sseStatus = useAppStore((s) => s.sseStatus);
  const globalProj = useAppStore((s) => s.projection?.global);

  const connLabel =
    sseStatus === 'live' ? '实时同步' : sseStatus === 'connecting' ? '连接中…' : sseStatus === 'reconnecting' ? '重连中…' : '已断开';
  const connTone = sseStatus === 'live' ? 'success' : sseStatus === 'reconnecting' ? 'warning' : sseStatus === 'connecting' ? 'info' : 'danger';

  return (
    <>
      {sidebarOpen ? (
        <div
          className="fixed inset-0 z-30 bg-[var(--overlay)] lg:hidden"
          onClick={() => setSidebarOpen(false)}
          aria-hidden
        />
      ) : null}
      <aside
        className={`fixed inset-y-0 left-0 z-40 flex w-[286px] shrink-0 flex-col border-r border-edge bg-surface transition-transform duration-200 lg:static lg:translate-x-0 ${
          sidebarOpen ? 'translate-x-0 shadow-2xl' : '-translate-x-full'
        }`}
      >
        <div className="flex items-center gap-2.5 px-3.5 pb-3 pt-4">
          <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-[10px] bg-gradient-to-br from-[#8bb3d6] to-[#4f7ea6] text-[15px] font-bold text-[#0b1016] shadow-sm">
            H
          </div>
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-1.5">
              <span className="text-[14.5px] font-semibold tracking-tight text-text">HumanAgent</span>
              <span className="rounded-md border border-edge bg-surface-raised px-1.5 py-[1px] text-[10px] font-medium text-muted">React 预览</span>
            </div>
            <div className="truncate text-[11.5px] text-muted">{meta?.nodeId ?? '连接中…'} · {meta?.daemonVersion ? `v${meta.daemonVersion}` : 'daemon'}</div>
          </div>
          <button
            type="button"
            className="rounded-lg p-1.5 text-muted hover:bg-surface-raised hover:text-text lg:hidden"
            onClick={() => setSidebarOpen(false)}
            aria-label="关闭侧栏"
          >
            <X size={16} />
          </button>
        </div>

        <div className="mx-3 mb-2 flex h-10 items-center justify-between rounded-xl border border-edge bg-surface-raised/60 px-3">
          <div className="flex items-center gap-2 text-[12px] text-muted">
            <Globe2 size={14} className="opacity-80" />
            全局总览
          </div>
          <div className="flex items-center gap-2.5 text-[11.5px]">
            <span className="flex items-center gap-1 text-status-success" title="正在执行的任务">
              <StatusDot tone="success" pulse={(globalProj?.liveCount ?? 0) > 0} size={6} />
              {globalProj?.liveCount ?? 0}
            </span>
            <span className="flex items-center gap-1 text-status-warning" title="等待 / 待审批任务">
              <StatusDot tone="warning" pulse={(globalProj?.waitingCount ?? 0) > 0} size={6} />
              {globalProj?.waitingCount ?? 0}
            </span>
          </div>
        </div>

        <div className="scrollbar-thin flex-1 overflow-y-auto px-2 pb-3">
          {workspaces.globalProjects.map((project) => (
            <div key={project.id} className="mb-2">
              <SectionTitle>{project.name || '全局总控'}</SectionTitle>
              <ProjectBlock project={project} />
            </div>
          ))}

          <div className="mb-1 flex items-center justify-between px-2 pt-2">
            <div className="text-[11px] font-semibold tracking-wider text-muted uppercase">项目工作区</div>
            <button
              type="button"
              className="rounded-md p-1 text-muted hover:bg-surface-raised hover:text-text"
              onClick={() => void refreshWorkspaces()}
              title="刷新工作区"
              aria-label="刷新工作区"
            >
              <RefreshCw size={12} />
            </button>
          </div>
          {workspaces.workspaces.length === 0 ? (
            <div className="mx-2 mt-1 rounded-xl border border-dashed border-edge px-3 py-3 text-[12px] leading-relaxed text-muted">
              <Plus size={13} className="mb-1 inline opacity-70" /> 尚未登记项目工作区。在旧版 UI 或设置中添加项目后，这里会自动出现。
            </div>
          ) : (
            workspaces.workspaces.map((ws) => (
              <div key={ws.id} className="mb-2">
                <div className="flex items-center gap-1.5 px-2 pt-1.5 pb-1">
                  <FolderGit2 size={12} className="shrink-0 text-muted opacity-70" />
                  <span className="min-w-0 flex-1 truncate text-[12.5px] font-medium text-text/90">{ws.name}</span>
                  {ws.machineName ? <span className="shrink-0 text-[10px] text-muted opacity-70">{ws.machineName}</span> : null}
                </div>
                <div className="ml-2 border-l border-edge pl-1.5">
                  {(ws.projects ?? []).map((project) => (
                    <ProjectBlock key={project.id} project={project} />
                  ))}
                </div>
              </div>
            ))
          )}
        </div>

        <div className="border-t border-edge px-3.5 py-2.5">
          <div className="flex items-center justify-between text-[11.5px]">
            <span className="flex items-center gap-1.5 text-muted">
              <StatusDot tone={connTone} pulse={sseStatus === 'live'} size={6} />
              {connLabel}
            </span>
            <span className="font-mono text-[10.5px] text-muted opacity-70">api {meta?.apiSemver ?? '—'}</span>
          </div>
        </div>
      </aside>
    </>
  );
}
