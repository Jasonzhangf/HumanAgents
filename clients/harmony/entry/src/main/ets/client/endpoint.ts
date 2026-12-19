/** Default base cluster endpoints pre-seeded so launch auto-connects without popping up IP config. */
export const DEFAULT_PRESET_ENDPOINTS: readonly string[] = [
  'http://100.66.1.82:10086',
  'http://192.168.0.3:10086',
];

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

/** Merges saved and preset endpoints in order, normalizing valid entries, deduplicating, and capping length. */
export function mergeCandidateEndpoints(
  saved: readonly string[],
  presets: readonly string[] = DEFAULT_PRESET_ENDPOINTS,
  limit: number = 12,
): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  const appendList = (list: readonly string[]): void => {
    for (let i = 0; i < list.length; i++) {
      if (out.length >= limit) {
        return;
      }
      const raw = list[i];
      if (typeof raw !== 'string' || !raw.trim()) {
        continue;
      }
      try {
        const normalized = normalizeEndpoint(raw);
        if (!seen.has(normalized)) {
          seen.add(normalized);
          out.push(normalized);
        }
      } catch {
        // Skip invalid stored/preset entries.
      }
    }
  };
  appendList(saved);
  appendList(presets);
  return out;
}

interface MetaEndpointPayload {
  ok?: boolean;
  advertiseUrl?: string | null;
  candidateEndpoints?: string[];
}

/** Extracts normalized candidate endpoints from a daemon `/api/meta` response JSON payload. */
export function extractCandidateEndpointsFromMeta(rawJson: string): string[] {
  try {
    const parsed = JSON.parse(rawJson) as MetaEndpointPayload | null;
    if (!parsed || parsed.ok !== true) {
      return [];
    }
    const rawList: string[] = [];
    if (typeof parsed.advertiseUrl === 'string' && parsed.advertiseUrl.trim()) {
      rawList.push(parsed.advertiseUrl);
    }
    if (Array.isArray(parsed.candidateEndpoints)) {
      for (let i = 0; i < parsed.candidateEndpoints.length; i++) {
        const item = parsed.candidateEndpoints[i];
        if (typeof item === 'string' && item.trim()) {
          rawList.push(item);
        }
      }
    }
    return mergeCandidateEndpoints(rawList, [], 12);
  } catch {
    return [];
  }
}

/** Opens the endpoint picker on boot only when no saved or preset endpoint is reachable. */
export function shouldOpenEndpointPickerOnBoot(reachableEndpoint: string | null): boolean {
  return reachableEndpoint === null;
}
