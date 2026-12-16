interface PickerCommand {
  action: string;
}

export class EndpointPickerBridge {
  private readonly openPicker: () => void;

  constructor(openPicker: () => void) {
    this.openPicker = openPicker;
  }

  postCommand(json: string): string {
    if (typeof json !== 'string') {
      throw new Error('原生命令必须是 JSON 字符串');
    }
    const command = JSON.parse(json) as PickerCommand | null;
    if (command?.action !== 'openEndpointPicker') {
      throw new Error('不支持此原生命令');
    }
    this.openPicker();
    return '{"ok":true}';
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
