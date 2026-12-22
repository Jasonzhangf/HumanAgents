/**
 * Operator layer: sole owner of checkpoint formatting and safe Markdown/HTML/Mermaid/Table projection.
 * Exports elapsed, document path, Markdown, GFM Table, Mermaid SVG, inline HTML card, and 3-layer checkpoint helpers.
 */

import { esc, formatElapsedSeconds } from './task-tree.js';

export function formatElapsed(iso) {
  const parsed = Date.parse(iso);
  if (!Number.isFinite(parsed)) return '0.0s';
  return formatElapsedSeconds(Math.max(0, Date.now() - parsed));
}

export function formatElapsedChinese(iso, endIso = null) {
  const startMs = Date.parse(iso);
  if (!Number.isFinite(startMs)) return '已处理 0 秒';
  const endMs = endIso ? Date.parse(endIso) : Date.now();
  const refMs = Number.isFinite(endMs) ? endMs : Date.now();
  const totalSecs = Math.max(0, Math.floor((refMs - startMs) / 1000));
  if (totalSecs < 60) return `已处理 ${totalSecs} 秒`;
  const hours = Math.floor(totalSecs / 3600);
  const mins = Math.floor((totalSecs % 3600) / 60);
  const secs = totalSecs % 60;
  if (hours > 0) return `已处理 ${hours} 小时 ${mins} 分`;
  return `已处理 ${mins} 分 ${secs} 秒`;
}

const TEXT_FILE_EXT_GROUP = 'md|markdown|mdx|txt|json|jsonl|ya?ml|toml|rs|ts|tsx|js|jsx|mjs|cjs|py|sh|zsh|bash|css|scss|html?|xml|svg|sql|go|java|kt|swift|c|cc|cpp|h|hpp|ini|conf|cfg|log|csv|diff|patch|lock|proto';
const NATIVE_FILE_EXT_GROUP = 'pdf|docx?|xlsx?|pptx?|pages|numbers|key|zip|tar|gz|tgz|bz2|xz|7z|dmg|pkg|apk|hap|ipa|png|jpe?g|gif|webp|heic|ico|mp4|mov|webm|mkv|mp3|wav|m4a|flac|ogg|sqlite3?|db|parquet|arrow|psd|ai|fig|sketch|ttf|otf|woff2?';
const FILE_EXT_GROUP = `${TEXT_FILE_EXT_GROUP}|${NATIVE_FILE_EXT_GROUP}`;
const IMAGE_FILE_EXT_RE = /\.(?:png|jpe?g|gif|webp|avif)$/i;
const NATIVE_FILE_EXT_RE = new RegExp(`\\.(?:${NATIVE_FILE_EXT_GROUP})$`, 'i');
const DOC_PATH_RE = new RegExp(
  `(?:(?:~|\\\/)[A-Za-z0-9._\\-\\/]+|[A-Za-z0-9._\\-]+(?:\\/[A-Za-z0-9._\\-]+)+)\\.(?:${FILE_EXT_GROUP})(?:(?::|#L)\\d+(?:-(?:L)?\\d+)?)?`,
  'g',
);
const EXACT_FILE_PATH_RE = new RegExp(
  `^(?:(?:~|\\\/)[A-Za-z0-9._\\-\\/]+|[A-Za-z0-9._\\-]+(?:\\/[A-Za-z0-9._\\-]+)+)\\.(?:${FILE_EXT_GROUP})(?:(?::|#L)\\d+(?:-(?:L)?\\d+)?)?$`,
);

export function extractDocPaths(rawText) {
  const src = String(rawText || '');
  const found = [];
  const seen = new Set();
  for (const m of src.matchAll(DOC_PATH_RE)) {
    const p = m[0];
    if (p.startsWith('http://') || p.startsWith('https://')) continue;
    if (!seen.has(p)) {
      seen.add(p);
      found.push(p);
    }
  }
  return found;
}

function normalizeFileTarget(rawTarget) {
  let target = String(rawTarget || '').trim();
  if (target.startsWith('file://')) {
    target = target.slice('file://'.length);
    try {
      target = decodeURIComponent(target);
    } catch {}
  }
  return target;
}

export function stripDocPathLineSuffix(rawTarget) {
  const clean = normalizeFileTarget(rawTarget);
  return clean.replace(/(?::|#L)\d+(?:-(?:L)?\d+)?$/i, '');
}

// @table:ui object=DeliverableFileKind kind=deliverable_file_kind module=checkpoint_view
export const DELIVERABLE_FILE_KIND_TABLE = [
  { kind: 'markdown', patterns: [/\.(md|markdown|mdx)$/] },
  { kind: 'html', patterns: [/\.html?$/] },
  { kind: 'image', patterns: [IMAGE_FILE_EXT_RE] },
  { kind: 'native', patterns: [NATIVE_FILE_EXT_RE] },
];

const DELIVERABLE_DEFAULT_FILE_KIND = 'code';

export function classifyDeliverableFileKind(pathStr) {
  const base = stripDocPathLineSuffix(pathStr).split('?')[0].split('#')[0].trim().toLowerCase();
  const row = DELIVERABLE_FILE_KIND_TABLE.find((candidate) => (
    candidate.patterns.some((pattern) => pattern.test(base))
  ));
  return row ? row.kind : DELIVERABLE_DEFAULT_FILE_KIND;
}

// @table:ui object=DeliverableBadgeMeta kind=deliverable_badge_meta module=checkpoint_view
export const DELIVERABLE_BADGE_META_TABLE = [
  { matchKind: 'markdown', pattern: null, glyph: 'M', tone: 'md', subtitle: 'Markdown 文档 · 点击页内渲染' },
  { matchKind: 'html', pattern: null, glyph: 'H', tone: 'html', subtitle: 'HTML 网页 · 桌面弹窗 / 手机浏览器打开' },
  { matchKind: 'image', pattern: null, glyph: 'IMG', tone: 'img', subtitle: '图片 · 点击查看大图 / 推到手机' },
  { matchKind: null, pattern: /\.pdf$/, glyph: 'PDF', tone: 'pdf', subtitle: 'PDF 文档 · 调用系统工具打开' },
  { matchKind: null, pattern: /\.(xlsx?|numbers|csv)$/, glyph: 'XLS', tone: 'sheet', subtitle: '表格文件 · 调用系统工具打开' },
  { matchKind: null, pattern: /\.(docx?|pages)$/, glyph: 'DOC', tone: 'doc', subtitle: '文档文件 · 调用系统工具打开' },
  { matchKind: null, pattern: /\.(pptx?|key)$/, glyph: 'PPT', tone: 'slide', subtitle: '演示文稿 · 调用系统工具打开' },
  { matchKind: null, pattern: /\.(zip|tar|gz|tgz|bz2|xz|7z|dmg|pkg|apk|hap|ipa)$/, glyph: 'PKG', tone: 'pkg', subtitle: '归档/安装包 · 调用系统工具打开' },
  { matchKind: null, pattern: /\.(png|jpe?g|gif|webp|heic|ico|psd|ai|fig|sketch)$/, glyph: 'IMG', tone: 'img', subtitle: '图像设计稿 · 调用系统工具打开' },
  { matchKind: null, pattern: /\.(mp4|mov|webm|mkv|mp3|wav|m4a|flac|ogg)$/, glyph: 'AV', tone: 'media', subtitle: '音视频媒体 · 调用系统工具打开' },
  { matchKind: null, pattern: /\.(sqlite3?|db|parquet|arrow)$/, glyph: 'DB', tone: 'db', subtitle: '数据文件 · 调用系统工具打开' },
  { matchKind: null, pattern: null, glyph: '</>', tone: 'code', subtitle: '源码/文本 · 点击侧栏预览' },
];

export function resolveDeliverableBadgeMeta(pathStr, kind = classifyDeliverableFileKind(pathStr)) {
  const base = stripDocPathLineSuffix(pathStr).split('?')[0].split('#')[0].trim().toLowerCase();
  const row = DELIVERABLE_BADGE_META_TABLE.find((candidate) => {
    const kindMatched = candidate.matchKind !== null && candidate.matchKind === kind;
    const patternMatched = candidate.pattern !== null && candidate.pattern.test(base);
    const fallback = candidate.matchKind === null && candidate.pattern === null;
    return kindMatched || patternMatched || fallback;
  });
  return { glyph: row.glyph, tone: row.tone, subtitle: row.subtitle };
}

export function buildIdeDeepLink(rawTarget) {
  const clean = normalizeFileTarget(rawTarget);
  if (!clean.startsWith('/')) return '';
  const lineMatch = clean.match(/(?::|#L)(\d+)(?:-(?:L)?\d+)?$/i);
  const filePath = stripDocPathLineSuffix(clean);
  const lineSuffix = lineMatch ? `:${lineMatch[1]}` : '';
  return `vscode://file${encodeURI(filePath)}${lineSuffix}`;
}

function folderDeepLinkSvg() {
  return '<svg class="ha-dl-folder-ico" width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M2.2 4.3a1.3 1.3 0 0 1 1.3-1.3h2.7l1.4 1.5h4.9a1.3 1.3 0 0 1 1.3 1.3v6a1.3 1.3 0 0 1-1.3 1.3H3.5a1.3 1.3 0 0 1-1.3-1.3V4.3z"/></svg>';
}

function externalBrowserSvg() {
  return '<svg class="ha-dl-ext-ico" width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9.5 2.5h4v4"/><path d="M13.5 2.5L7.2 8.8"/><path d="M7 3.5H3.8A1.3 1.3 0 0 0 2.5 4.8v7.4a1.3 1.3 0 0 0 1.3 1.3h7.4a1.3 1.3 0 0 0 1.3-1.3V9"/></svg>';
}

const FILE_LINK_ICON_FOLDER_HTML = folderDeepLinkSvg();
const FILE_LINK_ICON_HTML = '<svg class="file-link-ico" width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="2" y="2.5" width="12" height="11" rx="1.8"/><path d="M2 5.5h12"/><path d="M6.2 8.2L4.5 9.8l1.7 1.6M9.8 8.2l1.7 1.6-1.7 1.6"/></svg>';
const FILE_LINK_ICON_DATA = '<svg class="file-link-ico" width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M5.5 3.5C4.5 3.5 4 4.2 4 5v1.8c0 .7-.4 1.2-1 1.2.6 0 1 .5 1 1.2V11c0 .8.5 1.5 1.5 1.5M10.5 3.5c1 0 1.5.7 1.5 1.5v1.8c0 .7.4 1.2 1 1.2-.6 0-1 .5-1 1.2V11c0 .8-.5 1.5-1.5 1.5"/></svg>';
const FILE_LINK_ICON_FILE = '<svg class="file-link-ico" width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 2.5h5.2L12.5 5.8V13a.8.8 0 0 1-.8.8H4.3a.8.8 0 0 1-.8-.8V3.3a.8.8 0 0 1 .5-.8z"/><path d="M9 2.5V6h3.5"/></svg>';

// @table:ui object=FileLinkIcon kind=file_link_icon module=checkpoint_view
export const FILE_LINK_ICON_TABLE = [
  { kind: 'html', pattern: null, svg: FILE_LINK_ICON_HTML },
  { kind: 'native', pattern: null, svg: FILE_LINK_ICON_FOLDER_HTML },
  { kind: null, pattern: /\.(json|jsonl|ya?ml|toml|xml|ini|conf|cfg)$/, svg: FILE_LINK_ICON_DATA },
  { kind: null, pattern: null, svg: FILE_LINK_ICON_FILE },
];

function fileLinkIconSvg(pathStr, kind = 'code') {
  const clean = String(pathStr || '').split('#')[0].split(':')[0].toLowerCase();
  const row = FILE_LINK_ICON_TABLE.find((candidate) => {
    const kindMatched = candidate.kind !== null && candidate.kind === kind;
    const patternMatched = candidate.pattern !== null && candidate.pattern.test(clean);
    const fallback = candidate.kind === null && candidate.pattern === null;
    return kindMatched || patternMatched || fallback;
  });
  return row.svg;
}

function renderDocChipHtml(pathStr, labelOverride = null) {
  const cleanTarget = normalizeFileTarget(pathStr);
  const barePath = stripDocPathLineSuffix(cleanTarget);
  const kind = classifyDeliverableFileKind(cleanTarget);
  const badgeMeta = resolveDeliverableBadgeMeta(cleanTarget, kind);
  const labelText = labelOverride != null && String(labelOverride).trim()
    ? String(labelOverride).trim()
    : cleanTarget;
  const titleHint = kind === 'markdown'
    ? `点击在当前页面展开渲染 Markdown：${cleanTarget}`
    : (kind === 'html'
      ? `点击渲染 HTML（手机端自动跳转外部浏览器）：${cleanTarget}`
      : (kind === 'native'
        ? `点击直接调用系统文件工具打开（免内部解析）：${cleanTarget}`
        : `点击预览文件：${cleanTarget}`));
  const kindBadge = kind === 'markdown'
    ? '<span class="file-link-kind-tag is-md">MD</span>'
    : (kind === 'html'
      ? '<span class="file-link-kind-tag is-html">HTML</span>'
      : (kind === 'native' ? `<span class="file-link-kind-tag is-native">${esc(badgeMeta.glyph)}</span>` : ''));
  const extBrowserBtn = kind === 'html'
    ? `<a href="#" role="button" class="file-chip-deeplink-btn is-browser" data-open-html-browser="${esc(barePath)}" title="在系统浏览器（如 Chrome）中打开 HTML" aria-label="在系统浏览器中打开">${externalBrowserSvg()}</a>`
    : '';
  const deepLinkBtn = `<a href="#" role="button" class="file-chip-deeplink-btn" data-deeplink-open-doc="${esc(barePath)}" data-deeplink-reveal="1" title="调用系统文件工具定位/打开：${esc(barePath)}" aria-label="调用系统文件工具打开">${folderDeepLinkSvg()}</a>`;
  return `<span class="file-chip-inline-wrap"><a href="#" class="file-preview-link is-kind-${kind}" data-open-doc-path="${esc(cleanTarget)}" data-doc-kind="${kind}" title="${esc(titleHint)}">${fileLinkIconSvg(cleanTarget, kind)}<span class="file-link-text">${esc(labelText)}</span>${kindBadge}</a>${extBrowserBtn}${deepLinkBtn}</span>`;
}

function buildRawMediaUrl(pathStr, { cwd = '', download = false } = {}) {
  const clean = normalizeFileTarget(pathStr);
  const params = [`path=${encodeURIComponent(clean)}`];
  if (cwd) params.push(`cwd=${encodeURIComponent(cwd)}`);
  if (download) params.push('download=1');
  const rel = `/api/query/fs/raw?${params.join('&')}`;
  const base = (typeof window !== 'undefined' && typeof window.__HA_DAEMON_BASE_URL__ === 'string')
    ? window.__HA_DAEMON_BASE_URL__.replace(/\/+$/, '')
    : '';
  return base ? `${base}${rel}` : rel;
}

function phoneDeliverSvg() {
  return '<svg class="ha-dl-phone-ico" width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="4" y="1.8" width="8" height="12.4" rx="1.6"/><path d="M7.2 11.8h1.6"/></svg>';
}

function formatImageBytes(bytes) {
  const n = Number(bytes || 0);
  if (!Number.isFinite(n) || n <= 0) return '';
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / (1024 * 1024)).toFixed(2)} MB`;
}

export function renderInlineImageCardHtml(pathStr, opts = {}) {
  const cleanTarget = normalizeFileTarget(pathStr);
  const barePath = stripDocPathLineSuffix(cleanTarget);
  const baseName = barePath.split('/').filter(Boolean).pop() || barePath;
  const displayTitle = opts.label && String(opts.label).trim() && String(opts.label).trim() !== cleanTarget
    ? String(opts.label).trim()
    : baseName;
  const cwd = opts.cwd || '';
  const imgUrl = buildRawMediaUrl(barePath, { cwd });
  const downloadUrl = buildRawMediaUrl(barePath, { cwd, download: true });
  const metaParts = [];
  if (opts.width && opts.height) metaParts.push(`${opts.width}×${opts.height}`);
  const sizeStr = formatImageBytes(opts.bytes);
  if (sizeStr) metaParts.push(sizeStr);
  if (opts.model) metaParts.push(String(opts.model));
  const metaText = metaParts.join(' · ');

  let deliveryPill = '';
  const md = opts.mobileDelivery;
  if (md && typeof md === 'object') {
    if (md.ok && !md.skipped) {
      deliveryPill = md.queuedOffline
        ? '<span class="ha-image-delivery-pill is-queued">手机离线 · 已入48h队列</span>'
        : `<span class="ha-image-delivery-pill is-ok">已推手机${md.onlineClients ? ` (${md.onlineClients})` : ''}</span>`;
    } else if (md.ok === false) {
      deliveryPill = `<span class="ha-image-delivery-pill is-err" title="${esc(md.error || '推送失败')}">待推手机</span>`;
    }
  }

  return `<div class="ha-image-preview-card" data-deliverable-card-kind="image">
    <button type="button" class="ha-image-preview-frame msg-image-btn" title="点击查看大图：${esc(displayTitle)}">
      <img class="ha-image-preview-img msg-image-thumb" src="${esc(imgUrl)}" alt="${esc(displayTitle)}" loading="lazy" />
    </button>
    <div class="ha-image-preview-footer">
      <div class="ha-image-preview-meta">
        <span class="ha-image-preview-name">${esc(displayTitle)}</span>
        ${metaText ? `<span class="ha-image-preview-sub">${esc(metaText)}</span>` : ''}
        ${deliveryPill}
      </div>
      <div class="ha-deliverable-file-actions">
        <button type="button" class="ha-deliverable-card-icon-btn is-phone" data-deliver-mobile-path="${esc(barePath)}"${cwd ? ` data-doc-cwd="${esc(cwd)}"` : ''} title="通过 ZTerm 推送到手机">${phoneDeliverSvg()}<span>发到手机</span></button>
        <a class="ha-deliverable-card-icon-btn" href="${esc(downloadUrl)}" download="${esc(baseName)}" title="下载原图">下载</a>
        <a href="#" role="button" class="ha-deliverable-card-folder-btn" data-deeplink-open-doc="${esc(barePath)}" data-deeplink-reveal="1" title="在系统文件管理器中定位：${esc(barePath)}" aria-label="调用系统文件工具打开">${folderDeepLinkSvg()}</a>
      </div>
    </div>
  </div>`;
}

export function renderStandaloneDeliverableCardHtml(pathStr, labelOverride = null) {
  const cleanTarget = normalizeFileTarget(pathStr);
  const barePath = stripDocPathLineSuffix(cleanTarget);
  const kind = classifyDeliverableFileKind(cleanTarget);
  if (kind === 'image') {
    return renderInlineImageCardHtml(barePath, { label: labelOverride });
  }
  const badge = resolveDeliverableBadgeMeta(cleanTarget, kind);
  const baseName = barePath.split('/').filter(Boolean).pop() || barePath;
  const displayTitle = labelOverride != null && String(labelOverride).trim() && String(labelOverride).trim() !== cleanTarget
    ? String(labelOverride).trim()
    : baseName;
  const ideUrl = kind === 'code' ? buildIdeDeepLink(cleanTarget) : '';
  const htmlBrowserBtn = kind === 'html'
    ? `<a href="#" role="button" class="ha-deliverable-card-icon-btn is-browser" data-open-html-browser="${esc(barePath)}" title="跳到系统浏览器（如 Chrome）打开 HTML">${externalBrowserSvg()}<span>浏览器</span></a>`
    : '';
  const ideBtn = ideUrl
    ? `<a href="#" role="button" class="ha-deliverable-card-icon-btn" data-ide-deeplink="${esc(ideUrl)}" title="使用 VS Code 深链接打开">IDE</a>`
    : '';
  const phoneBtn = `<button type="button" class="ha-deliverable-card-icon-btn is-phone" data-deliver-mobile-path="${esc(barePath)}" title="通过 ZTerm 发送到手机">${phoneDeliverSvg()}<span>发手机</span></button>`;
  return `<div class="ha-deliverable-file-card is-tone-${esc(badge.tone)}" data-deliverable-card-kind="${esc(kind)}">
    <a href="#" class="ha-deliverable-file-main file-preview-link is-kind-${esc(kind)}" data-open-doc-path="${esc(cleanTarget)}" data-doc-kind="${esc(kind)}" title="${esc(`${badge.subtitle}：${cleanTarget}`)}">
      <span class="ha-deliverable-file-badge is-tone-${esc(badge.tone)}" aria-hidden="true">${esc(badge.glyph)}</span>
      <span class="ha-deliverable-file-copy">
        <span class="ha-deliverable-file-name">${esc(displayTitle)}</span>
        <span class="ha-deliverable-file-sub">${esc(badge.subtitle)} · ${esc(barePath)}</span>
      </span>
    </a>
    <div class="ha-deliverable-file-actions">
      ${htmlBrowserBtn}
      ${ideBtn}
      ${phoneBtn}
      <a href="#" role="button" class="ha-deliverable-card-folder-btn" data-deeplink-open-doc="${esc(barePath)}" data-deeplink-reveal="1" title="调用系统文件工具打开 / 在访达中定位：${esc(barePath)}" aria-label="调用系统文件工具打开">${folderDeepLinkSvg()}</a>
    </div>
  </div>`;
}

function parseStandaloneDeliverableLine(singleLine) {
  const s = String(singleLine || '').trim();
  if (!s) return null;
  const mdLink = s.match(/^\[([^\]\n]+)\]\(([^)\s]+)\)$/);
  if (mdLink) {
    const rawLabel = mdLink[1].replace(/`/g, '').trim();
    const rawTarget = mdLink[2].trim();
    if (/^https?:\/\//i.test(rawTarget)) return null;
    const norm = normalizeFileTarget(rawTarget);
    if (rawTarget.startsWith('file://') || norm.startsWith('/') || norm.startsWith('~/') || norm.startsWith('./') || norm.startsWith('../') || EXACT_FILE_PATH_RE.test(norm)) {
      return { target: norm, label: rawLabel };
    }
  }
  const codeTick = s.match(/^`([^`\n]+)`$/);
  if (codeTick) {
    const inner = normalizeFileTarget(codeTick[1].trim());
    if (EXACT_FILE_PATH_RE.test(inner)) return { target: inner, label: null };
  }
  const bare = normalizeFileTarget(s);
  if ((s.startsWith('file://') || EXACT_FILE_PATH_RE.test(bare)) && /\.[A-Za-z0-9]{1,8}(?:(?::|#L)\d+(?:-(?:L)?\d+)?)?$/.test(bare)) {
    return { target: bare, label: null };
  }
  return null;
}

function approxDisplayWidth(str) {
  let units = 0;
  for (const ch of String(str || '')) {
    units += ch.charCodeAt(0) > 255 ? 1.85 : 1;
  }
  return units;
}

function parseMermaidNodeToken(rawToken) {
  const token = String(rawToken || '').replace(/:::[\w-]+$/g, '').trim();
  if (!token) return null;
  const patterns = [
    { re: /^([A-Za-z0-9_.\u4e00-\u9fa5-]+)\s*\[\(([\s\S]+)\)\]$/, shape: 'cylinder' },
    { re: /^([A-Za-z0-9_.\u4e00-\u9fa5-]+)\s*\(\[([\s\S]+)\]\)$/, shape: 'stadium' },
    { re: /^([A-Za-z0-9_.\u4e00-\u9fa5-]+)\s*\[\[([\s\S]+)\]\]$/, shape: 'subroutine' },
    { re: /^([A-Za-z0-9_.\u4e00-\u9fa5-]+)\s*\{\{([\s\S]+)\}\}$/, shape: 'hexagon' },
    { re: /^([A-Za-z0-9_.\u4e00-\u9fa5-]+)\s*\{([\s\S]+)\}$/, shape: 'diamond' },
    { re: /^([A-Za-z0-9_.\u4e00-\u9fa5-]+)\s*\(\(\(([\s\S]+)\)\)\)$/, shape: 'doublecircle' },
    { re: /^([A-Za-z0-9_.\u4e00-\u9fa5-]+)\s*\(\(([\s\S]+)\)\)$/, shape: 'circle' },
    { re: /^([A-Za-z0-9_.\u4e00-\u9fa5-]+)\s*>([\s\S]+)\]$/, shape: 'asymmetric' },
    { re: /^([A-Za-z0-9_.\u4e00-\u9fa5-]+)\s*\(([\s\S]+)\)$/, shape: 'round' },
    { re: /^([A-Za-z0-9_.\u4e00-\u9fa5-]+)\s*\[([\s\S]+)\]$/, shape: 'rect' },
    { re: /^([A-Za-z0-9_.\u4e00-\u9fa5-]+)$/, shape: 'rect' },
  ];
  for (const { re, shape } of patterns) {
    const m = token.match(re);
    if (m) {
      const id = m[1];
      const rawLabel = (m[2] !== undefined ? m[2] : m[1]).trim().replace(/^["']|["']$/g, '');
      return { id, label: rawLabel || id, shape };
    }
  }
  return null;
}

function splitOutsideDelimiters(input, sepChar) {
  const out = [];
  let buf = '';
  let depthSq = 0;
  let depthPar = 0;
  let depthCur = 0;
  let quote = '';
  for (let i = 0; i < input.length; i += 1) {
    const ch = input[i];
    if (quote) {
      buf += ch;
      if (ch === quote && input[i - 1] !== '\\') quote = '';
      continue;
    }
    if (ch === '"' || ch === "'") {
      quote = ch;
      buf += ch;
      continue;
    }
    if (ch === '[') depthSq += 1;
    else if (ch === ']') depthSq = Math.max(0, depthSq - 1);
    else if (ch === '(') depthPar += 1;
    else if (ch === ')') depthPar = Math.max(0, depthPar - 1);
    else if (ch === '{') depthCur += 1;
    else if (ch === '}') depthCur = Math.max(0, depthCur - 1);

    if (ch === sepChar && depthSq === 0 && depthPar === 0 && depthCur === 0) {
      if (buf.trim()) out.push(buf.trim());
      buf = '';
      continue;
    }
    buf += ch;
  }
  if (buf.trim()) out.push(buf.trim());
  return out;
}

function splitMermaidChainStatement(stmt) {
  const segments = [];
  let depthSq = 0;
  let depthPar = 0;
  let depthCur = 0;
  let quote = '';
  let lastStart = 0;
  let pendingOp = null;

  const arrowAt = (idx) => {
    const rest = stmt.slice(idx);
    const patterns = [
      { re: /^--\s*([^>-][^-\n]*?)\s*-->/, dashed: false, thick: false, directed: true, labelIdx: 1 },
      { re: /^-\.\s*([^.\n]+?)\s*\.->/, dashed: true, thick: false, directed: true, labelIdx: 1 },
      { re: /^==\s*([^=\n]+?)\s*==>/, dashed: false, thick: true, directed: true, labelIdx: 1 },
      { re: /^(==>|-.->|-->|<-->|---)(?:\|([^|]+)\|)?/, labelIdx: 2 },
    ];
    for (const pat of patterns) {
      const m = rest.match(pat.re);
      if (m) {
        const tok = m[1] || '';
        const arrowStr = pat.labelIdx === 2 ? tok : '';
        return {
          len: m[0].length,
          label: String(m[pat.labelIdx] || '').trim().replace(/^["']|["']$/g, ''),
          dashed: pat.dashed ?? arrowStr.includes('.'),
          thick: pat.thick ?? arrowStr.startsWith('=='),
          directed: pat.directed ?? arrowStr.includes('>'),
        };
      }
    }
    return null;
  };

  for (let i = 0; i < stmt.length; i += 1) {
    const ch = stmt[i];
    if (quote) {
      if (ch === quote && stmt[i - 1] !== '\\') quote = '';
      continue;
    }
    if (ch === '"' || ch === "'") {
      quote = ch;
      continue;
    }
    if (ch === '[') { depthSq += 1; continue; }
    if (ch === ']') { depthSq = Math.max(0, depthSq - 1); continue; }
    if (ch === '(') { depthPar += 1; continue; }
    if (ch === ')') { depthPar = Math.max(0, depthPar - 1); continue; }
    if (ch === '{') { depthCur += 1; continue; }
    if (ch === '}') { depthCur = Math.max(0, depthCur - 1); continue; }

    if (depthSq === 0 && depthPar === 0 && depthCur === 0 && (ch === '-' || ch === '=' || ch === '<')) {
      const hit = arrowAt(i);
      if (hit) {
        const operand = stmt.slice(lastStart, i).trim();
        if (operand) {
          segments.push({ operand, prevOp: pendingOp });
          pendingOp = hit;
          lastStart = i + hit.len;
          i = lastStart - 1;
        }
      }
    }
  }
  const tail = stmt.slice(lastStart).trim();
  if (tail) segments.push({ operand: tail, prevOp: pendingOp });
  return segments;
}

function renderSequenceMermaidSvg(lines) {
  const actors = [];
  const actorMap = new Map();
  const ensureActor = (id, label = null) => {
    const cleanId = String(id || '').trim();
    if (!cleanId) return null;
    if (!actorMap.has(cleanId)) {
      const node = { id: cleanId, label: (label || cleanId).trim().replace(/^["']|["']$/g, '') };
      actorMap.set(cleanId, node);
      actors.push(node);
    } else if (label) {
      actorMap.get(cleanId).label = label.trim().replace(/^["']|["']$/g, '');
    }
    return actorMap.get(cleanId);
  };
  const events = [];
  for (const raw of lines.slice(1)) {
    const line = raw.trim();
    if (!line || line.startsWith('%%') || /^(?:autonumber|loop|alt|else|opt|par|and|end|rect)\b/i.test(line)) continue;
    const partMatch = line.match(/^(?:participant|actor)\s+([A-Za-z0-9_.\u4e00-\u9fa5-]+)(?:\s+as\s+(.+))?$/i);
    if (partMatch) {
      ensureActor(partMatch[1], partMatch[2] || partMatch[1]);
      continue;
    }
    const noteMatch = line.match(/^Note\s+(left of|right of|over)\s+([^:]+):\s*(.+)$/i);
    if (noteMatch) {
      const pos = noteMatch[1].toLowerCase();
      const targets = noteMatch[2].split(',').map((t) => ensureActor(t.trim())).filter(Boolean);
      if (targets.length > 0) {
        events.push({ kind: 'note', pos, targets: targets.map((t) => t.id), text: noteMatch[3].trim() });
      }
      continue;
    }
    const msgMatch = line.match(/^([A-Za-z0-9_.\u4e00-\u9fa5-]+)\s*(--?>>|--?>|<<--?|--?x|--?\))[+-]?\s*([A-Za-z0-9_.\u4e00-\u9fa5-]+)\s*:\s*(.+)$/);
    if (msgMatch) {
      const from = ensureActor(msgMatch[1]);
      const to = ensureActor(msgMatch[3]);
      if (from && to) {
        events.push({
          kind: 'msg',
          from: from.id,
          to: to.id,
          dashed: msgMatch[2].startsWith('--'),
          text: msgMatch[4].trim(),
        });
      }
    }
  }
  if (actors.length === 0) return '';
  const colGap = 178;
  const padX = 90;
  const topY = 26;
  const headH = 36;
  const rowGap = 50;
  const svgW = Math.max(360, padX * 2 + (actors.length - 1) * colGap);
  const endY = topY + headH + 24 + Math.max(1, events.length) * rowGap;
  const svgH = endY + 28;
  const xByActor = new Map(actors.map((a, idx) => [a.id, padX + idx * colGap]));
  const uid = `mseq-${actors.length}-${events.length}`;

  const lifelines = actors.map((a) => {
    const cx = xByActor.get(a.id);
    const boxW = Math.min(156, Math.max(88, Math.round(approxDisplayWidth(a.label) * 7.4 + 24)));
    return `
      <line x1="${cx}" y1="${topY + headH}" x2="${cx}" y2="${endY}" stroke="rgba(148,163,184,0.26)" stroke-width="1.3" stroke-dasharray="4 4"/>
      <rect x="${cx - boxW / 2}" y="${topY}" width="${boxW}" height="${headH}" rx="9" fill="#161a22" stroke="#334155" stroke-width="1.4"/>
      <text x="${cx}" y="${topY + 22}" text-anchor="middle" font-size="12" font-weight="600" fill="#f2f4f7">${esc(a.label)}</text>
    `;
  }).join('');

  const eventSvg = events.map((ev, i) => {
    const y = topY + headH + 34 + i * rowGap;
    if (ev.kind === 'note') {
      const xs = ev.targets.map((id) => xByActor.get(id)).filter((v) => Number.isFinite(v));
      const minX = Math.min(...xs);
      const maxX = Math.max(...xs);
      const noteW = Math.max(124, Math.min(260, Math.round(approxDisplayWidth(ev.text) * 6.8 + 26), maxX - minX + 120));
      let cx = (minX + maxX) / 2;
      if (ev.pos === 'left of') cx = Math.max(noteW / 2 + 8, minX - noteW / 2 - 14);
      if (ev.pos === 'right of') cx = Math.min(svgW - noteW / 2 - 8, maxX + noteW / 2 + 14);
      return `
        <rect x="${cx - noteW / 2}" y="${y - 16}" width="${noteW}" height="28" rx="6" fill="#1a1f29" stroke="rgba(255,255,255,0.18)" stroke-width="1.1"/>
        <text x="${cx}" y="${y + 2}" text-anchor="middle" font-size="11" fill="#e2e8f0">${esc(ev.text)}</text>
      `;
    }
    const x1 = xByActor.get(ev.from);
    const x2 = xByActor.get(ev.to);
    if (x1 === x2) {
      return `
        <path d="M ${x1} ${y - 6} L ${x1 + 36} ${y - 6} L ${x1 + 36} ${y + 12} L ${x1 + 4} ${y + 12}" fill="none" stroke="#cbd5e1" stroke-width="1.5" marker-end="url(#${uid}-arr)"/>
        <text x="${x1 + 42}" y="${y + 6}" font-size="11" fill="#cbd5e1">${esc(ev.text)}</text>
      `;
    }
    const dir = x2 > x1 ? 1 : -1;
    const tx = (x1 + x2) / 2;
    return `
      <line x1="${x1}" y1="${y}" x2="${x2 - dir * 5}" y2="${y}" stroke="${ev.dashed ? '#94a3b8' : '#e2e8f0'}" stroke-width="1.5" ${ev.dashed ? 'stroke-dasharray="5 4"' : ''} marker-end="url(#${uid}-arr)"/>
      <text x="${tx}" y="${y - 7}" text-anchor="middle" font-size="11" fill="#cbd5e1">${esc(ev.text)}</text>
    `;
  }).join('');

  return `<svg class="md-mermaid-svg" viewBox="0 0 ${svgW} ${svgH}" xmlns="http://www.w3.org/2000/svg" role="img" aria-label="Mermaid 时序图">
    <defs>
      <marker id="${uid}-arr" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
        <path d="M 0 1 L 10 5 L 0 9 z" fill="#e2e8f0"/>
      </marker>
    </defs>
    ${lifelines}
    ${eventSvg}
  </svg>`;
}

function renderPieMermaidSvg(lines) {
  let title = '';
  let showData = false;
  const slices = [];
  const head = lines[0];
  if (/\bshowData\b/i.test(head)) showData = true;
  const inlineTitle = head.match(/^pie(?:\s+showData)?\s+title\s+(.+)$/i);
  if (inlineTitle) title = inlineTitle[1].trim().replace(/^["']|["']$/g, '');

  for (const raw of lines.slice(1)) {
    const line = raw.trim();
    const tMatch = line.match(/^title\s+(.+)$/i);
    if (tMatch) {
      title = tMatch[1].trim().replace(/^["']|["']$/g, '');
      continue;
    }
    const sMatch = line.match(/^["']?([^"':]+)["']?\s*:\s*([0-9]+(?:\.[0-9]+)?)$/);
    if (sMatch) {
      const val = Number(sMatch[2]);
      if (Number.isFinite(val) && val > 0) {
        slices.push({ label: sMatch[1].trim(), value: val });
      }
    }
  }
  if (slices.length === 0) return '';
  const total = slices.reduce((acc, s) => acc + s.value, 0);
  const palette = ['#f4f4f6', '#94a3b8', '#64748b', '#cbd5e1', '#475569', '#334155'];
  const topOffset = title ? 32 : 12;
  const cx = 104;
  const cy = topOffset + 84;
  const r = 68;
  let angle = -Math.PI / 2;

  const paths = slices.map((s, idx) => {
    const frac = s.value / total;
    const sweep = frac * Math.PI * 2;
    const endAngle = angle + sweep;
    const fill = palette[idx % palette.length];
    if (frac >= 0.9999) {
      angle = endAngle;
      return `<circle cx="${cx}" cy="${cy}" r="${r}" fill="${fill}" stroke="#0e1117" stroke-width="1.5"/>`;
    }
    const x1 = cx + r * Math.cos(angle);
    const y1 = cy + r * Math.sin(angle);
    const x2 = cx + r * Math.cos(endAngle);
    const y2 = cy + r * Math.sin(endAngle);
    const largeArc = sweep > Math.PI ? 1 : 0;
    angle = endAngle;
    return `<path d="M ${cx} ${cy} L ${x1.toFixed(2)} ${y1.toFixed(2)} A ${r} ${r} 0 ${largeArc} 1 ${x2.toFixed(2)} ${y2.toFixed(2)} Z" fill="${fill}" stroke="#0e1117" stroke-width="1.6"/>`;
  }).join('');

  const legendX = 204;
  const legendStartY = topOffset + 26;
  const legendRows = slices.map((s, idx) => {
    const pct = Math.round((s.value / total) * 1000) / 10;
    const y = legendStartY + idx * 24;
    const valSuffix = showData ? ` (${s.value})` : '';
    return `
      <rect x="${legendX}" y="${y - 9}" width="11" height="11" rx="3" fill="${palette[idx % palette.length]}"/>
      <text x="${legendX + 18}" y="${y}" font-size="11.5" fill="#e2e8f0">${esc(s.label)} · ${pct}%${esc(valSuffix)}</text>
    `;
  }).join('');

  const svgW = 430;
  const svgH = Math.max(topOffset + 172, legendStartY + slices.length * 24 + 18);
  const titleEl = title
    ? `<text x="${svgW / 2}" y="22" text-anchor="middle" font-size="12.5" font-weight="600" fill="#f2f4f7">${esc(title)}</text>`
    : '';
  const holeEl = `<circle cx="${cx}" cy="${cy}" r="28" fill="#0d0e12" stroke="rgba(255,255,255,0.08)" stroke-width="1"/>`;
  return `<svg class="md-mermaid-svg" viewBox="0 0 ${svgW} ${svgH}" xmlns="http://www.w3.org/2000/svg" role="img" aria-label="Mermaid 饼图">
    ${titleEl}
    ${paths}
    ${holeEl}
    ${legendRows}
  </svg>`;
}

function renderDirectedGraphLayoutSvg({ nodes, edges, subgraphs = [], dir = 'TD', ariaLabel = 'Mermaid 流程图' }) {
  if (nodes.size === 0) return '';
  const isHorizontal = dir === 'LR' || dir === 'RL';
  const indeg = new Map();
  const adj = new Map();
  for (const id of nodes.keys()) {
    indeg.set(id, 0);
    adj.set(id, []);
  }
  for (const e of edges) {
    adj.get(e.from)?.push(e.to);
    indeg.set(e.to, (indeg.get(e.to) || 0) + 1);
  }
  const rank = new Map();
  const queue = [];
  for (const [id, d] of indeg.entries()) {
    if (d === 0) {
      rank.set(id, 0);
      queue.push(id);
    }
  }
  if (queue.length === 0) {
    const firstId = nodes.keys().next().value;
    rank.set(firstId, 0);
    queue.push(firstId);
  }
  const visitedCount = new Map();
  while (queue.length > 0) {
    const cur = queue.shift();
    const curRank = rank.get(cur) || 0;
    for (const nxt of (adj.get(cur) || [])) {
      const candidate = curRank + 1;
      if (!rank.has(nxt) || (candidate > rank.get(nxt) && (visitedCount.get(nxt) || 0) < nodes.size)) {
        rank.set(nxt, Math.min(nodes.size, candidate));
        visitedCount.set(nxt, (visitedCount.get(nxt) || 0) + 1);
        queue.push(nxt);
      }
    }
  }
  for (const id of nodes.keys()) {
    if (!rank.has(id)) rank.set(id, 0);
  }

  const layers = new Map();
  let maxRank = 0;
  for (const [id, r] of rank.entries()) {
    maxRank = Math.max(maxRank, r);
    if (!layers.has(r)) layers.set(r, []);
    layers.get(r).push(nodes.get(id));
  }
  const orderedRanks = Array.from({ length: maxRank + 1 }, (_, i) => (dir === 'RL' || dir === 'BT' ? maxRank - i : i));
  let maxNodesPerLayer = 1;
  for (const list of layers.values()) maxNodesPerLayer = Math.max(maxNodesPerLayer, list.length);

  const nodeGeom = new Map();
  for (const n of nodes.values()) {
    if (n.shape === 'state-start' || n.shape === 'state-end') {
      nodeGeom.set(n.id, { ...n, lines: [], w: 24, h: 24, cx: 0, cy: 0 });
      continue;
    }
    const linesOfLabel = n.label.split(/<br\s*\/?>|\\n/i).map((s) => s.trim()).filter(Boolean);
    const widest = Math.max(...linesOfLabel.map(approxDisplayWidth), 4);
    const w = Math.min(228, Math.max(106, Math.round(widest * 7.4 + 28)));
    const h = Math.max(40, linesOfLabel.length * 18 + (n.shape === 'cylinder' ? 28 : 20));
    nodeGeom.set(n.id, { ...n, lines: linesOfLabel, w, h, cx: 0, cy: 0 });
  }

  const pad = subgraphs.length > 0 ? 40 : 28;
  let svgW = 420;
  let svgH = 180;
  if (isHorizontal) {
    const colStep = 216;
    const rowStep = 82;
    svgW = Math.max(360, pad * 2 + orderedRanks.length * colStep - 56);
    svgH = Math.max(136, pad * 2 + maxNodesPerLayer * rowStep);
    orderedRanks.forEach((rk, colIdx) => {
      const list = layers.get(rk) || [];
      const totalH = list.length * rowStep;
      const startY = (svgH - totalH) / 2 + rowStep / 2;
      list.forEach((n, rowIdx) => {
        const g = nodeGeom.get(n.id);
        g.cx = pad + 80 + colIdx * colStep;
        g.cy = startY + rowIdx * rowStep;
      });
    });
  } else {
    const colStep = 208;
    const rowStep = 90;
    svgW = Math.max(340, pad * 2 + maxNodesPerLayer * colStep);
    svgH = Math.max(154, pad * 2 + orderedRanks.length * rowStep - 22);
    orderedRanks.forEach((rk, rowIdx) => {
      const list = layers.get(rk) || [];
      const totalW = list.length * colStep;
      const startX = (svgW - totalW) / 2 + colStep / 2;
      list.forEach((n, colIdx) => {
        const g = nodeGeom.get(n.id);
        g.cx = startX + colIdx * colStep;
        g.cy = pad + 26 + rowIdx * rowStep;
      });
    });
  }

  const subgraphSvg = subgraphs.map((sg) => {
    const members = sg.nodeIds.map((id) => nodeGeom.get(id)).filter(Boolean);
    if (members.length === 0) return '';
    const minX = Math.max(6, Math.min(...members.map((m) => m.cx - m.w / 2)) - 14);
    const minY = Math.max(6, Math.min(...members.map((m) => m.cy - m.h / 2)) - 22);
    const maxX = Math.min(svgW - 6, Math.max(...members.map((m) => m.cx + m.w / 2)) + 14);
    const maxY = Math.min(svgH - 6, Math.max(...members.map((m) => m.cy + m.h / 2)) + 12);
    return `<g class="md-mermaid-subgraph">
      <rect x="${minX}" y="${minY}" width="${Math.max(40, maxX - minX)}" height="${Math.max(36, maxY - minY)}" rx="10" fill="rgba(255,255,255,0.022)" stroke="rgba(255,255,255,0.14)" stroke-width="1.1" stroke-dasharray="4 3"/>
      <text x="${minX + 10}" y="${minY + 14}" font-size="10.5" font-weight="600" fill="#94a3b8">${esc(sg.title)}</text>
    </g>`;
  }).join('');

  const uid = `mflow-${nodes.size}-${edges.length}`;
  const edgeSvg = edges.map((e) => {
    const a = nodeGeom.get(e.from);
    const b = nodeGeom.get(e.to);
    if (!a || !b) return '';
    if (a.id === b.id) {
      const rx = a.cx + a.w / 2;
      const ry = a.cy;
      return `<path d="M ${rx} ${ry - 8} C ${rx + 34} ${ry - 24}, ${rx + 34} ${ry + 24}, ${rx + 2} ${ry + 8}" fill="none" stroke="#94a3b8" stroke-width="1.4" marker-end="url(#${uid}-arr)"/>`;
    }
    let x1 = a.cx;
    let y1 = a.cy;
    let x2 = b.cx;
    let y2 = b.cy;
    if (isHorizontal) {
      const sign = x2 >= x1 ? 1 : -1;
      x1 = a.cx + sign * (a.w / 2);
      x2 = b.cx - sign * (b.w / 2 + 4);
    } else {
      const sign = y2 >= y1 ? 1 : -1;
      if (Math.abs(y2 - y1) < 12) {
        const hSign = x2 >= x1 ? 1 : -1;
        x1 = a.cx + hSign * (a.w / 2);
        x2 = b.cx - hSign * (b.w / 2 + 4);
      } else {
        y1 = a.cy + sign * (a.h / 2);
        y2 = b.cy - sign * (b.h / 2 + 4);
      }
    }
    const midX = (x1 + x2) / 2;
    const midY = (y1 + y2) / 2;
    const d = isHorizontal
      ? `M ${x1} ${y1} C ${midX} ${y1}, ${midX} ${y2}, ${x2} ${y2}`
      : `M ${x1} ${y1} C ${x1} ${midY}, ${x2} ${midY}, ${x2} ${y2}`;
    const stroke = e.thick ? '#f2f4f7' : '#94a3b8';
    const sw = e.thick ? 2 : 1.5;
    const dash = e.dashed ? ' stroke-dasharray="5 4"' : '';
    const marker = e.directed ? ` marker-end="url(#${uid}-arr)"` : '';
    const labelW = e.label ? Math.round(approxDisplayWidth(e.label) * 6.5 + 14) : 0;
    const labelHtml = e.label
      ? `<rect x="${midX - labelW / 2}" y="${midY - 10}" width="${labelW}" height="19" rx="5" fill="#0e1117" stroke="rgba(255,255,255,0.14)"/>
         <text x="${midX}" y="${midY + 3.5}" text-anchor="middle" font-size="10.5" fill="#e2e8f0">${esc(e.label)}</text>`
      : '';
    return `<path d="${d}" fill="none" stroke="${stroke}" stroke-width="${sw}"${dash}${marker}/>${labelHtml}`;
  }).join('');

  const nodeSvg = Array.from(nodeGeom.values()).map((g) => {
    if (g.shape === 'state-start') {
      return `<circle cx="${g.cx}" cy="${g.cy}" r="8" fill="#e2e8f0"/>`;
    }
    if (g.shape === 'state-end') {
      return `<g><circle cx="${g.cx}" cy="${g.cy}" r="10" fill="#0e1117" stroke="#e2e8f0" stroke-width="1.6"/><circle cx="${g.cx}" cy="${g.cy}" r="5" fill="#e2e8f0"/></g>`;
    }
    const x = g.cx - g.w / 2;
    const y = g.cy - g.h / 2;
    let shapeEl = '';
    if (g.shape === 'diamond') {
      const hw = g.w / 2 + 10;
      const hh = g.h / 2 + 8;
      shapeEl = `<polygon points="${g.cx},${g.cy - hh} ${g.cx + hw},${g.cy} ${g.cx},${g.cy + hh} ${g.cx - hw},${g.cy}" fill="#171b24" stroke="#e2e8f0" stroke-width="1.5"/>`;
    } else if (g.shape === 'hexagon') {
      const cut = 12;
      shapeEl = `<polygon points="${x + cut},${y} ${x + g.w - cut},${y} ${x + g.w},${g.cy} ${x + g.w - cut},${y + g.h} ${x + cut},${y + g.h} ${x},${g.cy}" fill="#171b24" stroke="#cbd5e1" stroke-width="1.4"/>`;
    } else if (g.shape === 'cylinder') {
      const ry = 6;
      const topCy = y + ry;
      const botCy = y + g.h - ry;
      shapeEl = `<path d="M ${x} ${topCy} L ${x} ${botCy} A ${g.w / 2} ${ry} 0 0 0 ${x + g.w} ${botCy} L ${x + g.w} ${topCy} Z" fill="#14171f" stroke="#475569" stroke-width="1.4"/>
        <ellipse cx="${g.cx}" cy="${topCy}" rx="${g.w / 2}" ry="${ry}" fill="#1a1f2b" stroke="#64748b" stroke-width="1.4"/>`;
    } else if (g.shape === 'subroutine') {
      shapeEl = `<rect x="${x}" y="${y}" width="${g.w}" height="${g.h}" rx="6" fill="#14171f" stroke="#475569" stroke-width="1.4"/>
        <line x1="${x + 8}" y1="${y}" x2="${x + 8}" y2="${y + g.h}" stroke="#475569" stroke-width="1.2"/>
        <line x1="${x + g.w - 8}" y1="${y}" x2="${x + g.w - 8}" y2="${y + g.h}" stroke="#475569" stroke-width="1.2"/>`;
    } else if (g.shape === 'stadium' || g.shape === 'circle' || g.shape === 'doublecircle') {
      shapeEl = `<rect x="${x}" y="${y}" width="${g.w}" height="${g.h}" rx="${Math.round(g.h / 2)}" fill="#161a22" stroke="#cbd5e1" stroke-width="1.4"/>`;
    } else {
      const rx = g.shape === 'round' ? 12 : 8;
      shapeEl = `<rect x="${x}" y="${y}" width="${g.w}" height="${g.h}" rx="${rx}" fill="#14171f" stroke="#334155" stroke-width="1.4"/>`;
    }
    const textOffsetY = g.shape === 'cylinder' ? 4 : 0;
    const startTextY = g.cy - ((g.lines.length - 1) * 9) + 4 + textOffsetY;
    const textEls = g.lines.map((ln, idx) => (
      `<text x="${g.cx}" y="${startTextY + idx * 18}" text-anchor="middle" font-size="11.5" font-weight="600" fill="#f2f4f7">${esc(ln)}</text>`
    )).join('');
    return `<g>${shapeEl}${textEls}</g>`;
  }).join('');

  return `<svg class="md-mermaid-svg" viewBox="0 0 ${svgW} ${svgH}" xmlns="http://www.w3.org/2000/svg" role="img" aria-label="${esc(ariaLabel)}">
    <defs>
      <marker id="${uid}-arr" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
        <path d="M 0 1 L 10 5 L 0 9 z" fill="#cbd5e1"/>
      </marker>
    </defs>
    ${subgraphSvg}
    ${edgeSvg}
    ${nodeSvg}
  </svg>`;
}

function renderStateMermaidSvg(lines) {
  let dir = 'TD';
  const nodes = new Map();
  const edges = [];
  const ensureState = (rawId, label = null) => {
    const token = String(rawId || '').trim();
    if (!token) return null;
    if (!nodes.has(token)) {
      const shape = token === '__START__' ? 'state-start' : (token === '__END__' ? 'state-end' : 'round');
      nodes.set(token, { id: token, label: (label || token).replace(/^["']|["']$/g, ''), shape });
    } else if (label) {
      nodes.get(token).label = label.replace(/^["']|["']$/g, '');
    }
    return nodes.get(token);
  };

  for (const rawLine of lines.slice(1)) {
    const line = rawLine.trim();
    const dirMatch = line.match(/^direction\s+(TD|TB|LR|RL|BT)\b/i);
    if (dirMatch) {
      dir = dirMatch[1].toUpperCase();
      continue;
    }
    const aliasMatch = line.match(/^state\s+"([^"]+)"\s+as\s+([A-Za-z0-9_.\u4e00-\u9fa5-]+)$/i);
    if (aliasMatch) {
      ensureState(aliasMatch[2], aliasMatch[1]);
      continue;
    }
    const transMatch = line.match(/^(\[\*\]|[A-Za-z0-9_.\u4e00-\u9fa5-]+)\s*-->\s*(\[\*\]|[A-Za-z0-9_.\u4e00-\u9fa5-]+)(?:\s*:\s*(.+))?$/);
    if (transMatch) {
      const fromId = transMatch[1] === '[*]' ? '__START__' : transMatch[1];
      const toId = transMatch[2] === '[*]' ? '__END__' : transMatch[2];
      const a = ensureState(fromId);
      const b = ensureState(toId);
      if (a && b) {
        edges.push({
          from: a.id,
          to: b.id,
          label: String(transMatch[3] || '').trim(),
          dashed: false,
          thick: false,
          directed: true,
        });
      }
      continue;
    }
    const descMatch = line.match(/^([A-Za-z0-9_.\u4e00-\u9fa5-]+)\s*:\s*(.+)$/);
    if (descMatch) {
      ensureState(descMatch[1], `${descMatch[1]}\\n${descMatch[2].trim()}`);
    }
  }
  return renderDirectedGraphLayoutSvg({ nodes, edges, dir, ariaLabel: 'Mermaid 状态图' });
}

export function renderMermaidDiagramSvg(rawMermaid) {
  const clean = String(rawMermaid || '').replace(/\r\n/g, '\n').trim();
  if (!clean) return '';
  const lines = clean.split('\n').map((l) => l.trim()).filter((l) => l && !l.startsWith('%%'));
  if (lines.length === 0) return '';
  const head = lines[0];
  if (/^sequenceDiagram\b/i.test(head)) {
    return renderSequenceMermaidSvg(lines);
  }
  if (/^stateDiagram(?:-v2)?\b/i.test(head)) {
    return renderStateMermaidSvg(lines);
  }
  if (/^pie\b/i.test(head)) {
    return renderPieMermaidSvg(lines);
  }
  const flowMatch = head.match(/^(?:flowchart|graph)\s*(TD|TB|LR|RL|BT)?\b/i);
  if (!flowMatch) return '';
  const dir = String(flowMatch[1] || 'TD').toUpperCase();

  const nodes = new Map();
  const edges = [];
  const subgraphs = [];
  const subgraphStack = [];

  const ensureNode = (parsed) => {
    if (!parsed) return null;
    const prev = nodes.get(parsed.id);
    if (!prev) {
      nodes.set(parsed.id, { ...parsed });
    } else if (parsed.label !== parsed.id || parsed.shape !== 'rect') {
      if (parsed.label !== parsed.id) prev.label = parsed.label;
      if (parsed.shape !== 'rect') prev.shape = parsed.shape;
    }
    const activeSg = subgraphStack[subgraphStack.length - 1];
    if (activeSg && !activeSg.nodeIds.includes(parsed.id)) {
      activeSg.nodeIds.push(parsed.id);
    }
    return nodes.get(parsed.id);
  };

  for (const rawLine of lines.slice(1)) {
    const sgMatch = rawLine.match(/^subgraph\s+(.+)$/i);
    if (sgMatch) {
      const rawTitle = sgMatch[1].trim();
      const bracketTitle = rawTitle.match(/^[A-Za-z0-9_.-]+\s*\[(.+)\]$/);
      const sg = {
        title: (bracketTitle ? bracketTitle[1] : rawTitle).replace(/^["']|["']$/g, '').trim() || '分组',
        nodeIds: [],
      };
      subgraphs.push(sg);
      subgraphStack.push(sg);
      continue;
    }
    if (/^end\b/i.test(rawLine)) {
      subgraphStack.pop();
      continue;
    }
    if (/^(?:style|classDef|class|click|linkStyle|direction)\b/i.test(rawLine)) continue;

    const statements = rawLine.split(';').map((s) => s.trim()).filter(Boolean);
    for (const stmt of statements) {
      const chain = splitMermaidChainStatement(stmt);
      if (chain.length >= 2) {
        let prevGroup = splitOutsideDelimiters(chain[0].operand, '&')
          .map((tok) => ensureNode(parseMermaidNodeToken(tok)))
          .filter(Boolean);
        for (let k = 1; k < chain.length; k += 1) {
          const op = chain[k].prevOp;
          const nextGroup = splitOutsideDelimiters(chain[k].operand, '&')
            .map((tok) => ensureNode(parseMermaidNodeToken(tok)))
            .filter(Boolean);
          if (op && prevGroup.length > 0 && nextGroup.length > 0) {
            for (const a of prevGroup) {
              for (const b of nextGroup) {
                edges.push({
                  from: a.id,
                  to: b.id,
                  label: op.label || '',
                  dashed: Boolean(op.dashed),
                  thick: Boolean(op.thick),
                  directed: Boolean(op.directed),
                });
              }
            }
          }
          if (nextGroup.length > 0) prevGroup = nextGroup;
        }
        continue;
      }
      const solo = parseMermaidNodeToken(stmt);
      if (solo) ensureNode(solo);
    }
  }

  return renderDirectedGraphLayoutSvg({
    nodes,
    edges,
    subgraphs,
    dir,
    ariaLabel: 'Mermaid 流程图',
  });
}

function renderMermaidBlockHtml(rawMermaid) {
  const src = String(rawMermaid || '').trim();
  const svgHtml = renderMermaidDiagramSvg(src);
  const kindWord = (src.split(/\s+/)[0] || 'diagram').replace(/[^A-Za-z0-9_-]/g, '');
  if (svgHtml) {
    return `<div class="md-mermaid-card" data-mermaid-kind="${esc(kindWord)}">
      <div class="md-mermaid-head">
        <span class="md-mermaid-badge">Mermaid · ${esc(kindWord)}</span>
        <details class="md-mermaid-source-toggle">
          <summary>源码</summary>
          <pre class="md-mermaid-raw"><code>${esc(src)}</code></pre>
        </details>
      </div>
      <div class="md-mermaid-canvas">${svgHtml}</div>
    </div>`;
  }
  return `<div class="md-mermaid-card is-fallback" data-mermaid-kind="${esc(kindWord)}">
    <div class="md-mermaid-head"><span class="md-mermaid-badge">Mermaid · ${esc(kindWord)}</span></div>
    <pre class="md-mermaid-raw"><code>${esc(src)}</code></pre>
  </div>`;
}

export function renderInlineHtmlFenceCard(rawHtml, titleOverride = null) {
  const src = String(rawHtml || '').trim();
  const titleMatch = src.match(/<title[^>]*>([\s\S]*?)<\/title>/i) || src.match(/<h1[^>]*>([\s\S]*?)<\/h1>/i);
  const rawTitle = titleOverride != null && String(titleOverride).trim()
    ? String(titleOverride).trim()
    : (titleMatch
      ? titleMatch[1].replace(/<[^>]+>/g, '').replace(/\s+/g, ' ').trim()
      : '');
  const cardTitle = rawTitle ? rawTitle.slice(0, 48) : '内嵌交互网页预览';
  const lineCount = src ? src.split('\n').length : 0;
  return `<div class="md-html-fence-card" data-html-title="${esc(cardTitle)}">
    <div class="md-html-fence-head">
      <div class="md-html-fence-meta">
        <span class="ha-inline-md-pill is-html">HTML 网页交付</span>
        <strong class="md-html-fence-title">${esc(cardTitle)}</strong>
        <span class="md-html-fence-sub muted">${lineCount} 行源码</span>
      </div>
      <div class="md-html-fence-actions">
        <a href="#" role="button" class="subtle-btn md-html-open-btn" data-open-inline-html="1">网页渲染预览</a>
        <a href="#" role="button" class="subtle-btn" data-open-inline-html-browser="1" title="跳到外部浏览器（如 Chrome）新标签页完整渲染">浏览器打开 ↗</a>
        <a href="#" role="button" class="subtle-btn" data-copy-inline-html="1">复制源码</a>
      </div>
    </div>
    <textarea class="md-html-fence-source" hidden aria-hidden="true">${esc(src)}</textarea>
    <details class="md-html-fence-details">
      <summary>查看 HTML 源码</summary>
      <pre class="md-html-fence-pre"><code>${esc(src)}</code></pre>
    </details>
  </div>`;
}

function formatInlineMd(escapedText) {
  const tokens = [];
  const stash = (html) => {
    const idx = tokens.length;
    tokens.push(html);
    return `\u0000TOK${idx}\u0000`;
  };
  // 0. Markdown images: ![alt](target) — rewrite local paths to authenticated /api/query/fs/raw so desktop & mobile display inline.
  let s = escapedText.replace(/!\[([^\]\n]*)\]\(([^)\s]+)\)/g, (_, rawAlt, rawTarget) => {
    const target = String(rawTarget || '').replace(/&amp;/g, '&').trim();
    const alt = String(rawAlt || 'image').trim();
    if (/^https?:\/\//i.test(target) || target.startsWith('/api/query/fs/raw?')) {
      return stash(`<span class="ha-md-inline-image"><img class="ha-image-preview-img msg-image-thumb" src="${esc(target)}" alt="${esc(alt)}" loading="lazy" /></span>`);
    }
    const norm = normalizeFileTarget(target);
    if (norm.startsWith('/') || norm.startsWith('~/') || norm.startsWith('./') || norm.startsWith('../') || IMAGE_FILE_EXT_RE.test(norm)) {
      return stash(`<span class="ha-md-inline-image"><img class="ha-image-preview-img msg-image-thumb" src="${esc(buildRawMediaUrl(norm))}" alt="${esc(alt)}" loading="lazy" /></span>`);
    }
    return `![${rawAlt}](${rawTarget})`;
  });
  // 1. Markdown hyperlinks: [label](target) — local/file:// links open in-app preview; http(s) open externally.
  s = s.replace(/\[([^\]\n]+)\]\(([^)\s]+)\)/g, (_, rawLabel, rawTarget) => {
    const target = String(rawTarget || '').replace(/&amp;/g, '&').trim();
    const cleanLabel = String(rawLabel || '').replace(/`/g, '').trim();
    if (/^https?:\/\//i.test(target)) {
      return stash(`<a href="${esc(target)}" class="md-ext-link" target="_blank" rel="noopener noreferrer">${esc(cleanLabel || target)}</a>`);
    }
    if (target.startsWith('file://') || target.startsWith('/') || target.startsWith('~/') || target.startsWith('./') || target.startsWith('../') || EXACT_FILE_PATH_RE.test(target)) {
      return stash(renderDocChipHtml(target, cleanLabel || target));
    }
    return `[${rawLabel}](${rawTarget})`;
  });
  // 2. Inline code spans: turn file paths inside backticks into preview links.
  s = s.replace(/`([^`\n]+)`/g, (_, inner) => {
    const trimmed = inner.trim();
    if (EXACT_FILE_PATH_RE.test(trimmed)) {
      return stash(renderDocChipHtml(trimmed));
    }
    return stash(`<code>${inner}</code>`);
  });
  // 3. Bare workspace/absolute file paths in prose.
  s = s.replace(DOC_PATH_RE, (match, offset, full) => {
    const before = full.slice(Math.max(0, offset - 8), offset);
    if (before.endsWith('://') || before.endsWith('http:') || before.endsWith('https:')) {
      return match;
    }
    return stash(renderDocChipHtml(match));
  });
  s = s
    .replace(/\*\*([^*\n]+)\*\*/g, '<strong>$1</strong>')
    .replace(/(^|[^\*])\*([^*\n]+)\*(?!\*)/g, '$1<em>$2</em>')
    .replace(/\u0000TOK(\d+)\u0000/g, (_, idx) => tokens[Number(idx)] || '');
  return s;
}

function stripLeadingMdMarkers(line) {
  return String(line || '')
    .replace(/^\s*```[A-Za-z0-9_-]*\s*$/, '')
    .replace(/^\s{0,3}#{1,6}\s+/, '')
    .replace(/^\s{0,3}(?:>\s*)+/, '')
    .replace(/^\s{0,3}(?:[-*+]|\d+\.)\s+/, '');
}

function normalizeInlinePreviewSource(raw) {
  const src = String(raw || '').replace(/\r\n/g, '\n').trim();
  if (!src) return '';
  const parts = [];
  for (const line of src.split('\n')) {
    const cleaned = stripLeadingMdMarkers(line).trim();
    if (cleaned) parts.push(cleaned);
  }
  return parts.join(' ').replace(/\s+/g, ' ').trim();
}

export function stripMarkdownToPlainText(raw) {
  let s = normalizeInlinePreviewSource(raw);
  if (!s) return '';
  s = s
    .replace(/!\[([^\]\n]*)\]\([^)\s]+\)/g, '$1')
    .replace(/\[([^\]\n]+)\]\([^)\s]+\)/g, '$1')
    .replace(/`([^`\n]+)`/g, '$1')
    .replace(/\*\*\*([^*\n]+)\*\*\*/g, '$1')
    .replace(/___([^_\n]+)___/g, '$1')
    .replace(/\*\*([^*\n]+)\*\*/g, '$1')
    .replace(/__([^_\n]+)__/g, '$1')
    .replace(/~~([^~\n]+)~~/g, '$1')
    .replace(/(^|[^\*])\*([^*\n]+)\*(?!\*)/g, '$1$2')
    .replace(/(^|\s)_([^_\n]+)_(?=\s|$|[.,;:!?])/g, '$1$2')
    .replace(/\*\*/g, '')
    .replace(/`/g, '');
  return s.replace(/\s+/g, ' ').trim();
}

function tokenizeInlinePreview(src, style = { bold: false, italic: false, del: false }, depth = 0) {
  const tokens = [];
  if (!src) return tokens;
  if (depth > 4) {
    const clean = src.replace(/\*\*/g, '').replace(/`/g, '');
    if (clean) tokens.push({ text: clean, code: false, ...style });
    return tokens;
  }
  const re = /(`[^`\n]+`|!?\[[^\]\n]+\]\([^)\s]+\)|\*\*\*[^*\n]+\*\*\*|___[^_\n]+___|\*\*[^*\n]+\*\*|__[^_\n]+__|~~[^~\n]+~~|\*[^*\n]+\*)/g;
  let lastIdx = 0;
  for (const m of src.matchAll(re)) {
    const idx = m.index ?? 0;
    if (idx > lastIdx) {
      const plain = src.slice(lastIdx, idx).replace(/\*\*/g, '').replace(/`/g, '');
      if (plain) tokens.push({ text: plain, code: false, ...style });
    }
    const rawTok = m[0];
    if (rawTok.startsWith('`') && rawTok.endsWith('`')) {
      tokens.push({ text: rawTok.slice(1, -1), code: true, ...style });
    } else if (rawTok.startsWith('![') || rawTok.startsWith('[')) {
      const lm = rawTok.match(/^!?\[([^\]\n]+)\]\(/);
      tokens.push(...tokenizeInlinePreview(lm ? lm[1] : rawTok, style, depth + 1));
    } else if ((rawTok.startsWith('***') && rawTok.endsWith('***')) || (rawTok.startsWith('___') && rawTok.endsWith('___'))) {
      tokens.push(...tokenizeInlinePreview(rawTok.slice(3, -3), { ...style, bold: true, italic: true }, depth + 1));
    } else if ((rawTok.startsWith('**') && rawTok.endsWith('**')) || (rawTok.startsWith('__') && rawTok.endsWith('__'))) {
      tokens.push(...tokenizeInlinePreview(rawTok.slice(2, -2), { ...style, bold: true }, depth + 1));
    } else if (rawTok.startsWith('~~') && rawTok.endsWith('~~')) {
      tokens.push(...tokenizeInlinePreview(rawTok.slice(2, -2), { ...style, del: true }, depth + 1));
    } else if (rawTok.startsWith('*') && rawTok.endsWith('*')) {
      tokens.push(...tokenizeInlinePreview(rawTok.slice(1, -1), { ...style, italic: true }, depth + 1));
    } else {
      const plain = rawTok.replace(/\*\*/g, '').replace(/`/g, '');
      if (plain) tokens.push({ text: plain, code: false, ...style });
    }
    lastIdx = idx + rawTok.length;
  }
  if (lastIdx < src.length) {
    const plain = src.slice(lastIdx).replace(/\*\*/g, '').replace(/`/g, '');
    if (plain) tokens.push({ text: plain, code: false, ...style });
  }
  return tokens;
}

function wrapInlinePreviewToken(tok, innerHtml) {
  let html = tok.code ? `<code class="live-step-inline-code">${innerHtml}</code>` : innerHtml;
  if (tok.del) html = `<del>${html}</del>`;
  if (tok.italic) html = `<em>${html}</em>`;
  if (tok.bold) html = `<strong>${html}</strong>`;
  return html;
}

export function renderInlineMarkdownPreviewHtml(raw, maxChars = 0) {
  const normalized = normalizeInlinePreviewSource(raw);
  if (!normalized) return '';
  const tokens = tokenizeInlinePreview(normalized).filter((tok) => tok.text.length > 0);
  if (tokens.length === 0) return '';

  const limit = Number(maxChars) > 0 ? Number(maxChars) : Infinity;
  let remaining = limit;
  const out = [];
  for (let i = 0; i < tokens.length; i += 1) {
    const tok = tokens[i];
    if (remaining <= 0) break;
    const hasMore = i + 1 < tokens.length;
    if (tok.text.length < remaining || (tok.text.length === remaining && !hasMore)) {
      out.push(wrapInlinePreviewToken(tok, esc(tok.text)));
      remaining -= tok.text.length;
    } else {
      const sliced = tok.text.slice(0, remaining).trimEnd();
      out.push(wrapInlinePreviewToken(tok, `${esc(sliced)}…`));
      remaining = 0;
      break;
    }
  }
  return out.join('');
}

export function splitGfmTableRow(rowLine) {
  const s = String(rowLine || '').trim();
  const cells = [];
  let buf = '';
  let inBacktick = false;
  for (let i = 0; i < s.length; i += 1) {
    const ch = s[i];
    if (ch === '\\' && i + 1 < s.length && s[i + 1] === '|') {
      buf += '|';
      i += 1;
      continue;
    }
    if (ch === '`') {
      inBacktick = !inBacktick;
      buf += ch;
      continue;
    }
    if (ch === '|' && !inBacktick) {
      cells.push(buf);
      buf = '';
      continue;
    }
    buf += ch;
  }
  cells.push(buf);
  if (s.startsWith('|') && cells.length > 0 && cells[0].trim() === '') cells.shift();
  if (s.endsWith('|') && !s.endsWith('\\|') && cells.length > 0 && cells[cells.length - 1].trim() === '') cells.pop();
  return cells.map((c) => c.trim());
}

function parseTableAlignments(sepLine) {
  const cells = splitGfmTableRow(sepLine);
  if (cells.length === 0 || !cells.every((c) => /^:?-{3,}:?$/.test(c))) return null;
  return cells.map((c) => {
    const left = c.startsWith(':');
    const right = c.endsWith(':');
    if (left && right) return 'center';
    if (right) return 'right';
    if (left) return 'left';
    return '';
  });
}

export function renderMarkdown(raw) {
  const src = String(raw || '').replace(/\r\n/g, '\n').trim();
  if (!src) return '';
  const lines = src.split('\n');
  const out = [];
  let inCode = false;
  let codeLang = '';
  let codeLines = [];
  let listType = null;
  let para = [];
  let quoteLines = [];

  const isTableLine = (rowLine) => {
    const s = rowLine.trim();
    return s.includes('|') && splitGfmTableRow(s).length >= 2;
  };

  const flushPara = () => {
    if (para.length === 0) return;
    if (para.length === 1) {
      const standaloneFile = parseStandaloneDeliverableLine(para[0]);
      if (standaloneFile) {
        out.push(renderStandaloneDeliverableCardHtml(standaloneFile.target, standaloneFile.label));
        para = [];
        return;
      }
    }
    out.push(`<p>${formatInlineMd(esc(para.join(' ')))}</p>`);
    para = [];
  };
  const flushList = () => {
    if (!listType) return;
    out.push(`</${listType}>`);
    listType = null;
  };
  const flushQuote = () => {
    if (quoteLines.length === 0) return;
    out.push(`<blockquote>${quoteLines.map((q) => `<p>${formatInlineMd(esc(q))}</p>`).join('')}</blockquote>`);
    quoteLines = [];
  };
  const emitFencedBlock = () => {
    const joined = codeLines.join('\n');
    if (codeLang === 'mermaid') {
      out.push(renderMermaidBlockHtml(joined));
    } else if (codeLang === 'html' || codeLang === 'htm') {
      out.push(renderInlineHtmlFenceCard(joined));
    } else {
      out.push(`<pre><code>${esc(joined)}</code></pre>`);
    }
  };

  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i];
    if (line.trim().startsWith('```')) {
      flushPara();
      flushList();
      flushQuote();
      if (!inCode) {
        inCode = true;
        codeLang = line.trim().slice(3).trim().split(/\s+/)[0].toLowerCase();
        codeLines = [];
      } else {
        emitFencedBlock();
        inCode = false;
        codeLang = '';
      }
      continue;
    }
    if (inCode) {
      codeLines.push(line);
      continue;
    }
    const trimmed = line.trim();
    if (!trimmed) {
      flushPara();
      flushList();
      flushQuote();
      continue;
    }
    const aligns = (isTableLine(trimmed) && i + 1 < lines.length)
      ? parseTableAlignments(lines[i + 1])
      : null;
    if (aligns && aligns.length >= 2) {
      flushPara();
      flushList();
      flushQuote();
      const headers = splitGfmTableRow(trimmed);
      i += 1; // skip separator line
      const bodyRows = [];
      while (i + 1 < lines.length && lines[i + 1].trim() && isTableLine(lines[i + 1])) {
        i += 1;
        bodyRows.push(splitGfmTableRow(lines[i]));
      }
      const alignAttr = (ci) => {
        const a = aligns[ci] || '';
        return a ? ` style="text-align:${a}" data-align="${a}"` : '';
      };
      const thead = `<thead><tr>${headers.map((h, ci) => `<th${alignAttr(ci)}>${formatInlineMd(esc(h))}</th>`).join('')}</tr></thead>`;
      const tbody = bodyRows.length > 0
        ? `<tbody>${bodyRows.map((r) => `<tr>${headers.map((_, ci) => `<td${alignAttr(ci)}>${formatInlineMd(esc(r[ci] || ''))}</td>`).join('')}</tr>`).join('')}</tbody>`
        : '';
      out.push(`<div class="md-table-wrap"><table class="md-table">${thead}${tbody}</table></div>`);
      continue;
    }
    const bqMatch = trimmed.match(/^>\s?(.*)$/);
    if (bqMatch) {
      flushPara();
      flushList();
      quoteLines.push(bqMatch[1]);
      continue;
    }
    flushQuote();
    const hMatch = trimmed.match(/^(#{1,4})\s+(.+)$/);
    if (hMatch) {
      flushPara();
      flushList();
      const lvl = hMatch[1].length;
      out.push(`<h${lvl}>${formatInlineMd(esc(hMatch[2]))}</h${lvl}>`);
      continue;
    }
    const ulMatch = trimmed.match(/^[-*]\s+(.+)$/);
    if (ulMatch) {
      flushPara();
      if (listType !== 'ul') {
        flushList();
        listType = 'ul';
        out.push('<ul>');
      }
      out.push(`<li>${formatInlineMd(esc(ulMatch[1]))}</li>`);
      continue;
    }
    const olMatch = trimmed.match(/^\d+\.\s+(.+)$/);
    if (olMatch) {
      flushPara();
      if (listType !== 'ol') {
        flushList();
        listType = 'ol';
        out.push('<ol>');
      }
      out.push(`<li>${formatInlineMd(esc(olMatch[1]))}</li>`);
      continue;
    }
    flushList();
    para.push(trimmed);
  }
  if (inCode) emitFencedBlock();
  flushPara();
  flushList();
  flushQuote();
  return out.join('');
}

export function renderExpandableMd(raw, limit = 160) {
  const text = String(raw || '').trim();
  if (!text) return '';
  const singleLine = text.replace(/\s+/g, ' ').trim();
  const hasMultiLine = text.includes('\n');
  if (!hasMultiLine && singleLine.length <= limit) {
    return `<div class="md-body">${renderMarkdown(text)}</div>`;
  }
  const preview = singleLine.length > limit ? `${singleLine.slice(0, limit)}…` : singleLine;
  return `<div class="md-body"><p>${formatInlineMd(esc(preview))}</p></div><details><summary>展开完整内容</summary><div class="md-body">${renderMarkdown(text)}</div></details>`;
}

export function projectCheckpoint3Layers(c) {
  const comp = c?.compressed || {};
  const titleRaw = String(c?.title || comp.purpose || c?.summary || '检查点').replace(/\s+/g, ' ').trim();
  const title50 = titleRaw.length > 50 ? `${titleRaw.slice(0, 49)}…` : titleRaw;
  const tsLabel = c?.createdAt ? String(c.createdAt).slice(0, 16).replace('T', ' ') : '';
  const summaryText = String(c?.summary || comp.summary || comp.result || '').trim();
  const purposeText = String(comp.purpose || '').replace(/\s+/g, ' ').trim();
  const processRaw = String(comp.process || '').trim();
  const processBrief = processRaw.length > 140
    ? `${processRaw.replace(/\s+/g, ' ').slice(0, 139)}…`
    : processRaw.replace(/\s+/g, ' ');
  const detailBase = String(c?.detail || comp.result || summaryText || '').trim();
  const detailBlocks = [];
  if (detailBase) detailBlocks.push(detailBase);
  if (processRaw && processRaw.length > 140 && !detailBase.includes(processRaw.slice(0, 40))) {
    detailBlocks.push(`### 执行过程详情\n${processRaw}`);
  }
  return {
    titleRaw,
    title50,
    tsLabel,
    purposeText,
    processBrief,
    summaryText,
    detailBase,
    detailFullMd: detailBlocks.join('\n\n'),
  };
}
