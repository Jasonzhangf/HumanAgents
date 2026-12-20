/**
 * Operator layer: sole owner of collapsible disclosure capture and restoration.
 * Exports captureFoldState and restoreFoldState for detail views.
 */

function foldKeyFor(detailsEl, index) {
  if (detailsEl.dataset.foldKey) return detailsEl.dataset.foldKey;
  const ckptHolder = detailsEl.closest('[data-ckpt-id]');
  if (ckptHolder) {
    const cid = ckptHolder.getAttribute('data-ckpt-id');
    return `ckpt:${cid}:${detailsEl.className || 'd'}`;
  }
  const taskHolder = detailsEl.closest('[data-task-id], [data-popover-task], [data-subtask-id]');
  const scope = taskHolder
    ? (taskHolder.getAttribute('data-task-id')
      || taskHolder.getAttribute('data-popover-task')
      || taskHolder.getAttribute('data-subtask-id'))
    : '';
  const summaryText = (detailsEl.querySelector(':scope > summary')?.textContent || '')
    .trim()
    .slice(0, 60);
  if (scope || summaryText) {
    return `${scope}|${detailsEl.className || 'd'}|${summaryText}`;
  }
  return `idx:${index}`;
}

export function captureFoldState(container) {
  const snapshot = new Map();
  if (!container) return snapshot;
  const list = container.querySelectorAll('details');
  for (let i = 0; i < list.length; i += 1) {
    const el = list[i];
    snapshot.set(foldKeyFor(el, i), Boolean(el.open));
  }
  return snapshot;
}

export function restoreFoldState(container, snapshot) {
  if (!container || !snapshot || snapshot.size === 0) return;
  const list = container.querySelectorAll('details');
  for (let i = 0; i < list.length; i += 1) {
    const el = list[i];
    const key = foldKeyFor(el, i);
    if (snapshot.has(key)) {
      el.open = Boolean(snapshot.get(key));
    }
  }
}
