import { common, Want } from '@kit.AbilityKit';
import { floatingBall } from '@kit.ArkUI';
import { BusinessError } from '@kit.BasicServicesKit';
import { http } from '@kit.NetworkKit';
import { hilog } from '@kit.PerformanceAnalysisKit';
import {
  CeoFloatingSnapshot,
  createIdleCeoFloatingSnapshot,
  parseCeoSnapshotFromDaemonResponse,
  resolveCeoFloatingVisual,
} from './floating-state';

const POLL_INTERVAL_MS = 6000;
const ACL_MISSING_MESSAGE = '系统跨应用悬浮球需在 AGC 签名配置中申请 ohos.permission.USE_FLOAT_BALL 权限；当前请使用应用内贴边半透明 CEO 助手球。';

export interface GlobalFloatStartResult {
  started: boolean;
  needsAcl: boolean;
  reason?: string;
}

export interface GlobalFloatingAdapter {
  readonly backendKind: 'floatingBall';
  isRunning(): boolean;
  setAutoStart(enabled: boolean): void;
  prepareAutoStart(): Promise<void>;
  start(): Promise<GlobalFloatStartResult>;
  stop(): Promise<void>;
  update(snapshot: CeoFloatingSnapshot): void;
  destroy(): void;
}

/**
 * Official HarmonyOS `@ohos.window.floatingBall` system assistant orb adapter.
 * Intentionally avoids falling back to oversized video picture-in-picture preview rectangles.
 * Clicking the orb restores the main window straight into the quick CEO assistant chat drawer.
 */
class HarmonyFloatingBallAdapter implements GlobalFloatingAdapter {
  readonly backendKind: 'floatingBall' = 'floatingBall';
  private readonly context: common.UIAbilityContext;
  private readonly onOpenQuickCeo: () => void;
  private controller: floatingBall.FloatingBallController | null = null;
  private running: boolean = false;
  private autoStartEnabled: boolean = false;
  private snapshot: CeoFloatingSnapshot = createIdleCeoFloatingSnapshot('');
  private pollTimerId: number = -1;

  constructor(context: common.UIAbilityContext, onOpenQuickCeo: () => void) {
    this.context = context;
    this.onOpenQuickCeo = onOpenQuickCeo;
  }

  isRunning(): boolean {
    return this.running;
  }

  setAutoStart(enabled: boolean): void {
    this.autoStartEnabled = enabled;
  }

  async prepareAutoStart(): Promise<void> {
    // Official floatingBall does not register a PiP auto-start controller in advance.
  }

  private buildParams(snapshot: CeoFloatingSnapshot): floatingBall.FloatingBallParams {
    const spec = resolveCeoFloatingVisual(snapshot.stateId);
    const countSuffix = snapshot.badgeCount > 0 ? ` ${snapshot.badgeCount > 9 ? '9+' : snapshot.badgeCount}` : '';
    const title = `CEO ${spec.shortLabel}${countSuffix}`;
    const content = snapshot.headline || spec.defaultTitle;
    return {
      template: floatingBall.FloatingBallTemplate.NORMAL,
      title,
      content,
      backgroundColor: spec.accentHex,
    };
  }

  private async ensureController(): Promise<floatingBall.FloatingBallController | null> {
    if (this.controller) {
      return this.controller;
    }
    if (!floatingBall.isFloatingBallEnabled()) {
      hilog.warn(0x0000, 'HumanAgent', 'System floatingBall is not enabled on current device');
      return null;
    }
    const ctrl = await floatingBall.create({ context: this.context });
    ctrl.on('stateChange', (state: floatingBall.FloatingBallState) => {
      if (state === floatingBall.FloatingBallState.STARTED) {
        this.running = true;
        this.startPolling();
      } else if (state === floatingBall.FloatingBallState.STOPPED) {
        this.running = false;
        this.stopPolling();
      }
    });
    ctrl.on('click', () => {
      const want: Want = {
        bundleName: this.context.abilityInfo.bundleName,
        abilityName: this.context.abilityInfo.name,
      };
      void ctrl.restoreMainWindow(want).then(() => {
        this.onOpenQuickCeo();
      }).catch((err: Object) => {
        hilog.warn(0x0000, 'HumanAgent', 'restoreMainWindow from floatingBall failed: %{public}s', String(err));
        this.onOpenQuickCeo();
      });
    });
    this.controller = ctrl;
    return ctrl;
  }

  async start(): Promise<GlobalFloatStartResult> {
    try {
      const ctrl = await this.ensureController();
      if (!ctrl) {
        return {
          started: false,
          needsAcl: false,
          reason: '当前设备暂不支持系统悬浮球，请使用应用内贴边 CEO 助手球。',
        };
      }
      await ctrl.startFloatingBall(this.buildParams(this.snapshot));
      this.running = true;
      this.startPolling();
      return { started: true, needsAcl: false };
    } catch (error) {
      const err = error as BusinessError;
      const code = err?.code;
      hilog.warn(0x0000, 'HumanAgent', 'Start floatingBall failed code=%{public}d msg=%{public}s', code ?? -1, String(error));
      this.running = false;
      if (code === 201 || code === 801) {
        return {
          started: false,
          needsAcl: code === 201,
          reason: ACL_MISSING_MESSAGE,
        };
      }
      return {
        started: false,
        needsAcl: false,
        reason: ACL_MISSING_MESSAGE,
      };
    }
  }

  async stop(): Promise<void> {
    this.stopPolling();
    if (!this.controller) {
      this.running = false;
      return;
    }
    try {
      await this.controller.stopFloatingBall();
    } catch (error) {
      hilog.warn(0x0000, 'HumanAgent', 'Stop floatingBall failed: %{public}s', String(error));
    } finally {
      this.running = false;
    }
  }

  update(snapshot: CeoFloatingSnapshot): void {
    this.snapshot = snapshot;
    if (this.running && this.controller) {
      void this.controller.updateFloatingBall(this.buildParams(snapshot)).catch((error: Object) => {
        hilog.warn(0x0000, 'HumanAgent', 'Update floatingBall failed: %{public}s', String(error));
      });
    }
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
      hilog.warn(0x0000, 'HumanAgent', 'floatingBall background poll failed: %{public}s', String(error));
    } finally {
      client.destroy();
    }
  }

  destroy(): void {
    this.stopPolling();
    if (this.controller) {
      try {
        this.controller.off('stateChange');
        this.controller.off('click');
      } catch (error) {
        hilog.warn(0x0000, 'HumanAgent', 'floatingBall listener cleanup failed: %{public}s', String(error));
      }
      this.controller = null;
    }
    this.running = false;
  }
}

export class GlobalFloatingController {
  private readonly adapter: GlobalFloatingAdapter;
  private snapshot: CeoFloatingSnapshot = createIdleCeoFloatingSnapshot('');

  constructor(
    context: common.UIAbilityContext,
    onOpenQuickCeo: () => void,
  ) {
    this.adapter = new HarmonyFloatingBallAdapter(context, onOpenQuickCeo);
  }

  getBackendKind(): 'floatingBall' {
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

  async start(): Promise<GlobalFloatStartResult> {
    this.adapter.update(this.snapshot);
    return await this.adapter.start();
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
