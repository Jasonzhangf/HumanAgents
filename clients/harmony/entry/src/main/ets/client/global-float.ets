import { common, Want } from '@kit.AbilityKit';
import { BuilderNode, FrameNode, NodeController, PiPWindow, UIContext } from '@kit.ArkUI';
import { http } from '@kit.NetworkKit';
import { hilog } from '@kit.PerformanceAnalysisKit';
import {
  CEO_PIP_WINDOW_SPEC,
  CeoFloatingSnapshot,
  createIdleCeoFloatingSnapshot,
  parseCeoSnapshotFromDaemonResponse,
  resolveCeoFloatingVisual,
} from './floating-state';

const POLL_INTERVAL_MS = 6000;

@Component
struct CeoPipCard {
  @Prop snapshot: CeoFloatingSnapshot = createIdleCeoFloatingSnapshot('');
  @State private pulseScale: number = 1.0;
  @State private haloOpacity: number = 0.72;
  private lastMotionKey: string = '';

  aboutToAppear(): void {
    this.syncMotion();
  }

  private syncMotion(): void {
    const spec = resolveCeoFloatingVisual(this.snapshot.stateId);
    const key = `${spec.id}:${spec.durationMs}`;
    if (key === this.lastMotionKey) {
      return;
    }
    this.lastMotionKey = key;
    if (spec.durationMs <= 0) {
      this.pulseScale = 1.0;
      this.haloOpacity = 0.35;
      return;
    }
    this.pulseScale = 1.0;
    this.haloOpacity = 0.42;
    this.getUIContext().animateTo({
      duration: spec.durationMs,
      curve: Curve.EaseInOut,
      iterations: -1,
      playMode: PlayMode.Alternate,
    }, () => {
      this.pulseScale = spec.motion === 'pulse-fast' ? 1.24 : 1.14;
      this.haloOpacity = 0.92;
    });
  }

  private currentSpec() {
    return resolveCeoFloatingVisual(this.snapshot.stateId);
  }

  build() {
    Stack({ alignContent: Alignment.Center }) {
      Circle()
        .width('94%')
        .aspectRatio(1)
        .fill(this.currentSpec().haloHex)
        .opacity(this.haloOpacity * 0.42)
        .scale({ x: this.pulseScale, y: this.pulseScale })

      Column({ space: 2 }) {
        Text(this.snapshot.badgeCount > 0 ? (this.snapshot.badgeCount > 9 ? '9+' : `${this.snapshot.badgeCount}`) : 'CEO')
          .fontSize(this.snapshot.badgeCount > 0 ? 28 : 22)
          .fontWeight(FontWeight.Bold)
          .fontColor('#ffffff')
          .maxLines(1)
        Text(this.currentSpec().shortLabel)
          .fontSize(15)
          .fontWeight(FontWeight.Medium)
          .fontColor(this.currentSpec().textTintHex)
          .maxLines(1)
      }
      .width('84%')
      .aspectRatio(1)
      .borderRadius(999)
      .justifyContent(FlexAlign.Center)
      .alignItems(HorizontalAlign.Center)
      .backgroundColor(this.currentSpec().orbBgRgba)
      .border({ width: 2.5, color: this.currentSpec().accentHex })
      .opacity(CEO_PIP_WINDOW_SPEC.orbOpacity)
    }
    .width('100%')
    .height('100%')
    .backgroundColor(Color.Transparent)
  }
}

@Builder
function buildCeoPipCard(snapshot: CeoFloatingSnapshot) {
  CeoPipCard({ snapshot: snapshot })
}

export class CeoPipNodeController extends NodeController {
  private rootNode: BuilderNode<[CeoFloatingSnapshot]> | null = null;
  private latestSnapshot: CeoFloatingSnapshot = createIdleCeoFloatingSnapshot('');

  makeNode(_uiContext: UIContext): FrameNode | null {
    if (this.rootNode) {
      return this.rootNode.getFrameNode();
    }
    return null;
  }

  init(uiContext: UIContext, initial: CeoFloatingSnapshot): void {
    this.latestSnapshot = initial;
    if (!this.rootNode) {
      this.rootNode = new BuilderNode<[CeoFloatingSnapshot]>(uiContext);
      this.rootNode.build(wrapBuilder(buildCeoPipCard), initial);
    } else {
      this.rootNode.update(initial);
    }
  }

  updateSnapshot(snapshot: CeoFloatingSnapshot): void {
    this.latestSnapshot = snapshot;
    if (this.rootNode) {
      try {
        this.rootNode.update(snapshot);
      } catch (error) {
        hilog.warn(0x0000, 'HumanAgent', 'PiP rootNode.update failed: %{public}s', String(error));
      }
    }
  }

  dispose(): void {
    if (this.rootNode) {
      this.rootNode.dispose();
      this.rootNode = null;
    }
  }
}

export interface GlobalFloatingAdapter {
  readonly backendKind: 'pip' | 'floatingBall';
  isRunning(): boolean;
  setAutoStart(enabled: boolean): void;
  prepareAutoStart(): Promise<void>;
  start(): Promise<void>;
  stop(): Promise<void>;
  update(snapshot: CeoFloatingSnapshot): void;
  destroy(): void;
}

class PipGlobalFloatingAdapter implements GlobalFloatingAdapter {
  readonly backendKind: 'pip' | 'floatingBall' = 'pip';
  private readonly context: common.UIAbilityContext;
  private readonly uiContext: UIContext;
  private readonly xComponentController: XComponentController;
  private readonly onRestoreToCeo: () => void;
  private readonly nodeController: CeoPipNodeController = new CeoPipNodeController();
  private pipController: PiPWindow.PiPController | null = null;
  private running: boolean = false;
  private autoStartEnabled: boolean = true;
  private snapshot: CeoFloatingSnapshot = createIdleCeoFloatingSnapshot('');
  private pollTimerId: number = -1;

  constructor(
    context: common.UIAbilityContext,
    uiContext: UIContext,
    xComponentController: XComponentController,
    onRestoreToCeo: () => void,
  ) {
    this.context = context;
    this.uiContext = uiContext;
    this.xComponentController = xComponentController;
    this.onRestoreToCeo = onRestoreToCeo;
  }

  isRunning(): boolean {
    return this.running;
  }

  setAutoStart(enabled: boolean): void {
    this.autoStartEnabled = enabled;
    if (this.pipController) {
      try {
        this.pipController.setAutoStartEnabled(enabled);
      } catch (error) {
        hilog.warn(0x0000, 'HumanAgent', 'PiP setAutoStartEnabled failed: %{public}s', String(error));
      }
    } else if (enabled) {
      void this.prepareAutoStart();
    }
  }

  async prepareAutoStart(): Promise<void> {
    if (!this.autoStartEnabled) {
      return;
    }
    try {
      const controller = await this.ensureController();
      controller?.setAutoStartEnabled(true);
    } catch (error) {
      hilog.warn(0x0000, 'HumanAgent', 'PiP prepareAutoStart failed: %{public}s', String(error));
    }
  }

  private async ensureController(): Promise<PiPWindow.PiPController | null> {
    if (this.pipController) {
      return this.pipController;
    }
    if (!PiPWindow.isPiPEnabled()) {
      hilog.warn(0x0000, 'HumanAgent', 'PiPWindow is disabled on current device');
      return null;
    }
    this.nodeController.init(this.uiContext, this.snapshot);
    const config: PiPWindow.PiPConfiguration = {
      context: this.context,
      componentController: this.xComponentController,
      templateType: PiPWindow.PiPTemplateType.VIDEO_LIVE,
      contentWidth: CEO_PIP_WINDOW_SPEC.contentWidth,
      contentHeight: CEO_PIP_WINDOW_SPEC.contentHeight,
      controlGroups: [],
      customUIController: this.nodeController,
      defaultWindowSizeType: CEO_PIP_WINDOW_SPEC.defaultWindowSizeType,
    };
    const controller = await PiPWindow.create(config);
    controller.setAutoStartEnabled(this.autoStartEnabled);
    controller.on('stateChange', (state: PiPWindow.PiPState, reason: string) => {
      hilog.info(0x0000, 'HumanAgent', 'PiP state=%{public}d reason=%{public}s', state, reason);
      if (state === PiPWindow.PiPState.STARTED) {
        this.running = true;
        this.startPolling();
      } else if (state === PiPWindow.PiPState.ABOUT_TO_RESTORE) {
        this.onRestoreToCeo();
      } else if (state === PiPWindow.PiPState.STOPPED || state === PiPWindow.PiPState.ERROR) {
        this.running = false;
        this.stopPolling();
      }
    });
    this.pipController = controller;
    return controller;
  }

  async start(): Promise<void> {
    try {
      const controller = await this.ensureController();
      if (!controller) {
        return;
      }
      await controller.startPiP();
      this.running = true;
      this.startPolling();
    } catch (error) {
      hilog.error(0x0000, 'HumanAgent', 'Start PiP global float failed: %{public}s', String(error));
    }
  }

  async stop(): Promise<void> {
    this.stopPolling();
    if (!this.pipController) {
      this.running = false;
      return;
    }
    try {
      await this.pipController.stopPiP();
    } catch (error) {
      hilog.warn(0x0000, 'HumanAgent', 'Stop PiP global float failed: %{public}s', String(error));
    } finally {
      this.running = false;
    }
  }

  update(snapshot: CeoFloatingSnapshot): void {
    this.snapshot = snapshot;
    this.nodeController.updateSnapshot(snapshot);
  }

  private startPolling(): void {
    if (this.pollTimerId >= 0) {
      return;
    }
    this.pollTimerId = setInterval(() => {
      void this.pollDaemonOnce();
    }, POLL_INTERVAL_MS);
  }

  private stopPolling(): void {
    if (this.pollTimerId >= 0) {
      clearInterval(this.pollTimerId);
      this.pollTimerId = -1;
    }
  }

  private async pollDaemonOnce(): Promise<void> {
    const baseUrl = this.snapshot.endpoint.trim().replace(/\/+$/, '');
    if (!baseUrl) {
      return;
    }
    const client = http.createHttp();
    try {
      const headers: Record<string, string> = {};
      if (this.snapshot.authToken) {
        headers['Authorization'] = `Bearer ${this.snapshot.authToken}`;
      }
      const res = await client.request(`${baseUrl}/api/state/snapshot?activeLimit=40`, {
        method: http.RequestMethod.GET,
        header: headers,
        connectTimeout: 4000,
        readTimeout: 4000,
        expectDataType: http.HttpDataType.STRING,
      });
      if (res.responseCode >= 200 && res.responseCode < 300 && typeof res.result === 'string') {
        const next = parseCeoSnapshotFromDaemonResponse(res.result, baseUrl, 0, this.snapshot.authToken);
        this.update(next);
      }
    } catch (error) {
      hilog.warn(0x0000, 'HumanAgent', 'PiP background poll failed: %{public}s', String(error));
    } finally {
      client.destroy();
    }
  }

  destroy(): void {
    this.stopPolling();
    if (this.pipController) {
      try {
        this.pipController.off('stateChange');
      } catch (error) {
        hilog.warn(0x0000, 'HumanAgent', 'PiP listener cleanup failed: %{public}s', String(error));
      }
      this.pipController = null;
    }
    this.running = false;
    this.nodeController.dispose();
  }
}

/**
 * Reserved adapter slot for official HarmonyOS `@ohos.window.floatingBall` (system flash ball).
 * Activation requires `ohos.permission.USE_FLOAT_BALL` inside an AGC-approved `.p7b` profile.
 * Intentionally avoids invoking restricted APIs while `allowed-acls` is empty.
 */
class FloatingBallReservedAdapter implements GlobalFloatingAdapter {
  readonly backendKind: 'pip' | 'floatingBall' = 'floatingBall';
  private running: boolean = false;
  private readonly context: common.UIAbilityContext;

  constructor(context: common.UIAbilityContext) {
    this.context = context;
  }

  isRunning(): boolean {
    return this.running;
  }

  setAutoStart(_enabled: boolean): void {
  }

  async prepareAutoStart(): Promise<void> {
  }

  async start(): Promise<void> {
    const _want: Want = {
      bundleName: this.context.abilityInfo.bundleName,
      abilityName: this.context.abilityInfo.name,
    };
    hilog.info(0x0000, 'HumanAgent', 'FloatingBall reserved adapter awaiting USE_FLOAT_BALL ACL profile');
    this.running = false;
  }

  async stop(): Promise<void> {
    this.running = false;
  }

  update(_snapshot: CeoFloatingSnapshot): void {
  }

  destroy(): void {
    this.running = false;
  }
}

export class GlobalFloatingController {
  private readonly adapter: GlobalFloatingAdapter;
  private snapshot: CeoFloatingSnapshot = createIdleCeoFloatingSnapshot('');

  constructor(
    context: common.UIAbilityContext,
    uiContext: UIContext,
    xComponentController: XComponentController,
    onRestoreToCeo: () => void,
    useReservedFloatingBall: boolean = false,
  ) {
    this.adapter = useReservedFloatingBall
      ? new FloatingBallReservedAdapter(context)
      : new PipGlobalFloatingAdapter(context, uiContext, xComponentController, onRestoreToCeo);
  }

  getBackendKind(): 'pip' | 'floatingBall' {
    return this.adapter.backendKind;
  }

  isRunning(): boolean {
    return this.adapter.isRunning();
  }

  setAutoStart(enabled: boolean): void {
    this.adapter.setAutoStart(enabled);
  }

  async prepareAutoStart(): Promise<void> {
    await this.adapter.prepareAutoStart();
  }

  async start(): Promise<void> {
    this.adapter.update(this.snapshot);
    await this.adapter.start();
  }

  async stop(): Promise<void> {
    await this.adapter.stop();
  }

  update(snapshot: CeoFloatingSnapshot): void {
    this.snapshot = snapshot;
    this.adapter.update(snapshot);
  }

  destroy(): void {
    this.adapter.destroy();
  }
}
