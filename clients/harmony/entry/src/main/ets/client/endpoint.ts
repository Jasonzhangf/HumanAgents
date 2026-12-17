/** Normalizes a remote daemon endpoint URL (port 10086 default). */
export function normalizeEndpoint(raw: string): string {
  const trimmed = raw.trim().replace(/\/+$/, '');
  if (!trimmed) {
    throw new Error('请输入节点地址');
  }
  if (trimmed.includes('://')) {
    if (!trimmed.startsWith('http://') && !trimmed.startsWith('https://')) {
      throw new Error('节点地址仅支持 HTTP 或 HTTPS');
    }
    return trimmed;
  }
  return trimmed.includes(':') ? `http://${trimmed}` : `http://${trimmed}:10086`;
}
