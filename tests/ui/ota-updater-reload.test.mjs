import test from 'node:test';
import assert from 'node:assert/strict';

import { resolveDaemonReleaseReloadAction } from '../../docs/ui/operators/ota-updater.js';

test('resolveDaemonReleaseReloadAction records initial release without reload', () => {
  assert.deepEqual(
    resolveDaemonReleaseReloadAction(null, 'rel-0.1.0-aaa', false),
    { nextBootReleaseId: 'rel-0.1.0-aaa', shouldReload: false },
  );
});

test('resolveDaemonReleaseReloadAction does not reload when release is unchanged', () => {
  assert.deepEqual(
    resolveDaemonReleaseReloadAction('rel-0.1.0-aaa', 'rel-0.1.0-aaa', false),
    { nextBootReleaseId: 'rel-0.1.0-aaa', shouldReload: false },
  );
});

test('resolveDaemonReleaseReloadAction triggers reload when daemon release changes', () => {
  assert.deepEqual(
    resolveDaemonReleaseReloadAction('rel-0.1.0-aaa', 'rel-0.1.0-bbb', false),
    { nextBootReleaseId: 'rel-0.1.0-bbb', shouldReload: true },
  );
});

test('resolveDaemonReleaseReloadAction suppresses reload while apply is in progress', () => {
  assert.deepEqual(
    resolveDaemonReleaseReloadAction('rel-0.1.0-aaa', 'rel-0.1.0-bbb', true),
    { nextBootReleaseId: 'rel-0.1.0-aaa', shouldReload: false },
  );
});

test('resolveDaemonReleaseReloadAction ignores empty incoming release id', () => {
  assert.deepEqual(
    resolveDaemonReleaseReloadAction('rel-0.1.0-aaa', '', false),
    { nextBootReleaseId: 'rel-0.1.0-aaa', shouldReload: false },
  );
  assert.deepEqual(
    resolveDaemonReleaseReloadAction(null, null, false),
    { nextBootReleaseId: null, shouldReload: false },
  );
});
