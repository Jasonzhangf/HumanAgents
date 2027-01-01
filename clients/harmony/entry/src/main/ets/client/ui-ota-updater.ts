import { common } from '@kit.AbilityKit';
import { fileIo as fs } from '@kit.CoreFileKit';
import { http } from '@kit.NetworkKit';
import { util } from '@kit.ArkTS';
import { hilog } from '@kit.PerformanceAnalysisKit';

export interface UiBundleManifest {
  uiVersion?: string;
  apiVersion?: string;
  compatibleApiRange?: string;
  buildId: string;
  bundleAssets: Record<string, { bytes: number }>;
}

export interface UiOtaStatus {
  activeBuildId: string;
  source: 'ota' | 'rawfile';
  nativeHapOtaSupported: boolean;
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

const CORE_ASSETS = ['index.html', 'styles.css', 'ha_ui.wasm'];
const ALL_ASSETS = [...CORE_ASSETS, 'ui-version.json'];
const LOG_TAG = 'HumanAgentUiOta';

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

function removeTreeSync(targetPath: string): void {
  try {
    if (!fs.accessSync(targetPath)) {
      return;
    }
    for (const rel of ALL_ASSETS) {
      const child = `${targetPath}/${rel}`;
      try {
        if (fs.accessSync(child)) {
          fs.unlinkSync(child);
        }
      } catch {
        // Ignore missing/locked child files.
      }
    }
    fs.rmdirSync(targetPath);
  } catch {
    // Ignore cleanup failures for missing/non-empty dirs.
  }
}

function writeTextFileSync(filePath: string, content: string): void {
  const file = fs.openSync(filePath, fs.OpenMode.CREATE | fs.OpenMode.TRUNC | fs.OpenMode.WRITE_ONLY);
  try {
    fs.writeSync(file.fd, content);
  } finally {
    fs.closeSync(file);
  }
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
 * This updater manages atomic, Range-resumable OTA upgrades for the bundled Web/WASM UI
 * under `${filesDir}/ota-ui/current/` with LKG backup (`previous/`) and automatic fallback
 * to the APK/HAP-bundled `rawfile/web/` assets.
 */
export class UiOtaUpdater {
  private readonly context: common.UIAbilityContext;
  private readonly rootDir: string;
  private readonly currentDir: string;
  private readonly previousDir: string;
  private readonly stagingRoot: string;
  private readonly baseBundledFile: string;
  private activeManifest: UiBundleManifest | null = null;
  private lastCheckedAt: number = 0;
  private lastError: string = '';
  private inFlight: boolean = false;
  private relayManifest: UiBundleManifest | null = null;

  constructor(context: common.UIAbilityContext) {
    this.context = context;
    this.rootDir = `${context.filesDir}/ota-ui`;
    this.currentDir = `${this.rootDir}/current`;
    this.previousDir = `${this.rootDir}/previous`;
    this.stagingRoot = `${this.rootDir}/staging`;
    this.baseBundledFile = `${this.rootDir}/base-bundled-build.txt`;
    ensureDirSync(this.rootDir);
    ensureDirSync(this.stagingRoot);
    this.reloadActiveManifest();
  }

  private reloadActiveManifest(): void {
    const bundled = this.readBundledBuildId();
    const recordedBase = (readTextFileSync(this.baseBundledFile) ?? '').trim();
    if (bundled && recordedBase !== bundled) {
      removeTreeSync(this.currentDir);
      this.activeManifest = null;
      try {
        writeTextFileSync(this.baseBundledFile, bundled);
      } catch {
        // Non-fatal: next boot will keep ignoring stale OTA until updated.
      }
      hilog.info(0x0000, LOG_TAG, 'Bundled UI buildId changed; cleared stale OTA cache');
      return;
    }
    const raw = readTextFileSync(`${this.currentDir}/ui-version.json`);
    if (!raw) {
      this.activeManifest = null;
      return;
    }
    try {
      const parsed = JSON.parse(raw) as UiBundleManifest;
      if (parsed && typeof parsed.buildId === 'string' && parsed.buildId.length > 0 && this.isDirComplete(this.currentDir, parsed)) {
        this.activeManifest = parsed;
      } else {
        this.activeManifest = null;
      }
    } catch {
      this.activeManifest = null;
    }
  }

  private isDirComplete(dirPath: string, manifest: UiBundleManifest): boolean {
    for (const rel of CORE_ASSETS) {
      const expected = Number(manifest.bundleAssets?.[rel]?.bytes ?? 0);
      const actual = fileSizeSync(`${dirPath}/${rel}`);
      if (actual <= 0) {
        return false;
      }
      if (expected > 0 && actual !== expected) {
        return false;
      }
    }
    return true;
  }

  readBundledBuildId(): string {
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

  getActiveBuildId(): string {
    return this.activeManifest?.buildId || this.readBundledBuildId();
  }

  getStatus(): UiOtaStatus {
    return {
      activeBuildId: this.getActiveBuildId(),
      source: this.activeManifest ? 'ota' : 'rawfile',
      nativeHapOtaSupported: false,
      lastCheckedAt: this.lastCheckedAt,
      lastError: this.lastError,
    };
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

  private promoteStagingDir(stagingDir: string, manifest: UiBundleManifest): boolean {
    if (!this.isDirComplete(stagingDir, manifest)) {
      this.lastError = 'staging bundle incomplete';
      return false;
    }
    try {
      const nextRaw = JSON.stringify(manifest, null, 2);
      const manifestFile = fs.openSync(`${stagingDir}/ui-version.json`, fs.OpenMode.CREATE | fs.OpenMode.TRUNC | fs.OpenMode.WRITE_ONLY);
      try {
        fs.writeSync(manifestFile.fd, nextRaw);
      } finally {
        fs.closeSync(manifestFile);
      }
      removeTreeSync(this.previousDir);
      if (fs.accessSync(this.currentDir)) {
        fs.renameSync(this.currentDir, this.previousDir);
      }
      fs.renameSync(stagingDir, this.currentDir);
      this.activeManifest = manifest;
      const bundled = this.readBundledBuildId();
      if (bundled) {
        try {
          writeTextFileSync(this.baseBundledFile, bundled);
        } catch {
          // Non-fatal.
        }
      }
      this.lastError = '';
      hilog.info(0x0000, LOG_TAG, 'Promoted Web/WASM UI OTA buildId=%{public}s', manifest.buildId);
      return true;
    } catch (err) {
      this.lastError = String(err);
      hilog.error(0x0000, LOG_TAG, 'Failed to promote OTA bundle: %{public}s', this.lastError);
      try {
        if (!fs.accessSync(this.currentDir) && fs.accessSync(this.previousDir)) {
          fs.renameSync(this.previousDir, this.currentDir);
        }
      } catch {
        // Rawfile fallback remains intact.
      }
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
          if (fs.accessSync(targetPath)) {
            fs.unlinkSync(targetPath);
          }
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
            if (fs.accessSync(targetPath)) {
              fs.unlinkSync(targetPath);
            }
            fs.renameSync(partPath, targetPath);
            return true;
          }
        }
      } catch (err) {
        hilog.warn(0x0000, LOG_TAG, 'UI OTA Range download retry %{public}d failed: %{public}s', attempt + 1, String(err));
      } finally {
        client.destroy();
      }
    }
    return false;
  }

  /**
   * Rolls back a broken OTA UI bundle to the LKG `previous/` bundle (when complete and distinct),
   * or clears `current/` to fall back cleanly to the HAP-bundled `rawfile/web/` assets.
   */
  rollbackToLkgOrRawfile(reason: string): UiOtaRollbackResult {
    const active = this.activeManifest;
    if (!active) {
      return { rolledBack: false, source: 'rawfile', buildId: this.getActiveBuildId() };
    }
    const badBuildId = active.buildId;
    this.lastError = reason;
    removeTreeSync(this.currentDir);
    this.activeManifest = null;
    try {
      const prevRaw = readTextFileSync(`${this.previousDir}/ui-version.json`);
      if (prevRaw) {
        const prevManifest = JSON.parse(prevRaw) as UiBundleManifest;
        if (
          prevManifest &&
          typeof prevManifest.buildId === 'string' &&
          prevManifest.buildId.length > 0 &&
          prevManifest.buildId !== badBuildId &&
          this.isDirComplete(this.previousDir, prevManifest)
        ) {
          fs.renameSync(this.previousDir, this.currentDir);
          this.activeManifest = prevManifest;
          hilog.warn(
            0x0000,
            LOG_TAG,
            'Rolled back UI OTA %{public}s -> LKG %{public}s (%{public}s)',
            badBuildId,
            prevManifest.buildId,
            reason,
          );
          return { rolledBack: true, source: 'ota', buildId: prevManifest.buildId };
        }
      }
    } catch (err) {
      hilog.warn(0x0000, LOG_TAG, 'LKG rollback failed, falling back to rawfile: %{public}s', String(err));
    }
    removeTreeSync(this.previousDir);
    hilog.warn(0x0000, LOG_TAG, 'Cleared broken UI OTA %{public}s, falling back to rawfile (%{public}s)', badBuildId, reason);
    return { rolledBack: true, source: 'rawfile', buildId: this.getActiveBuildId() };
  }

  async checkAndUpdateDirect(baseEndpoint: string): Promise<UiOtaDirectResult> {
    const cleanBase = baseEndpoint.trim().replace(/\/+$/, '');
    if (!cleanBase || this.inFlight) {
      return { updated: false, buildId: this.getActiveBuildId() };
    }
    this.inFlight = true;
    this.lastCheckedAt = Date.now();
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
          this.lastError = `manifest HTTP ${res.responseCode}`;
          return { updated: false, buildId: this.getActiveBuildId(), error: this.lastError };
        }
        manifest = JSON.parse(res.result) as UiBundleManifest;
      } finally {
        client.destroy();
      }
      if (!manifest || !manifest.buildId) {
        this.lastError = 'invalid ui-version.json';
        return { updated: false, buildId: this.getActiveBuildId(), error: this.lastError };
      }
      if (manifest.buildId === this.getActiveBuildId()) {
        this.lastError = '';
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
          this.lastError = `download failed: ${rel}`;
          return { updated: false, buildId: this.getActiveBuildId(), error: this.lastError };
        }
      }
      const promoted = this.promoteStagingDir(stagingDir, manifest);
      return { updated: promoted, buildId: this.getActiveBuildId(), error: promoted ? undefined : this.lastError };
    } catch (err) {
      this.lastError = String(err);
      return { updated: false, buildId: this.getActiveBuildId(), error: this.lastError };
    } finally {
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
        if (fs.accessSync(targetPath)) {
          fs.unlinkSync(targetPath);
        }
        fs.renameSync(partPath, targetPath);
      }
      return true;
    } catch (err) {
      this.lastError = String(err);
      return false;
    }
  }

  commitRelayBundle(buildId: string): boolean {
    const manifest = this.relayManifest;
    if (!manifest || manifest.buildId !== buildId) {
      return false;
    }
    const stagingDir = `${this.stagingRoot}/${manifest.buildId}`;
    for (const rel of CORE_ASSETS) {
      const partPath = `${stagingDir}/${rel}.part`;
      const targetPath = `${stagingDir}/${rel}`;
      if (!fs.accessSync(targetPath) && fs.accessSync(partPath)) {
        try {
          fs.renameSync(partPath, targetPath);
        } catch {
          return false;
        }
      }
    }
    const ok = this.promoteStagingDir(stagingDir, manifest);
    if (ok) {
      this.relayManifest = null;
    }
    return ok;
  }
}
