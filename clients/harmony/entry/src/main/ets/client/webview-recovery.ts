export type RecoveryTrigger =
  | 'render_exited'
  | 'foreground_resume'
  | 'manual_retry'
  | 'render_probe_empty';

export type RecoveryAction =
  | 'noop'
  | 'notify_web_resume'
  | 'mark_pending_recreate'
  | 'recreate_session'
  | 'rollback_ota_and_recreate'
  | 'retry_render_probe'
  | 'show_error';

export interface WebViewRecoveryFacts {
  trigger: RecoveryTrigger;
  isForeground: boolean;
  renderExited: boolean;
  pendingRecreate: boolean;
  hasPageError: boolean;
  usingOtaBundle: boolean;
  autoRecreateCount: number;
  probeAttempt: number;
}

export interface WebViewRecoveryRule {
  trigger: RecoveryTrigger;
  isForeground?: boolean;
  renderExited?: boolean;
  pendingRecreate?: boolean;
  hasPageError?: boolean;
  usingOtaBundle?: boolean;
  autoRecreateUnderLimit?: boolean;
  firstProbeAttempt?: boolean;
  action: RecoveryAction;
}

export const MAX_AUTO_RECREATE_ATTEMPTS: number = 2;

export const WEBVIEW_RECOVERY_POLICY_TABLE: readonly WebViewRecoveryRule[] = [
  // render_exited: stay quiet in background, auto-recreate in foreground, rollback OTA once exhausted.
  { trigger: 'render_exited', isForeground: false, action: 'mark_pending_recreate' },
  { trigger: 'render_exited', isForeground: true, autoRecreateUnderLimit: true, action: 'recreate_session' },
  {
    trigger: 'render_exited',
    isForeground: true,
    autoRecreateUnderLimit: false,
    usingOtaBundle: true,
    action: 'rollback_ota_and_recreate',
  },
  {
    trigger: 'render_exited',
    isForeground: true,
    autoRecreateUnderLimit: false,
    usingOtaBundle: false,
    action: 'show_error',
  },

  // foreground_resume: rebuild WebView seamlessly if renderer exited, marked pending, or showing error.
  { trigger: 'foreground_resume', renderExited: true, action: 'recreate_session' },
  { trigger: 'foreground_resume', pendingRecreate: true, action: 'recreate_session' },
  { trigger: 'foreground_resume', hasPageError: true, action: 'recreate_session' },
  { trigger: 'foreground_resume', action: 'notify_web_resume' },

  // manual_retry: never skip reload based on stale pageLoaded state; rollback OTA after repeated crashes.
  {
    trigger: 'manual_retry',
    usingOtaBundle: true,
    autoRecreateUnderLimit: false,
    action: 'rollback_ota_and_recreate',
  },
  { trigger: 'manual_retry', action: 'recreate_session' },

  // render_probe_empty: allow a grace retry before rolling back OTA or showing recovery UI.
  { trigger: 'render_probe_empty', firstProbeAttempt: true, action: 'retry_render_probe' },
  {
    trigger: 'render_probe_empty',
    firstProbeAttempt: false,
    usingOtaBundle: true,
    action: 'rollback_ota_and_recreate',
  },
  {
    trigger: 'render_probe_empty',
    firstProbeAttempt: false,
    usingOtaBundle: false,
    action: 'show_error',
  },
];

function optBoolMatches(expected: boolean | undefined, actual: boolean): boolean {
  return expected === undefined || expected === actual;
}

export function evaluateWebViewRecovery(facts: WebViewRecoveryFacts): RecoveryAction {
  const autoRecreateUnderLimit = facts.autoRecreateCount < MAX_AUTO_RECREATE_ATTEMPTS;
  const firstProbeAttempt = facts.probeAttempt === 0;
  for (let i = 0; i < WEBVIEW_RECOVERY_POLICY_TABLE.length; i += 1) {
    const rule = WEBVIEW_RECOVERY_POLICY_TABLE[i];
    if (rule.trigger !== facts.trigger) {
      continue;
    }
    if (
      optBoolMatches(rule.isForeground, facts.isForeground) &&
      optBoolMatches(rule.renderExited, facts.renderExited) &&
      optBoolMatches(rule.pendingRecreate, facts.pendingRecreate) &&
      optBoolMatches(rule.hasPageError, facts.hasPageError) &&
      optBoolMatches(rule.usingOtaBundle, facts.usingOtaBundle) &&
      optBoolMatches(rule.autoRecreateUnderLimit, autoRecreateUnderLimit) &&
      optBoolMatches(rule.firstProbeAttempt, firstProbeAttempt)
    ) {
      return rule.action;
    }
  }
  return 'noop';
}

export const RENDER_READY_PROBE_SCRIPT: string =
  "(function(){var r=document.getElementById('ha-ui-v2-root');var m=document.getElementById('ha-machine-modal');var s=document.getElementById('ha-conn-sheet');var hasBoot=Boolean(r&&r.childElementCount>0);var modalOpen=Boolean(m&&!m.hidden);var sheetOpen=Boolean(s&&!s.hidden);return (hasBoot||modalOpen||sheetOpen)?'ok':'empty';})()";
