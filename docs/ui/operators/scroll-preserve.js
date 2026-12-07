/**
 * Operators layer: sole owner of capturing and restoring vertical & horizontal scroll positions
 * (`scrollTop` and `scrollLeft`) across `innerHTML` re-renders for a container and all its
 * scrolled descendants (horizontal pill bars, code/diff `<pre>` blocks, tables, split panes).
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
    descendants: new Map(),
  };
  const bucketCounts = new Map();
  const nodes = root.querySelectorAll('*');
  for (let i = 0; i < nodes.length; i += 1) {
    const el = nodes[i];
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

export function restoreScrollState(root, saved, opts = {}) {
  if (!root || !saved) return;
  if (opts.restoreRootTop !== false) {
    root.scrollTop = saved.rootTop;
  }
  if (opts.restoreRootLeft !== false) {
    root.scrollLeft = saved.rootLeft;
  }
  if (!saved.descendants || saved.descendants.size === 0) return;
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

export function withPreservedScroll(root, mutateFn, opts = {}) {
  const saved = captureScrollState(root);
  const result = mutateFn();
  restoreScrollState(root, saved, opts);
  return result;
}
