import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  UiSseIntakeChip,
  createSyncCircuitLedger,
} from '../../docs/ui/operators/runtime-sync-chips.js';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, '../..');

test('V1 and V2 frontends consume incremental SSE streams via sinceSeq cursor without redundant full-world resyncs', () => {
  const ledger = createSyncCircuitLedger(1000);
  assert.equal(ledger.sse.lastSeq, 0);

  const incrementalOpen = UiSseIntakeChip.evaluateLifecycle({
    signal: 'sse_open',
    wasReconnect: true,
    hasIncrementalCursor: true,
    hidden: false,
  });
  assert.equal(incrementalOpen.matchedRule, 'sse_incremental_resume');
  assert.deepEqual(incrementalOpen.schedules, []);

  const coldReconnectOpen = UiSseIntakeChip.evaluateLifecycle({
    signal: 'sse_open',
    wasReconnect: true,
    hasIncrementalCursor: false,
    hidden: false,
  });
  assert.equal(coldReconnectOpen.matchedRule, 'sse_reconnect_open');
  assert.ok(coldReconnectOpen.schedules.length > 0);

  const gapResync = UiSseIntakeChip.evaluateLifecycle({
    signal: 'sse_snapshot',
    hidden: false,
    isLagged: true,
    refreshInFlight: false,
  });
  assert.equal(gapResync.matchedRule, 'sse_snapshot_lagged');
  assert.equal(gapResync.setFlags.activeSlice, true);

  const v1Sync = fs.readFileSync(
    path.join(repoRoot, 'docs/ui/operators/runtime-sync.js'),
    'utf8',
  );
  assert.ok(
    v1Sync.includes('sinceSeq='),
    'V1 runtime-sync.js must pass sinceSeq cursor when re-opening /api/events EventSource',
  );
  assert.ok(
    v1Sync.includes('stream.caught_up'),
    'V1 runtime-sync.js must recognize stream.caught_up incremental replay completion frame',
  );
  assert.ok(
    v1Sync.includes('resync'),
    'V1 runtime-sync.js must honor snapshot resync:true gap signals',
  );

  const v2Html = fs.readFileSync(
    path.join(repoRoot, 'docs/ui/v2/index.html'),
    'utf8',
  );
  assert.ok(
    v2Html.includes('sinceSeq='),
    'V2 index.html must pass sinceSeq cursor when reconnecting /api/events EventSource',
  );
  assert.ok(
    v2Html.includes('stream.caught_up'),
    'V2 index.html must handle stream.caught_up incremental replay frame cleanly',
  );
  assert.ok(
    v2Html.includes('resync'),
    'V2 index.html must trigger full refresh_live_state when snapshot reports resync:true gap',
  );
});
