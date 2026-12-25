import { Check, RefreshCw, ShieldCheck, X } from 'lucide-react';
import { useMemo, useState } from 'react';
import type { ApprovalInboxResponse, ApprovalItem } from '../api/types';
import { useAppStore } from '../store/appStore';
import { relativeTime, truncate } from '../lib/format';
import { EmptyState, Pill, Spinner, StatusDot } from './ui';

interface FlatApproval {
  projectName: string;
  item: ApprovalItem;
}

function collectApprovals(inbox: ApprovalInboxResponse | null): FlatApproval[] {
  const out: FlatApproval[] = [];
  const seen = new Set<string>();
  for (const group of inbox?.projects ?? []) {
    const projectName = group.projectName || group.projectId || '项目';
    const items: ApprovalItem[] = [
      ...(group.items ?? []),
      ...(group.tickets ?? []).flatMap((ticket) => ticket.items ?? []),
    ];
    for (const item of items) {
      const id = item.taskId ?? JSON.stringify(item);
      if (seen.has(id)) continue;
      seen.add(id);
      out.push({ projectName, item });
    }
  }
  return out;
}

export function ApprovalsView() {
  const approvals = useAppStore((s) => s.approvals);
  const approvalsLoading = useAppStore((s) => s.approvalsLoading);
  const refreshApprovals = useAppStore((s) => s.refreshApprovals);
  const resolveApproval = useAppStore((s) => s.resolveApproval);
  const openTask = useAppStore((s) => s.openTask);
  const [pending, setPending] = useState<Record<string, string>>({});

  const items = useMemo(() => collectApprovals(approvals), [approvals]);

  const act = async (taskId: string, decision: 'approve' | 'reject') => {
    setPending((prev) => ({ ...prev, [taskId]: decision }));
    try {
      await resolveApproval(taskId, decision);
    } finally {
      setPending((prev) => {
        const next = { ...prev };
        delete next[taskId];
        return next;
      });
    }
  };

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="border-b border-edge px-4 py-3">
        <div className="mx-auto flex max-w-4xl items-center gap-2">
          <ShieldCheck size={16} className="text-muted" />
          <span className="text-[14px] font-semibold text-text">审批中心</span>
          <span className="text-[12px] text-muted">待处理 {approvals?.totalItems ?? items.length}</span>
          <button
            type="button"
            onClick={() => void refreshApprovals()}
            disabled={approvalsLoading}
            className="ml-auto flex h-8 items-center gap-1.5 rounded-lg border border-edge bg-surface px-2.5 text-[12px] text-muted hover:bg-surface-raised hover:text-text disabled:opacity-60"
          >
            {approvalsLoading ? <Spinner size={12} /> : <RefreshCw size={13} />}
            刷新
          </button>
        </div>
      </div>

      <div className="scrollbar-thin min-h-0 flex-1 overflow-y-auto px-4 py-4">
        <div className="mx-auto flex max-w-4xl flex-col gap-3">
          {items.length === 0 ? (
            <div className="rounded-2xl border border-edge bg-surface/50">
              <EmptyState
                icon={<ShieldCheck size={26} />}
                title="暂无待审批事项"
                hint="当任务需要权限审批或等待你的确认时，会出现在这里并同步提醒；你也可以在任务板中查看等待中的任务。"
              />
            </div>
          ) : (
            items.map(({ projectName, item }) => {
              const taskId = item.taskId ?? '';
              const busy = pending[taskId];
              const title = item.title || item.kindLabel || '审批请求';
              const kind = item.kindLabel || (item.kind === 'permission' ? '权限审批' : '等待确认');
              return (
                <div key={taskId || title} className="rounded-2xl border border-edge bg-surface p-4">
                  <div className="flex flex-wrap items-start gap-2">
                    <div className="min-w-0 flex-1">
                      <div className="text-[13.5px] font-medium leading-snug text-text">{title}</div>
                      <div className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-1 text-[11.5px] text-muted">
                        <Pill tone="waiting">
                          <StatusDot tone="waiting" size={6} />
                          {kind}
                        </Pill>
                        <span>{projectName}</span>
                        {item.agentLabel || item.requestedByLabel ? (
                          <>
                            <span className="opacity-40">·</span>
                            <span>{item.agentLabel || item.requestedByLabel}</span>
                          </>
                        ) : null}
                        {item.createdAt ? (
                          <>
                            <span className="opacity-40">·</span>
                            <span>{relativeTime(item.createdAt)}</span>
                          </>
                        ) : null}
                        {taskId ? (
                          <>
                            <span className="opacity-40">·</span>
                            <span className="font-mono">{taskId}</span>
                          </>
                        ) : null}
                      </div>
                    </div>
                    {taskId ? (
                      <button
                        type="button"
                        onClick={() => openTask(taskId)}
                        className="rounded-lg border border-edge bg-surface px-2.5 py-1 text-[12px] text-muted hover:bg-surface-raised hover:text-text"
                      >
                        查看任务
                      </button>
                    ) : null}
                  </div>

                  {item.reason ? (
                    <div className="mt-3 rounded-xl border border-edge bg-surface-raised/40 px-3 py-2.5 text-[13px] leading-relaxed whitespace-pre-wrap text-text/90">
                      {truncate(item.reason, 1200)}
                    </div>
                  ) : null}

                  {item.options?.length ? (
                    <div className="mt-2 flex flex-wrap gap-1.5">
                      {item.options.map((opt) => (
                        <span key={opt} className="rounded-full border border-edge bg-surface px-2.5 py-0.5 text-[11.5px] text-muted">
                          {opt}
                        </span>
                      ))}
                    </div>
                  ) : null}

                  <div className="mt-3.5 flex items-center justify-end gap-2">
                    <button
                      type="button"
                      disabled={Boolean(busy) || !taskId}
                      onClick={() => void act(taskId, 'reject')}
                      className="flex h-8 items-center gap-1.5 rounded-lg border border-status-danger/35 bg-status-danger/10 px-3 text-[12.5px] font-medium text-status-danger transition-colors hover:bg-status-danger/20 disabled:opacity-40"
                    >
                      {busy === 'reject' ? <Spinner size={12} /> : <X size={14} />}
                      拒绝
                    </button>
                    <button
                      type="button"
                      disabled={Boolean(busy) || !taskId}
                      onClick={() => void act(taskId, 'approve')}
                      className="flex h-8 items-center gap-1.5 rounded-lg border border-status-success/35 bg-status-success/15 px-3 text-[12.5px] font-medium text-status-success transition-colors hover:bg-status-success/25 disabled:opacity-40"
                    >
                      {busy === 'approve' ? <Spinner size={12} /> : <Check size={14} />}
                      批准
                    </button>
                  </div>
                </div>
              );
            })
          )}
        </div>
      </div>
    </div>
  );
}
