/**
 * Pure table-driven session cache & lazy-loading policy module.
 * Zero `@kit.*` dependencies so Node unit tests import it directly alongside ArkTS.
 */

export interface SessionCacheLimits {
  readonly maxSessions: number;
  readonly maxMessagesPerSession: number;
  readonly maxTotalBytes: number;
  readonly maxSessionBytes: number;
  readonly maxSummaryBytes: number;
  readonly maxAgeMs: number;
}

export const SESSION_CACHE_LIMITS: SessionCacheLimits = {
  maxSessions: 50,
  maxMessagesPerSession: 80,
  maxTotalBytes: 4 * 1024 * 1024,
  maxSessionBytes: 192 * 1024,
  maxSummaryBytes: 256 * 1024,
  maxAgeMs: 14 * 24 * 3600 * 1000,
};

export const SESSION_INITIAL_TAIL_LIMIT: number = 20;
export const SESSION_INCREMENTAL_DELTA_LIMIT: number = 30;
export const SESSION_OLDER_CHUNK_LIMIT: number = 25;
export const SESSION_ACTIVE_TASK_LIMIT: number = 12;

export interface CachedChatMessage {
  seq?: number;
  id?: string;
  ts?: string;
  kind?: string;
  data?: Record<string, Object | null | undefined>;
  role?: string;
  content?: string;
  text?: string;
}

export interface SessionCacheEntry {
  endpoint: string;
  agentKey: string;
  sessionId: string;
  latestSeq: number;
  earliestSeq: number;
  hasMoreBefore: boolean;
  messages: CachedChatMessage[];
  cachedAt: number;
  approxBytes: number;
}

export interface SessionCacheIndexItem {
  key: string;
  slotId: number;
  endpoint: string;
  agentKey: string;
  sessionId: string;
  latestSeq: number;
  earliestSeq: number;
  hasMoreBefore: boolean;
  messageCount: number;
  approxBytes: number;
  cachedAt: number;
  lastAccessAt: number;
}

export interface SessionCacheIndex {
  version: number;
  nextSlotId: number;
  entries: Record<string, SessionCacheIndexItem>;
}

export interface CachedSidebarSummaries {
  endpoint: string;
  workspaces: Object | null;
  sessionsByAgent: Record<string, Object[]>;
  cachedAt: number;
  approxBytes: number;
}

export type ChatSyncTrigger = 'open' | 'switch' | 'reconnect' | 'load_older';
export type ChatSyncMode = 'incremental' | 'tail' | 'older';

export interface ChatSyncStrategyFacts {
  trigger: ChatSyncTrigger;
  hasCachedEntry: boolean;
  cachedLatestSeq: number;
}

export interface ChatSyncStrategyDecision {
  mode: ChatSyncMode;
  limit: number;
  includeTasks: boolean;
  activeTasksOnly: boolean;
  taskLimit: number;
}

interface ChatSyncStrategyRule {
  isOlder?: boolean;
  canIncremental?: boolean;
  decision: ChatSyncStrategyDecision;
}

export const CACHE_SYNC_STRATEGY_RULES: readonly ChatSyncStrategyRule[] = [
  {
    isOlder: true,
    decision: {
      mode: 'older',
      limit: SESSION_OLDER_CHUNK_LIMIT,
      includeTasks: false,
      activeTasksOnly: false,
      taskLimit: 0,
    },
  },
  {
    isOlder: false,
    canIncremental: true,
    decision: {
      mode: 'incremental',
      limit: SESSION_INCREMENTAL_DELTA_LIMIT,
      includeTasks: true,
      activeTasksOnly: true,
      taskLimit: SESSION_ACTIVE_TASK_LIMIT,
    },
  },
  {
    decision: {
      mode: 'tail',
      limit: SESSION_INITIAL_TAIL_LIMIT,
      includeTasks: true,
      activeTasksOnly: true,
      taskLimit: SESSION_ACTIVE_TASK_LIMIT,
    },
  },
];

export type CacheIngestMode = 'prepend_older' | 'merge_incremental' | 'replace_tail';

interface CacheIngestRule {
  prependOlder?: boolean;
  incremental?: boolean;
  mode: CacheIngestMode;
}

export const CACHE_INGEST_MODE_RULES: readonly CacheIngestRule[] = [
  { prependOlder: true, mode: 'prepend_older' },
  { incremental: true, mode: 'merge_incremental' },
  { mode: 'replace_tail' },
];

export type CacheEvictionAction = 'EVICT_EXPIRED' | 'EVICT_LRU_COUNT' | 'EVICT_LRU_BYTES' | 'KEEP';

interface CacheEvictionRule {
  expired?: boolean;
  overCount?: boolean;
  overBytes?: boolean;
  action: CacheEvictionAction;
}

export const CACHE_EVICTION_RULES: readonly CacheEvictionRule[] = [
  { expired: true, action: 'EVICT_EXPIRED' },
  { overCount: true, action: 'EVICT_LRU_COUNT' },
  { overBytes: true, action: 'EVICT_LRU_BYTES' },
  { action: 'KEEP' },
];

function findFirstMatch<R>(
  rules: readonly R[],
  predicate: (rule: R) => boolean,
): R | null {
  for (let i = 0; i < rules.length; i += 1) {
    const rule = rules[i];
    if (predicate(rule)) {
      return rule;
    }
  }
  return null;
}

export function decideChatSyncStrategy(
  facts: ChatSyncStrategyFacts,
  rules: readonly ChatSyncStrategyRule[] = CACHE_SYNC_STRATEGY_RULES,
): ChatSyncStrategyDecision {
  const isOlder = facts.trigger === 'load_older';
  const canIncremental = !isOlder && facts.hasCachedEntry && facts.cachedLatestSeq > 0;
  const hit = findFirstMatch(rules, (r) =>
    (r.isOlder === undefined || r.isOlder === isOlder) &&
    (r.canIncremental === undefined || r.canIncremental === canIncremental),
  );
  return hit ? hit.decision : rules[rules.length - 1].decision;
}

export function decideCacheIngestMode(
  prependOlder: boolean,
  incremental: boolean,
  rules: readonly CacheIngestRule[] = CACHE_INGEST_MODE_RULES,
): CacheIngestMode {
  const hit = findFirstMatch(rules, (r) =>
    (r.prependOlder === undefined || r.prependOlder === prependOlder) &&
    (r.incremental === undefined || r.incremental === incremental),
  );
  return hit ? hit.mode : 'replace_tail';
}

export function normalizeCacheEndpoint(raw: string): string {
  const clean = (raw || '').trim().replace(/\/+$/, '').toLowerCase();
  return clean || 'local';
}

export function makeSessionCacheKey(endpoint: string, agentKey: string, sessionId: string): string {
  const ep = normalizeCacheEndpoint(endpoint);
  const ak = (agentKey || '').trim() || 'global:ceo';
  const sid = (sessionId || '').trim() || 'main';
  return `${ep}\u001f${ak}\u001f${sid}`;
}

export function estimateUtf8Bytes(text: string): number {
  let bytes = 0;
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i);
    if (code < 0x80) {
      bytes += 1;
    } else if (code < 0x800) {
      bytes += 2;
    } else if (code >= 0xd800 && code <= 0xdbff) {
      bytes += 4;
      i += 1;
    } else {
      bytes += 3;
    }
  }
  return bytes;
}

export function createEmptyCacheIndex(): SessionCacheIndex {
  return {
    version: 1,
    nextSlotId: 1,
    entries: {},
  };
}

function messageDedupKey(msg: CachedChatMessage, fallbackIndex: number): string {
  if (typeof msg.seq === 'number' && Number.isFinite(msg.seq) && msg.seq > 0) {
    return `seq:${Math.floor(msg.seq)}`;
  }
  if (typeof msg.id === 'string' && msg.id.trim().length > 0) {
    return `id:${msg.id.trim()}`;
  }
  return `idx:${fallbackIndex}`;
}

function messageSeqValue(msg: CachedChatMessage): number {
  return typeof msg.seq === 'number' && Number.isFinite(msg.seq) && msg.seq > 0
    ? Math.floor(msg.seq)
    : 0;
}

function dedupAndSortMessages(messages: CachedChatMessage[]): CachedChatMessage[] {
  const seen = new Map<string, CachedChatMessage>();
  const order: string[] = [];
  for (let i = 0; i < messages.length; i += 1) {
    const msg = messages[i];
    if (!msg || typeof msg !== 'object') {
      continue;
    }
    const key = messageDedupKey(msg, i);
    if (!seen.has(key)) {
      order.push(key);
    }
    seen.set(key, msg);
  }
  const out: CachedChatMessage[] = [];
  for (let i = 0; i < order.length; i += 1) {
    const item = seen.get(order[i]);
    if (item !== undefined) {
      out.push(item);
    }
  }
  out.sort((a, b) => {
    const sa = messageSeqValue(a);
    const sb = messageSeqValue(b);
    if (sa > 0 && sb > 0) {
      return sa - sb;
    }
    return 0;
  });
  return out;
}

function computeSeqBounds(messages: CachedChatMessage[], fallbackLatest: number, fallbackEarliest: number): { earliestSeq: number; latestSeq: number } {
  let minSeq = Number.MAX_SAFE_INTEGER;
  let maxSeq = 0;
  for (let i = 0; i < messages.length; i += 1) {
    const s = messageSeqValue(messages[i]);
    if (s > 0) {
      if (s < minSeq) {
        minSeq = s;
      }
      if (s > maxSeq) {
        maxSeq = s;
      }
    }
  }
  const earliestSeq = minSeq < Number.MAX_SAFE_INTEGER ? minSeq : fallbackEarliest;
  const latestSeq = maxSeq > 0 ? Math.max(maxSeq, fallbackLatest) : fallbackLatest;
  return { earliestSeq, latestSeq };
}

function clampMessagesByBudget(
  messages: CachedChatMessage[],
  maxMessages: number,
  maxBytes: number,
  initialHasMoreBefore: boolean,
): { messages: CachedChatMessage[]; hasMoreBefore: boolean; approxBytes: number } {
  let trimmed = messages;
  let hasMoreBefore = initialHasMoreBefore;
  if (trimmed.length > maxMessages) {
    trimmed = trimmed.slice(trimmed.length - maxMessages);
    hasMoreBefore = true;
  }
  let approxBytes = estimateUtf8Bytes(JSON.stringify(trimmed));
  while (trimmed.length > 1 && approxBytes > maxBytes) {
    const dropCount = Math.max(1, Math.floor(trimmed.length / 4));
    trimmed = trimmed.slice(dropCount);
    hasMoreBefore = true;
    approxBytes = estimateUtf8Bytes(JSON.stringify(trimmed));
  }
  return { messages: trimmed, hasMoreBefore, approxBytes };
}

export interface MergeResult {
  messages: CachedChatMessage[];
  earliestSeq: number;
  latestSeq: number;
  hasMoreBefore: boolean;
  approxBytes: number;
}

export function mergeIncrementalMessages(
  existing: CachedChatMessage[],
  incoming: CachedChatMessage[],
  existingHasMoreBefore: boolean,
  serverLatestSeq: number,
  limits: SessionCacheLimits = SESSION_CACHE_LIMITS,
): MergeResult {
  const merged = dedupAndSortMessages([...existing, ...incoming]);
  const clamped = clampMessagesByBudget(
    merged,
    limits.maxMessagesPerSession,
    limits.maxSessionBytes,
    existingHasMoreBefore,
  );
  const bounds = computeSeqBounds(clamped.messages, serverLatestSeq, 0);
  return {
    messages: clamped.messages,
    earliestSeq: bounds.earliestSeq,
    latestSeq: bounds.latestSeq,
    hasMoreBefore: clamped.hasMoreBefore,
    approxBytes: clamped.approxBytes,
  };
}

export function prependOlderMessages(
  existing: CachedChatMessage[],
  incoming: CachedChatMessage[],
  serverHasMoreBefore: boolean,
  serverOldestSeq: number,
  limits: SessionCacheLimits = SESSION_CACHE_LIMITS,
): MergeResult {
  const merged = dedupAndSortMessages([...incoming, ...existing]);
  const clamped = clampMessagesByBudget(
    merged,
    limits.maxMessagesPerSession,
    limits.maxSessionBytes,
    serverHasMoreBefore,
  );
  const bounds = computeSeqBounds(clamped.messages, 0, serverOldestSeq);
  return {
    messages: clamped.messages,
    earliestSeq: bounds.earliestSeq,
    latestSeq: bounds.latestSeq,
    hasMoreBefore: clamped.hasMoreBefore,
    approxBytes: clamped.approxBytes,
  };
}

export interface ApplySessionPageInput {
  endpoint: string;
  agentKey: string;
  sessionId: string;
  messages: CachedChatMessage[];
  latestSeq: number;
  earliestSeq: number;
  hasMoreBefore: boolean;
  incremental: boolean;
  prependOlder: boolean;
  nowMs: number;
}

type CacheIngestHandler = (
  existing: SessionCacheEntry | null,
  input: ApplySessionPageInput,
  limits: SessionCacheLimits,
) => MergeResult;

function applyReplaceTail(
  _existing: SessionCacheEntry | null,
  input: ApplySessionPageInput,
  limits: SessionCacheLimits,
): MergeResult {
  const sorted = dedupAndSortMessages(input.messages);
  const clamped = clampMessagesByBudget(
    sorted,
    limits.maxMessagesPerSession,
    limits.maxSessionBytes,
    input.hasMoreBefore,
  );
  const bounds = computeSeqBounds(clamped.messages, input.latestSeq, input.earliestSeq);
  return {
    messages: clamped.messages,
    earliestSeq: bounds.earliestSeq,
    latestSeq: bounds.latestSeq,
    hasMoreBefore: clamped.hasMoreBefore,
    approxBytes: clamped.approxBytes,
  };
}

const CACHE_INGEST_HANDLERS: Record<CacheIngestMode, CacheIngestHandler> = {
  prepend_older: (existing, input, limits) => {
    if (!existing) {
      return applyReplaceTail(null, input, limits);
    }
    const merged = prependOlderMessages(
      existing.messages,
      input.messages,
      input.hasMoreBefore,
      input.earliestSeq,
      limits,
    );
    merged.latestSeq = Math.max(merged.latestSeq, existing.latestSeq, input.latestSeq);
    return merged;
  },
  merge_incremental: (existing, input, limits) => {
    if (!existing) {
      return applyReplaceTail(null, input, limits);
    }
    return mergeIncrementalMessages(
      existing.messages,
      input.messages,
      existing.hasMoreBefore,
      Math.max(existing.latestSeq, input.latestSeq),
      limits,
    );
  },
  replace_tail: applyReplaceTail,
};

export function applyCachedSessionPage(
  existing: SessionCacheEntry | null,
  input: ApplySessionPageInput,
  limits: SessionCacheLimits = SESSION_CACHE_LIMITS,
): SessionCacheEntry {
  const mode = decideCacheIngestMode(input.prependOlder, input.incremental);
  const endpoint = normalizeCacheEndpoint(input.endpoint);
  const agentKey = (input.agentKey || '').trim() || 'global:ceo';
  const sessionId = (input.sessionId || '').trim() || 'main';
  const handler = CACHE_INGEST_HANDLERS[mode] ?? applyReplaceTail;
  const result = handler(existing, input, limits);
  return {
    endpoint,
    agentKey,
    sessionId,
    latestSeq: result.latestSeq,
    earliestSeq: result.earliestSeq,
    hasMoreBefore: result.hasMoreBefore,
    messages: result.messages,
    cachedAt: input.nowMs,
    approxBytes: result.approxBytes,
  };
}

export function selectLruEvictions(
  index: SessionCacheIndex,
  limits: SessionCacheLimits = SESSION_CACHE_LIMITS,
  nowMs: number = Date.now(),
  protectedKey: string = '',
): string[] {
  const keys = Object.keys(index.entries);
  const items: SessionCacheIndexItem[] = [];
  for (let i = 0; i < keys.length; i += 1) {
    const item = index.entries[keys[i]];
    if (item !== undefined) {
      items.push(item);
    }
  }
  const evicted: string[] = [];
  const survivors: SessionCacheIndexItem[] = [];
  let totalBytes = 0;

  for (let i = 0; i < items.length; i += 1) {
    const item = items[i];
    const expired = nowMs - item.cachedAt > limits.maxAgeMs && item.key !== protectedKey;
    const action = findFirstMatch(CACHE_EVICTION_RULES, (r) =>
      (r.expired === undefined || r.expired === expired) &&
      r.overCount === undefined &&
      r.overBytes === undefined,
    )?.action ?? 'KEEP';
    if (action === 'EVICT_EXPIRED') {
      evicted.push(item.key);
    } else {
      survivors.push(item);
      totalBytes += Math.max(0, item.approxBytes);
    }
  }

  survivors.sort((a, b) => a.lastAccessAt - b.lastAccessAt);
  let remainingCount = survivors.length;
  for (let i = 0; i < survivors.length; i += 1) {
    const item = survivors[i];
    if (item.key === protectedKey) {
      continue;
    }
    const overCount = remainingCount > limits.maxSessions;
    const overBytes = totalBytes > limits.maxTotalBytes;
    const action = findFirstMatch(CACHE_EVICTION_RULES, (r) =>
      r.expired === undefined &&
      (r.overCount === undefined || r.overCount === overCount) &&
      (r.overBytes === undefined || r.overBytes === overBytes),
    )?.action ?? 'KEEP';
    if (action === 'KEEP') {
      break;
    }
    evicted.push(item.key);
    remainingCount -= 1;
    totalBytes -= Math.max(0, item.approxBytes);
  }
  return evicted;
}
