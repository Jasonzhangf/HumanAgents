/**
 * Pure table-driven policy module for HarmonyOS Client Web/WASM UI bundle OTA.
 * Zero `@kit.*` dependencies so Node unit tests import it directly alongside ArkTS.
 */

export const DEFAULT_PUBLIC_UI_OTA_MANIFEST_URL: string =
  'https://relay.codewhisper.cc:18443/relay/updates/humanagent-harmony-web-latest.json';
export const FOREGROUND_OTA_CHECK_COOLDOWN_MS: number = 60_000;
export const LAUNCH_OTA_CHECK_DELAY_MS: number = 3_000;
export const MAX_OTA_BOOT_FAILURES: number = 2;
export const SHA256_CHUNK_BYTES: number = 64 * 1024;
export const PROGRESS_THROTTLE_MS: number = 300;

export interface PublicUiOtaManifest {
  uiVersion?: string;
  apiVersion?: string;
  compatibleApiRange?: string;
  versionName: string;
  versionCode: number;
  buildId: string;
  zipUrl: string;
  sha256: string;
  size: number;
  publishedAt?: string;
  notes?: string[];
}

export type OtaBootReconcileAction =
  | 'CLEAR_BUNDLED_SUPERSEDED'
  | 'CLEAR_MISSING_ACTIVE_DIR'
  | 'ROLLBACK_BOOT_LOOP'
  | 'RECORD_BOOT_ATTEMPT'
  | 'KEEP_ACTIVE';

export interface OtaBootReconcileFacts {
  bundledChanged: boolean;
  hasActiveDir: boolean;
  activeDirComplete: boolean;
  pendingVerifyMatches: boolean;
  pendingVerifyFailures: number;
  maxBootFailures: number;
}

export interface OtaBootReconcileRule {
  bundledChanged?: boolean;
  activeDirMissing?: boolean;
  pendingVerifyMatches?: boolean;
  failureLimitReached?: boolean;
  action: OtaBootReconcileAction;
}

export const OTA_BOOT_RECONCILE_RULES: readonly OtaBootReconcileRule[] = [
  { bundledChanged: true, action: 'CLEAR_BUNDLED_SUPERSEDED' },
  { activeDirMissing: true, action: 'CLEAR_MISSING_ACTIVE_DIR' },
  { pendingVerifyMatches: true, failureLimitReached: true, action: 'ROLLBACK_BOOT_LOOP' },
  { pendingVerifyMatches: true, action: 'RECORD_BOOT_ATTEMPT' },
  { action: 'KEEP_ACTIVE' },
];

export function decideOtaBootReconcileAction(
  facts: OtaBootReconcileFacts,
  rules: readonly OtaBootReconcileRule[] = OTA_BOOT_RECONCILE_RULES,
): OtaBootReconcileAction {
  const activeDirMissing = facts.hasActiveDir && !facts.activeDirComplete;
  const failureLimitReached = facts.pendingVerifyFailures + 1 >= facts.maxBootFailures;
  for (const rule of rules) {
    if (rule.bundledChanged !== undefined && rule.bundledChanged !== facts.bundledChanged) {
      continue;
    }
    if (rule.activeDirMissing !== undefined && rule.activeDirMissing !== activeDirMissing) {
      continue;
    }
    if (rule.pendingVerifyMatches !== undefined && rule.pendingVerifyMatches !== facts.pendingVerifyMatches) {
      continue;
    }
    if (rule.failureLimitReached !== undefined && rule.failureLimitReached !== failureLimitReached) {
      continue;
    }
    return rule.action;
  }
  return 'KEEP_ACTIVE';
}

export type OtaRollbackTargetKind = 'RESTORE_PREVIOUS' | 'RESTORE_BUNDLED' | 'NONE';

export interface OtaRollbackTargetFacts {
  hasActiveOta: boolean;
  hasValidPreviousDir: boolean;
  hasBundledFallback: boolean;
}

export interface OtaRollbackTargetDecision {
  canRollback: boolean;
  target: OtaRollbackTargetKind;
}

export interface OtaRollbackTargetRule {
  hasActiveOta?: boolean;
  hasValidPreviousDir?: boolean;
  hasBundledFallback?: boolean;
  canRollback: boolean;
  target: OtaRollbackTargetKind;
}

export const OTA_ROLLBACK_TARGET_RULES: readonly OtaRollbackTargetRule[] = [
  { hasActiveOta: false, canRollback: false, target: 'NONE' },
  { hasActiveOta: true, hasValidPreviousDir: true, canRollback: true, target: 'RESTORE_PREVIOUS' },
  { hasActiveOta: true, hasBundledFallback: true, canRollback: true, target: 'RESTORE_BUNDLED' },
  { canRollback: false, target: 'NONE' },
];

export function decideOtaRollbackTarget(
  facts: OtaRollbackTargetFacts,
  rules: readonly OtaRollbackTargetRule[] = OTA_ROLLBACK_TARGET_RULES,
): OtaRollbackTargetDecision {
  for (const rule of rules) {
    if (rule.hasActiveOta !== undefined && rule.hasActiveOta !== facts.hasActiveOta) {
      continue;
    }
    if (rule.hasValidPreviousDir !== undefined && rule.hasValidPreviousDir !== facts.hasValidPreviousDir) {
      continue;
    }
    if (rule.hasBundledFallback !== undefined && rule.hasBundledFallback !== facts.hasBundledFallback) {
      continue;
    }
    return { canRollback: rule.canRollback, target: rule.target };
  }
  return { canRollback: false, target: 'NONE' };
}

export type OtaAutoCheckAction = 'SKIP' | 'SCHEDULE_LAUNCH_DELAY' | 'CHECK_IMMEDIATE';

export interface OtaAutoCheckFacts {
  disposed: boolean;
  autoCheck: boolean;
  reason: 'launch' | 'foreground' | 'manual';
  elapsedSinceLastCheckMs: number;
  cooldownMs: number;
}

export interface OtaAutoCheckRule {
  disposed?: boolean;
  autoCheck?: boolean;
  reason?: 'launch' | 'foreground' | 'manual';
  cooldownSatisfied?: boolean;
  action: OtaAutoCheckAction;
}

export const OTA_AUTO_CHECK_RULES: readonly OtaAutoCheckRule[] = [
  { disposed: true, action: 'SKIP' },
  { reason: 'manual', action: 'CHECK_IMMEDIATE' },
  { autoCheck: false, action: 'SKIP' },
  { reason: 'launch', action: 'SCHEDULE_LAUNCH_DELAY' },
  { cooldownSatisfied: false, action: 'SKIP' },
  { action: 'CHECK_IMMEDIATE' },
];

export function decideOtaAutoCheckAction(
  facts: OtaAutoCheckFacts,
  rules: readonly OtaAutoCheckRule[] = OTA_AUTO_CHECK_RULES,
): OtaAutoCheckAction {
  const cooldownSatisfied = facts.elapsedSinceLastCheckMs >= facts.cooldownMs;
  for (const rule of rules) {
    if (rule.disposed !== undefined && rule.disposed !== facts.disposed) {
      continue;
    }
    if (rule.reason !== undefined && rule.reason !== facts.reason) {
      continue;
    }
    if (rule.autoCheck !== undefined && rule.autoCheck !== facts.autoCheck) {
      continue;
    }
    if (rule.cooldownSatisfied !== undefined && rule.cooldownSatisfied !== cooldownSatisfied) {
      continue;
    }
    return rule.action;
  }
  return 'SKIP';
}

export type OtaPublicManifestOutcome =
  | 'HTTP_ERROR'
  | 'INVALID_MANIFEST'
  | 'AVAILABLE_DOWNLOAD'
  | 'UP_TO_DATE';

export interface OtaPublicManifestFacts {
  statusCode: number;
  manifestValid: boolean;
  manifestBuildId: string;
  activeBuildId: string;
}

export interface OtaPublicManifestRule {
  httpOk?: boolean;
  manifestValid?: boolean;
  buildChanged?: boolean;
  outcome: OtaPublicManifestOutcome;
}

export const OTA_PUBLIC_MANIFEST_RULES: readonly OtaPublicManifestRule[] = [
  { httpOk: false, outcome: 'HTTP_ERROR' },
  { manifestValid: false, outcome: 'INVALID_MANIFEST' },
  { buildChanged: true, outcome: 'AVAILABLE_DOWNLOAD' },
  { outcome: 'UP_TO_DATE' },
];

export function decidePublicManifestCheckOutcome(
  facts: OtaPublicManifestFacts,
  rules: readonly OtaPublicManifestRule[] = OTA_PUBLIC_MANIFEST_RULES,
): OtaPublicManifestOutcome {
  const httpOk = facts.statusCode >= 200 && facts.statusCode < 300;
  const buildChanged =
    facts.manifestBuildId.length > 0 && facts.manifestBuildId !== facts.activeBuildId;
  for (const rule of rules) {
    if (rule.httpOk !== undefined && rule.httpOk !== httpOk) {
      continue;
    }
    if (rule.manifestValid !== undefined && rule.manifestValid !== facts.manifestValid) {
      continue;
    }
    if (rule.buildChanged !== undefined && rule.buildChanged !== buildChanged) {
      continue;
    }
    return rule.outcome;
  }
  return 'UP_TO_DATE';
}

export type OtaStageGateAction = 'HTTP_ERROR' | 'SHA_MISMATCH' | 'INCOMPLETE_BUNDLE' | 'ACTIVATE';

export interface OtaStageGateFacts {
  statusCode: number;
  shaMatches: boolean;
  bundleComplete: boolean;
}

export interface OtaStageGateRule {
  httpOk?: boolean;
  shaMatches?: boolean;
  bundleComplete?: boolean;
  action: OtaStageGateAction;
}

export const OTA_STAGE_GATE_RULES: readonly OtaStageGateRule[] = [
  { httpOk: false, action: 'HTTP_ERROR' },
  { shaMatches: false, action: 'SHA_MISMATCH' },
  { bundleComplete: false, action: 'INCOMPLETE_BUNDLE' },
  { action: 'ACTIVATE' },
];

export function decideOtaStageGateAction(
  facts: OtaStageGateFacts,
  rules: readonly OtaStageGateRule[] = OTA_STAGE_GATE_RULES,
): OtaStageGateAction {
  const httpOk = facts.statusCode >= 200 && facts.statusCode < 300;
  for (const rule of rules) {
    if (rule.httpOk !== undefined && rule.httpOk !== httpOk) {
      continue;
    }
    if (rule.shaMatches !== undefined && rule.shaMatches !== facts.shaMatches) {
      continue;
    }
    if (rule.bundleComplete !== undefined && rule.bundleComplete !== facts.bundleComplete) {
      continue;
    }
    return rule.action;
  }
  return 'INCOMPLETE_BUNDLE';
}

export function isValidSha256Hex(value: string): boolean {
  return /^[a-fA-F0-9]{64}$/.test(value.trim());
}

export function isPublicOtaManifestValid(manifest: PublicUiOtaManifest | null): boolean {
  if (!manifest) {
    return false;
  }
  const buildId = typeof manifest.buildId === 'string' ? manifest.buildId.trim() : '';
  const zipUrl = typeof manifest.zipUrl === 'string' ? manifest.zipUrl.trim() : '';
  const sha256 = typeof manifest.sha256 === 'string' ? manifest.sha256.trim() : '';
  const size = Number(manifest.size ?? 0);
  return buildId.length > 0 && zipUrl.length > 0 && isValidSha256Hex(sha256) && Number.isFinite(size) && size > 0;
}

export function resolvePublicZipUrl(manifestUrl: string, zipUrl: string): string {
  const trimmedZip = zipUrl.trim();
  if (trimmedZip.startsWith('https://') || trimmedZip.startsWith('http://')) {
    return trimmedZip;
  }
  const cleanManifest = manifestUrl.trim().split('?')[0].split('#')[0];
  const lastSlash = cleanManifest.lastIndexOf('/');
  const baseDir = lastSlash >= 0 ? cleanManifest.slice(0, lastSlash + 1) : cleanManifest;
  const rel = trimmedZip.replace(/^\/+/, '');
  return `${baseDir}${rel}`;
}

export type OtaPostPromoteAction = 'RECREATE_SESSION' | 'REFRESH_NOW' | 'DEFER_BANNER';

export interface OtaPostPromoteFacts {
  silent: boolean;
  hasPageError: boolean;
  renderExited: boolean;
  webAttached: boolean;
}

export interface OtaPostPromoteRule {
  silent?: boolean;
  hasPageError?: boolean;
  renderExited?: boolean;
  webAttached?: boolean;
  action: OtaPostPromoteAction;
}

export const OTA_POST_PROMOTE_RULES: readonly OtaPostPromoteRule[] = [
  { hasPageError: true, action: 'RECREATE_SESSION' },
  { renderExited: true, action: 'RECREATE_SESSION' },
  { silent: true, action: 'DEFER_BANNER' },
  { webAttached: true, action: 'REFRESH_NOW' },
  { action: 'DEFER_BANNER' },
];

function matchFirstRule<R extends { action: A }, A>(
  rules: readonly R[],
  fallback: A,
  predicate: (rule: R) => boolean,
): A {
  for (let i = 0; i < rules.length; i += 1) {
    const rule = rules[i];
    if (predicate(rule)) {
      return rule.action;
    }
  }
  return fallback;
}

export function decideOtaPostPromoteAction(
  facts: OtaPostPromoteFacts,
  rules: readonly OtaPostPromoteRule[] = OTA_POST_PROMOTE_RULES,
): OtaPostPromoteAction {
  return matchFirstRule(rules, 'DEFER_BANNER', (rule) =>
    (rule.hasPageError === undefined || rule.hasPageError === facts.hasPageError) &&
    (rule.renderExited === undefined || rule.renderExited === facts.renderExited) &&
    (rule.silent === undefined || rule.silent === facts.silent) &&
    (rule.webAttached === undefined || rule.webAttached === facts.webAttached),
  );
}

export type PageBeginLoadingAction = 'SHOW_LOADING' | 'HIDE_LOADING';

export interface PageBeginLoadingFacts {
  hasPageError: boolean;
  hasRenderedOnce: boolean;
}

export interface PageBeginLoadingRule {
  hasPageError?: boolean;
  hasRenderedOnce?: boolean;
  action: PageBeginLoadingAction;
}

export const PAGE_BEGIN_LOADING_RULES: readonly PageBeginLoadingRule[] = [
  { hasPageError: true, action: 'HIDE_LOADING' },
  { hasRenderedOnce: false, action: 'SHOW_LOADING' },
  { action: 'HIDE_LOADING' },
];

export function decidePageBeginLoadingOverlay(
  facts: PageBeginLoadingFacts,
  rules: readonly PageBeginLoadingRule[] = PAGE_BEGIN_LOADING_RULES,
): PageBeginLoadingAction {
  return matchFirstRule(rules, 'HIDE_LOADING', (rule) =>
    (rule.hasPageError === undefined || rule.hasPageError === facts.hasPageError) &&
    (rule.hasRenderedOnce === undefined || rule.hasRenderedOnce === facts.hasRenderedOnce),
  );
}

export type NetworkNotifyAction = 'NOTIFY' | 'SKIP';

export interface NetworkNotifyFacts {
  sinceStartMs: number;
  minBootQuietMs: number;
  isNetLost: boolean;
  signatureKnown: boolean;
  signatureChanged: boolean;
}

export interface NetworkNotifyRule {
  withinBootQuiet?: boolean;
  isNetLost?: boolean;
  signatureKnown?: boolean;
  signatureChanged?: boolean;
  action: NetworkNotifyAction;
}

export const NETWORK_NOTIFY_RULES: readonly NetworkNotifyRule[] = [
  { withinBootQuiet: true, action: 'SKIP' },
  { isNetLost: true, action: 'NOTIFY' },
  { signatureKnown: true, signatureChanged: false, action: 'SKIP' },
  { action: 'NOTIFY' },
];

export function decideNetworkNotifyAction(
  facts: NetworkNotifyFacts,
  rules: readonly NetworkNotifyRule[] = NETWORK_NOTIFY_RULES,
): NetworkNotifyAction {
  const withinBootQuiet = facts.sinceStartMs < facts.minBootQuietMs;
  return matchFirstRule(rules, 'NOTIFY', (rule) =>
    (rule.withinBootQuiet === undefined || rule.withinBootQuiet === withinBootQuiet) &&
    (rule.isNetLost === undefined || rule.isNetLost === facts.isNetLost) &&
    (rule.signatureKnown === undefined || rule.signatureKnown === facts.signatureKnown) &&
    (rule.signatureChanged === undefined || rule.signatureChanged === facts.signatureChanged),
  );
}
