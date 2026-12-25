import * as Dialog from '@radix-ui/react-dialog';
import { AlertTriangle, CheckCircle2, ChevronRight, Clock, RefreshCw, Wrench, X } from 'lucide-react';
import { useMemo, useState } from 'react';
import type { JournalEntry } from '../api/types';
import { useAppStore } from '../store/appStore';
import { findAgentRef, projectDisplayName } from '../lib/agents';
import { formatDate, statusLabel, statusTone } from '../lib/format';
import { Markdown } from '../lib/markdown';
import { Pill, Spinner, StatusDot, TONE_COLOR } from './ui';

function text(value: unknown): string {
  return typeof value === 'string' ? value : '';
}

function summarizeArgs(value: unknown): string {
  if (value === undefined || value === null) return '';
  if (typeof value === 'string') return value;
  try {
    const raw = JSON.stringify(value);
    return raw.length > 240 ? `${raw.slice(0, 240)}…` : raw;
  } catch {
    return String(value);
  }
}

interface TimelineStep {
  kind: 'text' | 'reasoning' | 'tool' | 'event';
  label: string;
  body: string;
  result?: string;
}

function buildTimeline(journal: JournalEntry[]): TimelineStep[] {
  const steps: TimelineStep[] = [];
  for (const entry of journal) {
    const data = entry.data ?? {};
    if (entry.kind === 'model.text') {
      const body = text(data.text) || text(data.content);
      if (body) steps.push({ kind: 'text', label: '模型输出', body });
    } else if (entry.kind === 'model.reasoning') {
      const body = text(data.text) || text(data.reasoning) || text(data.content);
      if (body) steps.push({ kind: 'reasoning', label: '思考过程', body });
    } else if (entry.kind === 'tool.call') {
      steps.push({
        kind: 'tool',
        label: text(data.name) || text(data.tool) || '工具调用',
        body: summarizeArgs(data.arguments ?? data.args ?? data.input),
      });
    } else if (entry.kind === 'tool.result') {
      const result = text(data.result) || text(data.output) || summarizeArgs(data);
      const lastTool = [...steps].reverse().find((s) => s.kind === 'tool' && s.result === undefined);
      if (lastTool) lastTool.result = result;
      else steps.push({ kind: 'tool', label: '工具结果', body: '', result });
    } else if (entry.kind === 'task.created') {
      const directive = text(data.directive);
      if (directive) steps.push({ kind: 'event', label: '任务指令', body: directive });
    } else if (entry.kind === 'task.closed') {
      const summary = text(data.summary);
      if (summary) steps.push({ kind: 'event', label: '任务关闭', body: summary });
    }
  }
  return steps;
}

export function TaskDrawer() {
  const taskDetail = useAppStore((s) => s.taskDetail);
  const closeTask = useAppStore((s) => s.closeTask);
  const refreshTaskDetail = useAppStore((s) => s.refreshTaskDetail);
  const workspaces = useAppStore((s) => s.workspaces);
  const [expanded, setExpanded] = useState<Set<number>>(new Set());

  const task = taskDetail?.detail?.task;
  const journal = taskDetail?.detail?.journal ?? [];
  const timeline = useMemo(() => buildTimeline(journal), [journal]);

  const open = Boolean(taskDetail);
  const status = task?.status ?? '';
  const tone = statusTone(status);
  const agentKey = task?.attributedAgentKey ?? task?.agentKey ?? '';
  const agentName = findAgentRef(workspaces, agentKey)?.agent.name ?? agentKey;
  const output = task?.output?.trim() || [...timeline].reverse().find((s) => s.kind === 'text')?.body || '';
  const waiting = task?.waitingQuestion ?? task?.pendingAsk?.question ?? null;

  const toggle = (index: number) => {
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(index)) next.delete(index);
      else next.add(index);
      return next;
    });
  };

  return (
    <Dialog.Root open={open} onOpenChange={(next) => (!next ? closeTask() : undefined)}>
      <Dialog.Portal>
        <Dialog.Overlay className="fixed inset-0 z-40 bg-[var(--overlay)] backdrop-blur-[1px]" />
        <Dialog.Content className="fixed top-0 right-0 z-50 flex h-full w-full max-w-[580px] flex-col border-l border-edge bg-surface shadow-2xl outline-none">
          <div className="flex items-center gap-2 border-b border-edge px-4 py-3">
            <div className="min-w-0 flex-1">
              <Dialog.Title className="truncate text-[14px] font-semibold text-text">
                {task?.title || (taskDetail?.loading ? '加载中…' : '任务详情')}
              </Dialog.Title>
              <div className="mt-0.5 flex items-center gap-2 text-[11.5px] text-muted">
                <span className="font-mono">{taskDetail?.taskId}</span>
                {task ? (
                  <Pill tone={tone}>
                    <StatusDot tone={tone} pulse={Boolean(task.isLive)} size={6} />
                    {task.semanticStage || statusLabel(status)}
                  </Pill>
                ) : null}
              </div>
            </div>
            <button
              type="button"
              onClick={() => void refreshTaskDetail()}
              className="rounded-lg p-1.5 text-muted hover:bg-surface-raised hover:text-text"
              title="刷新"
              aria-label="刷新"
            >
              <RefreshCw size={15} />
            </button>
            <Dialog.Close asChild>
              <button
                type="button"
                className="rounded-lg p-1.5 text-muted hover:bg-surface-raised hover:text-text"
                aria-label="关闭"
              >
                <X size={17} />
              </button>
            </Dialog.Close>
          </div>

          <div className="scrollbar-thin min-h-0 flex-1 overflow-y-auto px-4 py-4">
            {taskDetail?.loading && !task ? (
              <div className="flex items-center justify-center gap-2 py-16 text-[13px] text-muted">
                <Spinner /> 正在加载任务详情…
              </div>
            ) : taskDetail?.error ? (
              <div className="rounded-xl border border-status-danger/35 bg-status-danger/10 px-3 py-2 text-[12.5px] text-status-danger">
                加载失败：{taskDetail.error}
              </div>
            ) : task ? (
              <div className="flex flex-col gap-4">
                <div className="grid grid-cols-2 gap-x-4 gap-y-2 rounded-xl border border-edge bg-surface-raised/40 px-3 py-2.5 text-[12px]">
                  <div>
                    <div className="text-[10.5px] text-muted">归属 Agent</div>
                    <div className="mt-0.5 truncate text-text/90">{agentName || '—'}</div>
                  </div>
                  <div>
                    <div className="text-[10.5px] text-muted">项目</div>
                    <div className="mt-0.5 truncate text-text/90">
                      {projectDisplayName(workspaces, task.attributedProjectId ?? task.projectId)}
                    </div>
                  </div>
                  <div>
                    <div className="text-[10.5px] text-muted">阶段</div>
                    <div className="mt-0.5 truncate text-text/90">{task.semanticStage || statusLabel(status)}</div>
                  </div>
                  <div>
                    <div className="text-[10.5px] text-muted">执行者 / 负责人</div>
                    <div className="mt-0.5 truncate text-text/90">{task.currentOwner || task.ownerDisplayName || '—'}</div>
                  </div>
                  <div>
                    <div className="text-[10.5px] text-muted">创建时间</div>
                    <div className="mt-0.5 flex items-center gap-1 truncate text-text/90">
                      <Clock size={11} className="opacity-60" />
                      {formatDate(task.createdAt) || '—'}
                    </div>
                  </div>
                  <div>
                    <div className="text-[10.5px] text-muted">最近活动</div>
                    <div className="mt-0.5 truncate text-text/90">{formatDate(task.lastActivityAt ?? task.updatedAt) || '—'}</div>
                  </div>
                </div>

                {waiting ? (
                  <div className="rounded-xl border border-status-warning/35 bg-status-warning/10 px-3 py-2.5 text-[13px] text-status-warning">
                    <div className="mb-1 text-[11px] font-semibold tracking-wide opacity-85">等待你的回复 / 审批</div>
                    <div className="whitespace-pre-wrap">{waiting}</div>
                    {task.pendingAsk?.options?.length ? (
                      <div className="mt-2 flex flex-wrap gap-1.5">
                        {task.pendingAsk.options.map((opt) => (
                          <span key={opt.label} className="rounded-full border border-status-warning/35 px-2 py-0.5 text-[11.5px]">
                            {opt.label}
                          </span>
                        ))}
                      </div>
                    ) : null}
                  </div>
                ) : null}

                {task.error ? (
                  <div className="flex items-start gap-2 rounded-xl border border-status-danger/35 bg-status-danger/10 px-3 py-2.5 text-[12.5px] text-status-danger">
                    <AlertTriangle size={14} className="mt-0.5 shrink-0" />
                    <div className="min-w-0 flex-1 break-words whitespace-pre-wrap">
                      {typeof task.error === 'string' ? task.error : JSON.stringify(task.error)}
                    </div>
                  </div>
                ) : null}

                {task.directive ? (
                  <details className="rounded-xl border border-edge bg-surface-raised/30 px-3 py-2">
                    <summary className="cursor-pointer text-[12px] font-medium text-muted hover:text-text">任务指令</summary>
                    <div className="mt-2 text-[12.5px] text-text/85">
                      <Markdown text={task.directive} />
                    </div>
                  </details>
                ) : null}

                {output ? (
                  <section>
                    <div className="mb-1.5 flex items-center gap-2 text-[12px] font-semibold text-text/90">
                      <CheckCircle2 size={14} style={{ color: TONE_COLOR[tone] }} />
                      输出结果
                    </div>
                    <div className="rounded-xl border border-edge bg-surface-raised/30 px-3.5 py-3 text-[13px]">
                      <Markdown text={output} />
                    </div>
                  </section>
                ) : null}

                <section>
                  <div className="mb-1.5 text-[12px] font-semibold text-text/90">执行日志</div>
                  {timeline.length === 0 ? (
                    <div className="rounded-xl border border-dashed border-edge px-3 py-4 text-center text-[12px] text-muted">
                      {task.isLive ? '任务刚启动，日志生成中…' : '暂无执行日志'}
                    </div>
                  ) : (
                    <div className="flex flex-col gap-1.5">
                      {timeline.map((step, index) => {
                        const isOpen = expanded.has(index) || step.kind === 'text';
                        return (
                          <div key={`${step.kind}-${index}`} className="rounded-xl border border-edge bg-surface-raised/25">
                            <button
                              type="button"
                              onClick={() => toggle(index)}
                              className="flex w-full items-center gap-2 px-3 py-2 text-left text-[12px] text-muted hover:text-text"
                            >
                              <ChevronRight
                                size={13}
                                className={`shrink-0 transition-transform ${isOpen ? 'rotate-90' : ''}`}
                              />
                              {step.kind === 'tool' ? <Wrench size={12} className="shrink-0 opacity-70" /> : null}
                              <span className="font-medium text-text/85">{step.kind === 'tool' ? step.label : step.label}</span>
                              {step.kind === 'tool' && step.body ? (
                                <span className="min-w-0 flex-1 truncate font-mono text-[11px] opacity-70">{step.body}</span>
                              ) : null}
                            </button>
                            {isOpen ? (
                              <div className="border-t border-edge/70 px-3 py-2 text-[12.5px] text-text/85">
                                {step.kind === 'text' || step.kind === 'event' ? (
                                  <Markdown text={step.body} />
                                ) : (
                                  <div className="max-h-72 overflow-y-auto scrollbar-thin whitespace-pre-wrap break-words font-mono text-[11.5px] leading-relaxed text-muted">
                                    {step.body}
                                  </div>
                                )}
                                {step.result !== undefined ? (
                                  <div className="mt-2 border-l-2 border-edge pl-2">
                                    <div className="mb-0.5 text-[10.5px] font-semibold tracking-wide text-muted">结果</div>
                                    <div className="max-h-64 overflow-y-auto scrollbar-thin whitespace-pre-wrap break-words font-mono text-[11.5px] leading-relaxed text-muted">
                                      {step.result.slice(0, 4000)}
                                    </div>
                                  </div>
                                ) : null}
                              </div>
                            ) : null}
                          </div>
                        );
                      })}
                    </div>
                  )}
                </section>
              </div>
            ) : null}
          </div>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
