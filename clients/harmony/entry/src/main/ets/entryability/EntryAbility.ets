import { UIAbility } from '@kit.AbilityKit';
import { window } from '@kit.ArkUI';
import { hilog } from '@kit.PerformanceAnalysisKit';

const THEME_BACKGROUND = '#0b0b0c';
const THEME_FOREGROUND = '#f2f2f3';

export default class EntryAbility extends UIAbility {
  onWindowStageCreate(windowStage: window.WindowStage): void {
    try {
      const target = windowStage.getMainWindowSync();
      target.setWindowBackgroundColor(THEME_BACKGROUND);
      target.setWindowSystemBarProperties({
        statusBarColor: THEME_BACKGROUND,
        navigationBarColor: THEME_BACKGROUND,
        statusBarContentColor: THEME_FOREGROUND,
        navigationBarContentColor: THEME_FOREGROUND,
        isStatusBarLightIcon: true,
        isNavigationBarLightIcon: true,
        enableStatusBarAnimation: false,
        enableNavigationBarAnimation: false
      }).catch((error: Error) => {
        hilog.error(0x0000, 'HumanAgent', 'Cannot apply system bar style: %{public}s', error.message);
      });
    } catch (error) {
      hilog.error(0x0000, 'HumanAgent', 'Cannot apply window style: %{public}s', String(error));
    }
    windowStage.loadContent('pages/Index', (error) => {
      if (error.code) {
        hilog.error(0x0000, 'HumanAgent', 'Cannot load page: %{public}d %{public}s', error.code, error.message);
      }
    });
  }
}
