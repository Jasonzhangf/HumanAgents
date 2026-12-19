/**
 * Components layer: sole owner of inline current-page Markdown deliverable rendering,
 * cross-platform system file deep links, mobile external browser (Chrome/Safari) handoff,
 * and standalone modal rendering for HTML deliverables.
 */

import { apiClient } from '../api/client.js';
import { detectClientDeviceProfile, openExternalUrlInSystem } from '../api/bridge.js';
import { findCurrentSelection } from '../state/store.js';
import { esc } from '../operators/task-tree.js';
import { copyTextWithFallback } from '../operators/dom-action-table.js';
import {
  classifyDeliverableFileKind,
  renderMarkdown,
  stripDocPathLineSuffix,
} from '../operators/checkpoint-view.js';

const inlineMdStateByKey = new Map();

function cssEscapeSafe(val) {
  const s = String(val ?? '');
  if (typeof CSS !== 'undefined' && typeof CSS.escape === 'function') return CSS.escape(s);
  return s.replace(/["\\]/g, '\\$&');
}

function resolveDefaultCwd(explicitCwd = '') {
  const clean = String(explicitCwd || '').trim();
  if (clean) return clean;
  return String(findCurrentSelection()?.proj?.cwd || '').trim();
}

function buildInlineMdScopeId(triggerEl) {
  const msgEl = triggerEl?.closest?.('.msg[data-msg-seq], .msg[data-task-id], .task-card[data-task-id], .design-file-card, .pc-item-card');
  if (!msgEl) return 'page';
  if (msgEl.hasAttribute('data-msg-seq')) return `seq:${msgEl.getAttribute('data-msg-seq')}`;
  if (msgEl.hasAttribute('data-task-id')) return `task:${msgEl.getAttribute('data-task-id')}`;
  return 'card';
}

function buildInlineMdKey(scopeId, docPath) {
  return `${scopeId}::${stripDocPathLineSuffix(docPath)}`;
}

function resolveInlineInsertionHost(triggerEl) {
  if (!triggerEl) return null;
  const cardHost = triggerEl.closest('.ha-deliverable-file-card, .design-file-card, .pc-item-card, .approval-doc-bar');
  if (cardHost) return cardHost;
  const blockHost = triggerEl.closest('p, li, blockquote, .md-table-wrap, .task-conclusion-summary-strip');
  if (blockHost && blockHost.parentElement) return blockHost;
  return triggerEl.parentElement || triggerEl;
}

/**
 * Cross-platform file deep-link dispatcher:
 * - Local Desktop (macOS WKWebView App or local loopback browser): invokes OS file opener / Finder reveal (`open` / `open -R` / `xdg-open`).
 * - Android Native App, Harmony, iOS/Android mobile web, or remote desktop browser: streams via `/api/query/fs/raw`
 *   and hands off to the device's system file viewer / browser (`Intent.ACTION_VIEW` on Android, native tab/downloader on iOS & web)
 *   without attempting internal text parsing on binary files.
 */
export async function openFileViaPlatformDeepLink({
  path,
  cwd = '',
  reveal = false,
  profileOverride = null,
} = {}) {
  const cleanPath = stripDocPathLineSuffix(path);
  if (!cleanPath) return { ok: false, mode: 'empty' };
  const resolvedCwd = resolveDefaultCwd(cwd);
  const profile = profileOverride || detectClientDeviceProfile();

  if (profile.isLocalDesktopHost) {
    try {
      await apiClient.openFileInSystem(cleanPath, resolvedCwd, Boolean(reveal));
      return { ok: true, mode: reveal ? 'desktop_reveal' : 'desktop_open', path: cleanPath };
    } catch {
      if (reveal) {
        await apiClient.openFileInSystem(cleanPath, resolvedCwd, false);
        return { ok: true, mode: 'desktop_open_fallback', path: cleanPath };
      }
    }
  }

  const rawUrl = apiClient.getRawFileUrl(cleanPath, { cwd: resolvedCwd, download: false });
  const opened = openExternalUrlInSystem(rawUrl);
  return { ok: Boolean(opened), mode: 'external_raw_url', url: rawUrl, path: cleanPath };
}

/**
 * Opens an HTML deliverable in the device's full system browser (e.g. Chrome on Android / macOS, Safari on iOS).
 * Solves iframe sandbox origin limits, multi-file relative resource paths, pinch-to-zoom, and mobile viewport/back-gesture conflicts.
 */
export async function openHtmlInExternalBrowser({
  path = '',
  cwd = '',
  rawHtml = null,
  title = '',
  profileOverride = null,
} = {}) {
  const cleanPath = stripDocPathLineSuffix(path);
  const resolvedCwd = resolveDefaultCwd(cwd);
  const profile = profileOverride || detectClientDeviceProfile();

  if (cleanPath) {
    const rawUrl = apiClient.getRawFileUrl(cleanPath, { cwd: resolvedCwd, download: false });
    const opened = openExternalUrlInSystem(rawUrl);
    return { ok: Boolean(opened), mode: 'external_browser_url', url: rawUrl, path: cleanPath };
  }

  if (rawHtml != null && typeof window !== 'undefined') {
    if (profile.isAndroidApp || profile.isHarmonyApp) {
      await openHtmlDeliverableModal({ title, rawHtml });
      return { ok: true, mode: 'webview_inline_modal_fallback' };
    }
    const blob = new Blob([String(rawHtml)], { type: 'text/html;charset=utf-8' });
    const blobUrl = URL.createObjectURL(blob);
    window.open?.(blobUrl, '_blank', 'noopener');
    setTimeout(() => {
      try { URL.revokeObjectURL(blobUrl); } catch {}
    }, 60_000);
    return { ok: true, mode: 'external_blob_tab', url: blobUrl };
  }

  return { ok: false, mode: 'empty' };
}

/**
 * Decides the best HTML deliverable experience by client device:
 * - Mobile clients (Android App, Harmony, iOS/Android mobile browser): jumps straight to external system browser (e.g. Chrome)
 *   for file-backed `.html` deliverables so full viewport, gestures, zoom, and Web APIs work natively.
 * - Desktop clients (or `forceModal: true`): opens the fast in-page sandboxed modal with a 1-click `[浏览器打开 ↗]` button.
 */
export async function handleHtmlDeliverableActivation({
  path = '',
  cwd = '',
  title = '',
  rawHtml = null,
  forceModal = false,
  profileOverride = null,
} = {}) {
  const profile = profileOverride || detectClientDeviceProfile();
  const cleanPath = stripDocPathLineSuffix(path);
  if (!forceModal && profile.isMobileClient && (cleanPath || (!profile.isAndroidApp && !profile.isHarmonyApp && rawHtml != null))) {
    return openHtmlInExternalBrowser({ path: cleanPath, cwd, rawHtml, title, profileOverride: profile });
  }
  await openHtmlDeliverableModal({ path: cleanPath, cwd, title, rawHtml });
  return { ok: true, mode: 'modal' };
}

export function buildInlineMarkdownCardHtml(entry, key) {
  const fileName = String(entry.path || '').split('/').filter(Boolean).pop() || entry.path || '文档.md';
  let bodyHtml = '';
  if (entry.loading) {
    bodyHtml = '<div class="ha-inline-md-status muted">正在当前页面加载并渲染 Markdown…</div>';
  } else if (entry.error) {
    bodyHtml = `<div class="ha-inline-md-status task-error">${esc(entry.error)}</div>`;
  } else {
    bodyHtml = `
      ${entry.truncated ? '<div class="muted" style="font-size:11.5px;margin-bottom:8px;">文件超过 512 KB，当前页渲染前 512 KB</div>' : ''}
      <div class="ha-inline-md-body md-body">${renderMarkdown(entry.rawContent || '')}</div>
    `;
  }
  return `
    <div class="ha-inline-md-head">
      <div class="ha-inline-md-title-wrap">
        <span class="ha-inline-md-pill">MD 页内渲染</span>
        <strong class="ha-inline-md-name" title="${esc(entry.path)}">${esc(fileName)}</strong>
        <span class="ha-inline-md-path" title="${esc(entry.path)}">${esc(entry.path)}</span>
      </div>
      <div class="ha-inline-md-actions">
        ${!entry.loading && !entry.error ? `<button type="button" class="subtle-btn" data-inline-md-copy="${esc(key)}">复制</button>` : ''}
        <button type="button" class="subtle-btn" data-inline-md-side="${esc(entry.path)}" data-doc-cwd="${esc(entry.cwd || '')}">侧栏源码</button>
        <button type="button" class="subtle-btn" data-system-open-doc="${esc(entry.path)}" data-doc-cwd="${esc(entry.cwd || '')}">系统打开</button>
        <button type="button" class="subtle-btn" data-inline-md-collapse="${esc(key)}">收起 ▴</button>
      </div>
    </div>
    <div class="ha-inline-md-content">${bodyHtml}</div>
  `;
}

function mountOrUpdateInlineCardDom(triggerEl, key, entry) {
  const root = triggerEl?.closest?.('#center-view, #agent-tab-panel, #chat-feed, body') || document;
  let cardEl = root.querySelector(`[data-inline-md-card="${cssEscapeSafe(key)}"]`);
  const cardWrap = triggerEl?.closest?.('.ha-deliverable-file-card');
  if (!entry.open) {
    cardEl?.remove();
    triggerEl?.classList?.remove('is-inline-open');
    cardWrap?.classList?.remove('is-inline-open');
    return null;
  }
  triggerEl?.classList?.add('is-inline-open');
  cardWrap?.classList?.add('is-inline-open');
  if (!cardEl) {
    const host = resolveInlineInsertionHost(triggerEl);
    if (!host) return null;
    cardEl = document.createElement('section');
    cardEl.className = 'ha-inline-md-deliverable';
    cardEl.setAttribute('data-inline-md-card', key);
    cardEl.setAttribute('aria-label', `Markdown 页内渲染：${entry.path}`);
    host.insertAdjacentElement('afterend', cardEl);
  }
  cardEl.innerHTML = buildInlineMarkdownCardHtml(entry, key);
  return cardEl;
}

export async function toggleInlineMarkdownDeliverable(triggerEl, { path, cwd = '' } = {}) {
  const cleanPath = stripDocPathLineSuffix(path);
  if (!cleanPath) return;
  const resolvedCwd = resolveDefaultCwd(cwd);
  const scopeId = buildInlineMdScopeId(triggerEl);
  const key = buildInlineMdKey(scopeId, cleanPath);
  const prev = inlineMdStateByKey.get(key);

  if (prev?.open) {
    prev.open = false;
    mountOrUpdateInlineCardDom(triggerEl, key, prev);
    return;
  }

  const entry = prev || {
    key,
    scopeId,
    path: cleanPath,
    cwd: resolvedCwd,
    open: true,
    loading: true,
    rawContent: '',
    truncated: false,
    error: '',
  };
  entry.open = true;
  entry.cwd = resolvedCwd || entry.cwd;
  inlineMdStateByKey.set(key, entry);

  if (entry.rawContent && !entry.error) {
    entry.loading = false;
    mountOrUpdateInlineCardDom(triggerEl, key, entry);
    return;
  }

  entry.loading = true;
  entry.error = '';
  mountOrUpdateInlineCardDom(triggerEl, key, entry);

  try {
    const res = await apiClient.readFile(cleanPath, entry.cwd);
    if (res?.aborted) return;
    if (!res?.ok) {
      entry.loading = false;
      entry.error = res?.error || '无法读取 Markdown 文件';
    } else {
      entry.loading = false;
      entry.path = res.path || cleanPath;
      entry.rawContent = String(res.content || '');
      entry.truncated = Boolean(res.truncated);
      entry.error = '';
    }
  } catch (err) {
    entry.loading = false;
    entry.error = `读取 Markdown 失败：${err?.message || String(err)}`;
  }
  if (entry.open) {
    mountOrUpdateInlineCardDom(triggerEl, key, entry);
  }
}

export function collapseInlineMarkdownByKey(key, rootEl = document) {
  const entry = inlineMdStateByKey.get(key);
  if (entry) entry.open = false;
  const cardEl = rootEl.querySelector?.(`[data-inline-md-card="${cssEscapeSafe(key)}"]`);
  cardEl?.remove();
  rootEl.querySelectorAll?.('[data-open-doc-path].is-inline-open').forEach((a) => {
    const k = buildInlineMdKey(buildInlineMdScopeId(a), a.getAttribute('data-open-doc-path') || '');
    if (k === key) {
      a.classList.remove('is-inline-open');
      a.closest?.('.ha-deliverable-file-card')?.classList?.remove('is-inline-open');
    }
  });
}

export async function copyInlineMarkdownByKey(key, btnEl) {
  const entry = inlineMdStateByKey.get(key);
  const text = String(entry?.rawContent || '').trim();
  if (!text) return;
  const ok = await copyTextWithFallback(text);
  if (btnEl) {
    const orig = btnEl.textContent;
    btnEl.textContent = ok ? '已复制' : '复制失败';
    setTimeout(() => { btnEl.textContent = orig || '复制'; }, 1400);
  }
}

export function rehydrateInlineMarkdownDeliverables(containerEl) {
  if (!containerEl || inlineMdStateByKey.size === 0) return;
  const links = containerEl.querySelectorAll('[data-open-doc-path]');
  const mountedKeys = new Set();
  for (const link of links) {
    const rawPath = link.getAttribute('data-open-doc-path') || '';
    const explicitKind = link.getAttribute('data-doc-kind') || classifyDeliverableFileKind(rawPath);
    if (explicitKind !== 'markdown') continue;
    const key = buildInlineMdKey(buildInlineMdScopeId(link), rawPath);
    if (mountedKeys.has(key)) continue;
    const entry = inlineMdStateByKey.get(key);
    if (entry?.open) {
      mountedKeys.add(key);
      mountOrUpdateInlineCardDom(link, key, entry);
    }
  }
}

let htmlModalEl = null;
let htmlModalState = {
  open: false,
  mode: 'preview', // 'preview' | 'source'
  loading: false,
  path: '',
  cwd: '',
  title: '',
  rawHtml: '',
  truncated: false,
  error: '',
  blobUrl: '',
};

function revokeModalBlobUrl() {
  if (htmlModalState.blobUrl) {
    try { URL.revokeObjectURL(htmlModalState.blobUrl); } catch {}
    htmlModalState.blobUrl = '';
  }
}

export function isHtmlDeliverableModalOpen() {
  return Boolean(htmlModalState.open && htmlModalEl && !htmlModalEl.classList.contains('hidden'));
}

export function closeHtmlDeliverableModal() {
  htmlModalState.open = false;
  revokeModalBlobUrl();
  if (htmlModalEl) {
    const frame = htmlModalEl.querySelector('.ha-html-modal-frame');
    if (frame) frame.removeAttribute('srcdoc');
    htmlModalEl.classList.add('hidden');
  }
}

function renderHtmlModalSourceLines(rawHtml) {
  return `<div class="doc-preview-code-lines ha-html-source-lines">${String(rawHtml || '').split('\n').map((line, i) => (
    `<div class="doc-code-line"><span class="doc-code-ln">${i + 1}</span><span class="doc-code-txt">${esc(line)}</span></div>`
  )).join('')}</div>`;
}

function paintHtmlDeliverableModal() {
  if (!htmlModalEl) return;
  const st = htmlModalState;
  const fileName = st.title || String(st.path || '').split('/').filter(Boolean).pop() || 'HTML 预览';
  let stageInner = '';
  if (st.loading) {
    stageInner = '<div class="ha-html-modal-placeholder muted">正在读取 HTML 交付物并准备沙箱渲染…</div>';
  } else if (st.error) {
    stageInner = `<div class="ha-html-modal-placeholder task-error">${esc(st.error)}</div>`;
  } else if (st.mode === 'source') {
    stageInner = `<div class="ha-html-source-scroll">${renderHtmlModalSourceLines(st.rawHtml)}</div>`;
  } else {
    stageInner = '<iframe class="ha-html-modal-frame" sandbox="allow-scripts allow-forms allow-modals" referrerpolicy="no-referrer" title="HTML 交付物渲染视图"></iframe>';
  }

  htmlModalEl.innerHTML = `
    <div class="changes-modal-backdrop" data-html-modal-close="1"></div>
    <div class="changes-modal-dialog ha-html-modal-dialog">
      <div class="changes-modal-header ha-html-modal-header">
        <div class="ha-html-modal-title-wrap">
          <span class="ha-inline-md-pill is-html">HTML 模态框渲染</span>
          <strong class="ha-html-modal-title" title="${esc(st.path || fileName)}">${esc(fileName)}</strong>
          ${st.path ? `<span class="ha-inline-md-path" title="${esc(st.path)}">${esc(st.path)}</span>` : ''}
        </div>
        <div class="ha-html-modal-actions">
          <div class="dash-seg-toggle" role="tablist" aria-label="HTML 视图模式">
            <button type="button" class="dash-seg-btn${st.mode === 'preview' ? ' is-active' : ''}" data-html-modal-mode="preview">渲染预览</button>
            <button type="button" class="dash-seg-btn${st.mode === 'source' ? ' is-active' : ''}" data-html-modal-mode="source">HTML 源码</button>
          </div>
          ${(!st.loading && !st.error) || st.path ? '<button type="button" class="subtle-btn ha-html-extbrowser-btn" data-html-modal-extbrowser="1" title="跳到系统默认浏览器（如 Chrome / Safari）完整渲染，支持多文件相对资源、手势缩放与完整 Web API">浏览器打开 ↗</button>' : ''}
          ${!st.loading && !st.error ? '<button type="button" class="subtle-btn" data-html-modal-reload="1">刷新</button>' : ''}
          ${!st.loading && !st.error ? '<button type="button" class="subtle-btn" data-html-modal-copy="1">复制源码</button>' : ''}
          ${st.path ? `<button type="button" class="subtle-btn" data-deeplink-open-doc="${esc(st.path)}" data-doc-cwd="${esc(st.cwd || '')}" data-deeplink-reveal="1">定位文件</button>` : ''}
          <button type="button" class="subtle-btn" data-html-modal-close="1" aria-label="关闭">关闭 ×</button>
        </div>
      </div>
      ${st.truncated ? '<div class="ha-html-modal-notice muted">文件超过 512 KB，模态框仅预览前 512 KB；点击右上角「浏览器打开 ↗」可在系统浏览器中完整加载。</div>' : ''}
      <div class="ha-html-modal-stage">${stageInner}</div>
    </div>
  `;

  if (!st.loading && !st.error && st.mode === 'preview') {
    const frame = htmlModalEl.querySelector('.ha-html-modal-frame');
    if (frame) frame.srcdoc = st.rawHtml;
  }
}

function ensureHtmlDeliverableModalEl() {
  if (htmlModalEl && document.body.contains(htmlModalEl)) return htmlModalEl;
  htmlModalEl = document.getElementById('html-deliverable-modal') || document.createElement('div');
  htmlModalEl.id = 'html-deliverable-modal';
  htmlModalEl.className = 'changes-modal ha-html-modal hidden';
  htmlModalEl.setAttribute('role', 'dialog');
  htmlModalEl.setAttribute('aria-modal', 'true');
  htmlModalEl.setAttribute('aria-label', 'HTML 交付物渲染模态框');
  htmlModalEl.addEventListener('click', async (ev) => {
    if (ev.target.closest('[data-html-modal-close]')) {
      ev.preventDefault();
      closeHtmlDeliverableModal();
      return;
    }
    const modeBtn = ev.target.closest('[data-html-modal-mode]');
    if (modeBtn) {
      ev.preventDefault();
      const nextMode = modeBtn.getAttribute('data-html-modal-mode') === 'source' ? 'source' : 'preview';
      if (htmlModalState.mode !== nextMode) {
        htmlModalState.mode = nextMode;
        paintHtmlDeliverableModal();
      }
      return;
    }
    if (ev.target.closest('[data-html-modal-reload]')) {
      ev.preventDefault();
      htmlModalState.mode = 'preview';
      paintHtmlDeliverableModal();
      return;
    }
    const copyBtn = ev.target.closest('[data-html-modal-copy]');
    if (copyBtn) {
      ev.preventDefault();
      const ok = await copyTextWithFallback(htmlModalState.rawHtml || '');
      copyBtn.textContent = ok ? '已复制' : '复制失败';
      setTimeout(() => { copyBtn.textContent = '复制源码'; }, 1400);
      return;
    }
    if (ev.target.closest('[data-html-modal-extbrowser], [data-html-modal-newtab]')) {
      ev.preventDefault();
      await openHtmlInExternalBrowser({
        path: htmlModalState.path,
        cwd: htmlModalState.cwd,
        rawHtml: htmlModalState.rawHtml,
        title: htmlModalState.title,
      });
    }
  });
  if (!document.body.contains(htmlModalEl)) {
    document.body.appendChild(htmlModalEl);
  }
  return htmlModalEl;
}

export async function openHtmlDeliverableModal({ path = '', cwd = '', title = '', rawHtml = null } = {}) {
  const cleanPath = stripDocPathLineSuffix(path);
  const resolvedCwd = resolveDefaultCwd(cwd);
  const el = ensureHtmlDeliverableModalEl();
  revokeModalBlobUrl();

  htmlModalState = {
    open: true,
    mode: 'preview',
    loading: rawHtml == null,
    path: cleanPath,
    cwd: resolvedCwd,
    title: title || (cleanPath.split('/').filter(Boolean).pop() || 'HTML 预览'),
    rawHtml: rawHtml != null ? String(rawHtml) : '',
    truncated: false,
    error: '',
    blobUrl: '',
  };

  el.classList.remove('hidden');
  paintHtmlDeliverableModal();

  if (rawHtml != null) return;
  if (!cleanPath) {
    htmlModalState.loading = false;
    htmlModalState.error = '未指定 HTML 文件路径';
    paintHtmlDeliverableModal();
    return;
  }

  try {
    const res = await apiClient.readFile(cleanPath, resolvedCwd);
    if (!htmlModalState.open || htmlModalState.path !== cleanPath || res?.aborted) return;
    if (!res?.ok) {
      htmlModalState.loading = false;
      htmlModalState.error = res?.error || '无法读取 HTML 文件';
    } else {
      htmlModalState.loading = false;
      htmlModalState.path = res.path || cleanPath;
      htmlModalState.rawHtml = String(res.content || '');
      htmlModalState.truncated = Boolean(res.truncated);
      htmlModalState.error = '';
    }
  } catch (err) {
    if (!htmlModalState.open || htmlModalState.path !== cleanPath) return;
    htmlModalState.loading = false;
    htmlModalState.error = `读取 HTML 文件失败：${err?.message || String(err)}`;
  }
  paintHtmlDeliverableModal();
}
