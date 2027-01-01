import { common } from '@kit.AbilityKit';
import { zlib } from '@kit.BasicServicesKit';
import { cryptoFramework } from '@kit.CryptoArchitectureKit';
import { fileIo as fs } from '@kit.CoreFileKit';
import { http } from '@kit.NetworkKit';
import { util } from '@kit.ArkTS';
import { hilog } from '@kit.PerformanceAnalysisKit';
import {
  DEFAULT_PUBLIC_UI_OTA_MANIFEST_URL,
  MAX_OTA_BOOT_FAILURES,
  PROGRESS_THROTTLE_MS,
  PublicUiOtaManifest,
  SHA256_CHUNK_BYTES,
  decideOtaBootReconcileAction,
  decideOtaRollbackTarget,
  decideOtaStageGateAction,
  decidePublicManifestCheckOutcome,
  isPublicOtaManifestValid,
  resolvePublicZipUrl,
} from './ui-ota-policy';

export interface UiBundleAssetMeta {
  bytes: number;
}

export interface UiBundleManifest {
  uiVersion?: string;
  apiVersion?: string;
  compatibleApiRange?: string;
  buildId: string;
  bundleAssets: Record<string, UiBundleAssetMeta>;
}

export interface UiOtaStatus {
  activeBuildId: string;
  activeVersionName: string;
  bundledBuildId: string;
  source: 'ota' | 'rawfile';
  nativeHapOtaSupported: boolean;
  canRollback: boolean;
  previousBuildId: string;
  manifestUrl: string;
  checking: boolean;
  downloading: boolean;
  downloadedBytes: number;
  totalBytes: number;
  percent: number;
  pendingVerify: boolean;
  lastCheckedAt: number;
  lastError: string;
}

export interface UiOtaDirectResult {
  updated: boolean;
  buildId: string;
  error?: string;
}

export interface UiOtaRollbackResult {
  rolledBack: boolean;
  source: 'ota' | 'rawfile';
  buildId: string;
}

interface OtaPersistentState {
  activeBuildId: string;
  activeVersionName: string;
  previousBuildId: string;
  pendingVerifyBuildId: string;
  pendingVerifyFailures: number;
  manifestUrl: string;
  lastCheckedAt: number;
  lastError: string;
}

interface ErrorWithCode {
  code?: number | string;
  message?: string;
}

interface HttpHeadersRecord {
  'content-length'?: string;
  'Content-Length'?: string;
}

const CORE_ASSETS: string[] = ['index.html', 'styles.css', 'ha_ui.wasm'];
const ALL_ASSETS: string[] = ['index.html', 'styles.css', 'ha_ui.wasm', 'ui-version.json'];
const LOG_TAG = 'HumanAgentUiOta';

function defaultPersistentState(): OtaPersistentState {
  return {
    activeBuildId: '',
    activeVersionName: '',
    previousBuildId: '',
    pendingVerifyBuildId: '',
    pendingVerifyFailures: 0,
    manifestUrl: DEFAULT_PUBLIC_UI_OTA_MANIFEST_URL,
    lastCheckedAt: 0,
    lastError: '',
  };
}

function formatArkError(error: Object): string {
  const errObj = error instanceof Error ? error : null;
  if (errObj !== null && errObj.message.length > 0) {
    return errObj.message;
  }
  const rec = error as ErrorWithCode;
  const hasCode = typeof rec.code === 'number' || typeof rec.code === 'string';
  const codePart = hasCode ? String(rec.code) : '';
  const msgPart = typeof rec.message === 'string' && rec.message.length > 0 ? rec.message : '';
  if (codePart.length > 0 && msgPart.length > 0) {
    return `[${codePart}] ${msgPart}`;
  }
  if (msgPart.length > 0) {
    return msgPart;
  }
  if (codePart.length > 0) {
    return `错误码 ${codePart}`;
  }
  const raw = String(error);
  return raw === '[object Object]' ? (JSON.stringify(error) || '未知错误') : raw;
}

function bytesToHex(bytes: Uint8Array): string {
  const hexChars = '0123456789abcdef';
  let out = '';
  for (let i = 0; i < bytes.length; i += 1) {
    const v = bytes[i];
    out += hexChars[(v >> 4) & 0x0f];
    out += hexChars[v & 0x0f];
  }
  return out;
}

function ensureDirSync(dirPath: string): void {
  try {
    if (!fs.accessSync(dirPath)) {
      fs.mkdirSync(dirPath, true);
    }
  } catch {
    try {
      fs.mkdirSync(dirPath, true);
    } catch {
      // Directory may already exist from a concurrent check.
    }
  }
}

function removeFileIfExists(filePath: string): void {
  try {
    if (fs.accessSync(filePath)) {
      fs.unlinkSync(filePath);
    }
  } catch {
    // Ignore missing/locked files.
  }
}

function removeTreeSync(targetPath: string): void {
  try {
    if (!fs.accessSync(targetPath)) {
      return;
    }
    for (const rel of ALL_ASSETS) {
      removeFileIfExists(`${targetPath}/${rel}`);
      removeFileIfExists(`${targetPath}/${rel}.part`);
    }
    fs.rmdirSync(targetPath);
  } catch {
    // Ignore cleanup failures for missing/non-empty dirs.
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

function readBinaryFileSync(filePath: string): ArrayBuffer | null {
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
      return read === stat.size ? buf : buf.slice(0, read);
    } finally {
      fs.closeSync(file);
    }
  } catch {
    return null;
  }
}

function fileSizeSync(filePath: string): number {
  try {
    if (!fs.accessSync(filePath)) {
      return 0;
    }
    return fs.statSync(filePath).size;
  } catch {
    return 0;
  }
}

function isSafeRelAsset(relPath: string): boolean {
  return ALL_ASSETS.includes(relPath);
}

/**
 * HarmonyOS NEXT restricts in-app native `.hap` self-installation (same as ZTerm HarmonyOS).
 * This updater manages atomic public HTTPS ZIP (+ SHA-256 + zlib.decompressFile),
 * Range-resumable direct daemon fallback, and ZTerm Relay chunked OTA upgrades for the
 * Web/WASM UI under `${filesDir}/ota-ui/current/`, with persistent boot-loop auto-rollback
 * and LKG/rawfile fallback.
 */
export class UiOtaUpdater {
  private readonly context: common.UIAbilityContext;
  private readonly rootDir: string;
  private readonly currentDir: string;
  private readonly previousDir: string;
  private readonly stagingRoot: string;
  private readonly baseBundledFile: string;
  private readonly statePath: string;
  private readonly bundledBuildId: string;
  private cachedPreviousBuildId: string = '';
  private cachedHasValidPreviousDir: boolean = false;
  private state: OtaPersistentState = defaultPersistentState();
  private activeManifest: UiBundleManifest | null = null;
  private checking: boolean = false;
  private downloading: boolean = false;
  private downloadedBytes: number = 0;
  private totalBytes: number = 0;
  private lastProgressNotifyAt: number = 0;
  private inFlight: boolean = false;
  private relayManifest: UiBundleManifest | null = null;

  constructor(context: common.UIAbilityContext) {
    this.context = context;
    this.rootDir = `${context.filesDir}/ota-ui`;
    this.currentDir = `${this.rootDir}/current`;
    this.previousDir = `${this.rootDir}/previous`;
    this.stagingRoot = `${this.rootDir}/staging`;
    this.baseBundledFile = `${this.rootDir}/base-bundled-build.txt`;
    this.statePath = `${this.rootDir}/ota-state.json`;
    ensureDirSync(this.rootDir);
    ensureDirSync(this.stagingRoot);
    this.bundledBuildId = this.readBundledBuildId();
    this.state = this.loadState();
    this.reconcileOnBoot();
    this.refreshPreviousCache();
  }

  private loadState(): OtaPersistentState {
    const raw = readTextFileSync(this.statePath);
    if (!raw) {
      return defaultPersistentState();
    }
    try {
      const parsed = JSON.parse(raw) as Partial<OtaPersistentState>;
      const next = defaultPersistentState();
      if (typeof parsed.activeBuildId === 'string') {
        next.activeBuildId = parsed.activeBuildId;
      }
      if (typeof parsed.activeVersionName === 'string') {
        next.activeVersionName = parsed.activeVersionName;
      }
      if (typeof parsed.previousBuildId === 'string') {
        next.previousBuildId = parsed.previousBuildId;
      }
      if (typeof parsed.pendingVerifyBuildId === 'string') {
        next.pendingVerifyBuildId = parsed.pendingVerifyBuildId;
      }
      if (typeof parsed.pendingVerifyFailures === 'number' && Number.isFinite(parsed.pendingVerifyFailures)) {
        next.pendingVerifyFailures = Math.max(0, Math.floor(parsed.pendingVerifyFailures));
      }
      if (typeof parsed.manifestUrl === 'string') {
        const trimmed = parsed.manifestUrl.trim();
        if (trimmed.startsWith('https://') || trimmed.startsWith('http://')) {
          next.manifestUrl = trimmed;
        }
      }
      if (typeof parsed.lastCheckedAt === 'number' && Number.isFinite(parsed.lastCheckedAt)) {
        next.lastCheckedAt = parsed.lastCheckedAt;
      }
      if (typeof parsed.lastError === 'string') {
        next.lastError = parsed.lastError;
      }
      return next;
    } catch {
      return defaultPersistentState();
    }
  }

  private saveState(): void {
    try {
      ensureDirSync(this.rootDir);
      writeTextFileAtomicSync(this.statePath, JSON.stringify(this.state));
    } catch (err) {
      hilog.warn(0x0000, LOG_TAG, 'saveState failed: %{public}s', formatArkError(err as Object));
    }
  }

  private readManifestFromDir(dirPath: string): UiBundleManifest | null {
    const raw = readTextFileSync(`${dirPath}/ui-version.json`);
    if (!raw) {
      return null;
    }
    try {
      const parsed = JSON.parse(raw) as UiBundleManifest;
      if (parsed && typeof parsed.buildId === 'string' && parsed.buildId.length > 0 && this.isDirComplete(dirPath, parsed)) {
        return parsed;
      }
      return null;
    } catch {
      return null;
    }
  }

  private reconcileOnBoot(): void {
    const bundled = this.bundledBuildId;
    const recordedBase = (readTextFileSync(this.baseBundledFile) ?? '').trim();
    const bundledChanged = Boolean(bundled && recordedBase !== bundled);
    const activeManifest = this.readManifestFromDir(this.currentDir);
    const hasActiveDir = this.dirExists(this.currentDir) || this.state.activeBuildId.length > 0;
    const activeDirComplete = activeManifest !== null;
    const pendingVerifyMatches =
      activeManifest !== null &&
      this.state.pendingVerifyBuildId.length > 0 &&
      this.state.pendingVerifyBuildId === activeManifest.buildId;

    const action = decideOtaBootReconcileAction({
      bundledChanged,
      hasActiveDir,
      activeDirComplete,
      pendingVerifyMatches,
      pendingVerifyFailures: this.state.pendingVerifyFailures,
      maxBootFailures: MAX_OTA_BOOT_FAILURES,
    });

    if (action === 'CLEAR_BUNDLED_SUPERSEDED') {
      removeTreeSync(this.currentDir);
      this.activeManifest = null;
      this.state.activeBuildId = '';
      this.state.activeVersionName = '';
      this.state.pendingVerifyBuildId = '';
      this.state.pendingVerifyFailures = 0;
      if (bundled) {
        try {
          writeTextFileAtomicSync(this.baseBundledFile, bundled);
        } catch {
          // Non-fatal.
        }
      }
      this.saveState();
      hilog.info(0x0000, LOG_TAG, 'Bundled UI buildId changed; cleared stale OTA cache');
      return;
    }

    if (action === 'CLEAR_MISSING_ACTIVE_DIR') {
      removeTreeSync(this.currentDir);
      this.activeManifest = null;
      this.state.activeBuildId = '';
      this.state.activeVersionName = '';
      this.state.pendingVerifyBuildId = '';
      this.state.pendingVerifyFailures = 0;
      this.saveState();
      return;
    }

    this.activeManifest = activeManifest;
    if (activeManifest !== null) {
      this.state.activeBuildId = activeManifest.buildId;
    }

    if (action === 'ROLLBACK_BOOT_LOOP') {
      this.state.pendingVerifyFailures += 1;
      hilog.warn(
        0x0000,
        LOG_TAG,
        'Rolling back unverified OTA %{public}s after %{public}d boot failures',
        this.state.activeBuildId,
        this.state.pendingVerifyFailures,
      );
      this.rollbackToLkgOrRawfile('检测到启动异常，已自动回滚到上一版本');
      return;
    }

    if (action === 'RECORD_BOOT_ATTEMPT') {
      this.state.pendingVerifyFailures += 1;
      this.saveState();
      return;
    }
  }

  private dirExists(dirPath: string): boolean {
    try {
      return fs.accessSync(dirPath);
    } catch {
      return false;
    }
  }

  private isDirComplete(dirPath: string, manifest: UiBundleManifest): boolean {
    for (const rel of CORE_ASSETS) {
      const full = `${dirPath}/${rel}`;
      const size = fileSizeSync(full);
      if (size <= 0) {
        return false;
      }
      const expected = Number(manifest.bundleAssets?.[rel]?.bytes ?? 0);
      if (expected > 0 && size !== expected) {
        return false;
      }
    }
    return true;
  }

  private readBundledBuildId(): string {
    try {
      const bytes = this.context.resourceManager.getRawFileContentSync('web/ui-version.json');
      const decoder = util.TextDecoder.create('utf-8');
      const raw = decoder.decodeToString(bytes);
      const parsed = JSON.parse(raw) as Partial<UiBundleManifest>;
      return typeof parsed.buildId === 'string' ? parsed.buildId : '';
    } catch {
      return '';
    }
  }

  private refreshPreviousCache(): void {
    const prevManifest = this.readManifestFromDir(this.previousDir);
    if (prevManifest !== null && prevManifest.buildId !== this.activeManifest?.buildId) {
      this.cachedPreviousBuildId = prevManifest.buildId;
      this.cachedHasValidPreviousDir = true;
    } else {
      this.cachedPreviousBuildId = '';
      this.cachedHasValidPreviousDir = false;
    }
  }

  getActiveBuildId(): string {
    return this.activeManifest?.buildId || this.bundledBuildId;
  }

  private computeCanRollback(): boolean {
    return decideOtaRollbackTarget({
      hasActiveOta: this.activeManifest !== null,
      hasValidPreviousDir: this.cachedHasValidPreviousDir,
      hasBundledFallback: this.bundledBuildId.length > 0,
    }).canRollback;
  }

  getStatus(): UiOtaStatus {
    const percent = this.totalBytes > 0
      ? Math.min(100, Math.round((this.downloadedBytes * 100) / this.totalBytes))
      : 0;
    return {
      activeBuildId: this.getActiveBuildId(),
      activeVersionName: this.state.activeVersionName,
      bundledBuildId: this.bundledBuildId,
      source: this.activeManifest ? 'ota' : 'rawfile',
      nativeHapOtaSupported: false,
      canRollback: this.computeCanRollback(),
      previousBuildId: this.cachedPreviousBuildId || this.state.previousBuildId,
      manifestUrl: this.state.manifestUrl,
      checking: this.checking,
      downloading: this.downloading,
      downloadedBytes: this.downloadedBytes,
      totalBytes: this.totalBytes,
      percent,
      pendingVerify:
        this.activeManifest !== null &&
        this.state.pendingVerifyBuildId.length > 0 &&
        this.state.pendingVerifyBuildId === this.activeManifest.buildId,
      lastCheckedAt: this.state.lastCheckedAt,
      lastError: this.state.lastError,
    };
  }

  confirmBootHealthy(): boolean {
    if (this.state.pendingVerifyBuildId.length === 0 && this.state.pendingVerifyFailures === 0) {
      return false;
    }
    this.state.pendingVerifyBuildId = '';
    this.state.pendingVerifyFailures = 0;
    this.saveState();
    hilog.info(0x0000, LOG_TAG, 'Confirmed UI OTA boot healthy: %{public}s', this.getActiveBuildId());
    return true;
  }

  /**
   * Resolves a local UI asset from the active OTA directory first.
   * Returns `null` when unavailable or incomplete so callers fall back cleanly to `rawfile/web/`.
   */
  resolveActiveOtaFile(relPath: string): ArrayBuffer | null {
    if (!this.activeManifest || relPath.includes('..')) {
      return null;
    }
    const clean = relPath.replace(/^\/+/, '');
    if (!isSafeRelAsset(clean)) {
      return null;
    }
    const data = readBinaryFileSync(`${this.currentDir}/${clean}`);
    if (!data) {
      return null;
    }
    const expected = Number(this.activeManifest.bundleAssets?.[clean]?.bytes ?? 0);
    if (expected > 0 && data.byteLength !== expected) {
      hilog.warn(0x0000, LOG_TAG, 'OTA asset size mismatch for %{public}s, falling back to rawfile', clean);
      return null;
    }
    return data;
  }

  private promoteStagingDir(stagingDir: string, manifest: UiBundleManifest, versionName: string): boolean {
    if (!this.isDirComplete(stagingDir, manifest)) {
      this.state.lastError = 'staging bundle incomplete';
      this.saveState();
      return false;
    }
    try {
      const prevBuildId = this.activeManifest?.buildId ?? '';
      writeTextFileAtomicSync(`${stagingDir}/ui-version.json`, JSON.stringify(manifest, null, 2));
      removeTreeSync(this.previousDir);
      if (this.dirExists(this.currentDir)) {
        fs.renameSync(this.currentDir, this.previousDir);
      }
      fs.renameSync(stagingDir, this.currentDir);
      this.activeManifest = manifest;
      this.state.previousBuildId = prevBuildId;
      this.state.activeBuildId = manifest.buildId;
      this.state.activeVersionName = versionName;
      this.state.pendingVerifyBuildId = manifest.buildId;
      this.state.pendingVerifyFailures = 0;
      const bundled = this.bundledBuildId;
      if (bundled) {
        try {
          writeTextFileAtomicSync(this.baseBundledFile, bundled);
        } catch {
          // Non-fatal.
        }
      }
      this.state.lastError = '';
      this.refreshPreviousCache();
      this.saveState();
      hilog.info(0x0000, LOG_TAG, 'Promoted Web/WASM UI OTA buildId=%{public}s', manifest.buildId);
      return true;
    } catch (err) {
      this.state.lastError = formatArkError(err as Object);
      hilog.error(0x0000, LOG_TAG, 'Failed to promote OTA bundle: %{public}s', this.state.lastError);
      try {
        if (!this.dirExists(this.currentDir) && this.dirExists(this.previousDir)) {
          fs.renameSync(this.previousDir, this.currentDir);
        }
      } catch {
        // Rawfile fallback remains intact.
      }
      this.refreshPreviousCache();
      this.saveState();
      return false;
    }
  }

  private async downloadAssetWithRangeResume(
    assetUrl: string,
    targetPath: string,
    expectedBytes: number,
  ): Promise<boolean> {
    const partPath = `${targetPath}.part`;
    for (let attempt = 0; attempt < 4; attempt += 1) {
      const existingBytes = fileSizeSync(partPath);
      if (expectedBytes > 0 && existingBytes === expectedBytes) {
        try {
          removeFileIfExists(targetPath);
          fs.renameSync(partPath, targetPath);
          return true;
        } catch {
          return false;
        }
      }
      const client = http.createHttp();
      try {
        const headers: Record<string, string> = {};
        if (existingBytes > 0) {
          headers['Range'] = `bytes=${existingBytes}-`;
        }
        const res = await client.request(assetUrl, {
          method: http.RequestMethod.GET,
          header: headers,
          connectTimeout: 8000,
          readTimeout: 25000,
          expectDataType: http.HttpDataType.ARRAY_BUFFER,
        });
        if (res.responseCode === 200 || res.responseCode === 206) {
          const buf = res.result as ArrayBuffer;
          const isAppend = res.responseCode === 206 && existingBytes > 0;
          const openFlags = isAppend
            ? (fs.OpenMode.CREATE | fs.OpenMode.APPEND | fs.OpenMode.WRITE_ONLY)
            : (fs.OpenMode.CREATE | fs.OpenMode.TRUNC | fs.OpenMode.WRITE_ONLY);
          const file = fs.openSync(partPath, openFlags);
          try {
            fs.writeSync(file.fd, buf);
          } finally {
            fs.closeSync(file);
          }
          const finalBytes = fileSizeSync(partPath);
          if (expectedBytes <= 0 || finalBytes === expectedBytes) {
            removeFileIfExists(targetPath);
            fs.renameSync(partPath, targetPath);
            return true;
          }
        }
      } catch (err) {
        hilog.warn(0x0000, LOG_TAG, 'UI OTA Range download retry %{public}d failed: %{public}s', attempt + 1, formatArkError(err as Object));
      } finally {
        client.destroy();
      }
    }
    return false;
  }

  private async computeFileSha256Async(filePath: string): Promise<string> {
    const md = cryptoFramework.createMd('SHA256');
    const file = fs.openSync(filePath, fs.OpenMode.READ_ONLY);
    try {
      const buffer = new ArrayBuffer(SHA256_CHUNK_BYTES);
      let offset = 0;
      let chunks = 0;
      while (true) {
        const readLen = fs.readSync(file.fd, buffer, { offset, length: SHA256_CHUNK_BYTES });
        if (readLen <= 0) {
          break;
        }
        const slice = new Uint8Array(buffer.slice(0, readLen));
        md.updateSync({ data: slice });
        offset += readLen;
        chunks += 1;
        if (chunks % 4 === 0 && typeof setTimeout === 'function') {
          await new Promise<void>((resolve) => {
            setTimeout(resolve, 0);
          });
        }
      }
      const digest = md.digestSync();
      return bytesToHex(digest.data);
    } finally {
      fs.closeSync(file);
    }
  }

  /**
   * Public HTTPS ZIP OTA (independent of Mac Daemon / Tailscale, aligned with ZTerm HarmonyOS).
   */
  async checkAndUpdatePublic(
    manifestUrlOverride?: string,
    onProgress?: (status: UiOtaStatus) => void,
  ): Promise<UiOtaDirectResult> {
    if (this.inFlight) {
      return { updated: false, buildId: this.getActiveBuildId() };
    }
    const manifestUrl = (manifestUrlOverride ?? this.state.manifestUrl).trim() || DEFAULT_PUBLIC_UI_OTA_MANIFEST_URL;
    this.inFlight = true;
    this.checking = true;
    this.downloading = false;
    this.downloadedBytes = 0;
    this.totalBytes = 0;
    this.state.lastCheckedAt = Date.now();
    this.state.lastError = '';
    if (onProgress) {
      onProgress(this.getStatus());
    }

    const tmpZip = `${this.stagingRoot}/download-public.zip.tmp`;
    let stageDir = '';
    try {
      const client = http.createHttp();
      let statusCode = 0;
      let rawText = '';
      try {
        const res = await client.request(`${manifestUrl}?t=${Date.now()}`, {
          method: http.RequestMethod.GET,
          connectTimeout: 10000,
          readTimeout: 15000,
          expectDataType: http.HttpDataType.STRING,
        });
        statusCode = res.responseCode;
        rawText = typeof res.result === 'string' ? res.result : '';
      } finally {
        client.destroy();
      }

      let manifest: PublicUiOtaManifest | null = null;
      if (statusCode >= 200 && statusCode < 300 && rawText.length > 0) {
        try {
          manifest = JSON.parse(rawText) as PublicUiOtaManifest;
        } catch {
          manifest = null;
        }
      }
      const outcome = decidePublicManifestCheckOutcome({
        statusCode,
        manifestValid: isPublicOtaManifestValid(manifest),
        manifestBuildId: manifest?.buildId ?? '',
        activeBuildId: this.getActiveBuildId(),
      });
      if (outcome === 'HTTP_ERROR') {
        this.state.lastError = `公网清单 HTTP ${statusCode}`;
        this.saveState();
        hilog.warn(0x0000, LOG_TAG, 'Public OTA manifest HTTP error: %{public}d (url=%{public}s)', statusCode, manifestUrl);
        return { updated: false, buildId: this.getActiveBuildId(), error: this.state.lastError };
      }
      if (outcome === 'INVALID_MANIFEST' || !manifest) {
        this.state.lastError = '公网更新清单格式无效';
        this.saveState();
        hilog.warn(0x0000, LOG_TAG, 'Public OTA manifest invalid (status=%{public}d, len=%{public}d)', statusCode, rawText.length);
        return { updated: false, buildId: this.getActiveBuildId(), error: this.state.lastError };
      }
      if (outcome === 'UP_TO_DATE') {
        this.state.lastError = '';
        this.saveState();
        hilog.info(0x0000, LOG_TAG, 'Public OTA up to date: %{public}s', manifest.buildId);
        return { updated: false, buildId: manifest.buildId };
      }
      hilog.info(0x0000, LOG_TAG, 'Public OTA available: %{public}s -> %{public}s (size=%{public}d)', this.getActiveBuildId(), manifest.buildId, Number(manifest.size || 0));

      this.checking = false;
      this.downloading = true;
      this.downloadedBytes = 0;
      this.totalBytes = Number(manifest.size) > 0 ? Number(manifest.size) : 0;
      if (onProgress) {
        onProgress(this.getStatus());
      }

      removeFileIfExists(tmpZip);
      stageDir = `${this.stagingRoot}/${manifest.buildId}`;
      removeTreeSync(stageDir);

      const zipUrl = resolvePublicZipUrl(manifestUrl, manifest.zipUrl);
      const dlClient = http.createHttp();
      let outFile: fs.File | null = null;
      let dlStatus = 0;
      try {
        outFile = fs.openSync(tmpZip, fs.OpenMode.READ_WRITE | fs.OpenMode.CREATE | fs.OpenMode.TRUNC);
        const openedFile = outFile;
        dlClient.on('headersReceive', (header: Object) => {
          const rec = header as HttpHeadersRecord;
          const rawLen = rec['content-length'] ?? rec['Content-Length'];
          if (typeof rawLen === 'string') {
            const parsedLen = Number.parseInt(rawLen, 10);
            if (Number.isFinite(parsedLen) && parsedLen > 0) {
              this.totalBytes = parsedLen;
            }
          }
        });
        dlClient.on('dataReceive', (chunk: ArrayBuffer) => {
          fs.writeSync(openedFile.fd, chunk);
          this.downloadedBytes += chunk.byteLength;
          const now = Date.now();
          if (onProgress && now - this.lastProgressNotifyAt >= PROGRESS_THROTTLE_MS) {
            this.lastProgressNotifyAt = now;
            onProgress(this.getStatus());
          }
        });
        dlStatus = await dlClient.requestInStream(zipUrl, {
          method: http.RequestMethod.GET,
          connectTimeout: 20000,
          readTimeout: 60000,
        });
        fs.fsyncSync(openedFile.fd);
        fs.closeSync(openedFile);
        outFile = null;
      } finally {
        if (outFile !== null) {
          try {
            fs.closeSync(outFile);
          } catch {
            // ignore close error on abort
          }
        }
        dlClient.off('headersReceive');
        dlClient.off('dataReceive');
        dlClient.destroy();
      }

      const httpOk = dlStatus >= 200 && dlStatus < 300;
      const actualSha = httpOk ? await this.computeFileSha256Async(tmpZip) : '';
      const shaMatches = httpOk && actualSha === manifest.sha256.trim().toLowerCase();
      let unzippedManifest: UiBundleManifest | null = null;
      if (shaMatches) {
        ensureDirSync(stageDir);
        await zlib.decompressFile(tmpZip, stageDir);
        unzippedManifest = this.readManifestFromDir(stageDir);
      }
      const gateAction = decideOtaStageGateAction({
        statusCode: dlStatus,
        shaMatches,
        bundleComplete: unzippedManifest !== null && unzippedManifest.buildId === manifest.buildId,
      });

      removeFileIfExists(tmpZip);
      if (gateAction === 'HTTP_ERROR') {
        removeTreeSync(stageDir);
        this.state.lastError = `下载更新包失败 (HTTP ${dlStatus})`;
        this.saveState();
        hilog.warn(0x0000, LOG_TAG, 'Public OTA zip download HTTP error: %{public}d', dlStatus);
        return { updated: false, buildId: this.getActiveBuildId(), error: this.state.lastError };
      }
      if (gateAction === 'SHA_MISMATCH') {
        removeTreeSync(stageDir);
        this.state.lastError = '更新包 SHA-256 校验失败';
        this.saveState();
        hilog.warn(0x0000, LOG_TAG, 'Public OTA SHA-256 mismatch: expected=%{public}s actual=%{public}s', manifest.sha256, actualSha);
        return { updated: false, buildId: this.getActiveBuildId(), error: this.state.lastError };
      }
      if (gateAction === 'INCOMPLETE_BUNDLE' || !unzippedManifest) {
        removeTreeSync(stageDir);
        this.state.lastError = '更新包内容不完整';
        this.saveState();
        hilog.warn(0x0000, LOG_TAG, 'Public OTA bundle incomplete for buildId=%{public}s', manifest.buildId);
        return { updated: false, buildId: this.getActiveBuildId(), error: this.state.lastError };
      }

      const promoted = this.promoteStagingDir(stageDir, unzippedManifest, manifest.versionName || '');
      return {
        updated: promoted,
        buildId: this.getActiveBuildId(),
        error: promoted ? undefined : this.state.lastError,
      };
    } catch (err) {
      removeFileIfExists(tmpZip);
      if (stageDir) {
        removeTreeSync(stageDir);
      }
      this.state.lastError = formatArkError(err as Object);
      this.saveState();
      hilog.warn(0x0000, LOG_TAG, 'Public OTA check failed: %{public}s', this.state.lastError);
      return { updated: false, buildId: this.getActiveBuildId(), error: this.state.lastError };
    } finally {
      this.checking = false;
      this.downloading = false;
      this.inFlight = false;
      if (onProgress) {
        onProgress(this.getStatus());
      }
    }
  }

  /**
   * Rolls back a broken or rejected active OTA bundle to the previous complete LKG OTA bundle,
   * or clears OTA completely so ArkWeb falls back to the HAP-bundled `rawfile/web/` assets.
   */
  rollbackToLkgOrRawfile(reason: string): UiOtaRollbackResult {
    const active = this.activeManifest;
    if (!active) {
      return { rolledBack: false, source: 'rawfile', buildId: this.getActiveBuildId() };
    }
    const badBuildId = active.buildId;
    this.state.lastError = reason;
    this.state.pendingVerifyBuildId = '';
    this.state.pendingVerifyFailures = 0;
    removeTreeSync(this.currentDir);
    this.activeManifest = null;
    const prevManifest = this.readManifestFromDir(this.previousDir);
    const bundled = this.bundledBuildId;
    const target = decideOtaRollbackTarget({
      hasActiveOta: true,
      hasValidPreviousDir: prevManifest !== null && prevManifest.buildId !== badBuildId,
      hasBundledFallback: bundled.length > 0,
    });
    if (target.target === 'RESTORE_PREVIOUS' && prevManifest !== null) {
      try {
        fs.renameSync(this.previousDir, this.currentDir);
        this.activeManifest = prevManifest;
        this.state.activeBuildId = prevManifest.buildId;
        this.state.previousBuildId = '';
        this.refreshPreviousCache();
        this.saveState();
        hilog.warn(
          0x0000,
          LOG_TAG,
          'Rolled back UI OTA %{public}s -> LKG %{public}s (%{public}s)',
          badBuildId,
          prevManifest.buildId,
          reason,
        );
        return { rolledBack: true, source: 'ota', buildId: prevManifest.buildId };
      } catch (err) {
        hilog.warn(0x0000, LOG_TAG, 'LKG rollback failed, falling back to rawfile: %{public}s', formatArkError(err as Object));
      }
    }
    removeTreeSync(this.previousDir);
    this.state.activeBuildId = '';
    this.state.activeVersionName = '';
    this.state.previousBuildId = '';
    this.refreshPreviousCache();
    this.saveState();
    hilog.warn(0x0000, LOG_TAG, 'Cleared broken UI OTA %{public}s, falling back to rawfile (%{public}s)', badBuildId, reason);
    return { rolledBack: true, source: 'rawfile', buildId: this.getActiveBuildId() };
  }

  rollbackToPrevious(reason?: string): UiOtaRollbackResult {
    return this.rollbackToLkgOrRawfile(reason ?? '已回滚到上一版本界面');
  }

  async checkAndUpdateDirect(baseEndpoint: string): Promise<UiOtaDirectResult> {
    const cleanBase = baseEndpoint.trim().replace(/\/+$/, '');
    if (!cleanBase || this.inFlight) {
      return { updated: false, buildId: this.getActiveBuildId() };
    }
    this.inFlight = true;
    this.checking = true;
    this.state.lastCheckedAt = Date.now();
    try {
      const client = http.createHttp();
      let manifest: UiBundleManifest | null = null;
      try {
        const res = await client.request(`${cleanBase}/v2/ui-version.json?t=${Date.now()}`, {
          method: http.RequestMethod.GET,
          connectTimeout: 5000,
          readTimeout: 8000,
          expectDataType: http.HttpDataType.STRING,
        });
        if (res.responseCode !== 200 || typeof res.result !== 'string') {
          this.state.lastError = `manifest HTTP ${res.responseCode}`;
          this.saveState();
          hilog.warn(0x0000, LOG_TAG, 'Direct OTA manifest HTTP error: %{public}d (base=%{public}s)', res.responseCode, cleanBase);
          return { updated: false, buildId: this.getActiveBuildId(), error: this.state.lastError };
        }
        manifest = JSON.parse(res.result) as UiBundleManifest;
      } finally {
        client.destroy();
      }
      if (!manifest || !manifest.buildId) {
        this.state.lastError = 'invalid ui-version.json';
        this.saveState();
        return { updated: false, buildId: this.getActiveBuildId(), error: this.state.lastError };
      }
      if (manifest.buildId === this.getActiveBuildId()) {
        this.state.lastError = '';
        this.saveState();
        return { updated: false, buildId: manifest.buildId };
      }
      const stagingDir = `${this.stagingRoot}/${manifest.buildId}`;
      ensureDirSync(stagingDir);
      for (const rel of CORE_ASSETS) {
        const expected = Number(manifest.bundleAssets?.[rel]?.bytes ?? 0);
        const ok = await this.downloadAssetWithRangeResume(
          `${cleanBase}/v2/${rel}?b=${encodeURIComponent(manifest.buildId)}`,
          `${stagingDir}/${rel}`,
          expected,
        );
        if (!ok) {
          this.state.lastError = `download failed: ${rel}`;
          this.saveState();
          return { updated: false, buildId: this.getActiveBuildId(), error: this.state.lastError };
        }
      }
      const promoted = this.promoteStagingDir(stagingDir, manifest, manifest.uiVersion || '');
      return { updated: promoted, buildId: this.getActiveBuildId(), error: promoted ? undefined : this.state.lastError };
    } catch (err) {
      this.state.lastError = formatArkError(err as Object);
      this.saveState();
      hilog.warn(0x0000, LOG_TAG, 'Direct OTA check failed: %{public}s', this.state.lastError);
      return { updated: false, buildId: this.getActiveBuildId(), error: this.state.lastError };
    } finally {
      this.checking = false;
      this.inFlight = false;
    }
  }

  // Relay-tunneled UI bundle OTA entrypoints (driven by ZTermRelayClient.downloadResumable).
  beginRelayBundle(manifestJson: string): boolean {
    try {
      const manifest = JSON.parse(manifestJson) as UiBundleManifest;
      if (!manifest || !manifest.buildId) {
        return false;
      }
      this.relayManifest = manifest;
      const stagingDir = `${this.stagingRoot}/${manifest.buildId}`;
      ensureDirSync(stagingDir);
      return true;
    } catch {
      return false;
    }
  }

  appendRelayChunk(fileName: string, offset: number, base64Data: string): boolean {
    const manifest = this.relayManifest;
    if (!manifest || !isSafeRelAsset(fileName) || !base64Data) {
      return false;
    }
    try {
      const helper = new util.Base64Helper();
      const bytes = helper.decodeSync(base64Data);
      const targetPath = `${this.stagingRoot}/${manifest.buildId}/${fileName}`;
      const partPath = `${targetPath}.part`;
      const safeOffset = Math.max(0, Number(offset || 0));
      const openFlags = safeOffset === 0
        ? (fs.OpenMode.CREATE | fs.OpenMode.TRUNC | fs.OpenMode.WRITE_ONLY)
        : (fs.OpenMode.CREATE | fs.OpenMode.WRITE_ONLY);
      const file = fs.openSync(partPath, openFlags);
      try {
        fs.writeSync(file.fd, bytes.buffer, { offset: safeOffset, length: bytes.byteLength });
      } finally {
        fs.closeSync(file);
      }
      const expected = Number(manifest.bundleAssets?.[fileName]?.bytes ?? 0);
      if (expected > 0 && fileSizeSync(partPath) === expected) {
        removeFileIfExists(targetPath);
        fs.renameSync(partPath, targetPath);
      }
      return true;
    } catch (err) {
      this.state.lastError = formatArkError(err as Object);
      hilog.warn(0x0000, LOG_TAG, 'appendRelayChunk failed: %{public}s', this.state.lastError);
      return false;
    }
  }

  commitRelayBundle(buildId: string): boolean {
    const manifest = this.relayManifest;
    if (!manifest || manifest.buildId !== buildId) {
      return false;
    }
    const stagingDir = `${this.stagingRoot}/${buildId}`;
    const ok = this.promoteStagingDir(stagingDir, manifest, manifest.uiVersion || '');
    if (ok) {
      this.relayManifest = null;
    }
    return ok;
  }
}
