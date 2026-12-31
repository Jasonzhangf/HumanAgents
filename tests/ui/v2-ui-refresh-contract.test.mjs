import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import {
  computeWasmUiBundleReport,
  injectIndexBuildId,
  normalizeIndexForBuildHash,
} from '../../scripts/sync-client-wasm-ui.mjs';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const V2 = path.join(ROOT, 'docs', 'ui', 'v2');
const INDEX = fs.readFileSync(path.join(V2, 'index.html'), 'utf8');
const MANIFEST = JSON.parse(fs.readFileSync(path.join(V2, 'ui-version.json'), 'utf8'));

test('shipped V2 document embeds the same build identity as ui-version.json', () => {
  const report = computeWasmUiBundleReport(ROOT);
  assert.equal(MANIFEST.buildId, report.buildId, 'manifest buildId must match asset hash');
  assert.match(
    INDEX,
    new RegExp(`<meta name="ha-ui-build-id" content="${MANIFEST.buildId}"`),
    'index.html must embed its own build identity so stale cached documents can detect mismatch',
  );
  const replaced = injectIndexBuildId(INDEX, '0123456789abcdef');
  assert.equal(
    normalizeIndexForBuildHash(replaced),
    normalizeIndexForBuildHash(INDEX),
    'changing only embedded build identity must not change the canonical bundle hash',
  );
  assert.match(
    injectIndexBuildId(INDEX, '0123456789abcdef'),
    /<meta name="ha-ui-build-id" content="0123456789abcdef"/,
  );
});

test('V2 refresh runtime keeps embedded identity convergence, OTA reconciliation, and restart detection', () => {
  assert.match(INDEX, /const embeddedUiBuildId = \(\) =>/);
  assert.match(INDEX, /UI_RELOAD_GUARD_KEY/);
  assert.match(INDEX, /if \(staleEmbedded \|\| \(unversionedDocument && urlBuild !== latest\)\)/);
  assert.match(INDEX, /async function pollOtaStatusOnce\(/);
  assert.match(INDEX, /function startOtaStatusWatcher\(/);
  assert.match(INDEX, /startOtaStatusWatcher\(\);/);
  assert.match(INDEX, /versionChanged \|\| buildChanged \|\| \(!pendingReady && sawUnavailable\)/);
  assert.ok(!INDEX.includes('!pendingReady && (sawUnavailable || versionChanged || Date.now() - startedAt > 2500)'));
});

test('V2 live transport watcher reports SSE/health state and fails over to a reachable endpoint', () => {
  assert.match(INDEX, /const ENDPOINT_CANDIDATES_KEY = 'ha\.daemonCandidates'/);
  assert.match(INDEX, /function reportLiveConnection\(ok\)/);
  assert.match(INDEX, /act: 'note_live_connection'/);
  assert.match(INDEX, /function probeLiveConnectionNow\(/);
  assert.match(INDEX, /function tryAutoFailoverEndpoint\(/);
  assert.match(INDEX, /startLiveConnectionWatchdog\(\);/);
  assert.match(INDEX, /es\.onopen = \(\) => \{/);
});

test('V2 prevents cross-IP failover reload ping-pong, hardens UI reload guard, and keys model rows', () => {
  assert.match(INDEX, /function isLoopbackOrigin\(/);
  assert.match(INDEX, /CROSS_ORIGIN_FAILOVER_QUERY_KEY = '_ha_fo'/);
  assert.match(INDEX, /probeEndpointAlive\(currentBase,/);
  assert.match(INDEX, /if \(sseRetryAttempt >= 3\) void resolveBestTransport\('sse_error'\)/);
  assert.match(INDEX, /Date\.now\(\) - at < 300000/);
  assert.match(INDEX, /MORPH_KEY_ATTRS = \[[^\]]*'data-model-row'/);
});

test('V2 pins project entry to newest bottom tail and anchors on-demand older history loads', () => {
  assert.match(INDEX, /let pendingInitialBottomPin = true;/);
  assert.match(INDEX, /function triggerLoadOlderChat\(/);
  assert.match(INDEX, /if \(ds\.uiAct === 'load-older-chat'\)/);
  assert.match(INDEX, /triggerLoadOlderChat\(document\.getElementById\('ha-stream-scroll'\)\)/);
  assert.match(INDEX, /&& !pendingInitialBottomPin/);
  assert.match(INDEX, /&& \(deltaTop < 0 \|\| \(now - lastUserUpwardScrollAt < 1200\)\)/);
  assert.match(INDEX, /&& \(now - lastOlderChatTriggeredAt >= 450\)/);
  assert.match(INDEX, /const respStatus = Number\(action\.status_code \?\? action\.status\);/);
  assert.match(INDEX, /pendingPrependAnchor\.ready/);
  assert.match(INDEX, /scheduleInitialBottomSettle\(\)/);
});
