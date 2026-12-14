import { UIAbility } from '@kit.AbilityKit';
import { window } from '@kit.ArkUI';
import { hilog } from '@kit.PerformanceAnalysisKit';

const THEME_BACKGROUND = '#0b0b0c';
const THEME_FOREGROUND = '#f2f2f3';

export default class EntryAbility extends UIAbility {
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
