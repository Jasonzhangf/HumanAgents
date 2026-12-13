import { common } from '@kit.AbilityKit';
import { preferences } from '@kit.ArkData';

export class EndpointStore {
  private static readonly ENDPOINTS = 'endpoints';
  private readonly prefs: preferences.Preferences;

  constructor(context: common.UIAbilityContext) {
    this.prefs = preferences.getPreferencesSync(context, { name: 'humanagent-remote' });
  }

  load(): string[] {
    const empty: string[] = [];
    return this.prefs.getSync(EndpointStore.ENDPOINTS, empty) as string[];
  }

  async save(endpoints: string[]): Promise<void> {
    this.prefs.putSync(EndpointStore.ENDPOINTS, endpoints);
    await this.prefs.flush();
  }
}
