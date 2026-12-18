interface PickerCommand {
  action: string;
  url?: string;
  baseUrl?: string;
}

export class EndpointPickerBridge {
  private readonly openPicker: () => void;
  private readonly openExternal?: (url: string) => void;
  private readonly switchEndpoint?: (baseUrl: string) => void;

  constructor(
    openPicker: () => void,
    openExternal?: (url: string) => void,
    switchEndpoint?: (baseUrl: string) => void,
  ) {
    this.openPicker = openPicker;
    this.openExternal = openExternal;
    this.switchEndpoint = switchEndpoint;
  }

  postCommand(json: string): string {
    if (typeof json !== 'string') {
      throw new Error('原生命令必须是 JSON 字符串');
    }
    const command = JSON.parse(json) as PickerCommand | null;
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
