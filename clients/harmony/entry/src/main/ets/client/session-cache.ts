import { common } from '@kit.AbilityKit';
import { fileIo as fs } from '@kit.CoreFileKit';
import { util } from '@kit.ArkTS';
import { hilog } from '@kit.PerformanceAnalysisKit';
import {
  ApplySessionPageInput,
  CachedSidebarSummaries,
  SESSION_CACHE_LIMITS,
  SessionCacheEntry,
  SessionCacheIndex,
  SessionCacheIndexItem,
  SessionCacheLimits,
  applyCachedSessionPage,
  createEmptyCacheIndex,
  estimateUtf8Bytes,
  makeSessionCacheKey,
  normalizeCacheEndpoint,
  selectLruEvictions,
} from './session-cache-policy';

const LOG_TAG = 'HumanAgentSessionCache';

function ensureDirSync(dirPath: string): void {
  try {
    if (!fs.accessSync(dirPath)) {
      fs.mkdirSync(dirPath, true);
    }
  } catch {
    try {
      fs.mkdirSync(dirPath, true);
    } catch {
      // Directory may already exist.
    }
  }
}

function removeFileIfExists(filePath: string): void {
  try {
    if (fs.accessSync(filePath)) {
      fs.unlinkSync(filePath);
    }
  } catch {
    // Missing file is already removed.
  }
}

function writeTextFileAtomicSync(filePath: string, content: string): void {
  const tmpPath = `${filePath}.tmp`;
  const encoder = new util.TextEncoder();
  const encoded = encoder.encodeInto(content);
  const file = fs.openSync(tmpPath, fs.OpenMode.CREATE | fs.OpenMode.TRUNC | fs.OpenMode.READ_WRITE);
  try {
    const slice = encoded.buffer.slice(encoded.byteOffset, encoded.byteOffset + encoded.byteLength);
    fs.writeSync(file.fd, slice);
    fs.fsyncSync(file.fd);
  } finally {
    fs.closeSync(file);
  }
  fs.renameSync(tmpPath, filePath);
}

function readTextFileSync(filePath: string): string | null {
  try {
    if (!fs.accessSync(filePath)) {
      return null;
    }
    const stat = fs.statSync(filePath);
    if (stat.size <= 0) {
      return null;
    }
    const file = fs.openSync(filePath, fs.OpenMode.READ_ONLY);
    try {
      const buf = new ArrayBuffer(stat.size);
      const read = fs.readSync(file.fd, buf);
      const decoder = util.TextDecoder.create('utf-8');
      return decoder.decodeToString(new Uint8Array(buf, 0, read));
    } finally {
      fs.closeSync(file);
    }
  } catch {
    return null;
  }
}

/**
 * Persistent bounded LRU session cache backed by HarmonyOS app sandbox files
 * (`${filesDir}/session-cache/`). Atomic write-rename guarantees crash safety
 * across WebView restarts, app cold starts, tab switches, and reconnects.
 * Uses opaque numeric slot IDs inside `index.json` (zero non-protocol SHA-256).
 */
export class SessionCacheStore {
  private readonly rootDir: string;
  private readonly entriesDir: string;
  private readonly summariesDir: string;
  private readonly indexPath: string;
  private readonly limits: SessionCacheLimits;
  private index: SessionCacheIndex;
  private readonly memoryEntries: Map<string, SessionCacheEntry> = new Map();
  private readonly memorySummaries: Map<string, CachedSidebarSummaries> = new Map();

  constructor(context: common.UIAbilityContext, limits: SessionCacheLimits = SESSION_CACHE_LIMITS) {
    this.rootDir = `${context.filesDir}/session-cache`;
    this.entriesDir = `${this.rootDir}/entries`;
    this.summariesDir = `${this.rootDir}/summaries`;
    this.indexPath = `${this.rootDir}/index.json`;
    this.limits = limits;
    ensureDirSync(this.rootDir);
    ensureDirSync(this.entriesDir);
    ensureDirSync(this.summariesDir);
    this.index = this.loadIndex();
  }

  private loadIndex(): SessionCacheIndex {
    const raw = readTextFileSync(this.indexPath);
    if (!raw) {
      return createEmptyCacheIndex();
    }
    try {
      const parsed = JSON.parse(raw) as Partial<SessionCacheIndex>;
      if (parsed && parsed.version === 1 && parsed.entries && typeof parsed.entries === 'object') {
        const nextSlotId = typeof parsed.nextSlotId === 'number' && parsed.nextSlotId >= 1
          ? Math.floor(parsed.nextSlotId)
          : 1;
        return {
          version: 1,
          nextSlotId,
          entries: parsed.entries as Record<string, SessionCacheIndexItem>,
        };
      }
      return createEmptyCacheIndex();
    } catch {
      return createEmptyCacheIndex();
    }
  }

  private saveIndex(): void {
    try {
      ensureDirSync(this.rootDir);
      writeTextFileAtomicSync(this.indexPath, JSON.stringify(this.index));
    } catch (err) {
      hilog.warn(0x0000, LOG_TAG, 'saveIndex failed: %{public}s', String(err));
    }
  }

  private entryFilePath(slotId: number): string {
    return `${this.entriesDir}/s${slotId}.json`;
  }

  private summaryFilePath(endpoint: string): string {
    const safe = normalizeCacheEndpoint(endpoint).replace(/[^a-z0-9._-]+/g, '_').slice(0, 96) || 'local';
    return `${this.summariesDir}/${safe}.json`;
  }

  getSession(endpoint: string, agentKey: string, sessionId: string): SessionCacheEntry | null {
    const key = makeSessionCacheKey(endpoint, agentKey, sessionId);
    const meta = this.index.entries[key];
    if (!meta) {
      return null;
    }
    const cached = this.memoryEntries.get(key);
    if (cached) {
      meta.lastAccessAt = Date.now();
      return cached;
    }
    const raw = readTextFileSync(this.entryFilePath(meta.slotId));
    if (!raw) {
      delete this.index.entries[key];
      this.saveIndex();
      return null;
    }
    try {
      const entry = JSON.parse(raw) as SessionCacheEntry;
      meta.lastAccessAt = Date.now();
      this.memoryEntries.set(key, entry);
      return entry;
    } catch {
      removeFileIfExists(this.entryFilePath(meta.slotId));
      delete this.index.entries[key];
      this.saveIndex();
      return null;
    }
  }

  putSession(input: ApplySessionPageInput): SessionCacheEntry {
    const key = makeSessionCacheKey(input.endpoint, input.agentKey, input.sessionId);
    const existing = this.getSession(input.endpoint, input.agentKey, input.sessionId);
    const nextEntry = applyCachedSessionPage(existing, input, this.limits);
    const prevMeta = this.index.entries[key];
    const slotId = prevMeta ? prevMeta.slotId : this.index.nextSlotId++;
    const now = input.nowMs > 0 ? input.nowMs : Date.now();
    this.index.entries[key] = {
      key,
      slotId,
      endpoint: nextEntry.endpoint,
      agentKey: nextEntry.agentKey,
      sessionId: nextEntry.sessionId,
      latestSeq: nextEntry.latestSeq,
      earliestSeq: nextEntry.earliestSeq,
      hasMoreBefore: nextEntry.hasMoreBefore,
      messageCount: nextEntry.messages.length,
      approxBytes: nextEntry.approxBytes,
      cachedAt: nextEntry.cachedAt,
      lastAccessAt: now,
    };
    this.memoryEntries.set(key, nextEntry);
    try {
      ensureDirSync(this.entriesDir);
      writeTextFileAtomicSync(this.entryFilePath(slotId), JSON.stringify(nextEntry));
    } catch (err) {
      hilog.warn(0x0000, LOG_TAG, 'putSession write failed: %{public}s', String(err));
    }
    this.evictNow(now, key);
    this.saveIndex();
    return nextEntry;
  }

  getSummaries(endpoint: string): CachedSidebarSummaries | null {
    const ep = normalizeCacheEndpoint(endpoint);
    const mem = this.memorySummaries.get(ep);
    if (mem) {
      return mem;
    }
    const raw = readTextFileSync(this.summaryFilePath(ep));
    if (!raw) {
      return null;
    }
    try {
      const parsed = JSON.parse(raw) as CachedSidebarSummaries;
      this.memorySummaries.set(ep, parsed);
      return parsed;
    } catch {
      removeFileIfExists(this.summaryFilePath(ep));
      return null;
    }
  }

  private mergeSessionsByAgent(
    base: Record<string, Object[]>,
    patch?: Record<string, Object[]>,
  ): Record<string, Object[]> {
    const out: Record<string, Object[]> = {};
    const baseKeys = Object.keys(base);
    for (let i = 0; i < baseKeys.length; i += 1) {
      const k = baseKeys[i];
      out[k] = base[k];
    }
    if (patch) {
      const patchKeys = Object.keys(patch);
      for (let i = 0; i < patchKeys.length; i += 1) {
        const k = patchKeys[i];
        out[k] = patch[k];
      }
    }
    return out;
  }

  putSummaries(endpoint: string, payload: Partial<CachedSidebarSummaries>): CachedSidebarSummaries | null {
    const ep = normalizeCacheEndpoint(endpoint);
    const prev = this.getSummaries(ep);
    const merged: CachedSidebarSummaries = {
      endpoint: ep,
      workspaces: payload.workspaces !== undefined ? payload.workspaces : (prev?.workspaces ?? null),
      sessionsByAgent: this.mergeSessionsByAgent(
        prev?.sessionsByAgent ?? {},
        payload.sessionsByAgent,
      ),
      cachedAt: Date.now(),
      approxBytes: 0,
    };
    const encoded = JSON.stringify(merged);
    merged.approxBytes = estimateUtf8Bytes(encoded);
    if (merged.approxBytes > this.limits.maxSummaryBytes) {
      merged.sessionsByAgent = {};
      merged.approxBytes = estimateUtf8Bytes(JSON.stringify(merged));
    }
    this.memorySummaries.set(ep, merged);
    try {
      ensureDirSync(this.summariesDir);
      writeTextFileAtomicSync(this.summaryFilePath(ep), JSON.stringify(merged));
    } catch (err) {
      hilog.warn(0x0000, LOG_TAG, 'putSummaries write failed: %{public}s', String(err));
    }
    return merged;
  }

  evictNow(nowMs: number = Date.now(), protectedKey: string = ''): number {
    const doomed = selectLruEvictions(this.index, this.limits, nowMs, protectedKey);
    for (let i = 0; i < doomed.length; i += 1) {
      const key = doomed[i];
      const meta = this.index.entries[key];
      if (meta) {
        removeFileIfExists(this.entryFilePath(meta.slotId));
        delete this.index.entries[key];
      }
      this.memoryEntries.delete(key);
    }
    if (doomed.length > 0 && !protectedKey) {
      this.saveIndex();
    }
    return doomed.length;
  }
}
