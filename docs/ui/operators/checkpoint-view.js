/**
 * Operator layer: sole owner of checkpoint formatting and safe Markdown/HTML projection.
 * Exports elapsed, document path, Markdown, expandable, and three-layer checkpoint helpers.
 */

import { esc } from './task-tree.js';

export function formatElapsed(iso) {
  const ms = Math.max(0, Date.now() - Date.parse(iso));
  if (!Number.isFinite(ms)) return '0.0s';
  if (ms < 60_000) return `${(ms / 1000).toFixed(1)}s`;
  const m = Math.floor(ms / 60_000);
  const s = ((ms % 60_000) / 1000).toFixed(0).padStart(2, '0');
  return `${m}m${s}s`;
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

const FILE_EXT_GROUP = 'md|markdown|mdx|txt|json|jsonl|ya?ml|toml|rs|ts|tsx|js|jsx|mjs|cjs|py|sh|zsh|bash|css|scss|html?|xml|sql|go|java|kt|swift|c|cc|cpp|h|hpp|ini|conf|cfg|log|csv|diff|patch|lock|proto';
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

function fileLinkIconSvg(pathStr) {
  const clean = String(pathStr || '').split('#')[0].split(':')[0].toLowerCase();
  if (/\.(json|jsonl|ya?ml|toml|xml|ini|conf|cfg)$/.test(clean)) {
    return '<svg class="file-link-ico" width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M5.5 3.5C4.5 3.5 4 4.2 4 5v1.8c0 .7-.4 1.2-1 1.2.6 0 1 .5 1 1.2V11c0 .8.5 1.5 1.5 1.5M10.5 3.5c1 0 1.5.7 1.5 1.5v1.8c0 .7.4 1.2 1 1.2-.6 0-1 .5-1 1.2V11c0 .8-.5 1.5-1.5 1.5"/></svg>';
  }
  return '<svg class="file-link-ico" width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 2.5h5.2L12.5 5.8V13a.8.8 0 0 1-.8.8H4.3a.8.8 0 0 1-.8-.8V3.3a.8.8 0 0 1 .5-.8z"/><path d="M9 2.5V6h3.5"/></svg>';
}

function renderDocChipHtml(pathStr, labelOverride = null) {
  const cleanTarget = normalizeFileTarget(pathStr);
  const labelText = labelOverride != null && String(labelOverride).trim()
    ? String(labelOverride).trim()
    : cleanTarget;
  return `<a href="#" class="file-preview-link" data-open-doc-path="${esc(cleanTarget)}" title="点击预览文件：${esc(cleanTarget)}">${fileLinkIconSvg(cleanTarget)}<span class="file-link-text">${esc(labelText)}</span></a>`;
}

function formatInlineMd(escapedText) {
  const tokens = [];
  const stash = (html) => {
    const idx = tokens.length;
    tokens.push(html);
    return `\u0000TOK${idx}\u0000`;
  };
  // 1. Markdown hyperlinks: [label](target) — local/file:// links open in-app preview; http(s) open externally.
  let s = escapedText.replace(/\[([^\]\n]+)\]\(([^)\s]+)\)/g, (_, rawLabel, rawTarget) => {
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
  // 2. Inline code spans: turn file paths inside backticks into blue preview links.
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

export function renderMarkdown(raw) {
  const src = String(raw || '').replace(/\r\n/g, '\n').trim();
  if (!src) return '';
  const lines = src.split('\n');
  const out = [];
  let inCode = false;
  let codeLines = [];
  let listType = null;
  let para = [];
  let quoteLines = [];

  const splitTableRow = (rowLine) => {
    let s = rowLine.trim();
    if (s.startsWith('|')) s = s.slice(1);
    if (s.endsWith('|')) s = s.slice(0, -1);
    return s.split('|').map((c) => c.trim());
  };
  const isTableSep = (rowLine) => {
    const s = rowLine.trim();
    if (!s.includes('|') || !s.includes('-')) return false;
    const cells = splitTableRow(s);
    return cells.length > 0 && cells.every((c) => /^:?-{3,}:?$/.test(c));
  };
  const isTableLine = (rowLine) => {
    const s = rowLine.trim();
    return s.includes('|') && splitTableRow(s).length >= 2;
  };

  const flushPara = () => {
    if (para.length === 0) return;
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

  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i];
    if (line.trim().startsWith('```')) {
      flushPara();
      flushList();
      flushQuote();
      if (!inCode) {
        inCode = true;
        codeLines = [];
      } else {
        out.push(`<pre><code>${esc(codeLines.join('\n'))}</code></pre>`);
        inCode = false;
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
    if (isTableLine(trimmed) && i + 1 < lines.length && isTableSep(lines[i + 1])) {
      flushPara();
      flushList();
      flushQuote();
      const headers = splitTableRow(trimmed);
      i += 1; // skip separator line
      const bodyRows = [];
      while (i + 1 < lines.length && lines[i + 1].trim() && isTableLine(lines[i + 1])) {
        i += 1;
        bodyRows.push(splitTableRow(lines[i]));
      }
      const thead = `<thead><tr>${headers.map((h) => `<th>${formatInlineMd(esc(h))}</th>`).join('')}</tr></thead>`;
      const tbody = bodyRows.length > 0
        ? `<tbody>${bodyRows.map((r) => `<tr>${headers.map((_, ci) => `<td>${formatInlineMd(esc(r[ci] || ''))}</td>`).join('')}</tr>`).join('')}</tbody>`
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
  if (inCode) out.push(`<pre><code>${esc(codeLines.join('\n'))}</code></pre>`);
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
