import { CheckCircle2, CircleAlert, FileText, Info, XCircle } from 'lucide-react';
import type { ChatEntry } from '../api/types';
import { formatClock, formatDate, statusTone } from '../lib/format';
import { Markdown } from '../lib/markdown';
import { Pill, StatusDot } from './ui';

function asString(value: unknown): string {
  return typeof value === 'string' ? value : '';
}

function eventCardSummary(data: ChatEntry['data']): { title: string; body: string } {
  const card = data.eventCard as Record<string, unknown> | undefined;
  if (card && typeof card === 'object') {
    const title = asString(card.title) || asString(card.kindLabel) || asString(card.kind) || '系统事件';
    const body = asString(card.summary) || asString(card.body) || asString(card.message) || asString(data.content);
    return { title, body };
  }
  return { title: '系统事件', body: asString(data.content) };
}

function Attachments({ data }: { data: ChatEntry['data'] }) {
  const images = Array.isArray(data.images) ? data.images : [];
  const presentations = Array.isArray(data.presentations) ? data.presentations : [];
  if (images.length === 0 && presentations.length === 0) return null;
  return (
    <div className="mt-2 flex flex-wrap gap-2">
      {images.map((img, idx) => {
        const src = typeof img?.dataUrl === 'string' ? img.dataUrl : '';
        if (!src) return null;
        return (
          <img
            key={`img-${idx}`}
            src={src}
            alt={img.name ?? '图片附件'}
            className="max-h-56 max-w-full rounded-xl border border-edge object-contain"
          />
        );
      })}
      {presentations.map((raw, idx) => {
        const item = (raw ?? {}) as Record<string, unknown>;
        const title = asString(item.title) || asString(item.name) || asString(item.filename) || `演示文稿 ${idx + 1}`;
        return (
          <span
            key={`pres-${idx}`}
            className="inline-flex items-center gap-1.5 rounded-lg border border-edge bg-surface px-2.5 py-1.5 text-[12px] text-muted"
            title="演示/文档类附件请在旧版 UI 中查看完整内容"
          >
            <FileText size={13} />
            {title}
          </span>
        );
      })}
    </div>
  );
}

export function MessageItem({ entry, onOpenTask }: { entry: ChatEntry; onOpenTask: (taskId: string) => void }) {
  const data = entry.data ?? {};
  const time = entry.ts ? formatClock(entry.ts) : '';
  const dateTitle = entry.ts ? formatDate(entry.ts) : '';

  if (entry.kind !== 'chat.message') {
    const { title, body } = eventCardSummary(data);
    return (
      <div className="fade-up mx-auto w-full max-w-3xl">
        <div className="flex items-start gap-2.5 rounded-xl border border-edge bg-surface/70 px-3 py-2.5 text-[12.5px] text-muted">
          <Info size={14} className="mt-0.5 shrink-0 opacity-70" />
          <div className="min-w-0 flex-1">
            <div className="font-medium text-text/85">{title}</div>
            {body ? <div className="mt-0.5 whitespace-pre-wrap">{body}</div> : null}
          </div>
          <time className="shrink-0 text-[11px] opacity-70" title={dateTitle}>
            {time}
          </time>
        </div>
      </div>
    );
  }

  if (data.role === 'user') {
    return (
      <div className="fade-up flex w-full justify-end">
        <div className="max-w-[86%] sm:max-w-[78%]">
          <div className="rounded-2xl rounded-br-md border border-edge-strong/70 bg-surface-raised px-3.5 py-2.5 text-[13.5px] leading-relaxed whitespace-pre-wrap text-text">
            {asString(data.content)}
          </div>
          <Attachments data={data} />
          <div className="mt-1 pr-1 text-right text-[10.5px] text-muted opacity-70" title={dateTitle}>
            {time}
          </div>
        </div>
      </div>
    );
  }

  const isConclusion = data.isTaskConclusion === true;
  const outcome = asString(data.taskOutcome);
  const tone = statusTone(outcome || 'succeeded');
  const content = asString(data.content);
  const taskId = asString(data.taskId);

  if (isConclusion) {
    const OutcomeIcon = outcome === 'failed' || outcome === 'cancelled' ? XCircle : outcome === 'blocked' || outcome === 'waiting' ? CircleAlert : CheckCircle2;
    return (
      <div className="fade-up mx-auto w-full max-w-3xl">
        <div
          className="overflow-hidden rounded-2xl border border-edge bg-surface"
          style={{ borderLeft: `2px solid var(--status-${tone === 'danger' ? 'danger' : tone === 'waiting' || tone === 'warning' ? 'warning' : 'success'})` }}
        >
          <div className="flex items-center gap-2 border-b border-edge px-3.5 py-2">
            <OutcomeIcon size={14} style={{ color: `var(--status-${tone === 'danger' ? 'danger' : tone === 'waiting' || tone === 'warning' ? 'warning' : 'success'})` }} />
            <span className="min-w-0 flex-1 truncate text-[12.5px] font-medium text-text/90">
              {asString(data.taskTitle) || '任务完成'}
            </span>
            <Pill tone={tone}>{outcome === 'succeeded' ? '已完成' : outcome === 'failed' ? '失败' : outcome || '完成'}</Pill>
            {taskId ? (
              <button
                type="button"
                onClick={() => onOpenTask(taskId)}
                className="rounded-md px-1.5 py-0.5 text-[11.5px] text-accent hover:bg-surface-raised"
                title={`查看任务 ${taskId}`}
              >
                详情
              </button>
            ) : null}
          </div>
          <div className="px-4 py-3 text-[13.5px]">
            <Markdown text={content} />
            <Attachments data={data} />
          </div>
          <div className="flex items-center justify-between px-3.5 pb-2 text-[10.5px] text-muted opacity-70">
            <span className="font-mono">{taskId}</span>
            <time title={dateTitle}>{time}</time>
          </div>
        </div>
      </div>
    );
  }

  return (
    <div className="fade-up mx-auto w-full max-w-3xl">
      <div className="rounded-2xl rounded-bl-md border border-edge bg-surface px-4 py-3 text-[13.5px]">
        <Markdown text={content} />
        <Attachments data={data} />
      </div>
      <div className="mt-1 pl-1 text-[10.5px] text-muted opacity-70" title={dateTitle}>
        {time}
      </div>
    </div>
  );
}

export function LiveTaskCard({
  title,
  createdAt,
  texts,
  reasoning,
  tools,
  waitingQuestion,
  onOpen,
}: {
  title: string;
  createdAt?: string;
  texts: string;
  reasoning: string;
  tools: Array<{ name: string; args: string; result?: string }>;
  waitingQuestion?: string | null;
  onOpen: () => void;
}) {
  return (
    <div className="fade-up mx-auto w-full max-w-3xl">
      <div className="rounded-2xl border border-status-success/30 bg-surface shadow-[0_0_0_1px_color-mix(in_srgb,var(--status-success)_8%,transparent)]">
        <div className="flex items-center gap-2 border-b border-edge px-3.5 py-2">
          <StatusDot tone="success" pulse size={7} />
          <span className="min-w-0 flex-1 truncate text-[12.5px] font-medium text-text/90">{title || '正在执行任务'}</span>
          <span className="shrink-0 text-[11px] text-muted">执行中</span>
          <button
            type="button"
            onClick={onOpen}
            className="rounded-md px-1.5 py-0.5 text-[11.5px] text-accent hover:bg-surface-raised"
          >
            详情
          </button>
        </div>
        <div className="space-y-2.5 px-4 py-3 text-[13px]">
          {reasoning ? (
            <details className="group rounded-lg border border-edge bg-surface-raised/50 px-2.5 py-1.5 text-[12px] text-muted">
              <summary className="cursor-pointer select-none text-[11.5px] font-medium text-muted hover:text-text">
                思考过程
              </summary>
              <div className="mt-1.5 max-h-56 overflow-y-auto scrollbar-thin whitespace-pre-wrap leading-relaxed opacity-90">
                {reasoning}
              </div>
            </details>
          ) : null}

          {tools.length > 0 ? (
            <div className="space-y-1">
              {tools.map((tool, idx) => (
                <div key={`${tool.name}-${idx}`} className="rounded-lg border border-edge bg-surface-raised/40 px-2.5 py-1.5 text-[12px]">
                  <div className="flex items-center gap-1.5 font-mono text-[11.5px] text-text/85">
                    <span className="text-accent">⚙</span>
                    <span>{tool.name}</span>
                    {tool.args ? <span className="min-w-0 flex-1 truncate text-muted opacity-80">{tool.args}</span> : null}
                  </div>
                  {tool.result ? (
                    <div className="mt-1 max-h-28 overflow-hidden whitespace-pre-wrap border-l-2 border-edge pl-2 font-mono text-[11px] leading-relaxed text-muted">
                      {tool.result.slice(0, 1200)}
                    </div>
                  ) : null}
                </div>
              ))}
            </div>
          ) : null}

          {texts ? (
            <div className="text-[13.5px]">
              <Markdown text={texts} />
              <span className="ml-0.5 inline-block h-[1em] w-[7px] translate-y-[2px] animate-pulse rounded-[1px] bg-accent align-baseline" />
            </div>
          ) : !reasoning && tools.length === 0 ? (
            <div className="flex items-center gap-2 py-1 text-[12.5px] text-muted">
              <span className="inline-flex gap-1">
                <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-muted" />
                <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-muted [animation-delay:150ms]" />
                <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-muted [animation-delay:300ms]" />
              </span>
              已派发任务，等待模型响应…
            </div>
          ) : null}

          {waitingQuestion ? (
            <div className="rounded-lg border border-status-warning/35 bg-status-warning/10 px-2.5 py-2 text-[12.5px] text-status-warning">
              <div className="mb-0.5 text-[11px] font-semibold tracking-wide opacity-80">等待你的回复</div>
              {waitingQuestion}
            </div>
          ) : null}
        </div>
        <div className="flex items-center justify-between px-3.5 pb-2 text-[10.5px] text-muted opacity-70">
          <span>实时轨迹 · 点「详情」查看完整日志</span>
          <span>{createdAt ? `开始于 ${formatClock(createdAt)}` : ''}</span>
        </div>
      </div>
    </div>
  );
}
