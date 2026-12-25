import { ArrowUp, Lock } from 'lucide-react';
import { useEffect, useRef, type KeyboardEvent } from 'react';
import { Spinner } from './ui';

export function Composer({
  value,
  onChange,
  onSend,
  sending,
  canChat,
  readOnlyReason,
  placeholder,
}: {
  value: string;
  onChange: (value: string) => void;
  onSend: (text: string) => Promise<boolean>;
  sending: boolean;
  canChat: boolean;
  readOnlyReason?: string;
  placeholder?: string;
}) {
  const ref = useRef<HTMLTextAreaElement>(null);

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    el.style.height = 'auto';
    el.style.height = `${Math.min(el.scrollHeight, 190)}px`;
  }, [value]);

  if (!canChat) {
    return (
      <div className="border-t border-edge bg-bg/90 px-4 py-3 backdrop-blur">
        <div className="mx-auto flex max-w-3xl items-center gap-2.5 rounded-2xl border border-dashed border-edge bg-surface/60 px-3.5 py-2.5 text-[12.5px] text-muted">
          <Lock size={14} className="shrink-0 opacity-70" />
          <span>{readOnlyReason ?? '该 Agent 不支持直接对话。'}</span>
        </div>
      </div>
    );
  }

  const submit = async () => {
    const text = value.trim();
    if (!text || sending) return;
    const ok = await onSend(text);
    if (ok) onChange('');
  };

  const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (event.key === 'Enter' && !event.shiftKey && !event.nativeEvent.isComposing) {
      event.preventDefault();
      void submit();
    }
  };

  return (
    <div className="border-t border-edge bg-bg/90 px-4 pb-3 pt-2.5 backdrop-blur">
      <div className="mx-auto max-w-3xl">
        <div className="flex items-end gap-2 rounded-2xl border border-edge bg-surface px-3 py-2 shadow-sm transition-colors focus-within:border-edge-strong">
          <textarea
            ref={ref}
            value={value}
            rows={1}
            onChange={(event) => onChange(event.target.value)}
            onKeyDown={onKeyDown}
            placeholder={placeholder ?? '输入消息…'}
            className="max-h-[190px] min-h-[26px] flex-1 resize-none bg-transparent py-1 text-[13.5px] leading-relaxed text-text outline-none placeholder:text-muted/70"
          />
          <button
            type="button"
            onClick={() => void submit()}
            disabled={!value.trim() || sending}
            title="发送（Enter）"
            aria-label="发送"
            className="mb-[1px] flex h-8 w-8 shrink-0 items-center justify-center rounded-xl bg-accent text-[#0b1016] transition-opacity hover:opacity-90 disabled:opacity-35"
          >
            {sending ? <Spinner size={15} /> : <ArrowUp size={16} strokeWidth={2.4} />}
          </button>
        </div>
        <div className="mt-1.5 flex items-center justify-between px-1 text-[11px] text-muted/80">
          <span>Enter 发送 · Shift+Enter 换行</span>
          <span>新版预览 · 与旧版共用同一守护进程</span>
        </div>
      </div>
    </div>
  );
}
