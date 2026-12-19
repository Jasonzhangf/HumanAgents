/**
 * Components layer: single declarative table-driven renderer for `user.present`
 * (and structured `user.reply`) presentation items.
 * Keeps a strict 1:1 capability alignment with `PRESENT_KIND_TABLE` in
 * `crates/ha-operators/src/user_reply_op.rs`.
 */

import { esc } from '../operators/task-tree.js';
import {
  renderInlineHtmlFenceCard,
  renderInlineImageCardHtml,
  renderMarkdown,
  renderStandaloneDeliverableCardHtml,
} from '../operators/checkpoint-view.js';

function isSafeHttpUrl(raw) {
  const s = String(raw || '').trim();
  return /^https?:\/\/[^\s"'<>]+$/i.test(s);
}

function renderDescriptionHtml(description) {
  const text = String(description || '').trim();
  return text ? `<div class="ha-present-item-desc">${esc(text)}</div>` : '';
}

function renderPresentTableHtml(item) {
  const headers = Array.isArray(item.headers) ? item.headers : [];
  if (headers.length === 0) return '';
  const rows = Array.isArray(item.rows) ? item.rows : [];
  const heading = String(item.title || item.caption || '').trim();
  const headHtml = headers.map((h) => `<th>${esc(String(h ?? ''))}</th>`).join('');
  const bodyHtml = rows.map((row) => {
    const cells = Array.isArray(row) ? row : [];
    return `<tr>${headers.map((_, idx) => `<td>${esc(String(cells[idx] ?? ''))}</td>`).join('')}</tr>`;
  }).join('');
  return `<div class="ha-present-table-card" data-present-kind="table">
    ${heading ? `<div class="ha-present-card-head">${esc(heading)}</div>` : ''}
    <div class="md-table-wrap"><table class="md-table"><thead><tr>${headHtml}</tr></thead><tbody>${bodyHtml}</tbody></table></div>
    ${renderDescriptionHtml(item.description)}
  </div>`;
}

function renderPresentMarkdownCardHtml(item) {
  const content = String(item.content || '').trim();
  if (!content) return '';
  const heading = String(item.title || item.label || '').trim();
  return `<div class="ha-present-md-card" data-present-kind="markdown">
    ${heading ? `<div class="ha-present-card-head">${esc(heading)}</div>` : ''}
    <div class="md-body">${renderMarkdown(content)}</div>
    ${renderDescriptionHtml(item.description)}
  </div>`;
}

function renderPresentMermaidHtml(item) {
  const raw = String(item.code || item.content || '').trim();
  if (!raw) return '';
  const fenced = raw.startsWith('```') ? raw : `\`\`\`mermaid\n${raw}\n\`\`\``;
  const heading = String(item.title || item.label || '').trim();
  return `<div class="ha-present-mermaid-card" data-present-kind="mermaid">
    ${heading ? `<div class="ha-present-card-head">${esc(heading)}</div>` : ''}
    <div class="md-body">${renderMarkdown(fenced)}</div>
    ${renderDescriptionHtml(item.description)}
  </div>`;
}

function renderPresentLinkCardHtml(item) {
  const url = String(item.url || '').trim();
  if (!isSafeHttpUrl(url)) return '';
  const label = String(item.title || item.label || url).trim();
  return `<div class="ha-present-link-card" data-present-kind="link">
    <a class="ha-present-link-anchor" href="${esc(url)}" target="_blank" rel="noopener noreferrer">
      <span class="ha-present-link-badge" aria-hidden="true">URL</span>
      <span class="ha-present-link-copy">
        <span class="ha-present-link-title">${esc(label)}</span>
        <span class="ha-present-link-sub">${esc(url)}</span>
      </span>
      <span class="ha-present-link-ext" aria-hidden="true">↗</span>
    </a>
    ${renderDescriptionHtml(item.description)}
  </div>`;
}

function wrapCardWithDesc(innerHtml, kind, description) {
  if (!innerHtml) return '';
  const descHtml = renderDescriptionHtml(description);
  if (!descHtml) return `<div class="ha-present-item" data-present-kind="${esc(kind)}">${innerHtml}</div>`;
  return `<div class="ha-present-item" data-present-kind="${esc(kind)}">${innerHtml}${descHtml}</div>`;
}

/**
 * Single frontend declarative capability table (9 kinds, 1:1 with backend `PRESENT_KIND_TABLE`).
 */
export const PRESENT_KIND_RENDER_TABLE = {
  html_file: (item) => {
    const p = String(item.path || '').trim();
    if (!p) return '';
    return wrapCardWithDesc(
      renderStandaloneDeliverableCardHtml(p, item.title || item.label || null),
      'html_file',
      item.description,
    );
  },
  html: (item) => {
    const html = String(item.html || '').trim();
    if (!html) return '';
    return wrapCardWithDesc(
      renderInlineHtmlFenceCard(html, item.title || item.label || null),
      'html',
      item.description,
    );
  },
  markdown_file: (item) => {
    const p = String(item.path || '').trim();
    if (!p) return '';
    return wrapCardWithDesc(
      renderStandaloneDeliverableCardHtml(p, item.title || item.label || null),
      'markdown_file',
      item.description,
    );
  },
  markdown: (item) => renderPresentMarkdownCardHtml(item),
  image: (item) => {
    const target = String(item.path || item.url || '').trim();
    if (!target) return '';
    return wrapCardWithDesc(
      renderInlineImageCardHtml(target, { label: item.title || item.caption || item.label || null }),
      'image',
      item.description,
    );
  },
  table: (item) => renderPresentTableHtml(item),
  mermaid: (item) => renderPresentMermaidHtml(item),
  file: (item) => {
    const p = String(item.path || '').trim();
    if (!p) return '';
    return wrapCardWithDesc(
      renderStandaloneDeliverableCardHtml(p, item.title || item.label || null),
      'file',
      item.description,
    );
  },
  link: (item) => renderPresentLinkCardHtml(item),
};

export const SUPPORTED_PRESENT_KINDS = Object.freeze(Object.keys(PRESENT_KIND_RENDER_TABLE));

export function renderPresentationsHtml(presentations) {
  const list = Array.isArray(presentations) ? presentations : [];
  if (list.length === 0) return '';
  const blocks = [];
  for (const item of list) {
    if (!item || typeof item !== 'object') continue;
    const renderer = PRESENT_KIND_RENDER_TABLE[String(item.kind || '').trim()];
    if (typeof renderer !== 'function') continue;
    const html = renderer(item);
    if (html) blocks.push(html);
  }
  if (blocks.length === 0) return '';
  return `<div class="ha-present-deck">${blocks.join('')}</div>`;
}
