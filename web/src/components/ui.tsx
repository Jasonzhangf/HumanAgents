import type { CSSProperties, ReactNode } from 'react';
import type { Tone } from '../lib/format';

export const TONE_COLOR: Record<Tone, string> = {
  neutral: 'var(--status-neutral)',
  success: 'var(--status-success)',
  warning: 'var(--status-warning)',
  danger: 'var(--status-danger)',
  info: 'var(--status-info)',
  waiting: 'var(--status-waiting)',
};

export function StatusDot({
  tone = 'neutral',
  pulse = false,
  size = 7,
  className,
}: {
  tone?: Tone;
  pulse?: boolean;
  size?: number;
  className?: string;
}) {
  const style: CSSProperties = { width: size, height: size, background: TONE_COLOR[tone] };
  return <span className={`inline-block shrink-0 rounded-full ${pulse ? 'live-dot' : ''} ${className ?? ''}`} style={style} />;
}

export function Pill({
  tone = 'neutral',
  children,
  className,
  title,
}: {
  tone?: Tone;
  children: ReactNode;
  className?: string;
  title?: string;
}) {
  const color = TONE_COLOR[tone];
  return (
    <span
      title={title}
      className={`inline-flex items-center gap-1.5 rounded-full border px-2 py-0.5 text-[11px] font-medium leading-none whitespace-nowrap ${className ?? ''}`}
      style={{
        color,
        borderColor: `color-mix(in srgb, ${color} 32%, transparent)`,
        background: `color-mix(in srgb, ${color} 11%, transparent)`,
      }}
    >
      {children}
    </span>
  );
}

export function Spinner({ size = 14, className }: { size?: number; className?: string }) {
  return (
    <svg
      className={`animate-spin ${className ?? ''}`}
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      role="status"
      aria-label="加载中"
    >
      <circle cx="12" cy="12" r="9" stroke="currentColor" strokeOpacity="0.2" strokeWidth="3" />
      <path d="M21 12a9 9 0 0 0-9-9" stroke="currentColor" strokeWidth="3" strokeLinecap="round" />
    </svg>
  );
}

export function IconButton({
  title,
  onClick,
  children,
  className,
  disabled,
  active,
}: {
  title: string;
  onClick?: () => void;
  children: ReactNode;
  className?: string;
  disabled?: boolean;
  active?: boolean;
}) {
  return (
    <button
      type="button"
      title={title}
      aria-label={title}
      onClick={onClick}
      disabled={disabled}
      className={`inline-flex h-8 w-8 items-center justify-center rounded-lg border border-transparent text-muted transition-colors hover:bg-surface-raised hover:text-text disabled:opacity-40 disabled:hover:bg-transparent ${
        active ? 'bg-surface-raised text-text border-edge' : ''
      } ${className ?? ''}`}
    >
      {children}
    </button>
  );
}

export function EmptyState({
  icon,
  title,
  hint,
  action,
}: {
  icon?: ReactNode;
  title: string;
  hint?: string;
  action?: ReactNode;
}) {
  return (
    <div className="flex flex-col items-center justify-center gap-2 px-6 py-14 text-center">
      {icon ? <div className="mb-1 text-muted opacity-70">{icon}</div> : null}
      <div className="text-[15px] font-medium text-text">{title}</div>
      {hint ? <div className="max-w-md text-[13px] leading-relaxed text-muted">{hint}</div> : null}
      {action ? <div className="mt-2">{action}</div> : null}
    </div>
  );
}

export function SectionTitle({ children, right }: { children: ReactNode; right?: ReactNode }) {
  return (
    <div className="flex items-center justify-between px-2 pb-1.5 pt-0.5">
      <div className="text-[11px] font-semibold tracking-wider text-muted uppercase">{children}</div>
      {right}
    </div>
  );
}
