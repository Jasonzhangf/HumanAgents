export type InboundSource = 'superhub' | 'system_share';
export type InboundItemKind = 'image' | 'file' | 'text';

export interface InboundQueueItem {
  id: string;
  source: InboundSource;
  kind: InboundItemKind;
  name: string;
  mimeType: string;
  sizeBytes: number;
  dataUrl?: string;
  dataBase64?: string;
  text?: string;
  url?: string;
  title?: string;
}

export interface InboundClassification {
  kind: InboundItemKind;
  mimeType: string;
  needsImageTranscode: boolean;
}

export interface InboundLimitsSpec {
  maxItemsPerBatch: number;
  maxQueueItems: number;
  maxImageTranscodeThresholdBytes: number;
  maxImageDimensionPx: number;
  maxFileBytes: number;
}

export const INBOUND_LIMITS: InboundLimitsSpec = {
  maxItemsPerBatch: 9,
  maxQueueItems: 32,
  maxImageTranscodeThresholdBytes: 3 * 1024 * 1024,
  maxImageDimensionPx: 2048,
  maxFileBytes: 25 * 1024 * 1024,
};

interface MimeLookupRow {
  ext: string;
  mimeType: string;
  isImage: boolean;
  needsImageTranscode: boolean;
}

const INBOUND_MIME_TABLE: MimeLookupRow[] = [
  { ext: '.heic', mimeType: 'image/heic', isImage: true, needsImageTranscode: true },
  { ext: '.heif', mimeType: 'image/heif', isImage: true, needsImageTranscode: true },
  { ext: '.png', mimeType: 'image/png', isImage: true, needsImageTranscode: false },
  { ext: '.jpg', mimeType: 'image/jpeg', isImage: true, needsImageTranscode: false },
  { ext: '.jpeg', mimeType: 'image/jpeg', isImage: true, needsImageTranscode: false },
  { ext: '.webp', mimeType: 'image/webp', isImage: true, needsImageTranscode: false },
  { ext: '.gif', mimeType: 'image/gif', isImage: true, needsImageTranscode: false },
  { ext: '.bmp', mimeType: 'image/bmp', isImage: true, needsImageTranscode: false },
  { ext: '.svg', mimeType: 'image/svg+xml', isImage: true, needsImageTranscode: false },
  { ext: '.pdf', mimeType: 'application/pdf', isImage: false, needsImageTranscode: false },
  { ext: '.txt', mimeType: 'text/plain', isImage: false, needsImageTranscode: false },
  { ext: '.md', mimeType: 'text/markdown', isImage: false, needsImageTranscode: false },
  { ext: '.json', mimeType: 'application/json', isImage: false, needsImageTranscode: false },
  { ext: '.csv', mimeType: 'text/csv', isImage: false, needsImageTranscode: false },
  { ext: '.log', mimeType: 'text/plain', isImage: false, needsImageTranscode: false },
  { ext: '.zip', mimeType: 'application/zip', isImage: false, needsImageTranscode: false },
  { ext: '.tar', mimeType: 'application/x-tar', isImage: false, needsImageTranscode: false },
  { ext: '.gz', mimeType: 'application/gzip', isImage: false, needsImageTranscode: false },
  { ext: '.doc', mimeType: 'application/msword', isImage: false, needsImageTranscode: false },
  { ext: '.docx', mimeType: 'application/vnd.openxmlformats-officedocument.wordprocessingml.document', isImage: false, needsImageTranscode: false },
  { ext: '.xlsx', mimeType: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet', isImage: false, needsImageTranscode: false },
  { ext: '.pptx', mimeType: 'application/vnd.openxmlformats-officedocument.presentationml.presentation', isImage: false, needsImageTranscode: false },
];

function lowerExtension(fileName: string): string {
  const clean = fileName.trim().toLowerCase();
  const dot = clean.lastIndexOf('.');
  if (dot < 0) {
    return '';
  }
  return clean.slice(dot);
}

export function classifyInboundUtdAndName(utd: string, fileName: string): InboundClassification {
  const normUtd = utd.trim().toLowerCase();
  const ext = lowerExtension(fileName);

  for (let i = 0; i < INBOUND_MIME_TABLE.length; i++) {
    const row = INBOUND_MIME_TABLE[i];
    if (ext === row.ext) {
      return {
        kind: row.isImage ? 'image' : 'file',
        mimeType: row.mimeType,
        needsImageTranscode: row.needsImageTranscode,
      };
    }
  }

  if (normUtd === 'general.heif' || normUtd === 'general.heic' || normUtd.endsWith('.heic') || normUtd.endsWith('.heif')) {
    return { kind: 'image', mimeType: 'image/heif', needsImageTranscode: true };
  }
  if (normUtd === 'general.png') {
    return { kind: 'image', mimeType: 'image/png', needsImageTranscode: false };
  }
  if (normUtd === 'general.jpeg' || normUtd === 'general.jpg') {
    return { kind: 'image', mimeType: 'image/jpeg', needsImageTranscode: false };
  }
  if (normUtd === 'general.webp') {
    return { kind: 'image', mimeType: 'image/webp', needsImageTranscode: false };
  }
  if (normUtd === 'general.gif') {
    return { kind: 'image', mimeType: 'image/gif', needsImageTranscode: false };
  }
  if (normUtd === 'general.image' || normUtd.includes('image')) {
    return { kind: 'image', mimeType: 'image/jpeg', needsImageTranscode: false };
  }
  if (normUtd === 'general.plain-text' || normUtd === 'general.hyperlink') {
    return { kind: 'text', mimeType: 'text/plain', needsImageTranscode: false };
  }
  if (normUtd === 'general.pdf') {
    return { kind: 'file', mimeType: 'application/pdf', needsImageTranscode: false };
  }
  return { kind: 'file', mimeType: 'application/octet-stream', needsImageTranscode: false };
}

export function extractFileNameFromUri(uri: string, fallbackTitle: string = ''): string {
  const raw = uri.trim();
  const withoutQuery = raw.split('?')[0].split('#')[0];
  const lastSlash = withoutQuery.lastIndexOf('/');
  const segment = lastSlash >= 0 ? withoutQuery.slice(lastSlash + 1) : withoutQuery;
  let decoded = segment;
  try {
    decoded = decodeURIComponent(segment);
  } catch {
    decoded = segment;
  }
  const candidate = decoded.trim();
  if (candidate.length > 0 && candidate !== '/') {
    return candidate.slice(0, 120);
  }
  const fallback = fallbackTitle.trim();
  if (fallback.length > 0) {
    return fallback.slice(0, 120);
  }
  return 'shared-attachment';
}

export class InboundItemQueue {
  private readonly items: InboundQueueItem[] = [];
  private readonly maxItems: number;

  constructor(maxItems: number = INBOUND_LIMITS.maxQueueItems) {
    this.maxItems = Math.max(1, maxItems);
  }

  enqueue(item: InboundQueueItem): void {
    if (this.items.length >= this.maxItems) {
      this.items.shift();
    }
    this.items.push(item);
  }

  takeNext(): InboundQueueItem | null {
    const next = this.items.shift();
    return next ?? null;
  }

  size(): number {
    return this.items.length;
  }

  clear(): void {
    this.items.length = 0;
  }
}
