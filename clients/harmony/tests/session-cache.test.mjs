import assert from 'node:assert/strict';
import test from 'node:test';
import { EndpointPickerBridge } from '../entry/src/main/ets/client/bridge.ts';
import {
  SESSION_CACHE_LIMITS,
  applyCachedSessionPage,
  createEmptyCacheIndex,
  decideCacheIngestMode,
  decideChatSyncStrategy,
  makeSessionCacheKey,
  mergeIncrementalMessages,
  normalizeCacheEndpoint,
  prependOlderMessages,
  selectLruEvictions,
} from '../entry/src/main/ets/client/session-cache-policy.ts';

function makeMsgs(fromSeq, toSeq, contentPrefix = 'msg') {
  const out = [];
  for (let seq = fromSeq; seq <= toSeq; seq += 1) {
    out.push({
      seq,
      ts: `2027-01-01T00:${String(seq % 60).padStart(2, '0')}:00Z`,
      data: { role: seq % 2 === 0 ? 'assistant' : 'user', content: `${contentPrefix}-${seq}` },
    });
  }
  return out;
}

test('sync strategy table returns incremental=30 on cache hit, tail=20 on miss, older=25 on demand', () => {
  assert.deepEqual(
    decideChatSyncStrategy({ trigger: 'open', hasCachedEntry: true, cachedLatestSeq: 42 }),
    { mode: 'incremental', limit: 30, includeTasks: false, activeTasksOnly: false, taskLimit: 0 },
  );
  assert.deepEqual(
    decideChatSyncStrategy({ trigger: 'switch', hasCachedEntry: true, cachedLatestSeq: 7 }),
    { mode: 'incremental', limit: 30, includeTasks: false, activeTasksOnly: false, taskLimit: 0 },
  );
  assert.deepEqual(
    decideChatSyncStrategy({ trigger: 'reconnect', hasCachedEntry: true, cachedLatestSeq: 99 }),
    { mode: 'incremental', limit: 30, includeTasks: false, activeTasksOnly: false, taskLimit: 0 },
  );
  assert.deepEqual(
    decideChatSyncStrategy({ trigger: 'open', hasCachedEntry: false, cachedLatestSeq: 0 }),
    { mode: 'tail', limit: 20, includeTasks: true, activeTasksOnly: true, taskLimit: 12 },
  );
  assert.deepEqual(
    decideChatSyncStrategy({ trigger: 'load_older', hasCachedEntry: true, cachedLatestSeq: 99 }),
    { mode: 'older', limit: 25, includeTasks: false, activeTasksOnly: false, taskLimit: 0 },
  );
  assert.equal(decideCacheIngestMode(true, true), 'prepend_older');
  assert.equal(decideCacheIngestMode(false, true), 'merge_incremental');
  assert.equal(decideCacheIngestMode(false, false), 'replace_tail');
});

test('cache keys isolate endpoint, agentKey, and sessionId cleanly', () => {
  assert.equal(normalizeCacheEndpoint('HTTP://192.168.1.8:10086/'), 'http://192.168.1.8:10086');
  assert.equal(normalizeCacheEndpoint('  '), 'local');
  const k1 = makeSessionCacheKey('http://a:10086/', 'proj-1:explicit', 'main');
  const k2 = makeSessionCacheKey('http://a:10086', 'proj-1:explicit', 'main');
  const k3 = makeSessionCacheKey('http://b:10086', 'proj-1:explicit', 'main');
  const k4 = makeSessionCacheKey('http://a:10086', 'proj-1:explicit', 'sub-2');
  assert.equal(k1, k2);
  assert.notEqual(k1, k3);
  assert.notEqual(k1, k4);
});

test('incremental merge deduplicates, preserves hasMoreBefore, and enforces maxMessagesPerSession=80 cap', () => {
  const existing = makeMsgs(1, 75, 'old');
  const incoming = makeMsgs(74, 85, 'new');
  const merged = mergeIncrementalMessages(existing, incoming, false, 85, SESSION_CACHE_LIMITS);
  assert.equal(merged.messages.length, 80);
  assert.equal(merged.earliestSeq, 6);
  assert.equal(merged.latestSeq, 85);
  assert.equal(merged.hasMoreBefore, true);
  assert.equal(merged.messages[merged.messages.length - 1].data.content, 'new-85');
  assert.equal(merged.messages.find((m) => m.seq === 74).data.content, 'new-74');
});

test('beforeSeq prependOlder updates earliestSeq, deduplicates overlap, and updates hasMoreBefore', () => {
  const existing = makeMsgs(51, 70, 'cur');
  const older = makeMsgs(26, 51, 'prev');
  const result = prependOlderMessages(existing, older, true, 26, SESSION_CACHE_LIMITS);
  assert.equal(result.messages.length, 45);
  assert.equal(result.earliestSeq, 26);
  assert.equal(result.latestSeq, 70);
  assert.equal(result.hasMoreBefore, true);

  const tailEntry = applyCachedSessionPage(null, {
    endpoint: 'http://127.0.0.1:10086',
    agentKey: 'global:ceo',
    sessionId: 'main',
    messages: makeMsgs(41, 60, 't'),
    latestSeq: 60,
    earliestSeq: 41,
    hasMoreBefore: true,
    incremental: false,
    prependOlder: false,
    nowMs: 1_000,
  });
  const afterPrepend = applyCachedSessionPage(tailEntry, {
    endpoint: 'http://127.0.0.1:10086',
    agentKey: 'global:ceo',
    sessionId: 'main',
    messages: makeMsgs(16, 40, 'p'),
    latestSeq: 0,
    earliestSeq: 16,
    hasMoreBefore: false,
    incremental: false,
    prependOlder: true,
    nowMs: 2_000,
  });
  assert.equal(afterPrepend.earliestSeq, 16);
  assert.equal(afterPrepend.latestSeq, 60);
  assert.equal(afterPrepend.hasMoreBefore, false);
  assert.equal(afterPrepend.messages.length, 45);
});

test('LRU eviction drops expired, over maxSessions, and over maxTotalBytes while keeping protected key', () => {
  const index = createEmptyCacheIndex();
  const now = 100_000_000;
  for (let i = 1; i <= 4; i += 1) {
    const key = `ep\u001fa${i}\u001fmain`;
    index.entries[key] = {
      key,
      slotId: i,
      endpoint: 'ep',
      agentKey: `a${i}`,
      sessionId: 'main',
      latestSeq: i,
      earliestSeq: 1,
      hasMoreBefore: false,
      messageCount: 10,
      approxBytes: 100,
      cachedAt: now - (i === 1 ? 20_000_000 : 1_000),
      lastAccessAt: now - (5 - i) * 100,
    };
  }
  const tightLimits = {
    maxSessions: 2,
    maxMessagesPerSession: 80,
    maxTotalBytes: 250,
    maxSessionBytes: 1024,
    maxSummaryBytes: 1024,
    maxAgeMs: 10_000_000,
  };
  const evicted = selectLruEvictions(index, tightLimits, now, 'ep\u001fa4\u001fmain');
  assert.deepEqual(evicted.sort(), ['ep\u001fa1\u001fmain', 'ep\u001fa2\u001fmain']);
});

test('EndpointPickerBridge dispatches all sessionCache commands via declarative handler map', () => {
  const store = new Map();
  let summary = null;
  const handlers = {
    getSession: (ep, ak, sid) => store.get(makeSessionCacheKey(ep, ak, sid)) ?? null,
    putSession: (json) => {
      const input = JSON.parse(json);
      const key = makeSessionCacheKey(input.endpoint, input.agentKey, input.sessionId);
      const next = applyCachedSessionPage(store.get(key) ?? null, input, SESSION_CACHE_LIMITS);
      store.set(key, next);
      return next;
    },
    getSummaries: () => summary,
    putSummaries: (_ep, json) => {
      summary = JSON.parse(json);
      return summary;
    },
    evict: () => 2,
  };
  const bridge = new EndpointPickerBridge(
    () => {},
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    handlers,
  );

  const putRes = JSON.parse(bridge.postCommand(JSON.stringify({
    action: 'sessionCachePut',
    payloadJson: JSON.stringify({
      endpoint: 'http://127.0.0.1:10086',
      agentKey: 'global:ceo',
      sessionId: 'main',
      messages: makeMsgs(1, 5, 'hi'),
      latestSeq: 5,
      earliestSeq: 1,
      hasMoreBefore: true,
      incremental: false,
      prependOlder: false,
      nowMs: 1234,
    }),
  })));
  assert.equal(putRes.ok, true);
  assert.equal(putRes.entry.latestSeq, 5);

  const getRes = JSON.parse(bridge.postCommand(JSON.stringify({
    action: 'sessionCacheGet',
    endpoint: 'http://127.0.0.1:10086',
    agentKey: 'global:ceo',
    sessionId: 'main',
  })));
  assert.equal(getRes.ok, true);
  assert.equal(getRes.entry.messages.length, 5);

  const sumPut = JSON.parse(bridge.postCommand(JSON.stringify({
    action: 'sessionCachePutSummaries',
    endpoint: 'http://127.0.0.1:10086',
    payloadJson: JSON.stringify({ workspaces: { ok: true }, sessionsByAgent: {} }),
  })));
  assert.equal(sumPut.ok, true);
  const sumGet = JSON.parse(bridge.postCommand(JSON.stringify({
    action: 'sessionCacheGetSummaries',
    endpoint: 'http://127.0.0.1:10086',
  })));
  assert.deepEqual(sumGet.summaries, { workspaces: { ok: true }, sessionsByAgent: {} });

  const evictRes = JSON.parse(bridge.postCommand(JSON.stringify({ action: 'sessionCacheEvict' })));
  assert.deepEqual(evictRes, { ok: true, evicted: 2 });
});
