import assert from 'node:assert/strict';
import test from 'node:test';
import {
  DEFAULT_PUBLIC_UI_OTA_MANIFEST_URL,
  FOREGROUND_OTA_CHECK_COOLDOWN_MS,
  LAUNCH_OTA_CHECK_DELAY_MS,
  MAX_OTA_BOOT_FAILURES,
  decideOtaAutoCheckAction,
  decideOtaBootReconcileAction,
  decideOtaPostPromoteAction,
  decideOtaRollbackTarget,
  decideOtaStageGateAction,
  decideNetworkNotifyAction,
  decidePageBeginLoadingOverlay,
  decidePublicManifestCheckOutcome,
  isPublicOtaManifestValid,
  isValidSha256Hex,
  resolvePublicZipUrl,
} from '../entry/src/main/ets/client/ui-ota-policy.ts';

const VALID_SHA = 'a'.repeat(64);

test('boot reconcile table handles superseded, missing dir, boot loop, attempt count, and keep', () => {
  assert.equal(
    decideOtaBootReconcileAction({
      bundledChanged: true,
      hasActiveDir: true,
      activeDirComplete: true,
      pendingVerifyMatches: true,
      pendingVerifyFailures: 0,
      maxBootFailures: MAX_OTA_BOOT_FAILURES,
    }),
    'CLEAR_BUNDLED_SUPERSEDED',
  );
  assert.equal(
    decideOtaBootReconcileAction({
      bundledChanged: false,
      hasActiveDir: true,
      activeDirComplete: false,
      pendingVerifyMatches: false,
      pendingVerifyFailures: 0,
      maxBootFailures: MAX_OTA_BOOT_FAILURES,
    }),
    'CLEAR_MISSING_ACTIVE_DIR',
  );
  assert.equal(
    decideOtaBootReconcileAction({
      bundledChanged: false,
      hasActiveDir: true,
      activeDirComplete: true,
      pendingVerifyMatches: true,
      pendingVerifyFailures: 0,
      maxBootFailures: 2,
    }),
    'RECORD_BOOT_ATTEMPT',
  );
  assert.equal(
    decideOtaBootReconcileAction({
      bundledChanged: false,
      hasActiveDir: true,
      activeDirComplete: true,
      pendingVerifyMatches: true,
      pendingVerifyFailures: 1,
      maxBootFailures: 2,
    }),
    'ROLLBACK_BOOT_LOOP',
  );
  assert.equal(
    decideOtaBootReconcileAction({
      bundledChanged: false,
      hasActiveDir: true,
      activeDirComplete: true,
      pendingVerifyMatches: false,
      pendingVerifyFailures: 0,
      maxBootFailures: 2,
    }),
    'KEEP_ACTIVE',
  );
});

test('rollback target table prioritizes previous OTA then bundled fallback', () => {
  assert.deepEqual(
    decideOtaRollbackTarget({ hasActiveOta: false, hasValidPreviousDir: true, hasBundledFallback: true }),
    { canRollback: false, target: 'NONE' },
  );
  assert.deepEqual(
    decideOtaRollbackTarget({ hasActiveOta: true, hasValidPreviousDir: true, hasBundledFallback: true }),
    { canRollback: true, target: 'RESTORE_PREVIOUS' },
  );
  assert.deepEqual(
    decideOtaRollbackTarget({ hasActiveOta: true, hasValidPreviousDir: false, hasBundledFallback: true }),
    { canRollback: true, target: 'RESTORE_BUNDLED' },
  );
  assert.deepEqual(
    decideOtaRollbackTarget({ hasActiveOta: true, hasValidPreviousDir: false, hasBundledFallback: false }),
    { canRollback: false, target: 'NONE' },
  );
});

test('auto-check table enforces disposed, manual, autoCheck toggle, launch delay, and foreground cooldown', () => {
  assert.equal(LAUNCH_OTA_CHECK_DELAY_MS, 3_000);
  assert.equal(
    decideOtaAutoCheckAction({
      disposed: true,
      autoCheck: true,
      reason: 'manual',
      elapsedSinceLastCheckMs: 999_999,
      cooldownMs: FOREGROUND_OTA_CHECK_COOLDOWN_MS,
    }),
    'SKIP',
  );
  assert.equal(
    decideOtaAutoCheckAction({
      disposed: false,
      autoCheck: false,
      reason: 'manual',
      elapsedSinceLastCheckMs: 0,
      cooldownMs: FOREGROUND_OTA_CHECK_COOLDOWN_MS,
    }),
    'CHECK_IMMEDIATE',
  );
  assert.equal(
    decideOtaAutoCheckAction({
      disposed: false,
      autoCheck: false,
      reason: 'launch',
      elapsedSinceLastCheckMs: 999_999,
      cooldownMs: FOREGROUND_OTA_CHECK_COOLDOWN_MS,
    }),
    'SKIP',
  );
  assert.equal(
    decideOtaAutoCheckAction({
      disposed: false,
      autoCheck: true,
      reason: 'launch',
      elapsedSinceLastCheckMs: 0,
      cooldownMs: FOREGROUND_OTA_CHECK_COOLDOWN_MS,
    }),
    'SCHEDULE_LAUNCH_DELAY',
  );
  assert.equal(
    decideOtaAutoCheckAction({
      disposed: false,
      autoCheck: true,
      reason: 'foreground',
      elapsedSinceLastCheckMs: 10_000,
      cooldownMs: FOREGROUND_OTA_CHECK_COOLDOWN_MS,
    }),
    'SKIP',
  );
  assert.equal(
    decideOtaAutoCheckAction({
      disposed: false,
      autoCheck: true,
      reason: 'foreground',
      elapsedSinceLastCheckMs: FOREGROUND_OTA_CHECK_COOLDOWN_MS,
      cooldownMs: FOREGROUND_OTA_CHECK_COOLDOWN_MS,
    }),
    'CHECK_IMMEDIATE',
  );
});

test('manifest check, stage gate, and URL helpers validate strictly', () => {
  assert.equal(
    decidePublicManifestCheckOutcome({ statusCode: 502, manifestValid: true, manifestBuildId: 'b', activeBuildId: 'a' }),
    'HTTP_ERROR',
  );
  assert.equal(
    decidePublicManifestCheckOutcome({ statusCode: 200, manifestValid: false, manifestBuildId: 'b', activeBuildId: 'a' }),
    'INVALID_MANIFEST',
  );
  assert.equal(
    decidePublicManifestCheckOutcome({ statusCode: 200, manifestValid: true, manifestBuildId: 'b', activeBuildId: 'a' }),
    'AVAILABLE_DOWNLOAD',
  );
  assert.equal(
    decidePublicManifestCheckOutcome({ statusCode: 200, manifestValid: true, manifestBuildId: 'a', activeBuildId: 'a' }),
    'UP_TO_DATE',
  );

  assert.equal(decideOtaStageGateAction({ statusCode: 404, shaMatches: true, bundleComplete: true }), 'HTTP_ERROR');
  assert.equal(decideOtaStageGateAction({ statusCode: 200, shaMatches: false, bundleComplete: true }), 'SHA_MISMATCH');
  assert.equal(decideOtaStageGateAction({ statusCode: 200, shaMatches: true, bundleComplete: false }), 'INCOMPLETE_BUNDLE');
  assert.equal(decideOtaStageGateAction({ statusCode: 200, shaMatches: true, bundleComplete: true }), 'ACTIVATE');

  assert.equal(isValidSha256Hex(VALID_SHA), true);
  assert.equal(isValidSha256Hex('abc'), false);
  assert.equal(
    isPublicOtaManifestValid({
      versionName: '0.1.25',
      versionCode: 26,
      buildId: '1234567890abcdef',
      zipUrl: 'humanagent-harmony-web-0.1.25-12345678.zip',
      sha256: VALID_SHA,
      size: 1024,
    }),
    true,
  );
  assert.equal(
    isPublicOtaManifestValid({
      versionName: '0.1.25',
      versionCode: 26,
      buildId: '1234567890abcdef',
      zipUrl: 'x.zip',
      sha256: 'bad',
      size: 1024,
    }),
    false,
  );

  assert.equal(
    resolvePublicZipUrl(DEFAULT_PUBLIC_UI_OTA_MANIFEST_URL, 'humanagent-harmony-web-0.1.25-12345678.zip'),
    'https://relay.codewhisper.cc:18443/relay/updates/humanagent-harmony-web-0.1.25-12345678.zip',
  );
  assert.equal(
    resolvePublicZipUrl(`${DEFAULT_PUBLIC_UI_OTA_MANIFEST_URL}?t=123`, 'https://cdn.example.com/ui.zip'),
    'https://cdn.example.com/ui.zip',
  );
});

test('post-promote OTA policy defers silent updates to banner and refreshes only manual or recovery', () => {
  assert.equal(
    decideOtaPostPromoteAction({ silent: true, hasPageError: false, renderExited: false, webAttached: true }),
    'DEFER_BANNER',
  );
  assert.equal(
    decideOtaPostPromoteAction({ silent: false, hasPageError: false, renderExited: false, webAttached: true }),
    'REFRESH_NOW',
  );
  assert.equal(
    decideOtaPostPromoteAction({ silent: false, hasPageError: false, renderExited: false, webAttached: false }),
    'DEFER_BANNER',
  );
  assert.equal(
    decideOtaPostPromoteAction({ silent: true, hasPageError: true, renderExited: false, webAttached: true }),
    'RECREATE_SESSION',
  );
  assert.equal(
    decideOtaPostPromoteAction({ silent: true, hasPageError: false, renderExited: true, webAttached: true }),
    'RECREATE_SESSION',
  );
});

test('onPageBegin loading overlay policy suppresses flash after first render or during error', () => {
  assert.equal(
    decidePageBeginLoadingOverlay({ hasPageError: false, hasRenderedOnce: false }),
    'SHOW_LOADING',
  );
  assert.equal(
    decidePageBeginLoadingOverlay({ hasPageError: false, hasRenderedOnce: true }),
    'HIDE_LOADING',
  );
  assert.equal(
    decidePageBeginLoadingOverlay({ hasPageError: true, hasRenderedOnce: false }),
    'HIDE_LOADING',
  );
});

test('network notify policy enforces boot quiet window, netLost bypass, and signature dedup', () => {
  assert.equal(
    decideNetworkNotifyAction({
      sinceStartMs: 500,
      minBootQuietMs: 1200,
      isNetLost: true,
      signatureKnown: false,
      signatureChanged: true,
    }),
    'SKIP',
  );
  assert.equal(
    decideNetworkNotifyAction({
      sinceStartMs: 2000,
      minBootQuietMs: 1200,
      isNetLost: true,
      signatureKnown: true,
      signatureChanged: false,
    }),
    'NOTIFY',
  );
  assert.equal(
    decideNetworkNotifyAction({
      sinceStartMs: 2000,
      minBootQuietMs: 1200,
      isNetLost: false,
      signatureKnown: true,
      signatureChanged: false,
    }),
    'SKIP',
  );
  assert.equal(
    decideNetworkNotifyAction({
      sinceStartMs: 2000,
      minBootQuietMs: 1200,
      isNetLost: false,
      signatureKnown: true,
      signatureChanged: true,
    }),
    'NOTIFY',
  );
  assert.equal(
    decideNetworkNotifyAction({
      sinceStartMs: 2000,
      minBootQuietMs: 1200,
      isNetLost: false,
      signatureKnown: false,
      signatureChanged: false,
    }),
    'NOTIFY',
  );
});
