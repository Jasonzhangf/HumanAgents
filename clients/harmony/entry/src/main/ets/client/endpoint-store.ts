import { common } from '@kit.AbilityKit';
import { preferences } from '@kit.ArkData';

export interface RelayConfig {
  relayUrl: string;
  accessToken: string;
  refreshToken?: string;
  username?: string;
  hostId?: string;
  hostName?: string;
  deviceId?: string;
}

export class EndpointStore {
  private static readonly ENDPOINTS = 'endpoints';
  private static readonly AUTO_FLOAT_ON_EXIT = 'auto_float_on_exit';
  private static readonly AUTO_CHECK_UI_OTA = 'auto_check_ui_ota';
  private static readonly RELAY_CONFIG = 'zterm_relay_config';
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

  loadAutoFloatOnExit(): boolean {
    return this.prefs.getSync(EndpointStore.AUTO_FLOAT_ON_EXIT, false) as boolean;
  }

  async saveAutoFloatOnExit(enabled: boolean): Promise<void> {
    this.prefs.putSync(EndpointStore.AUTO_FLOAT_ON_EXIT, Boolean(enabled));
    await this.prefs.flush();
  }

  loadAutoCheckUiOta(): boolean {
    return this.prefs.getSync(EndpointStore.AUTO_CHECK_UI_OTA, true) as boolean;
  }

  async saveAutoCheckUiOta(enabled: boolean): Promise<void> {
    this.prefs.putSync(EndpointStore.AUTO_CHECK_UI_OTA, Boolean(enabled));
    await this.prefs.flush();
  }

  loadRelayConfig(): RelayConfig | null {
    const raw = this.prefs.getSync(EndpointStore.RELAY_CONFIG, '') as string;
    if (!raw || !raw.trim()) {
      return null;
    }
    try {
      const parsed = JSON.parse(raw) as RelayConfig | null;
      if (parsed && typeof parsed.accessToken === 'string' && parsed.accessToken.trim()) {
        return parsed;
      }
      return null;
    } catch {
      return null;
    }
  }

  async saveRelayConfig(config: RelayConfig): Promise<void> {
    this.prefs.putSync(EndpointStore.RELAY_CONFIG, JSON.stringify(config));
    await this.prefs.flush();
  }

  async clearRelayConfig(): Promise<void> {
    this.prefs.deleteSync(EndpointStore.RELAY_CONFIG);
    await this.prefs.flush();
  }
}
