import test from 'node:test';
import assert from 'node:assert/strict';
import {
  evaluateWebViewRecovery,
  MAX_AUTO_RECREATE_ATTEMPTS,
  RENDER_READY_PROBE_SCRIPT,
} from '../entry/src/main/ets/client/webview-recovery.ts';

const baseFacts = {
  trigger: 'render_exited',
  isForeground: true,
  renderExited: true,
  pendingRecreate: false,
  hasPageError: false,
  usingOtaBundle: false,
  autoRecreateCount: 0,
  probeAttempt: 0,
};

test('render_exited defers silently in background and auto-recreates in foreground', () => {
  assert.equal(
    evaluateWebViewRecovery({ ...baseFacts, isForeground: false }),
    'mark_pending_recreate',
  );
  assert.equal(
    evaluateWebViewRecovery({ ...baseFacts, isForeground: true, autoRecreateCount: 0 }),
    'recreate_session',
  );
  assert.equal(
    evaluateWebViewRecovery({
      ...baseFacts,
      isForeground: true,
      autoRecreateCount: MAX_AUTO_RECREATE_ATTEMPTS - 1,
    }),
    'recreate_session',
  );
});

test('render_exited rolls back OTA bundle or shows error after auto-recreate budget exhausted', () => {
  assert.equal(
    evaluateWebViewRecovery({
      ...baseFacts,
      isForeground: true,
      usingOtaBundle: true,
      autoRecreateCount: MAX_AUTO_RECREATE_ATTEMPTS,
    }),
    'rollback_ota_and_recreate',
  );
  assert.equal(
    evaluateWebViewRecovery({
      ...baseFacts,
      isForeground: true,
      usingOtaBundle: false,
      autoRecreateCount: MAX_AUTO_RECREATE_ATTEMPTS,
    }),
    'show_error',
  );
});

test('foreground_resume recreates dead/pending/errored sessions and resumes healthy ones', () => {
  assert.equal(
    evaluateWebViewRecovery({
      ...baseFacts,
      trigger: 'foreground_resume',
      renderExited: true,
    }),
    'recreate_session',
  );
  assert.equal(
    evaluateWebViewRecovery({
      ...baseFacts,
      trigger: 'foreground_resume',
      renderExited: false,
      pendingRecreate: true,
    }),
    'recreate_session',
  );
  assert.equal(
    evaluateWebViewRecovery({
      ...baseFacts,
      trigger: 'foreground_resume',
      renderExited: false,
      hasPageError: true,
    }),
    'recreate_session',
  );
  assert.equal(
    evaluateWebViewRecovery({
      ...baseFacts,
      trigger: 'foreground_resume',
      renderExited: false,
      pendingRecreate: false,
      hasPageError: false,
    }),
    'notify_web_resume',
  );
});

test('manual_retry always recreates session and rolls back OTA after exhausted crashes', () => {
  assert.equal(
    evaluateWebViewRecovery({
      ...baseFacts,
      trigger: 'manual_retry',
      renderExited: false,
      autoRecreateCount: 0,
    }),
    'recreate_session',
  );
  assert.equal(
    evaluateWebViewRecovery({
      ...baseFacts,
      trigger: 'manual_retry',
      usingOtaBundle: true,
      autoRecreateCount: MAX_AUTO_RECREATE_ATTEMPTS,
    }),
    'rollback_ota_and_recreate',
  );
});

test('render_probe_empty retries once, then rolls back OTA or shows error', () => {
  assert.equal(
    evaluateWebViewRecovery({
      ...baseFacts,
      trigger: 'render_probe_empty',
      renderExited: false,
      probeAttempt: 0,
    }),
    'retry_render_probe',
  );
  assert.equal(
    evaluateWebViewRecovery({
      ...baseFacts,
      trigger: 'render_probe_empty',
      renderExited: false,
      probeAttempt: 1,
      usingOtaBundle: true,
    }),
    'rollback_ota_and_recreate',
  );
  assert.equal(
    evaluateWebViewRecovery({
      ...baseFacts,
      trigger: 'render_probe_empty',
      renderExited: false,
      probeAttempt: 1,
      usingOtaBundle: false,
    }),
    'show_error',
  );
});

test('RENDER_READY_PROBE_SCRIPT checks ha-ui-v2-root, ha-machine-modal, and legacy ha-conn-sheet', () => {
  assert.match(RENDER_READY_PROBE_SCRIPT, /ha-ui-v2-root/);
  assert.match(RENDER_READY_PROBE_SCRIPT, /ha-machine-modal/);
  assert.match(RENDER_READY_PROBE_SCRIPT, /ha-conn-sheet/);
});
