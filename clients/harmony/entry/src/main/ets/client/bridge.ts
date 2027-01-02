interface PickerCommand {
  action: string;
  url?: string;
  baseUrl?: string;
  enabled?: boolean;
  stateId?: string;
  motion?: string;
  colorToken?: string;
  badgeCount?: number;
  statusText?: string;
  headline?: string;
  endpoint?: string;
  agentKey?: string;
  sessionId?: string;
  payloadJson?: string;
  authToken?: string;
  relayConfig?: Object;
  manifestJson?: string;
  fileName?: string;
  offset?: number;
  base64?: string;
  buildId?: string;
  manual?: boolean;
}

export interface SessionCacheBridgeHandlers {
  getSession: (endpoint: string, agentKey: string, sessionId: string) => Object | null;
  putSession: (payloadJson: string) => Object | null;
  getSummaries: (endpoint: string) => Object | null;
  putSummaries: (endpoint: string, payloadJson: string) => Object | null;
  evict: () => number;
}

type SessionCacheActionFn = (command: PickerCommand, handlers: SessionCacheBridgeHandlers) => string;

const SESSION_CACHE_ACTION_HANDLERS: Record<string, SessionCacheActionFn> = {
  sessionCacheGet: (command, handlers) => JSON.stringify({
    ok: true,
    entry: handlers.getSession(
      String(command.endpoint ?? ''),
      String(command.agentKey ?? ''),
      String(command.sessionId ?? ''),
    ),
  }),
  sessionCachePut: (command, handlers) => JSON.stringify({
    ok: true,
    entry: handlers.putSession(String(command.payloadJson ?? '')),
  }),
  sessionCacheGetSummaries: (command, handlers) => JSON.stringify({
    ok: true,
    summaries: handlers.getSummaries(String(command.endpoint ?? '')),
  }),
  sessionCachePutSummaries: (command, handlers) => JSON.stringify({
    ok: true,
    summaries: handlers.putSummaries(String(command.endpoint ?? ''), String(command.payloadJson ?? '')),
  }),
  sessionCacheEvict: (_command, handlers) => JSON.stringify({
    ok: true,
    evicted: handlers.evict(),
  }),
};

export class EndpointPickerBridge {
  private readonly openPicker: () => void;
  private readonly openExternal?: (url: string) => void;
  private readonly switchEndpoint?: (baseUrl: string) => void;
  private readonly syncCeoFloatingState?: (payload: Object) => void;
  private readonly toggleGlobalFloatingWindow?: (enabled: boolean) => void;
  private readonly takeInboundItem?: () => Object | null;
  private readonly setAutoFloatOnExit?: (enabled: boolean) => void;
  private readonly saveRelayConfig?: (cfg: Object) => void;
  private readonly clearRelayConfig?: () => void;
  private readonly checkUiBundleUpdate?: () => void;
  private readonly uiOtaBegin?: (manifestJson: string) => boolean;
  private readonly uiOtaChunk?: (fileName: string, offset: number, base64: string) => boolean;
  private readonly uiOtaCommit?: (buildId: string, manual: boolean) => boolean;
  private readonly getUiOtaStatus?: () => Object;
  private readonly setAutoCheckUiOta?: (enabled: boolean) => void;
  private readonly confirmUiOtaBootHealthy?: () => boolean;
  private readonly rollbackUiOta?: () => Object;
  private readonly applyPendingUiOta?: () => void;
  private readonly sessionCache?: SessionCacheBridgeHandlers;

  constructor(
    openPicker: () => void,
    openExternal?: (url: string) => void,
    switchEndpoint?: (baseUrl: string) => void,
    syncCeoFloatingState?: (payload: Object) => void,
    toggleGlobalFloatingWindow?: (enabled: boolean) => void,
    takeInboundItem?: () => Object | null,
    setAutoFloatOnExit?: (enabled: boolean) => void,
    saveRelayConfig?: (cfg: Object) => void,
    clearRelayConfig?: () => void,
    checkUiBundleUpdate?: () => void,
    uiOtaBegin?: (manifestJson: string) => boolean,
    uiOtaChunk?: (fileName: string, offset: number, base64: string) => boolean,
    uiOtaCommit?: (buildId: string, manual: boolean) => boolean,
    getUiOtaStatus?: () => Object,
    setAutoCheckUiOta?: (enabled: boolean) => void,
    confirmUiOtaBootHealthy?: () => boolean,
    rollbackUiOta?: () => Object,
    applyPendingUiOta?: () => void,
    sessionCache?: SessionCacheBridgeHandlers,
  ) {
    this.openPicker = openPicker;
    this.openExternal = openExternal;
    this.switchEndpoint = switchEndpoint;
    this.syncCeoFloatingState = syncCeoFloatingState;
    this.toggleGlobalFloatingWindow = toggleGlobalFloatingWindow;
    this.takeInboundItem = takeInboundItem;
    this.setAutoFloatOnExit = setAutoFloatOnExit;
    this.saveRelayConfig = saveRelayConfig;
    this.clearRelayConfig = clearRelayConfig;
    this.checkUiBundleUpdate = checkUiBundleUpdate;
    this.uiOtaBegin = uiOtaBegin;
    this.uiOtaChunk = uiOtaChunk;
    this.uiOtaCommit = uiOtaCommit;
    this.getUiOtaStatus = getUiOtaStatus;
    this.setAutoCheckUiOta = setAutoCheckUiOta;
    this.confirmUiOtaBootHealthy = confirmUiOtaBootHealthy;
    this.rollbackUiOta = rollbackUiOta;
    this.applyPendingUiOta = applyPendingUiOta;
    this.sessionCache = sessionCache;
  }

  postCommand(json: string): string {
    if (typeof json !== 'string') {
      throw new Error('原生命令必须是 JSON 字符串');
    }
    const command = JSON.parse(json) as PickerCommand | null;
    const actionKey = typeof command?.action === 'string' ? command.action : '';
    const cacheHandler = SESSION_CACHE_ACTION_HANDLERS[actionKey];
    if (cacheHandler && command) {
      return this.sessionCache ? cacheHandler(command, this.sessionCache) : '{"ok":false,"error":"session cache unavailable"}';
    }
    switch (command?.action) {
      case 'openEndpointPicker': {
        this.openPicker();
        return '{"ok":true}';
      }
      case 'openExternal': {
        const rawUrl = typeof command.url === 'string' ? command.url.trim() : '';
        if (!/^https?:\/\//i.test(rawUrl)) {
          throw new Error('外部链接仅支持 HTTP 或 HTTPS');
        }
        if (!this.openExternal) {
          throw new Error('不支持此原生命令');
        }
        this.openExternal(rawUrl);
        return '{"ok":true}';
      }
      case 'switchEndpoint': {
        const rawBaseUrl = typeof command.baseUrl === 'string' ? command.baseUrl.trim() : '';
        if (!rawBaseUrl) {
          throw new Error('请输入节点地址');
        }
        if (!this.switchEndpoint) {
          throw new Error('不支持此原生命令');
        }
        this.switchEndpoint(rawBaseUrl);
        return '{"ok":true}';
      }
      case 'syncCeoFloatingState': {
        if (!this.syncCeoFloatingState) {
          throw new Error('不支持此原生命令');
        }
        this.syncCeoFloatingState(command as Object);
        return '{"ok":true}';
      }
      case 'toggleGlobalFloatingWindow': {
        if (!this.toggleGlobalFloatingWindow) {
          throw new Error('不支持此原生命令');
        }
        this.toggleGlobalFloatingWindow(Boolean(command.enabled));
        return '{"ok":true}';
      }
      case 'takeInboundItem': {
        if (!this.takeInboundItem) {
          return '{"ok":true,"item":null}';
        }
        const item = this.takeInboundItem();
        return JSON.stringify({ ok: true, item });
      }
      case 'setAutoFloatOnExit': {
        if (!this.setAutoFloatOnExit) {
          throw new Error('不支持此原生命令');
        }
        this.setAutoFloatOnExit(Boolean(command.enabled));
        return '{"ok":true}';
      }
      case 'setAutoCheckUiOta': {
        if (!this.setAutoCheckUiOta) {
          throw new Error('不支持此原生命令');
        }
        this.setAutoCheckUiOta(Boolean(command.enabled));
        return '{"ok":true}';
      }
      case 'saveRelayConfig': {
        if (this.saveRelayConfig && command.relayConfig) {
          this.saveRelayConfig(command.relayConfig);
        }
        return '{"ok":true}';
      }
      case 'clearRelayConfig': {
        if (this.clearRelayConfig) {
          this.clearRelayConfig();
        }
        return '{"ok":true}';
      }
      case 'checkUiBundleUpdate': {
        if (this.checkUiBundleUpdate) {
          this.checkUiBundleUpdate();
        }
        return '{"ok":true}';
      }
      case 'uiOtaBegin': {
        const ok = this.uiOtaBegin ? this.uiOtaBegin(String(command.manifestJson ?? '')) : false;
        return JSON.stringify({ ok });
      }
      case 'uiOtaChunk': {
        const ok = this.uiOtaChunk
          ? this.uiOtaChunk(String(command.fileName ?? ''), Number(command.offset ?? 0), String(command.base64 ?? ''))
          : false;
        return JSON.stringify({ ok });
      }
      case 'uiOtaCommit': {
        const ok = this.uiOtaCommit
          ? this.uiOtaCommit(String(command.buildId ?? ''), Boolean(command.manual))
          : false;
        return JSON.stringify({ ok });
      }
      case 'getUiOtaStatus': {
        const status = this.getUiOtaStatus ? this.getUiOtaStatus() : {};
        return JSON.stringify({ ok: true, status });
      }
      case 'confirmUiOtaBootHealthy': {
        const ok = this.confirmUiOtaBootHealthy ? this.confirmUiOtaBootHealthy() : false;
        return JSON.stringify({ ok });
      }
      case 'rollbackUiOta': {
        const result = this.rollbackUiOta ? this.rollbackUiOta() : { rolledBack: false };
        return JSON.stringify({ ok: true, result });
      }
      case 'applyPendingUiOta': {
        if (this.applyPendingUiOta) {
          this.applyPendingUiOta();
        }
        return '{"ok":true}';
      }
      default:
        throw new Error('不支持此原生命令');
    }
  }
}

interface ProxyUrlPermission {
  scheme: string;
  host: string;
  port: string;
  path: string;
}

interface ProxyPermission {
  javascriptProxyPermission: { urlPermissionList: ProxyUrlPermission[] };
}

export function pickerProxyPermission(scheme: string, host: string, port: string): string {
  const config: ProxyPermission = {
    javascriptProxyPermission: {
      urlPermissionList: [{ scheme, host, port, path: '/*' }]
    }
  };
  return JSON.stringify(config);
}
