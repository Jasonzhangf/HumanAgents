import { MAX_TRANSIENT_RETRIES } from '../config-table.js';

export interface RetryOptions {
  readonly maxRetries?: number;
  readonly baseDelayMs?: number;
  readonly maxDelayMs?: number;
  readonly signal: AbortSignal;
  readonly onRetry?: (attempt: number, delayMs: number, error: unknown) => void;
}

export function isTransientError(error: unknown): boolean {
  if (error instanceof Error && error.name === 'AbortError') return false;
  const msg = error instanceof Error ? error.message : String(error);
  const code = typeof (error as { code?: unknown })?.code === 'string' ? (error as { code: string }).code : '';
  if (code.startsWith('user.stop') || code.startsWith('abort')) return false;
  if ((error as { retryable?: unknown })?.retryable === true) return true;
  return /\b(429|500|502|503|504|ECONNRESET|ETIMEDOUT|ECONNREFUSED|fetch failed|timeout)\b/i.test(`${code} ${msg}`);
}

export async function runWithRetry<T>(fn: (attempt: number) => Promise<T>, options: RetryOptions): Promise<T> {
  const maxRetries = options.maxRetries ?? MAX_TRANSIENT_RETRIES;
  const baseDelayMs = options.baseDelayMs ?? 1_000;
  const maxDelayMs = options.maxDelayMs ?? 30_000;

  let attempt = 0;
  while (true) {
    if (options.signal.aborted) {
      throw new DOMException('Aborted', 'AbortError');
    }
    try {
      return await fn(attempt);
    } catch (error) {
      if (options.signal.aborted || attempt >= maxRetries || !isTransientError(error)) {
        throw error;
      }
      attempt += 1;
      const delayMs = Math.min(baseDelayMs * Math.pow(2, attempt - 1), maxDelayMs);
      options.onRetry?.(attempt, delayMs, error);
      await waitAbortable(delayMs, options.signal);
    }
  }
}

function waitAbortable(ms: number, signal: AbortSignal): Promise<void> {
  if (signal.aborted) return Promise.reject(new DOMException('Aborted', 'AbortError'));
  return new Promise((resolve, reject) => {
    const onAbort = () => {
      clearTimeout(timer);
      reject(new DOMException('Aborted', 'AbortError'));
    };
    const timer = setTimeout(() => {
      signal.removeEventListener('abort', onAbort);
      resolve();
    }, ms);
    signal.addEventListener('abort', onAbort, { once: true });
  });
}
