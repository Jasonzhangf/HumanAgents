import { authToken } from '../api/client';

export type SseStatus = 'connecting' | 'live' | 'reconnecting' | 'offline';

export interface UiSseEvent {
  event: 'update' | 'snapshot';
  seq?: number;
  data: Record<string, unknown>;
}

export interface UiSseHandlers {
  onEvent(event: UiSseEvent): void;
  onStatus(status: SseStatus): void;
}

/**
 * Thin wrapper around `GET /api/events` with manual reconnect so the client always resumes
 * with an explicit `sinceSeq` (never relying on implicit Last-Event-ID replay) and can
 * distinguish gap/resync snapshot frames.
 */
export class UiEventSource {
  private es: EventSource | null = null;
  private lastSeq = 0;
  private closed = false;
  private retry = 0;
  private retryTimer: number | null = null;

  constructor(private readonly handlers: UiSseHandlers) {}

  start(): void {
    this.closed = false;
    this.connect();
  }

  stop(): void {
    this.closed = true;
    if (this.retryTimer !== null) {
      window.clearTimeout(this.retryTimer);
      this.retryTimer = null;
    }
    if (this.es) {
      this.es.close();
      this.es = null;
    }
    this.handlers.onStatus('offline');
  }

  private connect(): void {
    const params = new URLSearchParams();
    if (this.lastSeq > 0) params.set('sinceSeq', String(this.lastSeq));
    const token = authToken();
    if (token) params.set('token', token);
    const query = params.toString();
    const url = query ? `/api/events?${query}` : '/api/events';

    this.handlers.onStatus(this.retry > 0 ? 'reconnecting' : 'connecting');
    const es = new EventSource(url);
    this.es = es;

    es.onopen = () => {
      this.retry = 0;
      this.handlers.onStatus('live');
    };
    es.onerror = () => {
      if (this.closed || this.es !== es) return;
      this.handlers.onStatus('reconnecting');
      es.close();
      this.es = null;
      const delay = Math.min(4000, 700 * 2 ** Math.min(this.retry, 3));
      this.retry += 1;
      this.retryTimer = window.setTimeout(() => {
        this.retryTimer = null;
        if (!this.closed) this.connect();
      }, delay);
    };

    const handle = (eventName: 'update' | 'snapshot') => (raw: Event) => {
      const msg = raw as MessageEvent<string>;
      let data: Record<string, unknown>;
      try {
        data = JSON.parse(msg.data) as Record<string, unknown>;
      } catch {
        return;
      }
      const seqRaw = msg.lastEventId || (typeof data.seq === 'number' ? String(data.seq) : '');
      const seq = seqRaw ? Number(seqRaw) : undefined;
      if (eventName === 'update' && seq !== undefined) {
        if (Number.isFinite(seq)) {
          if (seq <= this.lastSeq) return;
          this.lastSeq = seq;
        }
      }
      if (eventName === 'snapshot') {
        const snapshotSeq = typeof data.seq === 'number' ? data.seq : undefined;
        if (snapshotSeq !== undefined && snapshotSeq > this.lastSeq) this.lastSeq = snapshotSeq;
      }
      this.handlers.onEvent({ event: eventName, seq, data });
    };
    es.addEventListener('update', handle('update'));
    es.addEventListener('snapshot', handle('snapshot'));
  }
}
