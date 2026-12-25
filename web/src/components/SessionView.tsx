import { ChevronDown, Gauge, GitBranch, MessageSquareText, RefreshCw, Sparkles } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { useAppStore } from '../store/appStore';
import { findAgentRef, projectDisplayName } from '../lib/agents';
import { canDirectChat, formatTokens, relativeTime, roleLabel, statusTone } from '../lib/format';
import { Composer } from './Composer';
import { LiveTaskCard, MessageItem } from './MessageItem';
import { EmptyState, Pill, Spinner, StatusDot } from './ui';

function asText(value: unknown): string {
  return typeof value === 'string' ? value : '';
}

function shortJson(value: unknown): string {
  if (value === undefined || value === null) return '';
  if (typeof value === 'string') return value.slice(0, 200);
  try {
    return JSON.stringify(value).slice(0, 200);
  } catch {
    return String(value).slice(0, 200);
  }
}

const SUGGESTIONS: Record<string, string[]> = {
  ceo: ['汇报当前整体进展', '查看正在进行的任务', '巡检各项目状态'],
  explicit: ['介绍一下当前项目状态', '汇报最近完成的任务'],
  default: ['介绍一下你的职责'],
};

export function SessionView() {
  const selectedAgentKey = useAppStore((s) => s.selectedAgentKey);
  const workspaces = useAppStore((s) => s.workspaces);
  const chat = useAppStore((s) => s.chat);
  const liveTask = useAppStore((s) => s.liveTask);
  const sending = useAppStore((s) => s.sending);
  const loadOlder = useAppStore((s) => s.loadOlder);
  const sendChat = useAppStore((s) => s.sendChat);
  const openTask = useAppStore((s) => s.openTask);
  const refreshSnapshot = useAppStore((s) => s.refreshSnapshot);
  const projection = useAppStore((s) => s.projection);

  const [draft, setDraft] = useState('');
  const scrollRef = useRef<HTMLDivElement>(null);
  const stickRef = useRef(true);

  const agentRef = findAgentRef(workspaces, selectedAgentKey);
  const agent = agentRef?.agent;
  const role = agent?.role ?? '';
  const chatAllowed = canDirectChat(role);
  const agentProj = projection?.agents?.[selectedAgentKey];
  const liveCount = agentProj?.liveCount ?? 0;
  const waitingCount = agentProj?.waitingCount ?? 0;
  const session = chat.sessions.find((s) => s.isMain) ?? chat.sessions[0];

  useEffect(() => {
    setDraft('');
    stickRef.current = true;
    const el = scrollRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [selectedAgentKey]);

  const live = useMemo(() => {
    if (!liveTask) return null;
    const task = liveTask.detail.task;
    const journal = liveTask.detail.journal ?? [];
    let texts = '';
    let reasoning = '';
    const tools: Array<{ name: string; args: string; result?: string }> = [];
    for (const entry of journal) {
      const data = entry.data ?? {};
      if (entry.kind === 'model.text') {
        texts += asText(data.text) || asText(data.content);
      } else if (entry.kind === 'model.reasoning') {
        reasoning += asText(data.text) || asText(data.reasoning) || asText(data.content);
      } else if (entry.kind === 'tool.call') {
        tools.push({
          name: asText(data.name) || asText(data.tool) || asText(data.toolName) || '工具调用',
          args: shortJson(data.arguments ?? data.args ?? data.input),
        });
      } else if (entry.kind === 'tool.result') {
        const result = asText(data.result) || asText(data.output) || shortJson(data);
        const last = tools[tools.length - 1];
        if (last && last.result === undefined) last.result = result;
        else tools.push({ name: asText(data.name) || '工具结果', args: '', result });
      }
    }
    return {
      taskId: liveTask.taskId,
      title: task?.title ?? '正在执行任务',
      createdAt: task?.createdAt,
      waitingQuestion: task?.waitingQuestion ?? task?.pendingAsk?.question ?? null,
      texts,
      reasoning,
      tools,
    };
  }, [liveTask]);

  const lastMessage = chat.messages[chat.messages.length - 1];
  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    if (stickRef.current) el.scrollTop = el.scrollHeight;
  }, [selectedAgentKey, chat.messages.length, lastMessage?.seq, chat.latestSeq, live?.texts.length, live?.tools.length, chat.loading]);

  const onScroll = () => {
    const el = scrollRef.current;
    if (!el) return;
    stickRef.current = el.scrollHeight - el.scrollTop - el.clientHeight < 90;
  };

  const budget = chat.contextBudget;
  const usedTokens = budget?.usedTokens ?? budget?.estimatedTokens;
  const windowTokens = budget?.windowTokens;
  const pct =
    typeof budget?.usedPercent === 'number'
      ? budget.usedPercent
      : typeof usedTokens === 'number' && typeof windowTokens === 'number' && windowTokens > 0
        ? (usedTokens / windowTokens) * 100
        : null;

  const suggestions = SUGGESTIONS[role] ?? SUGGESTIONS.default ?? [];

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="border-b border-edge bg-bg px-4 py-3">
        <div className="mx-auto flex max-w-3xl flex-wrap items-center gap-x-4 gap-y-2">
          <div className="flex min-w-0 flex-1 items-center gap-3">
            <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl border border-edge bg-surface-raised text-[13px] font-semibold text-text/90">
              {(agent?.name ?? selectedAgentKey).slice(0, 1).toUpperCase()}
            </div>
            <div className="min-w-0">
              <div className="flex flex-wrap items-center gap-2">
                <span className="truncate text-[14px] font-semibold text-text">{agent?.name ?? selectedAgentKey}</span>
                <Pill tone={statusTone(agent?.runtimeStatus ?? (liveCount > 0 ? 'running' : 'idle'))}>
                  <StatusDot
                    tone={statusTone(agent?.runtimeStatus ?? (liveCount > 0 ? 'running' : 'idle'))}
                    pulse={liveCount > 0}
                    size={6}
                  />
                  {liveCount > 0 ? `执行中 ${liveCount}` : waitingCount > 0 ? `等待 ${waitingCount}` : '空闲'}
                </Pill>
                {role === 'implicit' ? <Pill tone="neutral">只读</Pill> : null}
              </div>
              <div className="mt-0.5 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[11.5px] text-muted">
                <span>{roleLabel(role)}</span>
                <span className="opacity-40">·</span>
                <span className="inline-flex items-center gap-1">
                  <GitBranch size={11} />
                  {projectDisplayName(workspaces, agentRef?.project.id)}
                </span>
                {session?.title ? (
                  <>
                    <span className="opacity-40">·</span>
                    <span>{session.title}</span>
                  </>
                ) : null}
                {session?.updatedAt ? (
                  <>
                    <span className="opacity-40">·</span>
                    <span>最近 {relativeTime(session.updatedAt)}</span>
                  </>
                ) : null}
              </div>
            </div>
          </div>

          {pct !== null ? (
            <div
              className="flex min-w-[180px] items-center gap-2 rounded-xl border border-edge bg-surface px-2.5 py-1.5"
              title={`上下文用量 ${formatTokens(usedTokens)} / ${formatTokens(windowTokens)} tokens`}
            >
              <Gauge size={14} className="shrink-0 text-muted" />
              <div className="min-w-0 flex-1">
                <div className="flex items-center justify-between text-[10.5px] text-muted">
                  <span>上下文</span>
                  <span className="font-mono">
                    {formatTokens(usedTokens)} / {formatTokens(windowTokens)}
                  </span>
                </div>
                <div className="mt-1 h-1 overflow-hidden rounded-full bg-surface-raised">
                  <div
                    className="h-full rounded-full"
                    style={{
                      width: `${Math.min(100, Math.max(2, pct))}%`,
                      background: pct > 85 ? 'var(--status-danger)' : pct > 65 ? 'var(--status-warning)' : 'var(--accent)',
                    }}
                  />
                </div>
              </div>
            </div>
          ) : null}

          <button
            type="button"
            onClick={() => void refreshSnapshot()}
            className="flex h-8 items-center gap-1.5 rounded-lg border border-edge bg-surface px-2.5 text-[12px] text-muted hover:bg-surface-raised hover:text-text"
            title="刷新状态"
          >
            <RefreshCw size={13} />
            刷新
          </button>
        </div>
      </div>

      <div ref={scrollRef} onScroll={onScroll} className="scrollbar-thin min-h-0 flex-1 overflow-y-auto px-4 py-4">
        <div className="mx-auto flex w-full max-w-3xl flex-col gap-3.5">
          {chat.hasMoreBefore ? (
            <div className="flex justify-center">
              <button
                type="button"
                onClick={() => void loadOlder()}
                disabled={chat.loadingOlder}
                className="inline-flex items-center gap-1.5 rounded-full border border-edge bg-surface px-3 py-1 text-[12px] text-muted hover:bg-surface-raised hover:text-text disabled:opacity-60"
              >
                {chat.loadingOlder ? <Spinner size={12} /> : <ChevronDown size={13} className="rotate-180" />}
                加载更早的消息
              </button>
            </div>
          ) : null}

          {chat.loading && chat.messages.length === 0 ? (
            <div className="flex items-center justify-center gap-2 py-16 text-[13px] text-muted">
              <Spinner /> 正在加载会话…
            </div>
          ) : null}

          {chat.error ? (
            <div className="mx-auto w-full max-w-3xl rounded-xl border border-status-danger/35 bg-status-danger/10 px-3 py-2 text-[12.5px] text-status-danger">
              会话加载失败：{chat.error}
            </div>
          ) : null}

          {!chat.loading && chat.messages.length === 0 && !live && !chat.error ? (
            <div className="rounded-2xl border border-edge bg-surface/60">
              <EmptyState
                icon={<MessageSquareText size={26} />}
                title={`开始与 ${agent?.name ?? 'Agent'} 对话`}
                hint={
                  chatAllowed
                    ? agent?.reportChannel
                      ? `${roleLabel(role)} · ${agent.reportChannel}`
                      : '发送消息后会创建任务并实时显示执行进度与结论。'
                    : '该 Agent 为只读角色，不直接接收对话；其会话记录会在被派发任务后出现。'
                }
              />
            </div>
          ) : null}

          {chat.messages.map((entry) => (
            <MessageItem key={`${entry.kind}-${entry.seq}`} entry={entry} onOpenTask={openTask} />
          ))}

          {live ? (
            <LiveTaskCard
              title={live.title}
              createdAt={live.createdAt}
              texts={live.texts}
              reasoning={live.reasoning}
              tools={live.tools}
              waitingQuestion={live.waitingQuestion}
              onOpen={() => openTask(live.taskId)}
            />
          ) : null}
        </div>
      </div>

      {chat.messages.length === 0 && !live && chatAllowed && !chat.loading ? (
        <div className="border-t border-edge/70 px-4 pt-2.5">
          <div className="mx-auto flex max-w-3xl flex-wrap gap-2">
            {suggestions.map((text) => (
              <button
                key={text}
                type="button"
                onClick={() => setDraft(text)}
                className="inline-flex items-center gap-1.5 rounded-full border border-edge bg-surface px-3 py-1.5 text-[12px] text-muted transition-colors hover:bg-surface-raised hover:text-text"
              >
                <Sparkles size={12} className="opacity-70" />
                {text}
              </button>
            ))}
          </div>
        </div>
      ) : null}

      <Composer
        value={draft}
        onChange={setDraft}
        onSend={(text) => sendChat(text)}
        sending={sending}
        canChat={chatAllowed}
        readOnlyReason={
          role === 'implicit'
            ? '隐式只读 Agent：由显式 Agent 或 CEO 通过任务派发驱动，不直接接收对话。'
            : `${roleLabel(role)} 角色不直接接收对话；请在会话中查看其任务与结论。`
        }
        placeholder={`给 ${agent?.name ?? 'Agent'} 发消息…`}
      />
    </div>
  );
}
