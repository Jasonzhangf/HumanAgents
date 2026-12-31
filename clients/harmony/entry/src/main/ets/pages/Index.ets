import { common } from '@kit.AbilityKit';
import { uniformTypeDescriptor } from '@kit.ArkData';
import { url } from '@kit.ArkTS';
import { webview } from '@kit.ArkWeb';
import { connection, http } from '@kit.NetworkKit';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { bootstrapScriptForOrigin } from '../client/bootstrap';
import { EndpointPickerBridge, pickerProxyPermission } from '../client/bridge';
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
import { UiOtaStatus, UiOtaUpdater } from '../client/ui-ota-updater';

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

class NetworkBridge {
  private netCon: connection.NetConnection | null = null;
  private runJs: ((script: string) => void) | null = null;
  private debounceTimer: number = -1;
  private startedAt: number = 0;

  start(runJs: (script: string) => void): void {
    this.runJs = runJs;
    if (this.netCon !== null) {
      return;
    }
    try {
      const con = connection.createNetConnection();
      this.netCon = con;
      this.startedAt = Date.now();
      const onChange = (): void => this.scheduleNotify();
      con.on('netAvailable', onChange);
      con.on('netCapabilitiesChange', onChange);
      con.on('netConnectionPropertiesChange', onChange);
      con.on('netLost', onChange);
      con.register((error) => {
        if (error) {
          hilog.warn(0x0000, 'HumanAgent', 'Cannot register Harmony net listener: %{public}s', error.message ?? String(error.code));
        }
      });
    } catch (error) {
      hilog.warn(0x0000, 'HumanAgent', 'Cannot create Harmony net connection: %{public}s', String(error));
    }
  }

  private scheduleNotify(): void {
    if (Date.now() - this.startedAt < 800) {
      return;
    }
    if (this.debounceTimer !== -1) {
      clearTimeout(this.debounceTimer);
    }
    this.debounceTimer = setTimeout(() => {
      this.debounceTimer = -1;
      this.runJs?.(NATIVE_NETWORK_CHANGE_SCRIPT);
    }, 150);
  }

  dispose(): void {
    if (this.debounceTimer !== -1) {
      clearTimeout(this.debounceTimer);
      this.debounceTimer = -1;
    }
    const con = this.netCon;
    this.netCon = null;
    this.runJs = null;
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

  constructor(
    id: number,
    endpoints: string[],
    bridge: EndpointPickerBridge,
    autoFloatOnExit: boolean,
    relayConfig: RelayConfig | null,
  ) {
    this.id = id;
    this.endpoint = endpoints[0] ?? '';
    this.origin = LOCAL_ORIGIN_RULE;
    this.script = bootstrapScriptForOrigin(this.endpoint, this.origin, endpoints, {
      autoFloatOnExit,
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
    if (this.floatingController?.isRunning()) {
      void this.floatingController.stop();
    }
    this.notifyForegroundResume();
  };
  private appBackgroundHandler: () => void = () => {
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
  private lastConsoleError: string = '';

  @State private sessions: WebSession[] = [];
  @State private endpoints: string[] = [];
  @State private pickerVisible: boolean = false;
  @State private addressInput: string = '';
  @State private pickerError: string = '';
  @State private pageError: string = '';
  @State private loading: boolean = true;
  @State private saving: boolean = false;
  @State private dragActive: boolean = false;
  @State private dropNotice: string = '';
  @State private autoFloatEnabled: boolean = false;

  aboutToAppear(): void {
    try {
      this.context = this.getUIContext().getHostContext() as common.UIAbilityContext;
      this.store = new EndpointStore(this.context);
      this.uiOtaUpdater = new UiOtaUpdater(this.context);
      const saved = this.store.load();
      this.autoFloatEnabled = this.store.loadAutoFloatOnExit();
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
    } catch (error) {
      this.showPickerError(error);
    }
  }

  onPageShow(): void {
    this.notifyForegroundResume();
  }

  onPageHide(): void {
    const session = this.sessions[0];
    if (session && session.attached) {
      session.controller.onInactive();
    }
  }

  aboutToDisappear(): void {
    this.network.dispose();
    if (this.dropNoticeTimer >= 0) {
      clearTimeout(this.dropNoticeTimer);
      this.dropNoticeTimer = -1;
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

  private notifyForegroundResume(): void {
    const session = this.sessions[0];
    if (!session || !session.attached) {
      return;
    }
    const now = Date.now();
    if (now - this.lastResumeNotifiedAt < 120) {
      return;
    }
    this.lastResumeNotifiedAt = now;
    session.controller.onActive();
    if (session.pageLoaded) {
      session.controller.runJavaScript(NATIVE_FOREGROUND_RESUME_SCRIPT).catch((error: Object) => {
        hilog.warn(0x0000, 'HumanAgent', 'Foreground resume JS failed: %{public}s', String(error));
      });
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
      (buildId: string): boolean => {
        ensureCurrentSession();
        const ok = this.uiOtaUpdater?.commitRelayBundle(buildId) ?? false;
        if (ok) {
          this.showDropNotice('界面 OTA 更新已就绪，正在刷新…');
          this.sessions[0]?.controller.refresh();
        }
        return ok;
      },
      (): Object => {
        ensureCurrentSession();
        const fallbackStatus: UiOtaStatus = {
          activeBuildId: '',
          source: 'rawfile',
          nativeHapOtaSupported: false,
          lastCheckedAt: 0,
          lastError: '',
        };
        return this.uiOtaUpdater?.getStatus() ?? fallbackStatus;
      },
    );
    this.latestFloatingSnapshot = createIdleCeoFloatingSnapshot(endpoints[0] ?? '');
    this.floatingController?.update(this.latestFloatingSnapshot);
    return new WebSession(id, endpoints, bridge, this.autoFloatEnabled, relayConfig);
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
    const updater = this.uiOtaUpdater;
    const session = this.sessions[0];
    const ep = session?.endpoint ?? '';
    const invokeRelayFallback = (): boolean => {
      if (!session || !session.attached || !session.pageLoaded) {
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
    if (!ep) {
      invokeRelayFallback();
      return;
    }
    const res = await updater.checkAndUpdateDirect(ep);
    if (res.updated) {
      this.showDropNotice(`界面已热更新至 ${res.buildId.slice(0, 8)}`);
      if (session && session.attached) {
        session.controller.refresh();
      }
      return;
    }
    if (res.error) {
      const hasRelayConfig = this.store?.loadRelayConfig() !== null;
      if (hasRelayConfig && invokeRelayFallback()) {
        if (!silent) {
          this.showDropNotice('直连检查失败，正在改用 ZTerm 公网中继检查界面 OTA…');
        }
        return;
      }
      if (!silent) {
        this.showDropNotice(`界面 OTA 检查失败：${res.error}`);
      }
      return;
    }
    if (!silent) {
      this.showDropNotice(`界面已是最新（${res.buildId.slice(0, 8)}）`);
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

  private scheduleRenderProbe(session: WebSession): void {
    this.clearBootWatchdog();
    this.bootWatchTimer = setTimeout(() => {
      this.bootWatchTimer = -1;
      if (!this.active(session) || !session.attached || !session.pageLoaded || this.pageError) {
        return;
      }
      const probeJs =
        "(function(){var r=document.getElementById('ha-ui-v2-root');var s=document.getElementById('ha-conn-sheet');var hasBoot=Boolean(r&&r.childElementCount>0);var sheetOpen=Boolean(s&&!s.hidden);return (hasBoot||sheetOpen)?'ok':'empty';})()";
      session.controller.runJavaScript(probeJs).then((raw: string) => {
        if (!this.active(session) || this.pageError) {
          return;
        }
        const cleaned = raw.replace(/^"+|"+$/g, '').trim();
        if (cleaned !== 'ok') {
          this.loading = false;
          this.pageError = this.lastConsoleError
            ? `界面初始化失败：${this.lastConsoleError}`
            : '界面未能完成渲染，请点击重试或切换节点';
        }
      }).catch((_error: Object) => {});
    }, 3500);
  }

  private retry(): void {
    const session = this.sessions[0];
    if (session && session.attached) {
      this.pageError = '';
      this.lastConsoleError = '';
      session.controller.runJavaScript(NATIVE_NETWORK_CHANGE_SCRIPT).catch(() => {});
      if (!session.pageLoaded) {
        this.loading = true;
        this.scheduleBootWatchdog(session);
        session.controller.loadUrl(`${APP_ORIGIN}index.html`);
      }
    }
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
        if (this.active(session) && !this.pageError) {
          session.pageLoaded = false;
          this.loading = true;
          this.scheduleBootWatchdog(session);
        }
      })
      .onPageEnd(() => {
        if (this.active(session)) {
          this.loading = false;
          session.pageLoaded = true;
          this.scheduleRenderProbe(session);
          this.flushInboundToWeb();
          if (session.endpoint) {
            void this.refreshCandidateEndpoints(session.endpoint);
            void this.runUiBundleOtaCheck(true);
          }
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
          this.clearBootWatchdog();
          this.loading = false;
          this.pageError = '页面已停止';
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
              Text(this.pageError).fontSize(20).fontWeight(FontWeight.Medium)
              Text(this.sessions[0]?.endpoint ?? '').fontSize(14)
              Row({ space: 12 }) {
                Button('重试').onClick(() => this.retry())
                Button('检查界面更新').onClick(() => { void this.runUiBundleOtaCheck(false); })
              }
            }.padding(24).width('100%').height('100%').justifyContent(FlexAlign.Center)
              .backgroundColor($r('app.color.start_window_background'))
          } else if (this.loading) {
            Text('正在加载…').padding(12).borderRadius(8)
              .backgroundColor($r('sys.color.ohos_id_color_background'))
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
        Text('HumanAgent').fontSize(22).fontWeight(FontWeight.Medium)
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
