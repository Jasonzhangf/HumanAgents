import { AbilityConstant, UIAbility, Want } from '@kit.AbilityKit';
import { window } from '@kit.ArkUI';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { ingestShareWant } from '../client/inbound-reader';

const THEME_BACKGROUND = '#0b0b0c';
const THEME_FOREGROUND = '#f2f2f3';

export default class EntryAbility extends UIAbility {
  onCreate(want: Want, _launchParam: AbilityConstant.LaunchParam): void {
    this.handleIncomingShare(want);
  }

  onNewWant(want: Want, _launchParam: AbilityConstant.LaunchParam): void {
    this.handleIncomingShare(want);
  }

  onForeground(): void {
    this.context.eventHub.emit('ha:app-foreground');
  }

  onBackground(): void {
    this.context.eventHub.emit('ha:app-background');
  }

  private handleIncomingShare(want: Want): void {
    if (want.action !== 'ohos.want.action.sendData') {
      return;
    }
    // Read shared URIs immediately while HarmonyOS temporary grant is valid.
    void ingestShareWant(want).then((accepted: number) => {
      if (accepted > 0) {
        this.context.eventHub.emit('ha:inbound-ready');
      }
    }).catch((error: Object) => {
      hilog.error(0x0000, 'HumanAgent', 'Incoming share handling failed: %{public}s', String(error));
    });
  }

  onWindowStageCreate(windowStage: window.WindowStage): void {
    windowStage.loadContent('pages/Index', async (error) => {
      if (error.code) {
        hilog.error(0x0000, 'HumanAgent', 'Cannot load page: %{public}d %{public}s', error.code, error.message);
        return;
      }
      try {
        const target = windowStage.getMainWindowSync();
        await target.setWindowSystemBarProperties({
          statusBarColor: THEME_BACKGROUND,
          navigationBarColor: THEME_BACKGROUND,
          statusBarContentColor: THEME_FOREGROUND,
          navigationBarContentColor: THEME_FOREGROUND,
          isStatusBarLightIcon: true,
          isNavigationBarLightIcon: true,
          enableStatusBarAnimation: false,
          enableNavigationBarAnimation: false
        });
        target.setWindowBackgroundColor(THEME_BACKGROUND);
      } catch (styleError) {
        hilog.error(0x0000, 'HumanAgent', 'Cannot apply window style: %{public}s', String(styleError));
      }
    });
  }
}
