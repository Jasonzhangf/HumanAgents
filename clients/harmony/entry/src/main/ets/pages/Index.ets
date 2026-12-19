import { common } from '@kit.AbilityKit';
import { uniformTypeDescriptor } from '@kit.ArkData';
import { url } from '@kit.ArkTS';
import { webview } from '@kit.ArkWeb';
import { http } from '@kit.NetworkKit';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { bootstrapScriptForOrigin } from '../client/bootstrap';
import { EndpointPickerBridge, pickerProxyPermission } from '../client/bridge';
import {
  DEFAULT_PRESET_ENDPOINTS,
  extractCandidateEndpointsFromMeta,
  mergeCandidateEndpoints,
  normalizeEndpoint,
  shouldOpenEndpointPickerOnBoot,
} from '../client/endpoint';
import { EndpointStore } from '../client/endpoint-store';
import {
  CeoFloatingSnapshot,
  createIdleCeoFloatingSnapshot,
  parseCeoFloatingSnapshot,
} from '../client/floating-state';
import { GlobalFloatingController } from '../client/global-float';
import { inboundQueue, ingestDropEvent } from '../client/inbound-reader';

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

interface CandidateRaceHit {
  winner: string;
  discovered: string[];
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
    address: url.URL,
    endpoints: string[],
    bridge: EndpointPickerBridge,
    autoFloatOnExit: boolean,
  ) {
    this.id = id;
    this.endpoint = endpoints[0];
    this.origin = address.origin;
    this.script = bootstrapScriptForOrigin(this.endpoint, this.origin, endpoints, { autoFloatOnExit });
    this.permission = pickerProxyPermission(address.protocol.slice(0, -1), address.hostname, address.port);
    this.bridge = bridge;
  }
}

@Entry
@Component
struct Index {
  private context?: common.UIAbilityContext;
  private store?: EndpointStore;
  private nextSessionId: number = 0;
  private pipXComponentController: XComponentController = new XComponentController();
  private floatingController?: GlobalFloatingController;
  private latestFloatingSnapshot: CeoFloatingSnapshot = createIdleCeoFloatingSnapshot('');
  private failoverInFlight: boolean = false;
  private pipSurfaceReady: boolean = false;
  private inboundReadyHandler: () => void = () => {
    this.flushInboundToWeb();
  };
  private appForegroundHandler: () => void = () => {
    if (this.floatingController?.isRunning()) {
      void this.floatingController.stop();
    }
  };
  private appBackgroundHandler: () => void = () => {
    if (this.autoFloatEnabled && !this.floatingController?.isRunning()) {
      void this.floatingController?.prepareAutoStart();
    }
  };
  private dropNoticeTimer: number = -1;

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
  @State private autoFloatEnabled: boolean = true;

  aboutToAppear(): void {
    try {
      this.context = this.getUIContext().getHostContext() as common.UIAbilityContext;
      this.store = new EndpointStore(this.context);
      const saved = this.store.load();
      this.autoFloatEnabled = this.store.loadAutoFloatOnExit();
      const candidates = mergeCandidateEndpoints(saved, DEFAULT_PRESET_ENDPOINTS);
      this.endpoints = candidates;
      this.addressInput = candidates[0] ?? '';
      this.floatingController = new GlobalFloatingController(
        this.context,
        this.getUIContext(),
        this.pipXComponentController,
        () => {
          this.focusCeoInWeb();
        },
        false,
      );
      this.floatingController.setAutoStart(this.autoFloatEnabled);
      this.context.eventHub.on('ha:inbound-ready', this.inboundReadyHandler);
      this.context.eventHub.on('ha:app-foreground', this.appForegroundHandler);
      this.context.eventHub.on('ha:app-background', this.appBackgroundHandler);
      void this.bootConnect(candidates);
    } catch (error) {
      this.showPickerError(error);
    }
  }

  aboutToDisappear(): void {
    if (this.dropNoticeTimer >= 0) {
      clearTimeout(this.dropNoticeTimer);
      this.dropNoticeTimer = -1;
    }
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
      void this.floatingController?.start();
      if (this.context) {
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

  private createSession(endpoints: string[]): WebSession {
    let address: url.URL;
    try {
      address = url.URL.parseURL(endpoints[0]);
    } catch (error) {
      hilog.warn(0, 'HumanAgent', 'Invalid node URL: %{public}s', String(error));
      throw new Error('节点地址无效');
    }
    if ((address.protocol !== 'http:' && address.protocol !== 'https:') ||
      !address.hostname || address.username || address.password) {
      throw new Error('节点地址无效');
    }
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
            void this.floatingController?.start();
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
    );
    this.latestFloatingSnapshot = createIdleCeoFloatingSnapshot(endpoints[0]);
    this.floatingController?.update(this.latestFloatingSnapshot);
    return new WebSession(id, address, endpoints, bridge, this.autoFloatEnabled);
  }

  private applyAutoFloatOnExit(enabled: boolean): void {
    this.autoFloatEnabled = enabled;
    void this.store?.saveAutoFloatOnExit(enabled).catch((error: Object) => {
      hilog.warn(0x0000, 'HumanAgent', 'saveAutoFloatOnExit failed: %{public}s', String(error));
    });
    this.floatingController?.setAutoStart(enabled);
    if (enabled && this.pipSurfaceReady) {
      void this.floatingController?.prepareAutoStart();
    } else if (!enabled) {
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

  private async raceCandidates(
    candidates: string[],
    excludeUrl: string | null,
    timeoutMs: number,
  ): Promise<CandidateRaceHit | null> {
    const filtered = candidates.filter((item: string) => item.trim().length > 0 && item !== excludeUrl);
    if (filtered.length === 0) {
      return null;
    }
    return new Promise((resolve) => {
      let settled = false;
      let remaining = filtered.length;
      for (let i = 0; i < filtered.length; i++) {
        const candidate = filtered[i];
        void this.probeEndpointMeta(candidate, timeoutMs).then((discovered) => {
          if (settled) {
            return;
          }
          if (discovered !== null) {
            settled = true;
            const hit: CandidateRaceHit = { winner: candidate, discovered };
            resolve(hit);
            return;
          }
          remaining -= 1;
          if (remaining === 0) {
            settled = true;
            resolve(null);
          }
        });
      }
    });
  }

  private async bootConnect(candidates: string[]): Promise<void> {
    if (candidates.length === 0) {
      this.loading = false;
      this.pickerError = '未配置任何节点 IP，请填写节点地址';
      this.pickerVisible = true;
      return;
    }
    this.loading = true;
    this.pickerVisible = false;
    const hit = await this.raceCandidates(candidates, null, 2500);
    if (shouldOpenEndpointPickerOnBoot(hit?.winner ?? null) || !hit) {
      this.loading = false;
      this.pickerError = '已配置的节点均无法连接，请检查网络或配置节点 IP';
      this.pickerVisible = true;
      return;
    }
    const merged = mergeCandidateEndpoints([hit.winner, ...hit.discovered, ...candidates], DEFAULT_PRESET_ENDPOINTS);
    this.endpoints = merged;
    this.addressInput = hit.winner;
    try {
      await this.store?.save(merged);
    } catch (error) {
      hilog.warn(0x0000, 'HumanAgent', 'Persist booted endpoints failed: %{public}s', String(error));
    }
    try {
      this.mount(this.createSession(merged));
    } catch (error) {
      this.showPickerError(error);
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

  private async tryAutoFailover(session: WebSession, message: string): Promise<void> {
    if (!this.active(session)) {
      return;
    }
    if (this.failoverInFlight) {
      return;
    }
    this.failoverInFlight = true;
    try {
      const hit = await this.raceCandidates(this.endpoints, session.endpoint, 2400);
      if (!this.active(session)) {
        return;
      }
      if (hit) {
        const merged = mergeCandidateEndpoints([hit.winner, ...hit.discovered, ...this.endpoints], DEFAULT_PRESET_ENDPOINTS);
        this.endpoints = merged;
        this.addressInput = hit.winner;
        try {
          await this.store?.save(merged);
        } catch (error) {
          hilog.warn(0x0000, 'HumanAgent', 'Save failover endpoints failed: %{public}s', String(error));
        }
        this.showDropNotice('已自动切换至可用节点');
        this.mount(this.createSession(merged));
        return;
      }
      this.failPage(session, message);
      this.pickerError = '所有节点均无法连接，请检查网络或重新配置 IP';
      this.pickerVisible = true;
    } finally {
      this.failoverInFlight = false;
    }
  }

  private mount(session: WebSession): void {
    this.sessions = [session];
    this.pageError = '';
    this.loading = true;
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
      const endpoints = [endpoint, ...this.endpoints.filter((saved: string) => saved !== endpoint)].slice(0, 12);
      const session = this.createSession(endpoints);
      await this.store.save(endpoints);
      this.endpoints = endpoints;
      this.addressInput = endpoint;
      this.mount(session);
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
    this.addressInput = this.sessions[0]?.endpoint ?? this.addressInput;
    this.pickerError = '';
    this.pickerVisible = true;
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

  private focusCeoInWeb(): void {
    const session = this.sessions[0];
    if (!session || !session.attached || !session.pageLoaded) {
      return;
    }
    this.pickerVisible = false;
    session.controller.runJavaScript('window.__HA_FOCUS_CEO__ && window.__HA_FOCUS_CEO__()')
      .catch((error: Object) => {
        hilog.warn(0x0000, 'HumanAgent', 'Focus CEO JS failed: %{public}s', String(error));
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
      this.showDropNotice('已关闭悬浮球');
    } else {
      void this.floatingController.start();
      this.showDropNotice('已启动悬浮球（可贴边停靠）');
    }
  }

  private active(session: WebSession): boolean {
    return this.sessions[0]?.id === session.id;
  }

  private failPage(session: WebSession, message: string): void {
    if (this.active(session)) {
      this.loading = false;
      this.pageError = message;
    }
  }

  private retry(): void {
    const session = this.sessions[0];
    if (session) {
      this.mount(this.createSession(this.endpoints));
    }
  }

  @Builder
  private remotePage(session: WebSession) {
    Web({ src: session.endpoint, controller: session.controller })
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
      .zoomAccess(false)
      .mixedMode(MixedMode.None)
      .onControllerAttached(() => { session.attached = true; })
      .onPageBegin(() => {
        if (this.active(session) && !this.pageError) {
          this.loading = true;
          session.pageLoaded = false;
        }
      })
      .onPageEnd(() => {
        if (this.active(session)) {
          this.loading = false;
          session.pageLoaded = true;
          this.flushInboundToWeb();
          void this.refreshCandidateEndpoints(session.endpoint);
        }
      })
      .onErrorReceive((event) => {
        if (event.request.isMainFrame()) {
          void this.tryAutoFailover(session, `无法连接（${event.error.getErrorCode()}）`);
        }
      })
      .onHttpErrorReceive((event) => {
        if (event.request.isMainFrame()) {
          void this.tryAutoFailover(session, `页面加载失败（HTTP ${event.response.getResponseCode()}）`);
        }
      })
      .onRenderExited(() => this.failPage(session, '页面已停止'))
      .onConsole((event) => {
        const msg = event.message.getMessage();
        const lvl = event.message.getMessageLevel();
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
      // Mounted 1x1 surface handle required by HarmonyOS PiPWindow global floating controller.
      XComponent({
        id: 'ha_pip_anchor',
        type: XComponentType.SURFACE,
        controller: this.pipXComponentController
      })
        .width(1)
        .height(1)
        .opacity(0.01)
        .hitTestBehavior(HitTestMode.None)
        .onLoad(() => {
          this.pipSurfaceReady = true;
          if (this.autoFloatEnabled) {
            void this.floatingController?.prepareAutoStart();
          }
        })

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
                Button('选择节点').onClick(() => this.openPicker())
              }
            }.padding(24).width('100%').height('100%').justifyContent(FlexAlign.Center)
              .backgroundColor($r('app.color.start_window_background'))
          } else if (this.loading) {
            Text('正在连接…').padding(12).borderRadius(8)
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
        .backgroundColor('rgba(15, 23, 42, 0.84)')
        .border({ width: 2, color: '#3b82f6', style: BorderStyle.Dashed })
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
        Text('选择 HumanAgent 节点').fontSize(22).fontWeight(FontWeight.Medium)
        TextInput({ text: this.addressInput, placeholder: '节点地址，如 192.168.1.10' })
          .type(InputType.URL).enabled(!this.saving)
          .onChange((value: string) => { this.addressInput = value; })
        if (this.pickerError) {
          Text(this.pickerError).fontSize(14).fontColor($r('sys.color.ohos_id_color_warning'))
        }
        Row({ space: 12 }) {
          if (this.sessions.length > 0) {
            Button('取消').layoutWeight(1).enabled(!this.saving)
              .onClick(() => { this.pickerVisible = false; })
          }
          Button('连接').layoutWeight(1).enabled(!this.saving)
            .onClick(() => { this.connect(this.addressInput); })
        }.width('100%')
        Row() {
          Text('退出后自动变为悬浮球')
            .fontSize(15)
            .fontColor('#f5f5f7')
            .layoutWeight(1)
          Toggle({ type: ToggleType.Switch, isOn: this.autoFloatEnabled })
            .onChange((isOn: boolean) => {
              this.applyAutoFloatOnExit(isOn);
            })
        }
        .width('100%')
        .alignItems(VerticalAlign.Center)
        .padding({ top: 4, bottom: 4 })
        Button('立即打开悬浮球')
          .type(ButtonType.Normal)
          .width('100%')
          .onClick(() => { this.toggleGlobalFloatNow(); })
        ForEach(this.endpoints, (endpoint: string) => {
          Button(endpoint).type(ButtonType.Normal).width('100%').enabled(!this.saving)
            .onClick(() => { this.connect(endpoint); })
        }, (endpoint: string) => endpoint)
      }.padding(24).width('100%').constraintSize({ maxWidth: 460 })
    }.width('100%').height('100%').align(Alignment.Center)
      .backgroundColor($r('app.color.start_window_background'))
  }
}
