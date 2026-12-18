import { common } from '@kit.AbilityKit';
import { url } from '@kit.ArkTS';
import { webview } from '@kit.ArkWeb';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { bootstrapScriptForOrigin } from '../client/bootstrap';
import { EndpointPickerBridge, pickerProxyPermission } from '../client/bridge';
import { normalizeEndpoint } from '../client/endpoint';
import { EndpointStore } from '../client/endpoint-store';

class WebSession {
  readonly id: number;
  readonly endpoint: string;
  readonly origin: string;
  readonly script: string;
  readonly permission: string;
  readonly bridge: EndpointPickerBridge;
  readonly controller: webview.WebviewController = new webview.WebviewController();
  attached: boolean = false;

  constructor(id: number, address: url.URL, endpoints: string[], bridge: EndpointPickerBridge) {
    this.id = id;
    this.endpoint = endpoints[0];
    this.origin = address.origin;
    this.script = bootstrapScriptForOrigin(this.endpoint, this.origin, endpoints);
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
  @State private sessions: WebSession[] = [];
  @State private endpoints: string[] = [];
  @State private pickerVisible: boolean = true;
  @State private addressInput: string = '';
  @State private pickerError: string = '';
  @State private pageError: string = '';
  @State private loading: boolean = false;
  @State private saving: boolean = false;

  aboutToAppear(): void {
    try {
      this.context = this.getUIContext().getHostContext() as common.UIAbilityContext;
      this.store = new EndpointStore(this.context);
      this.endpoints = this.store.load();
      if (this.endpoints.length > 0) {
        this.addressInput = this.endpoints[0];
        this.mount(this.createSession(this.endpoints));
      }
    } catch (error) {
      this.showPickerError(error);
    }
  }

  onBackPress(): boolean {
    if (this.saving) {
      return true;
    }
    const session = this.sessions[0];
    if (!session) {
      return false;
    }
    if (this.pickerVisible) {
      this.pickerVisible = false;
      return true;
    }
    try {
      if (!this.pageError && session.attached && session.controller.accessBackward()) {
        session.controller.backward();
        return true;
      }
    } catch (error) {
      hilog.error(0, 'HumanAgent', 'Web back failed: %{public}s', String(error));
      this.pageError = '无法返回上一页';
    }
    this.openPicker();
    return true;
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
    );
    return new WebSession(id, address, endpoints, bridge);
  }

  private mount(session: WebSession): void {
    // A fresh identity binds src, controller, document-start script and permissions together.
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
        }
      })
      .onPageEnd(() => {
        if (this.active(session)) {
          this.loading = false;
        }
      })
      .onErrorReceive((event) => {
        if (event.request.isMainFrame()) {
          this.failPage(session, `无法连接（${event.error.getErrorCode()}）`);
        }
      })
      .onHttpErrorReceive((event) => {
        if (event.request.isMainFrame()) {
          this.failPage(session, `页面加载失败（HTTP ${event.response.getResponseCode()}）`);
        }
      })
      .onRenderExited(() => this.failPage(session, '页面已停止'))
      .backgroundColor($r('app.color.start_window_background'))
      .width('100%')
      .height('100%')
  }

  build() {
    Stack() {
      ForEach(this.sessions, (session: WebSession) => {
        this.remotePage(session)
      }, (session: WebSession) => session.id.toString())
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
    }.width('100%').height('100%')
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
        ForEach(this.endpoints, (endpoint: string) => {
          Button(endpoint).type(ButtonType.Normal).width('100%').enabled(!this.saving)
            .onClick(() => { this.connect(endpoint); })
        }, (endpoint: string) => endpoint)
      }.padding(24).width('100%').constraintSize({ maxWidth: 460 })
    }.width('100%').height('100%').align(Alignment.Center)
      .backgroundColor($r('app.color.start_window_background'))
  }
}
