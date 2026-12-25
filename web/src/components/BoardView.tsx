import { Inbox, ListTodo, MessageCircleQuestion, RefreshCw, Search } from 'lucide-react';
import { useMemo, useState } from 'react';
import type { TaskProjection } from '../api/types';
import { useAppStore } from '../store/appStore';
import { findAgentRef, projectDisplayName } from '../lib/agents';
import { BOARD_LANE_ORDER, laneMeta, relativeTime, truncate, type Tone } from '../lib/format';
import { EmptyState, Pill, Spinner, StatusDot } from './ui';

const LANE_FILTERS: Array<{ key: string; label: string }> = [
  { key: 'all', label: '全部' },
  ...BOARD_LANE_ORDER.map((lane) => ({ key: lane, label: laneMeta(lane).label })),
];

function TaskCard({ task, projectName, agentName, onOpen }: { task: TaskProjection; projectName: string; agentName: string; onOpen: () => void }) {
  const lane = laneMeta(task.boardLane, task.status);
  const waiting = task.waitingQuestion ?? task.pendingAsk?.question ?? null;
  const updated = task.lastActivityAt ?? task.updatedAt ?? task.createdAt;
  return (
    <button
      type="button"
      onClick={onOpen}
      className="group flex w-full flex-col gap-2 rounded-xl border border-edge bg-surface p-3 text-left transition-all hover:border-edge-strong hover:bg-surface-raised/60"
    >
      <div className="flex items-start gap-2">
        <div className="min-w-0 flex-1 text-[13px] font-medium leading-snug text-text line-clamp-2">{task.title || task.taskId}</div>
        {task.isLive ? <StatusDot tone="success" pulse size={7} className="mt-1.5" /> : null}
      </div>
      {waiting ? (
        <div className="flex items-start gap-1.5 rounded-lg border border-status-warning/30 bg-status-warning/10 px-2 py-1.5 text-[11.5px] leading-snug text-status-warning">
          <MessageCircleQuestion size={13} className="mt-0.5 shrink-0" />
          <span className="line-clamp-2">{truncate(waiting, 120)}</span>
        </div>
      ) : null}
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-[11px] text-muted">
        <Pill tone={lane.tone}>{task.semanticStage || lane.label}</Pill>
        <span className="truncate">{agentName}</span>
        <span className="opacity-40">·</span>
        <span className="truncate opacity-80">{projectName}</span>
      </div>
      <div className="flex items-center justify-between text-[10.5px] text-muted/80">
        <span className="font-mono">{task.taskId}</span>
        <span>{relativeTime(updated)}</span>
      </div>
    </button>
  );
}

export function BoardView() {
  const activeTasks = useAppStore((s) => s.activeTasks);
  const activeIntakes = useAppStore((s) => s.activeIntakes);
  const workspaces = useAppStore((s) => s.workspaces);
  const openTask = useAppStore((s) => s.openTask);
  const refreshSnapshot = useAppStore((s) => s.refreshSnapshot);
  const setView = useAppStore((s) => s.setView);

  const [laneFilter, setLaneFilter] = useState('all');
  const [query, setQuery] = useState('');

  const counts = useMemo(() => {
    const map = new Map<string, number>();
    for (const task of activeTasks) {
      const lane = task.boardLane ?? 'other';
      map.set(lane, (map.get(lane) ?? 0) + 1);
    }
    return map;
  }, [activeTasks]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return activeTasks.filter((task) => {
      if (laneFilter !== 'all' && (task.boardLane ?? 'other') !== laneFilter) return false;
      if (!q) return true;
      return (
        (task.title ?? '').toLowerCase().includes(q) ||
        task.taskId.toLowerCase().includes(q) ||
        (task.semanticStage ?? '').toLowerCase().includes(q)
      );
    });
  }, [activeTasks, laneFilter, query]);

  const grouped = useMemo(() => {
    const map = new Map<string, TaskProjection[]>();
    for (const task of filtered) {
      const lane = task.boardLane ?? 'other';
      const list = map.get(lane) ?? [];
      list.push(task);
      map.set(lane, list);
    }
    return map;
  }, [filtered]);

  const lanes = laneFilter === 'all' ? [...BOARD_LANE_ORDER, ...[...grouped.keys()].filter((k) => !BOARD_LANE_ORDER.includes(k))] : [laneFilter];
  const liveCount = activeTasks.filter((t) => t.isLive).length;

  const agentLabel = (task: TaskProjection) => {
    const key = task.attributedAgentKey ?? task.agentKey ?? '';
    return findAgentRef(workspaces, key)?.agent.name ?? key ?? '—';
  };

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="border-b border-edge px-4 py-3">
        <div className="mx-auto flex max-w-5xl flex-wrap items-center gap-x-3 gap-y-2">
          <div className="flex items-center gap-2">
            <ListTodo size={16} className="text-muted" />
            <span className="text-[14px] font-semibold text-text">任务板</span>
            <span className="text-[12px] text-muted">
              活跃 {activeTasks.length} · 执行中 {liveCount}
            </span>
          </div>
          <div className="relative ml-auto">
            <Search size={13} className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-muted" />
            <input
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              placeholder="搜索标题 / Task ID…"
              className="h-8 w-48 rounded-lg border border-edge bg-surface pr-2.5 pl-7 text-[12px] text-text outline-none placeholder:text-muted/70 focus:border-edge-strong"
            />
          </div>
          <button
            type="button"
            onClick={() => void refreshSnapshot()}
            className="flex h-8 items-center gap-1.5 rounded-lg border border-edge bg-surface px-2.5 text-[12px] text-muted hover:bg-surface-raised hover:text-text"
          >
            <RefreshCw size={13} />
            刷新
          </button>
        </div>
        <div className="mx-auto mt-2.5 flex max-w-5xl flex-wrap gap-1.5">
          {LANE_FILTERS.map((filter) => {
            const count = filter.key === 'all' ? activeTasks.length : (counts.get(filter.key) ?? 0);
            const active = laneFilter === filter.key;
            const tone: Tone = filter.key === 'all' ? 'neutral' : laneMeta(filter.key).tone;
            return (
              <button
                key={filter.key}
                type="button"
                onClick={() => setLaneFilter(filter.key)}
                className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-1 text-[12px] transition-colors ${
                  active ? 'border-edge-strong bg-surface-raised text-text' : 'border-edge bg-surface text-muted hover:text-text'
                }`}
              >
                <StatusDot tone={tone} size={6} />
                {filter.label}
                <span className="font-mono text-[10.5px] opacity-70">{count}</span>
              </button>
            );
          })}
        </div>
      </div>

      <div className="scrollbar-thin min-h-0 flex-1 overflow-y-auto px-4 py-4">
        <div className="mx-auto flex max-w-5xl flex-col gap-5">
          {activeIntakes.length > 0 ? (
            <div>
              <div className="mb-2 flex items-center gap-2 text-[12px] font-semibold tracking-wide text-muted">
                <Spinner size={12} /> 正在受理
              </div>
              <div className="grid gap-2 sm:grid-cols-2">
                {activeIntakes.map((intake, idx) => (
                  <div key={intake.requestId ?? idx} className="rounded-xl border border-edge bg-surface px-3 py-2 text-[12px] text-muted">
                    <div className="mb-0.5 flex items-center justify-between">
                      <span>{intake.agentKey ?? '—'}</span>
                      <span className="opacity-70">{relativeTime(intake.startedAt)}</span>
                    </div>
                    <div className="line-clamp-2 text-text/80">{intake.previewText ?? intake.stage ?? '处理中…'}</div>
                  </div>
                ))}
              </div>
            </div>
          ) : null}

          {activeTasks.length === 0 ? (
            <div className="rounded-2xl border border-edge bg-surface/50">
              <EmptyState
                icon={<Inbox size={26} />}
                title="当前没有活跃任务"
                hint="在会话中发送消息后，任务会出现在这里并按泳道实时更新；已完成的历史任务可在会话或旧版 UI 中查看。"
                action={
                  <button
                    type="button"
                    onClick={() => setView('session')}
                    className="rounded-lg border border-edge bg-surface-raised px-3 py-1.5 text-[12.5px] text-text hover:bg-surface"
                  >
                    回到会话
                  </button>
                }
              />
            </div>
          ) : filtered.length === 0 ? (
            <EmptyState icon={<Search size={24} />} title="没有匹配的任务" hint="试试其他泳道或清空搜索关键词。" />
          ) : (
            lanes.map((lane) => {
              const tasks = grouped.get(lane) ?? [];
              if (tasks.length === 0) return null;
              const meta = laneMeta(lane);
              return (
                <section key={lane}>
                  <div className="mb-2 flex items-center gap-2">
                    <StatusDot tone={meta.tone} pulse={lane === 'running'} size={7} />
                    <span className="text-[12.5px] font-semibold text-text/90">{meta.label}</span>
                    <span className="font-mono text-[11px] text-muted">{tasks.length}</span>
                    <div className="ml-2 h-px flex-1 bg-edge" />
                  </div>
                  <div className="grid gap-2.5 sm:grid-cols-2 xl:grid-cols-3">
                    {tasks.map((task) => (
                      <TaskCard
                        key={task.taskId}
                        task={task}
                        agentName={agentLabel(task)}
                        projectName={projectDisplayName(workspaces, task.attributedProjectId ?? task.projectId)}
                        onOpen={() => openTask(task.taskId)}
                      />
                    ))}
                  </div>
                </section>
              );
            })
          )}
        </div>
      </div>
    </div>
  );
}
