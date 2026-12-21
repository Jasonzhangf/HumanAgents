/**
 * Operators layer: sole owner of capturing and restoring vertical & horizontal scroll positions
 * (`scrollTop` and `scrollLeft`) across `innerHTML` re-renders for a container, its scrollable
 * ancestors (e.g. `.center-shell` when `#project-overview` re-renders), document scrolling element,
 * and all its scrolled descendants (horizontal pill bars, code/diff `<pre>` blocks, tables, split panes).
 */

function scrollKeyForElement(el, bucketCounts) {
  if (!el || el.nodeType !== 1) return '';
  const id = el.id ? `#${el.id}` : '';
  const dataKey = el.getAttribute('data-scroll-key')
    || el.getAttribute('data-task-id')
    || el.getAttribute('data-stream-task')
    || el.getAttribute('data-inbox-item-task')
    || el.getAttribute('data-approval-task')
    || el.getAttribute('data-fold-key')
    || '';
  const cls = typeof el.className === 'string'
    ? el.className.trim().split(/\s+/).filter(Boolean).slice(0, 3).join('.')
    : '';
  const base = `${el.tagName}${id}${dataKey ? `[${dataKey}]` : ''}${cls ? `.${cls}` : ''}`;
  const idx = bucketCounts.get(base) || 0;
  bucketCounts.set(base, idx + 1);
  return `${base}#${idx}`;
}

export function captureScrollState(root) {
  if (!root || typeof root.querySelectorAll !== 'function') return null;
  const saved = {
    rootTop: root.scrollTop || 0,
    rootLeft: root.scrollLeft || 0,
    ancestors: [],
    docScroll: null,
    descendants: new Map(),
    expandedClamps: new Set(),
  };
  let p = root.parentElement;
  while (p) {
    const pTop = p.scrollTop || 0;
    const pLeft = p.scrollLeft || 0;
    if (pTop !== 0 || pLeft !== 0) {
      saved.ancestors.push({ el: p, top: pTop, left: pLeft });
    }
    p = p.parentElement;
  }
  const docEl = typeof document !== 'undefined' ? (document.scrollingElement || document.documentElement) : null;
  if (docEl) {
    const dTop = docEl.scrollTop || (typeof window !== 'undefined' ? window.scrollY || 0 : 0);
    const dLeft = docEl.scrollLeft || (typeof window !== 'undefined' ? window.scrollX || 0 : 0);
    if (dTop !== 0 || dLeft !== 0) {
      saved.docScroll = { el: docEl, top: dTop, left: dLeft };
    }
  }
  const bucketCounts = new Map();
  const clampCounts = new Map();
  const nodes = root.querySelectorAll('*');
  for (let i = 0; i < nodes.length; i += 1) {
    const el = nodes[i];
    if (el.classList && el.classList.contains('card-clamp-2')) {
      const textSig = String(el.textContent || '').trim().slice(0, 64);
      const cIdx = clampCounts.get(textSig) || 0;
      clampCounts.set(textSig, cIdx + 1);
      if (el.classList.contains('is-expanded')) {
        saved.expandedClamps.add(`${textSig}#${cIdx}`);
      }
    }
    const top = el.scrollTop || 0;
    const left = el.scrollLeft || 0;
    if (top === 0 && left === 0) continue;
    const key = scrollKeyForElement(el, bucketCounts);
    if (key) {
      saved.descendants.set(key, { top, left });
    }
  }
  return saved;
}

function applyAncestorAndDocScroll(saved) {
  if (Array.isArray(saved.ancestors)) {
    for (let i = 0; i < saved.ancestors.length; i += 1) {
      const item = saved.ancestors[i];
      if (!item || !item.el) continue;
      item.el.scrollTop = item.top;
      item.el.scrollLeft = item.left;
    }
  }
  if (saved.docScroll && saved.docScroll.el) {
    saved.docScroll.el.scrollTop = saved.docScroll.top;
    saved.docScroll.el.scrollLeft = saved.docScroll.left;
  }
}

export function restoreScrollState(root, saved, opts = {}) {
  if (!root || !saved) return;
  if (saved.expandedClamps && saved.expandedClamps.size > 0) {
    const clampCounts = new Map();
    const clamps = root.querySelectorAll('.card-clamp-2');
    for (let i = 0; i < clamps.length; i += 1) {
      const el = clamps[i];
      const textSig = String(el.textContent || '').trim().slice(0, 64);
      const cIdx = clampCounts.get(textSig) || 0;
      clampCounts.set(textSig, cIdx + 1);
      if (saved.expandedClamps.has(`${textSig}#${cIdx}`)) {
        el.classList.add('is-expanded');
      }
    }
  }
  if (opts.restoreRootTop !== false) {
    root.scrollTop = saved.rootTop;
  }
  if (opts.restoreRootLeft !== false) {
    root.scrollLeft = saved.rootLeft;
  }
  applyAncestorAndDocScroll(saved);
  if (saved.descendants && saved.descendants.size > 0) {
    const bucketCounts = new Map();
    const nodes = root.querySelectorAll('*');
    for (let i = 0; i < nodes.length; i += 1) {
      const el = nodes[i];
      // Only check elements that can actually scroll to avoid unnecessary layout reads
      const canScrollY = el.scrollHeight > el.clientHeight + 1;
      const canScrollX = el.scrollWidth > el.clientWidth + 1;
      if (!canScrollY && !canScrollX) continue;
      const key = scrollKeyForElement(el, bucketCounts);
      const pos = saved.descendants.get(key);
      if (!pos) continue;
      if (canScrollY && pos.top > 0) el.scrollTop = pos.top;
      if (canScrollX && pos.left > 0) el.scrollLeft = pos.left;
    }
  }
  const hasRestorable = (opts.restoreRootTop !== false && saved.rootTop > 0)
    || (Array.isArray(saved.ancestors) && saved.ancestors.length > 0)
    || Boolean(saved.docScroll);
  if (hasRestorable && typeof requestAnimationFrame === 'function') {
    let userMoved = false;
    const cancel = () => { userMoved = true; };
    const listenTarget = (saved.ancestors && saved.ancestors[0]?.el) || root;
    const supportsEvents = typeof listenTarget?.addEventListener === 'function';
    if (supportsEvents) {
      listenTarget.addEventListener('touchstart', cancel, { passive: true, once: true });
      listenTarget.addEventListener('wheel', cancel, { passive: true, once: true });
    }
    requestAnimationFrame(() => {
      if (supportsEvents && typeof listenTarget.removeEventListener === 'function') {
        listenTarget.removeEventListener('touchstart', cancel);
        listenTarget.removeEventListener('wheel', cancel);
      }
      if (userMoved) return;
      if (opts.restoreRootTop !== false && saved.rootTop > 0) root.scrollTop = saved.rootTop;
      if (opts.restoreRootLeft !== false && saved.rootLeft > 0) root.scrollLeft = saved.rootLeft;
      applyAncestorAndDocScroll(saved);
    });
  }
}

export function withPreservedScroll(root, mutateFn, opts = {}) {
  const saved = captureScrollState(root);
  const result = mutateFn();
  restoreScrollState(root, saved, opts);
  return result;
}
