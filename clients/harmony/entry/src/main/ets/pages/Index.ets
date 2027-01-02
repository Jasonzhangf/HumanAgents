import { common } from '@kit.AbilityKit';
import { uniformTypeDescriptor } from '@kit.ArkData';
import { url } from '@kit.ArkTS';
import { webview } from '@kit.ArkWeb';
import { connection, http } from '@kit.NetworkKit';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { bootstrapScriptForOrigin } from '../client/bootstrap';
import { EndpointPickerBridge, SessionCacheBridgeHandlers, pickerProxyPermission } from '../client/bridge';
import { SessionCacheStore } from '../client/session-cache';
import { ApplySessionPageInput, CachedSidebarSummaries } from '../client/session-cache-policy';
import {
  DEFAULT_PRESET_ENDPOINTS,
  extractCandidateEndpointsFromMeta,
  mergeCandidateEndpoints,
  normalizeEndpoint,
} from '../client/endpoint';
import { EndpointStore, RelayConfig } from '../client/endpoint-store';
import {
  CeoFloatingSnapshot,
  createIdleCeoFloatingSnapshot,
  parseCeoFloatingSnapshot,
} from '../client/floating-state';
import { GlobalFloatingController } from '../client/global-float';
import { inboundQueue, ingestDropEvent } from '../client/inbound-reader';
import { UiOtaRollbackResult, UiOtaStatus, UiOtaUpdater } from '../client/ui-ota-updater';
import {
  DEFAULT_PUBLIC_UI_OTA_MANIFEST_URL,
  FOREGROUND_OTA_CHECK_COOLDOWN_MS,
  LAUNCH_OTA_CHECK_DELAY_MS,
  decideNetworkNotifyAction,
  decideOtaAutoCheckAction,
  decideOtaPostPromoteAction,
  decidePageBeginLoadingOverlay,
} from '../client/ui-ota-policy';
import {
  evaluateWebViewRecovery,
  RecoveryAction,
  RENDER_READY_PROBE_SCRIPT,
  WebViewRecoveryFacts,
} from '../client/webview-recovery';

// ArkWeb gives resource:// documents an opaque origin, so module scripts and WASM cannot load.
// Serve bundled OfflineUI assets under one local virtual origin so UI opens instantaneously offline.
const APP_ORIGIN = 'http://humanagent.localhost/';
const LOCAL_ORIGIN_RULE = 'http://humanagent.localhost';
const NATIVE_FOREGROUND_RESUME_SCRIPT =
  'window.__HA_NATIVE_LIFECYCLE__ && window.__HA_NATIVE_LIFECYCLE__.notifyForegroundResume && window.__HA_NATIVE_LIFECYCLE__.notifyForegroundResume()';
const NATIVE_NETWORK_CHANGE_SCRIPT =
  'window.__HA_NATIVE_LIFECYCLE__ && window.__HA_NATIVE_LIFECYCLE__.notifyNetworkChange && window.__HA_NATIVE_LIFECYCLE__.notifyNetworkChange()';

const CONTENT_TYPES: Record<string, string> = {
  'html': 'text/html',
  'js': 'text/javascript',
  'css': 'text/css',
  'wasm': 'application/wasm',
  'json': 'application/json',
  'svg': 'image/svg+xml',
  'png': 'image/png',
  'jpg': 'image/jpeg',
  'jpeg': 'image/jpeg',
  'webp': 'image/webp',
};

const ALLOWED_DROP_TYPES: uniformTypeDescriptor.UniformDataType[] = [
  uniformTypeDescriptor.UniformDataType.IMAGE,
  uniformTypeDescriptor.UniformDataType.FILE,
  uniformTypeDescriptor.UniformDataType.MEDIA,
  uniformTypeDescriptor.UniformDataType.TEXT,
  uniformTypeDescriptor.UniformDataType.ARCHIVE,
  uniformTypeDescriptor.UniformDataType.PDF,
  uniformTypeDescriptor.UniformDataType.PLAIN_TEXT,
  uniformTypeDescriptor.UniformDataType.HYPERLINK,
];

interface MetaOkResponse {
  ok?: boolean;
}

interface OtaReadyBannerPayload {
  buildId: string;
  versionName: string;
}

class NetworkBridge {
  private netCon: connection.NetConnection | null = null;
  private runJs: ((script: string) => void) | null = null;
  private debounceTimer: number = -1;
  private startedAt: number = 0;
  private lastNetworkSig: string = '';

  private readCurrentSignature(): string {
    try {
      const net = connection.getDefaultNetSync();
      if (!net || net.netId <= 0) {
        return '';
      }
      const caps = connection.getNetCapabilitiesSync(net);
      const props = connection.getConnectionPropertiesSync(net);
      const bearerParts: string[] = [];
      if (caps.bearerTypes) {
        for (let i = 0; i < caps.bearerTypes.length; i += 1) {
          bearerParts.push(String(caps.bearerTypes[i]));
        }
        bearerParts.sort();
      }
      const addrParts: string[] = [];
      if (props.linkAddresses) {
        for (let i = 0; i < props.linkAddresses.length; i += 1) {
          const item = props.linkAddresses[i];
          if (item && item.address && item.address.address) {
            addrParts.push(`${item.address.address}/${item.prefixLength}`);
          }
        }
        addrParts.sort();
      }
      return `${net.netId}|${bearerParts.join(',')}|${addrParts.join(',')}`;
    } catch {
      return '';
    }
  }

  start(runJs: (script: string) => void): void {
    this.runJs = runJs;
    if (this.netCon !== null) {
      return;
    }
    try {
      const con = connection.createNetConnection();
      this.netCon = con;
      this.startedAt = Date.now();
      this.lastNetworkSig = this.readCurrentSignature();
      const onChange = (): void => this.scheduleNotify(false);
      const onLost = (): void => {
        this.lastNetworkSig = '';
        this.scheduleNotify(true);
      };
      con.on('netAvailable', onChange);
      con.on('netCapabilitiesChange', onChange);
      con.on('netConnectionPropertiesChange', onChange);
      con.on('netLost', onLost);
      con.register((error) => {
        if (error) {
          hilog.warn(0x0000, 'HumanAgent', 'Cannot register Harmony net listener: %{public}s', error.message ?? String(error.code));
        }
      });
    } catch (error) {
      hilog.warn(0x0000, 'HumanAgent', 'Cannot create Harmony net connection: %{public}s', String(error));
    }
  }

  private scheduleNotify(isNetLost: boolean): void {
    const nextSig = isNetLost ? '' : this.readCurrentSignature();
    const decision = decideNetworkNotifyAction({
      sinceStartMs: Date.now() - this.startedAt,
      minBootQuietMs: 1200,
      isNetLost,
      signatureKnown: nextSig.length > 0,
      signatureChanged: nextSig !== this.lastNetworkSig,
    });
    if (nextSig.length > 0) {
      this.lastNetworkSig = nextSig;
    }
    if (decision === 'SKIP') {
      return;
    }
    if (this.debounceTimer !== -1) {
      clearTimeout(this.debounceTimer);
    }
    this.debounceTimer = setTimeout(() => {
      this.debounceTimer = -1;
      this.runJs?.(NATIVE_NETWORK_CHANGE_SCRIPT);
    }, 600);
  }

  dispose(): void {
    if (this.debounceTimer !== -1) {
      clearTimeout(this.debounceTimer);
      this.debounceTimer = -1;
    }
    const con = this.netCon;
    this.netCon = null;
    this.runJs = null;
    this.lastNetworkSig = '';
    if (con) {
      con.unregister((_error) => {});
    }
  }
}

class WebSession {
  readonly id: number;
  readonly endpoint: string;
  readonly origin: string;
  readonly script: string;
  readonly permission: string;
  readonly bridge: EndpointPickerBridge;
  readonly controller: webview.WebviewController = new webview.WebviewController();
  attached: boolean = false;
  pageLoaded: boolean = false;
  hasRenderedOnce: boolean = false;
  renderExited: boolean = false;

  constructor(
    id: number,
    endpoints: string[],
    bridge: EndpointPickerBridge,
    autoFloatOnExit: boolean,
    autoCheckUiOta: boolean,
    relayConfig: RelayConfig | null,
  ) {
    this.id = id;
    this.endpoint = endpoints[0] ?? '';
    this.origin = LOCAL_ORIGIN_RULE;
    this.script = bootstrapScriptForOrigin(this.endpoint, this.origin, endpoints, {
      autoFloatOnExit,
      autoCheckUiOta,
      offlineOrigin: true,
      ztermRelay: relayConfig,
    });
    this.permission = pickerProxyPermission('http', 'humanagent.localhost', '');
    this.bridge = bridge;
  }
}

@Entry
@Component
struct Index {
  private context?: common.UIAbilityContext;
  private store?: EndpointStore;
  private sessionCache?: SessionCacheStore;
  private uiOtaUpdater?: UiOtaUpdater;
  private nextSessionId: number = 0;
  private floatingController?: GlobalFloatingController;
  private latestFloatingSnapshot: CeoFloatingSnapshot = createIdleCeoFloatingSnapshot('');
  private network: NetworkBridge = new NetworkBridge();
  private lastResumeNotifiedAt: number = 0;
  private inboundReadyHandler: () => void = () => {
    this.flushInboundToWeb();
  };
  private appForegroundHandler: () => void = () => {
    this.isForeground = true;
    if (this.floatingController?.isRunning()) {
      void this.floatingController.stop();
    }
    this.notifyForegroundResume();
  };
  private appBackgroundHandler: () => void = () => {
    this.isForeground = false;
    if (this.autoFloatEnabled && !this.floatingController?.isRunning()) {
      void this.floatingController?.start().then((res) => {
        if (!res.started && res.reason) {
          this.showDropNotice(res.reason);
        }
      });
    }
  };
  private dropNoticeTimer: number = -1;
  private bootWatchTimer: number = -1;
  private autoOtaLaunchTimer: number = -1;
  private disposed: boolean = false;
  private lastConsoleError: string = '';
  private isForeground: boolean = true;
  private pendingRecreate: boolean = false;
  private autoRecreateCount: number = 0;
  private renderProbeAttempt: number = 0;
  private autoCheckUiOta: boolean = true;
  private lastAutoOtaCheckAt: number = 0;

  @State private sessions: WebSession[] = [];
  @State private endpoints: string[] = [];
  @State private pickerVisible: boolean = false;
  @State private addressInput: string = '';
  @State private pickerError: string = '';
  @State private pageError: string = '';
  @State private loading: boolean = true;
  @State private saving: boolean = false;
  @State private otaChecking: boolean = false;
  @State private dragActive: boolean = false;
  @State private dropNotice: string = '';
  @State private autoFloatEnabled: boolean = false;

  aboutToAppear(): void {
    try {
      this.context = this.getUIContext().getHostContext() as common.UIAbilityContext;
      this.store = new EndpointStore(this.context);
      this.sessionCache = new SessionCacheStore(this.context);
      this.uiOtaUpdater = new UiOtaUpdater(this.context);
      const saved = this.store.load();
      this.autoFloatEnabled = this.store.loadAutoFloatOnExit();
      this.autoCheckUiOta = this.store.loadAutoCheckUiOta();
      const relayConfig = this.store.loadRelayConfig();
      const candidates = mergeCandidateEndpoints(saved, DEFAULT_PRESET_ENDPOINTS);
      this.endpoints = candidates;
      this.addressInput = candidates[0] ?? '';
      this.floatingController = new GlobalFloatingController(
        this.context,
        () => {
          this.openQuickCeoDrawerInWeb();
        },
      );
      this.floatingController.setAutoStart(this.autoFloatEnabled);
      this.context.eventHub.on('ha:inbound-ready', this.inboundReadyHandler);
      this.context.eventHub.on('ha:app-foreground', this.appForegroundHandler);
      this.context.eventHub.on('ha:app-background', this.appBackgroundHandler);
      // Mount bundled OfflineUI immediately on boot (never block UI launch on LAN/Tailscale IP probes).
      this.mount(this.createSession(candidates, relayConfig));
      this.maybeRunAutoUiOtaCheck('launch');
    } catch (error) {
      this.showPickerError(error);
    }
  }

  onPageShow(): void {
    this.isForeground = true;
    this.notifyForegroundResume();
  }

  onPageHide(): void {
    this.isForeground = false;
    const session = this.sessions[0];
    if (session && session.attached) {
      session.controller.onInactive();
    }
  }

  aboutToDisappear(): void {
    this.disposed = true;
    this.network.dispose();
    if (this.dropNoticeTimer >= 0) {
      clearTimeout(this.dropNoticeTimer);
      this.dropNoticeTimer = -1;
    }
    if (this.autoOtaLaunchTimer >= 0) {
      clearTimeout(this.autoOtaLaunchTimer);
      this.autoOtaLaunchTimer = -1;
    }
    this.clearBootWatchdog();
    if (this.context) {
      this.context.eventHub.off('ha:inbound-ready', this.inboundReadyHandler);
      this.context.eventHub.off('ha:app-foreground', this.appForegroundHandler);
      this.context.eventHub.off('ha:app-background', this.appBackgroundHandler);
    }
    if (this.floatingController) {
      this.floatingController.destroy();
      this.floatingController = undefined;
    }
  }

  private isUsingOtaBundle(): boolean {
    return this.uiOtaUpdater?.getStatus().source === 'ota';
  }

  private recreateActiveSession(rollbackOta: boolean, notice?: string): void {
    this.clearBootWatchdog();
    this.pendingRecreate = false;
    this.renderProbeAttempt = 0;
    this.lastConsoleError = '';
    this.pageError = '';
    if (rollbackOta) {
      this.uiOtaUpdater?.rollbackToLkgOrRawfile('render recovery rollback');
    }
    const relayConfig = this.store?.loadRelayConfig() ?? null;
    const next = this.createSession(this.endpoints, relayConfig);
    this.mount(next);
    this.loading = true;
    this.scheduleBootWatchdog(next);
    if (notice) {
      this.showDropNotice(notice);
    }
  }

  private notifyForegroundResume(): void {
    const session = this.sessions[0];
    if (!session) {
      return;
    }
    const now = Date.now();
    if (now - this.lastResumeNotifiedAt < 120) {
      return;
    }
    this.lastResumeNotifiedAt = now;
    const facts: WebViewRecoveryFacts = {
      trigger: 'foreground_resume',
      isForeground: this.isForeground,
      renderExited: session.renderExited,
      pendingRecreate: this.pendingRecreate,
      hasPageError: Boolean(this.pageError),
      usingOtaBundle: this.isUsingOtaBundle(),
      autoRecreateCount: this.autoRecreateCount,
      probeAttempt: this.renderProbeAttempt,
    };
    const action: RecoveryAction = evaluateWebViewRecovery(facts);
    if (action === 'recreate_session') {
      this.recreateActiveSession(false);
      return;
    }
    if (!session.attached) {
      return;
    }
    session.controller.onActive();
    if (session.pageLoaded) {
      session.controller.runJavaScript(NATIVE_FOREGROUND_RESUME_SCRIPT).catch((error: Object) => {
        hilog.warn(0x0000, 'HumanAgent', 'Foreground resume JS failed: %{public}s', String(error));
      });
      this.maybeRunAutoUiOtaCheck('foreground');
    }
  }

  private serveLocalAsset(requestUrl: string): WebResourceResponse | null {
    if (!requestUrl.startsWith(APP_ORIGIN)) {
      return null;
    }
    const withoutOrigin = requestUrl.slice(APP_ORIGIN.length).split(/[?#]/)[0];
    const relPath = withoutOrigin && withoutOrigin !== '/' ? withoutOrigin.replace(/^\/+/, '') : 'index.html';
    if (relPath.includes('..') || !this.context) {
      const errResp = new WebResourceResponse();
      errResp.setResponseCode(404);
      errResp.setReasonMessage('Not Found');
      errResp.setResponseData('');
      return errResp;
    }
    try {
      const otaBytes = this.uiOtaUpdater?.resolveActiveOtaFile(relPath) ?? null;
      const bytesBuffer = otaBytes ?? (() => {
        const raw = this.context!.resourceManager.getRawFileContentSync(`web/${relPath}`);
        return raw.buffer.slice(raw.byteOffset, raw.byteOffset + raw.byteLength);
      })();
      const dot = relPath.lastIndexOf('.');
      const ext = dot >= 0 ? relPath.slice(dot + 1).toLowerCase() : 'html';
      const mime = CONTENT_TYPES[ext] ?? 'application/octet-stream';
      const isTextAsset = ext === 'html' || ext === 'js' || ext === 'css' || ext === 'json' || ext === 'svg';
      const response = new WebResourceResponse();
      response.setResponseCode(200);
      response.setReasonMessage('OK');
      response.setResponseMimeType(mime);
      if (isTextAsset) {
        response.setResponseEncoding('utf-8');
      }
      response.setResponseData(bytesBuffer);
      response.setResponseIsReady(true);
      response.setResponseHeader([
        { headerKey: 'Cache-Control', headerValue: 'no-store' },
        { headerKey: 'Access-Control-Allow-Origin', headerValue: '*' },
      ]);
      return response;
    } catch (error) {
      hilog.warn(0x0000, 'HumanAgent', 'Missing rawfile asset web/%{public}s: %{public}s', relPath, String(error));
      const errResp = new WebResourceResponse();
      errResp.setResponseCode(404);
      errResp.setReasonMessage('Not Found');
      errResp.setResponseData('');
      return errResp;
    }
  }

  onBackPress(): boolean {
    if (this.saving) {
      return true;
    }
    if (this.pickerVisible && this.sessions.length > 0) {
      this.pickerVisible = false;
      return true;
    }
    const session = this.sessions[0];
    if (session) {
      try {
        if (!this.pageError && session.attached && session.controller.accessBackward()) {
          session.controller.backward();
          return true;
        }
      } catch (error) {
        hilog.error(0, 'HumanAgent', 'Web back failed: %{public}s', String(error));
        this.pageError = '无法返回上一页';
      }
    }
    if (this.autoFloatEnabled) {
      if (this.context) {
        void this.floatingController?.start().then((res) => {
          if (!res.started && res.reason) {
            this.showDropNotice(res.reason);
          }
        });
        void this.context.moveAbilityToBackground().catch((error: Object) => {
          hilog.warn(0x0000, 'HumanAgent', 'moveAbilityToBackground failed: %{public}s', String(error));
        });
        return true;
      }
      return false;
    }
    this.floatingController?.setAutoStart(false);
    void this.floatingController?.stop();
    return false;
  }

  private createSession(endpoints: string[], relayConfig: RelayConfig | null): WebSession {
    const id = ++this.nextSessionId;
    const ensureCurrentSession = (): void => {
      if (this.sessions[0]?.id !== id) {
        throw new Error('节点已切换');
      }
    };
    const bridge = new EndpointPickerBridge(
      () => {
        ensureCurrentSession();
        this.openPicker();
      },
      (targetUrl: string) => {
        ensureCurrentSession();
        this.openExternal(targetUrl);
      },
      (baseUrl: string) => {
        ensureCurrentSession();
        const normalized = normalizeEndpoint(baseUrl);
        void this.connect(normalized);
      },
      (payload: Object) => {
        ensureCurrentSession();
        try {
          const nextSnapshot = parseCeoFloatingSnapshot(payload, this.latestFloatingSnapshot);
          this.latestFloatingSnapshot = nextSnapshot;
          setTimeout(() => {
            try {
              this.floatingController?.update(nextSnapshot);
            } catch (err) {
              hilog.warn(0x0000, 'HumanAgent', 'Update float failed: %{public}s', String(err));
            }
          }, 0);
        } catch (err) {
          hilog.warn(0x0000, 'HumanAgent', 'syncCeoFloatingState failed: %{public}s', String(err));
        }
      },
      (enabled: boolean) => {
        ensureCurrentSession();
        try {
          if (enabled) {
            void this.floatingController?.start().then((res) => {
              if (!res.started && res.reason) {
                this.showDropNotice(res.reason);
              }
            });
          } else {
            void this.floatingController?.stop();
          }
        } catch (err) {
          hilog.warn(0x0000, 'HumanAgent', 'toggleGlobalFloatingWindow failed: %{public}s', String(err));
        }
      },
      (): Object | null => {
        ensureCurrentSession();
        try {
          return inboundQueue.takeNext();
        } catch (err) {
          hilog.warn(0x0000, 'HumanAgent', 'takeInboundItem failed: %{public}s', String(err));
          return null;
        }
      },
      (enabled: boolean) => {
        ensureCurrentSession();
        this.applyAutoFloatOnExit(enabled);
      },
      (cfg: Object) => {
        ensureCurrentSession();
        void this.store?.saveRelayConfig(cfg as RelayConfig).catch((error: Object) => {
          hilog.warn(0x0000, 'HumanAgent', 'saveRelayConfig failed: %{public}s', String(error));
        });
      },
      () => {
        ensureCurrentSession();
        void this.store?.clearRelayConfig().catch((error: Object) => {
          hilog.warn(0x0000, 'HumanAgent', 'clearRelayConfig failed: %{public}s', String(error));
        });
      },
      () => {
        ensureCurrentSession();
        void this.runUiBundleOtaCheck(false);
      },
      (manifestJson: string): boolean => {
        ensureCurrentSession();
        return this.uiOtaUpdater?.beginRelayBundle(manifestJson) ?? false;
      },
      (fileName: string, offset: number, base64: string): boolean => {
        ensureCurrentSession();
        return this.uiOtaUpdater?.appendRelayChunk(fileName, offset, base64) ?? false;
      },
      (buildId: string, manual: boolean): boolean => {
        ensureCurrentSession();
        const ok = this.uiOtaUpdater?.commitRelayBundle(buildId) ?? false;
        if (ok) {
          const st = this.buildUiOtaStatus();
          this.pushUiOtaStatusToWeb(st);
          this.handleOtaPromoted(!manual, buildId, st.activeVersionName, '界面 OTA 更新已就绪，正在刷新…');
        }
        return ok;
      },
      (): Object => {
        ensureCurrentSession();
        return this.buildUiOtaStatus();
      },
      (enabled: boolean) => {
        ensureCurrentSession();
        this.applyAutoCheckUiOta(enabled);
      },
      (): boolean => {
        ensureCurrentSession();
        const confirmed = this.uiOtaUpdater?.confirmBootHealthy() ?? false;
        this.pushUiOtaStatusToWeb(this.buildUiOtaStatus());
        return confirmed;
      },
      (): Object => {
        ensureCurrentSession();
        const res: UiOtaRollbackResult = this.uiOtaUpdater?.rollbackToPrevious('已回滚到上一版本界面') ?? {
          rolledBack: false,
          source: 'rawfile',
          buildId: '',
        };
        if (res.rolledBack) {
          this.showDropNotice(res.source === 'ota' ? `已回滚至 ${res.buildId.slice(0, 8)}，正在刷新…` : '已回滚至内置界面，正在刷新…');
          this.recreateActiveSession(false);
        } else {
          this.showDropNotice('当前已是内置界面，无可回滚版本');
        }
        return res;
      },
      () => {
        ensureCurrentSession();
        this.applyPendingUiOta();
      },
      this.buildSessionCacheHandlers(ensureCurrentSession),
    );
    this.latestFloatingSnapshot = createIdleCeoFloatingSnapshot(endpoints[0] ?? '');
    this.floatingController?.update(this.latestFloatingSnapshot);
    return new WebSession(id, endpoints, bridge, this.autoFloatEnabled, this.autoCheckUiOta, relayConfig);
  }

  private buildSessionCacheHandlers(ensureCurrentSession: () => void): SessionCacheBridgeHandlers {
    return {
      getSession: (endpoint: string, agentKey: string, sessionId: string): Object | null => {
        ensureCurrentSession();
        return this.sessionCache?.getSession(endpoint, agentKey, sessionId) ?? null;
      },
      putSession: (payloadJson: string): Object | null => {
        ensureCurrentSession();
        if (!this.sessionCache || !payloadJson) {
          return null;
        }
        try {
          const parsed = JSON.parse(payloadJson) as ApplySessionPageInput;
          return this.sessionCache.putSession(parsed);
        } catch (error) {
          hilog.warn(0x0000, 'HumanAgent', 'putSession JSON parse failed: %{public}s', String(error));
          return null;
        }
      },
      getSummaries: (endpoint: string): Object | null => {
        ensureCurrentSession();
        return this.sessionCache?.getSummaries(endpoint) ?? null;
      },
      putSummaries: (endpoint: string, payloadJson: string): Object | null => {
        ensureCurrentSession();
        if (!this.sessionCache || !payloadJson) {
          return null;
        }
        try {
          const parsed = JSON.parse(payloadJson) as Partial<CachedSidebarSummaries>;
          return this.sessionCache.putSummaries(endpoint, parsed);
        } catch (error) {
          hilog.warn(0x0000, 'HumanAgent', 'putSummaries JSON parse failed: %{public}s', String(error));
          return null;
        }
      },
      evict: (): number => {
        ensureCurrentSession();
        return this.sessionCache?.evictNow() ?? 0;
      },
    };
  }

  private buildUiOtaStatus(): UiOtaStatus {
    const fallbackStatus: UiOtaStatus = {
      activeBuildId: '',
      activeVersionName: '',
      bundledBuildId: '',
      source: 'rawfile',
      nativeHapOtaSupported: false,
      canRollback: false,
      previousBuildId: '',
      manifestUrl: DEFAULT_PUBLIC_UI_OTA_MANIFEST_URL,
      checking: false,
      downloading: false,
      downloadedBytes: 0,
      totalBytes: 0,
      percent: 0,
      pendingVerify: false,
      lastCheckedAt: 0,
      lastError: '',
    };
    return this.uiOtaUpdater?.getStatus() ?? fallbackStatus;
  }

  private applyPendingUiOta(): void {
    const session = this.sessions[0];
    if (this.pageError || session?.renderExited) {
      this.recreateActiveSession(false);
    } else if (session && session.attached) {
      session.controller.refresh();
    }
  }

  private pushUiOtaStatusToWeb(status: UiOtaStatus): void {
    const session = this.sessions[0];
    if (!session || !session.attached || !session.pageLoaded || session.renderExited) {
      return;
    }
    const payload = JSON.stringify(status);
    session.controller.runJavaScript(
      `window.__HA_ON_HARMONY_OTA_STATUS__ && window.__HA_ON_HARMONY_OTA_STATUS__(${payload})`,
    ).catch((_error: Object) => {});
  }

  private pushUiOtaReadyBannerToWeb(buildId: string, versionName: string): void {
    const session = this.sessions[0];
    if (!session || !session.attached || !session.pageLoaded || session.renderExited) {
      return;
    }
    const payloadObj: OtaReadyBannerPayload = { buildId, versionName };
    const payload = JSON.stringify(payloadObj);
    session.controller.runJavaScript(
      `window.__HA_ON_HARMONY_OTA_READY__ && window.__HA_ON_HARMONY_OTA_READY__(${payload})`,
    ).catch((_error: Object) => {});
  }

  private handleOtaPromoted(silent: boolean, buildId: string, versionName: string, noticeLabel: string): void {
    const session = this.sessions[0];
    const action = decideOtaPostPromoteAction({
      silent,
      hasPageError: Boolean(this.pageError),
      renderExited: session?.renderExited ?? false,
      webAttached: session?.attached ?? false,
    });
    if (action === 'RECREATE_SESSION') {
      this.showDropNotice(noticeLabel);
      this.recreateActiveSession(false);
      return;
    }
    if (action === 'REFRESH_NOW') {
      this.showDropNotice(noticeLabel);
      session?.controller.refresh();
      return;
    }
    this.pushUiOtaReadyBannerToWeb(buildId, versionName);
    this.showDropNotice('新版本界面已下载就绪，可随时点击刷新');
  }

  private applyAutoCheckUiOta(enabled: boolean): void {
    this.autoCheckUiOta = enabled;
    void this.store?.saveAutoCheckUiOta(enabled).catch((error: Object) => {
      hilog.warn(0x0000, 'HumanAgent', 'saveAutoCheckUiOta failed: %{public}s', String(error));
    });
    this.showDropNotice(enabled ? '已开启自动检查客户端 OTA' : '已关闭自动检查客户端 OTA');
    if (enabled) {
      this.lastAutoOtaCheckAt = Date.now();
      void this.runUiBundleOtaCheck(true);
    }
  }

  private maybeRunAutoUiOtaCheck(reason: 'launch' | 'foreground'): void {
    const now = Date.now();
    const action = decideOtaAutoCheckAction({
      disposed: this.disposed,
      autoCheck: this.autoCheckUiOta,
      reason,
      elapsedSinceLastCheckMs: now - this.lastAutoOtaCheckAt,
      cooldownMs: FOREGROUND_OTA_CHECK_COOLDOWN_MS,
    });
    if (action === 'SKIP') {
      return;
    }
    if (action === 'SCHEDULE_LAUNCH_DELAY') {
      if (this.autoOtaLaunchTimer >= 0) {
        clearTimeout(this.autoOtaLaunchTimer);
      }
      this.autoOtaLaunchTimer = setTimeout(() => {
        this.autoOtaLaunchTimer = -1;
        if (
          !this.disposed &&
          this.autoCheckUiOta &&
          (this.lastAutoOtaCheckAt === 0 || Date.now() - this.lastAutoOtaCheckAt >= FOREGROUND_OTA_CHECK_COOLDOWN_MS)
        ) {
          this.lastAutoOtaCheckAt = Date.now();
          void this.runUiBundleOtaCheck(true);
        }
      }, LAUNCH_OTA_CHECK_DELAY_MS);
      return;
    }
    this.lastAutoOtaCheckAt = now;
    void this.runUiBundleOtaCheck(true);
  }

  private applyAutoFloatOnExit(enabled: boolean): void {
    this.autoFloatEnabled = enabled;
    void this.store?.saveAutoFloatOnExit(enabled).catch((error: Object) => {
      hilog.warn(0x0000, 'HumanAgent', 'saveAutoFloatOnExit failed: %{public}s', String(error));
    });
    this.floatingController?.setAutoStart(enabled);
    if (!enabled) {
      void this.floatingController?.stop();
    }
  }

  private async probeEndpointMeta(baseUrl: string, timeoutMs: number): Promise<string[] | null> {
    const clean = baseUrl.trim().replace(/\/+$/, '');
    if (!clean) {
      return null;
    }
    const client = http.createHttp();
    try {
      const res = await client.request(`${clean}/api/meta`, {
        method: http.RequestMethod.GET,
        connectTimeout: timeoutMs,
        readTimeout: timeoutMs,
        expectDataType: http.HttpDataType.STRING,
      });
      if (res.responseCode === 200 && typeof res.result === 'string') {
        const discovered = extractCandidateEndpointsFromMeta(res.result);
        const parsed = JSON.parse(res.result) as MetaOkResponse | null;
        if (parsed?.ok === true) {
          return discovered;
        }
      }
      return null;
    } catch {
      return null;
    } finally {
      client.destroy();
    }
  }

  private async refreshCandidateEndpoints(activeEndpoint: string): Promise<void> {
    const discovered = await this.probeEndpointMeta(activeEndpoint, 2500);
    if (!discovered || discovered.length === 0) {
      return;
    }
    const merged = mergeCandidateEndpoints([activeEndpoint, ...this.endpoints, ...discovered], DEFAULT_PRESET_ENDPOINTS);
    this.endpoints = merged;
    try {
      await this.store?.save(merged);
    } catch (error) {
      hilog.warn(0x0000, 'HumanAgent', 'Refresh candidate endpoints failed: %{public}s', String(error));
    }
  }

  private mount(session: WebSession): void {
    this.sessions = [session];
    this.pageError = '';
    this.loading = false;
    this.pickerVisible = false;
  }

  private async connect(raw: string): Promise<void> {
    if (this.saving) {
      return;
    }
    this.saving = true;
    this.pickerError = '';
    try {
      if (!this.store) {
        throw new Error('无法读取节点设置');
      }
      const endpoint = normalizeEndpoint(raw);
      const parsed = url.URL.parseURL(endpoint);
      if ((parsed.protocol !== 'http:' && parsed.protocol !== 'https:') || !parsed.hostname) {
        throw new Error('节点地址无效');
      }
      const endpoints = [endpoint, ...this.endpoints.filter((saved: string) => saved !== endpoint)].slice(0, 12);
      await this.store.save(endpoints);
      this.endpoints = endpoints;
      this.addressInput = endpoint;
      this.pickerVisible = false;
      const session = this.sessions[0];
      if (session && session.attached && session.pageLoaded) {
        session.controller.runJavaScript(
          `window.__HA_NATIVE_LIFECYCLE__ && window.localStorage.setItem('ha.daemonBaseUrl', ${JSON.stringify(endpoint)}); window.__HA_NATIVE_LIFECYCLE__ && window.__HA_NATIVE_LIFECYCLE__.notifyNetworkChange && window.__HA_NATIVE_LIFECYCLE__.notifyNetworkChange();`,
        ).catch((error: Object) => {
          hilog.warn(0x0000, 'HumanAgent', 'Switch endpoint JS failed: %{public}s', String(error));
        });
      }
    } catch (error) {
      this.showPickerError(error);
    } finally {
      this.saving = false;
    }
  }

  private showPickerError(error: Object): void {
    hilog.error(0, 'HumanAgent', 'Node selection failed: %{public}s', String(error));
    this.pickerError = error instanceof Error ? error.message : '无法保存节点设置';
    this.pickerVisible = true;
  }

  private openPicker(): void {
    const session = this.sessions[0];
    if (session && session.attached && session.pageLoaded && !this.pageError) {
      this.openMachineSwitcherInWeb();
      return;
    }
    this.addressInput = this.endpoints[0] ?? this.addressInput;
    this.pickerError = '';
    this.pickerVisible = true;
  }

  private openMachineSwitcherInWeb(): void {
    const session = this.sessions[0];
    if (!session || !session.attached || !session.pageLoaded) {
      return;
    }
    this.pickerVisible = false;
    session.controller.runJavaScript(
      'window.__HA_NATIVE_LIFECYCLE__ && window.__HA_NATIVE_LIFECYCLE__.openMachineSwitcher ? window.__HA_NATIVE_LIFECYCLE__.openMachineSwitcher() : (window.__HA_NATIVE_LIFECYCLE__ && window.__HA_NATIVE_LIFECYCLE__.openRelaySheet && window.__HA_NATIVE_LIFECYCLE__.openRelaySheet())',
    ).catch((error: Object) => {
      hilog.warn(0x0000, 'HumanAgent', 'Open machine switcher JS failed: %{public}s', String(error));
    });
  }

  private async runUiBundleOtaCheck(silent: boolean): Promise<void> {
    if (this.otaChecking) {
      return;
    }
    const updater = this.uiOtaUpdater;
    const session = this.sessions[0];
    const ep = session?.endpoint ?? '';
    const invokeRelayFallback = (): boolean => {
      if (!session || !session.attached || !session.pageLoaded || session.renderExited) {
        return false;
      }
      const manualFlag = silent ? 'false' : 'true';
      session.controller.runJavaScript(
        `window.__HA_NATIVE_LIFECYCLE__ && window.__HA_NATIVE_LIFECYCLE__.runHarmonyRelayUiOta && window.__HA_NATIVE_LIFECYCLE__.runHarmonyRelayUiOta(${manualFlag})`,
      ).catch((error: Object) => {
        hilog.warn(0x0000, 'HumanAgent', 'Relay UI OTA fallback JS failed: %{public}s', String(error));
      });
      return true;
    };
    if (!updater) {
      return;
    }
    this.otaChecking = true;
    if (!silent) {
      this.showDropNotice('正在检查界面更新…');
    }
    try {
      // 1) Independent public HTTPS ZIP OTA (works without Mac Daemon / Tailscale, like ZTerm).
      const pubRes = await updater.checkAndUpdatePublic(undefined, (st: UiOtaStatus) => {
        this.pushUiOtaStatusToWeb(st);
      });
      if (pubRes.updated) {
        const st = updater.getStatus();
        this.pushUiOtaStatusToWeb(st);
        this.handleOtaPromoted(silent, pubRes.buildId, st.activeVersionName, `客户端已热更新至 ${pubRes.buildId.slice(0, 8)}`);
        return;
      }
      if (!pubRes.error) {
        this.pushUiOtaStatusToWeb(updater.getStatus());
        if (!silent) {
          this.showDropNotice(`客户端界面已是最新（${pubRes.buildId.slice(0, 8)}）`);
        }
        return;
      }
      // 2) Fallback: direct Mac daemon /v2/ bundle check (LAN / Tailscale).
      if (ep) {
        const res = await updater.checkAndUpdateDirect(ep);
        if (res.updated) {
          const st = updater.getStatus();
          this.pushUiOtaStatusToWeb(st);
          this.handleOtaPromoted(silent, res.buildId, st.activeVersionName, `界面已热更新至 ${res.buildId.slice(0, 8)}`);
          return;
        }
        if (!res.error) {
          this.pushUiOtaStatusToWeb(updater.getStatus());
          if (!silent) {
            this.showDropNotice(`界面已是最新（${res.buildId.slice(0, 8)}）`);
          }
          return;
        }
      }
      // 3) Fallback: ZTerm Relay WS tunnel.
      const hasRelayConfig = this.store?.loadRelayConfig() !== null;
      if (hasRelayConfig && invokeRelayFallback()) {
        if (!silent) {
          this.showDropNotice('公网与直连失败，正在改用 ZTerm 中继检查客户端 OTA…');
        }
        return;
      }
      this.pushUiOtaStatusToWeb(updater.getStatus());
      if (!silent) {
        if (!session || !session.pageLoaded || session.renderExited) {
          this.showDropNotice('客户端 OTA 检查失败，请先点击重试恢复界面');
        } else {
          this.showDropNotice(`客户端 OTA 检查失败：${pubRes.error}`);
        }
      }
    } finally {
      this.otaChecking = false;
      this.pushUiOtaStatusToWeb(updater.getStatus());
    }
  }

  private openRelaySheetInWeb(): void {
    this.openMachineSwitcherInWeb();
  }

  private openExternal(targetUrl: string): void {
    if (!this.context) {
      hilog.error(0, 'HumanAgent', 'Cannot open external URL: missing UIAbilityContext');
      throw new Error('无法打开外部链接');
    }
    this.context.openLink(targetUrl, { appLinkingOnly: false }).catch((error: Object) => {
      hilog.error(0, 'HumanAgent', 'Open external link failed: %{public}s', String(error));
    });
  }

  private openQuickCeoDrawerInWeb(): void {
    const session = this.sessions[0];
    if (!session || !session.attached || !session.pageLoaded) {
      return;
    }
    this.pickerVisible = false;
    session.controller.runJavaScript(
      'window.__HA_OPEN_CEO_DRAWER__ ? window.__HA_OPEN_CEO_DRAWER__() : (window.__HA_FOCUS_CEO__ && window.__HA_FOCUS_CEO__())',
    ).catch((error: Object) => {
      hilog.warn(0x0000, 'HumanAgent', 'Open CEO drawer JS failed: %{public}s', String(error));
    });
  }

  private flushInboundToWeb(): void {
    const session = this.sessions[0];
    if (!session || !session.attached || !session.pageLoaded) {
      return;
    }
    session.controller.runJavaScript('window.__HA_POLL_NATIVE_INBOUND__ && window.__HA_POLL_NATIVE_INBOUND__()')
      .catch((error: Object) => {
        hilog.warn(0x0000, 'HumanAgent', 'Flush inbound JS failed: %{public}s', String(error));
      });
  }

  private showDropNotice(message: string): void {
    this.dropNotice = message;
    if (this.dropNoticeTimer >= 0) {
      clearTimeout(this.dropNoticeTimer);
    }
    this.dropNoticeTimer = setTimeout(() => {
      this.dropNotice = '';
      this.dropNoticeTimer = -1;
    }, 3200);
  }

  private toggleGlobalFloatNow(): void {
    if (!this.floatingController) {
      return;
    }
    if (this.floatingController.isRunning()) {
      void this.floatingController.stop();
      this.showDropNotice('已关闭系统悬浮球');
    } else {
      void this.floatingController.start().then((res) => {
        if (res.started) {
          this.showDropNotice('已启动系统悬浮球（点击可直达 CEO 快捷会话）');
        } else {
          this.showDropNotice(res.reason || '当前使用应用内贴边半透明 CEO 助手球');
        }
      });
    }
  }

  private active(session: WebSession): boolean {
    return this.sessions[0]?.id === session.id;
  }

  private clearBootWatchdog(): void {
    if (this.bootWatchTimer >= 0) {
      clearTimeout(this.bootWatchTimer);
      this.bootWatchTimer = -1;
    }
  }

  private scheduleBootWatchdog(session: WebSession): void {
    this.clearBootWatchdog();
    this.bootWatchTimer = setTimeout(() => {
      this.bootWatchTimer = -1;
      if (this.active(session) && !session.pageLoaded && !this.pageError) {
        this.loading = false;
        this.pageError = this.lastConsoleError
          ? `离线界面加载超时：${this.lastConsoleError}`
          : '离线界面加载超时，请重试或选择节点';
      }
    }, 4500);
  }

  private scheduleRenderProbe(session: WebSession, attempt: number): void {
    this.clearBootWatchdog();
    this.renderProbeAttempt = attempt;
    this.bootWatchTimer = setTimeout(() => {
      this.bootWatchTimer = -1;
      if (!this.active(session) || !session.attached || !session.pageLoaded || session.renderExited || this.pageError) {
        return;
      }
      session.controller.runJavaScript(RENDER_READY_PROBE_SCRIPT).then((raw: string) => {
        if (!this.active(session) || session.renderExited || this.pageError) {
          return;
        }
        const cleaned = raw.replace(/^"+|"+$/g, '').trim();
        if (cleaned === 'ok') {
          this.autoRecreateCount = 0;
          this.renderProbeAttempt = 0;
          this.uiOtaUpdater?.confirmBootHealthy();
          this.pushUiOtaStatusToWeb(this.buildUiOtaStatus());
          return;
        }
        const facts: WebViewRecoveryFacts = {
          trigger: 'render_probe_empty',
          isForeground: this.isForeground,
          renderExited: session.renderExited,
          pendingRecreate: this.pendingRecreate,
          hasPageError: Boolean(this.pageError),
          usingOtaBundle: this.isUsingOtaBundle(),
          autoRecreateCount: this.autoRecreateCount,
          probeAttempt: attempt,
        };
        const action: RecoveryAction = evaluateWebViewRecovery(facts);
        if (action === 'retry_render_probe') {
          this.scheduleRenderProbe(session, attempt + 1);
          return;
        }
        if (action === 'rollback_ota_and_recreate') {
          this.recreateActiveSession(true, '界面初始化异常，已自动回退内置版本并恢复');
          return;
        }
        if (action === 'show_error') {
          this.loading = false;
          this.pageError = this.lastConsoleError
            ? `界面初始化失败：${this.lastConsoleError}`
            : '界面未能完成渲染，请点击重试或切换节点';
        }
      }).catch((_error: Object) => {});
    }, 4000);
  }

  private retry(): void {
    const session = this.sessions[0];
    const facts: WebViewRecoveryFacts = {
      trigger: 'manual_retry',
      isForeground: this.isForeground,
      renderExited: session?.renderExited ?? false,
      pendingRecreate: this.pendingRecreate,
      hasPageError: Boolean(this.pageError),
      usingOtaBundle: this.isUsingOtaBundle(),
      autoRecreateCount: this.autoRecreateCount,
      probeAttempt: this.renderProbeAttempt,
    };
    const action: RecoveryAction = evaluateWebViewRecovery(facts);
    this.autoRecreateCount = 0;
    if (action === 'rollback_ota_and_recreate') {
      this.recreateActiveSession(true, '已重置到内置界面并重新加载');
      return;
    }
    this.recreateActiveSession(false);
  }

  @Builder
  private remotePage(session: WebSession) {
    Web({ src: `${APP_ORIGIN}index.html`, controller: session.controller })
      .onInterceptRequest((event) => this.serveLocalAsset(event.request.getRequestUrl())!)
      .javaScriptProxy({
        object: session.bridge,
        name: 'HumanAgentHarmony',
        methodList: ['postCommand'],
        controller: session.controller,
        permission: session.permission
      })
      .javaScriptOnDocumentStart([{ script: session.script, scriptRules: [session.origin] }])
      .keyboardAvoidMode(WebKeyboardAvoidMode.RESIZE_CONTENT)
      .javaScriptAccess(true)
      .domStorageAccess(true)
      .fileAccess(false)
      .onlineImageAccess(true)
      .zoomAccess(false)
      .cacheMode(CacheMode.Online)
      .mixedMode(MixedMode.None)
      .onControllerAttached(() => {
        session.attached = true;
        this.scheduleBootWatchdog(session);
        this.network.start((script: string) => {
          if (this.active(session) && session.attached && session.pageLoaded) {
            session.controller.runJavaScript(script).catch((_error: Object) => {});
          }
        });
      })
      .onPageBegin(() => {
        if (this.active(session)) {
          session.pageLoaded = false;
          const overlayAction = decidePageBeginLoadingOverlay({
            hasPageError: Boolean(this.pageError),
            hasRenderedOnce: session.hasRenderedOnce,
          });
          if (overlayAction === 'SHOW_LOADING') {
            this.loading = true;
            this.scheduleBootWatchdog(session);
          }
        }
      })
      .onPageEnd(() => {
        if (this.active(session)) {
          this.loading = false;
          session.pageLoaded = true;
          session.hasRenderedOnce = true;
          session.renderExited = false;
          this.renderProbeAttempt = 0;
          this.scheduleRenderProbe(session, 0);
          this.flushInboundToWeb();
          if (session.endpoint) {
            void this.refreshCandidateEndpoints(session.endpoint);
          }
          this.pushUiOtaStatusToWeb(this.buildUiOtaStatus());
        }
      })
      .onErrorReceive((event) => {
        if (this.active(session) && event.request.isMainFrame()) {
          this.clearBootWatchdog();
          this.loading = false;
          const info = event.error.getErrorInfo();
          this.pageError = info ? `页面加载失败：${info}` : '页面加载失败，请重试或选择节点';
        }
      })
      .onHttpErrorReceive((event) => {
        if (this.active(session) && event.request.isMainFrame()) {
          this.clearBootWatchdog();
          this.loading = false;
          const code = event.response.getResponseCode();
          this.pageError = `页面 HTTP 错误（${code}），请重试或选择节点`;
        }
      })
      .onRenderExited(() => {
        if (this.active(session)) {
          session.pageLoaded = false;
          session.renderExited = true;
          this.clearBootWatchdog();
          this.loading = false;
          const facts: WebViewRecoveryFacts = {
            trigger: 'render_exited',
            isForeground: this.isForeground,
            renderExited: true,
            pendingRecreate: this.pendingRecreate,
            hasPageError: Boolean(this.pageError),
            usingOtaBundle: this.isUsingOtaBundle(),
            autoRecreateCount: this.autoRecreateCount,
            probeAttempt: this.renderProbeAttempt,
          };
          const action: RecoveryAction = evaluateWebViewRecovery(facts);
          if (action === 'mark_pending_recreate') {
            this.pendingRecreate = true;
            return;
          }
          if (action === 'recreate_session') {
            this.autoRecreateCount += 1;
            this.recreateActiveSession(false);
            return;
          }
          if (action === 'rollback_ota_and_recreate') {
            this.autoRecreateCount += 1;
            this.recreateActiveSession(true, '界面异常，已自动回退内置版本并恢复');
            return;
          }
          this.pageError = '页面渲染进程已停止，请点击重试恢复';
        }
      })
      .onConsole((event) => {
        const msg = event.message.getMessage();
        const lvl = event.message.getMessageLevel();
        if (lvl === MessageLevel.Error) {
          this.lastConsoleError = msg.slice(0, 240);
        }
        if (lvl >= MessageLevel.Warn) {
          hilog.warn(0x0000, 'HumanAgent', 'WebConsole[%{public}d]: %{public}s', lvl, msg);
        }
        return false;
      })
      .backgroundColor($r('app.color.start_window_background'))
      .width('100%')
      .height('100%')
  }

  build() {
    Stack() {
      ForEach(this.sessions, (session: WebSession) => {
        this.remotePage(session)
      }, (session: WebSession) => session.id.toString())

      if (this.pickerVisible || Boolean(this.pageError) || this.loading) {
        WithTheme({ colorMode: ThemeColorMode.DARK }) {
          if (this.pickerVisible) {
            this.endpointPicker()
          } else if (this.pageError) {
            Column({ space: 12 }) {
              Text(this.pageError)
                .fontSize(18)
                .fontWeight(FontWeight.Medium)
                .fontColor('#f5f5f7')
                .textAlign(TextAlign.Center)
              Text(this.sessions[0]?.endpoint ?? '')
                .fontSize(13)
                .fontColor('#a1a1aa')
                .textAlign(TextAlign.Center)
              Row({ space: 12 }) {
                Button('重试').onClick(() => this.retry())
                Button(this.otaChecking ? '检查中…' : '检查界面更新')
                  .enabled(!this.otaChecking)
                  .onClick(() => { void this.runUiBundleOtaCheck(false); })
              }
              if (this.isUsingOtaBundle()) {
                Button('恢复内置界面')
                  .onClick(() => { this.recreateActiveSession(true, '已恢复内置界面'); })
              }
            }.padding(24).width('100%').height('100%').justifyContent(FlexAlign.Center)
              .backgroundColor($r('app.color.start_window_background'))
          } else if (this.loading) {
            Text('正在加载…')
              .fontColor('#f5f5f7')
              .padding(12)
              .borderRadius(8)
              .backgroundColor('rgba(24, 24, 27, 0.92)')
          }
        }
      }

      if (this.dragActive) {
        Column({ space: 8 }) {
          Text('松手发入当前会话')
            .fontSize(20)
            .fontWeight(FontWeight.Medium)
            .fontColor('#ffffff')
          Text('支持图片、PDF、文档、压缩包与文本/链接（来自系统中转站）')
            .fontSize(13)
            .fontColor('#d4d4d8')
        }
        .width('100%')
        .height('100%')
        .justifyContent(FlexAlign.Center)
        .alignItems(HorizontalAlign.Center)
        .backgroundColor('rgba(0, 0, 0, 0.88)')
        .border({ width: 2, color: '#ffffff', style: BorderStyle.Dashed })
        .hitTestBehavior(HitTestMode.None)
      }

      if (this.dropNotice) {
        Text(this.dropNotice)
          .fontSize(13)
          .fontColor('#f5f5f7')
          .padding({ left: 14, right: 14, top: 8, bottom: 8 })
          .borderRadius(18)
          .backgroundColor('rgba(24, 24, 27, 0.92)')
          .border({ width: 1, color: '#3f3f46' })
          .position({ x: 16, y: 52 })
          .hitTestBehavior(HitTestMode.None)
      }
    }
    .width('100%')
    .height('100%')
    .allowDrop(ALLOWED_DROP_TYPES)
    .onDragEnter(() => {
      this.dragActive = true;
    })
    .onDragLeave(() => {
      this.dragActive = false;
    })
    .onDrop((event: DragEvent) => {
      this.dragActive = false;
      void ingestDropEvent(event).then((res) => {
        if (res.accepted > 0) {
          this.showDropNotice(`已接收 ${res.accepted} 项中转站内容`);
          this.flushInboundToWeb();
        } else if (res.rejectedReasons.length > 0) {
          this.showDropNotice(res.rejectedReasons[0]);
        }
      }).catch((error: Object) => {
        hilog.error(0x0000, 'HumanAgent', 'onDrop ingest failed: %{public}s', String(error));
        this.showDropNotice('接收中转站内容失败');
      });
    })
  }

  @Builder
  private endpointPicker() {
    Scroll() {
      Column({ space: 16 }) {
        Image($r('app.media.app_icon')).width(64).height(64)
        Text('HumanAgent').fontSize(22).fontWeight(FontWeight.Medium).fontColor('#f5f5f7')
        Text('主界面暂未就绪，可尝试重新加载或检查界面更新。')
          .fontSize(13)
          .fontColor('#a1a1aa')
        if (this.pickerError) {
          Text(this.pickerError).fontSize(14).fontColor($r('sys.color.ohos_id_color_warning'))
        }
        Button('返回可用机器列表')
          .type(ButtonType.Normal)
          .width('100%')
          .onClick(() => { this.openMachineSwitcherInWeb(); })
        Button('检查界面更新')
          .type(ButtonType.Normal)
          .width('100%')
          .onClick(() => { void this.runUiBundleOtaCheck(false); })
        Row({ space: 12 }) {
          if (this.sessions.length > 0) {
            Button('取消').layoutWeight(1).enabled(!this.saving)
              .onClick(() => { this.pickerVisible = false; })
          }
          Button('重试').layoutWeight(1).enabled(!this.saving)
            .onClick(() => { this.pickerVisible = false; this.retry(); })
        }.width('100%')
      }.padding(24).width('100%').constraintSize({ maxWidth: 460 })
    }.width('100%').height('100%').align(Alignment.Center)
      .backgroundColor($r('app.color.start_window_background'))
  }
}
