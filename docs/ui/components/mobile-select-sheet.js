/**
 * Components layer: sole owner of the mobile dark-theme bottom-sheet picker that replaces
 * Android/WebView's bright-white native `<select>` AlertDialog across the entire app.
 */

import { esc } from '../operators/task-tree.js';

let activeSheetEl = null;

function isMobilePickerEnv() {
  if (typeof window === 'undefined') return false;
  return window.innerWidth <= 759
    || Boolean(window.HumanAgentAndroid)
    || window.__HA_CLIENT_BOOTSTRAP__?.platform === 'android';
}

function resolveSelectTitle(sel) {
  const aria = String(sel.getAttribute('aria-label') || '').trim();
  if (aria) return aria;
  const title = String(sel.getAttribute('title') || '').trim();
  if (title) return title;
  const labelEl = sel.closest('label');
  if (labelEl) {
    const span = labelEl.querySelector('.prov-route-field-label, span');
    const txt = String(span?.textContent || '').trim();
    if (txt && txt.length <= 40) return txt;
  }
  return '请选择';
}

export function isMobileSelectSheetOpen() {
  return Boolean(activeSheetEl && activeSheetEl.isConnected);
}

function closeActiveSheet() {
  if (activeSheetEl) {
    activeSheetEl.remove();
    activeSheetEl = null;
  }
}

function collectSelectEntries(sel) {
  const entries = [];
  for (const child of Array.from(sel.children)) {
    if (child.tagName === 'OPTGROUP') {
      const groupLabel = String(child.label || '').trim();
      const opts = Array.from(child.children)
        .filter((o) => o.tagName === 'OPTION')
        .map((o) => ({
          kind: 'option',
          value: o.value,
          label: String(o.textContent || o.label || o.value).trim(),
          disabled: Boolean(o.disabled || child.disabled),
        }));
      if (groupLabel && opts.length > 0) {
        entries.push({ kind: 'group', label: groupLabel });
      }
      entries.push(...opts);
    } else if (child.tagName === 'OPTION') {
      entries.push({
        kind: 'option',
        value: child.value,
        label: String(child.textContent || child.label || child.value).trim(),
        disabled: Boolean(child.disabled),
      });
    }
  }
  return entries;
}

function openMobileSelectSheet(sel) {
  closeActiveSheet();
  const entries = collectSelectEntries(sel);
  if (entries.length === 0) return;

  const optionCount = entries.filter((e) => e.kind === 'option').length;
  const currentVal = sel.value;
  const title = resolveSelectTitle(sel);

  const overlay = document.createElement('div');
  overlay.className = 'ha-select-sheet-overlay';
  overlay.setAttribute('role', 'dialog');
  overlay.setAttribute('aria-modal', 'true');
  overlay.setAttribute('aria-label', title);

  const renderListHtml = (query = '') => {
    const q = query.trim().toLowerCase();
    const rows = [];
    for (const entry of entries) {
      if (entry.kind === 'group') {
        if (!q) {
          rows.push(`<div class="ha-select-sheet-group">${esc(entry.label)}</div>`);
        }
        continue;
      }
      if (q && !entry.label.toLowerCase().includes(q) && !entry.value.toLowerCase().includes(q)) {
        continue;
      }
      const isSelected = entry.value === currentVal;
      rows.push(`
        <button type="button"
          class="ha-select-sheet-item${isSelected ? ' is-selected' : ''}"
          data-sheet-val="${esc(entry.value)}"
          ${entry.disabled ? 'disabled' : ''}>
          <span class="ha-select-sheet-item-label">${esc(entry.label)}</span>
          <span class="ha-select-sheet-item-check">${isSelected ? '✓' : ''}</span>
        </button>
      `);
    }
    return rows.length > 0
      ? rows.join('')
      : '<div class="ha-select-sheet-empty">无匹配选项</div>';
  };

  overlay.innerHTML = `
    <div class="ha-select-sheet-backdrop" data-sheet-close="1"></div>
    <div class="ha-select-sheet-dialog">
      <div class="ha-select-sheet-handle" aria-hidden="true"></div>
      <div class="ha-select-sheet-head">
        <strong class="ha-select-sheet-title">${esc(title)}</strong>
        <button type="button" class="subtle-btn" data-sheet-close="1">关闭</button>
      </div>
      ${optionCount > 8 ? `
        <div class="ha-select-sheet-search-wrap">
          <input type="search" class="ws-modal-input ha-select-sheet-search" placeholder="搜索选项..." autocomplete="off" />
        </div>
      ` : ''}
      <div class="ha-select-sheet-list">${renderListHtml('')}</div>
    </div>
  `;

  const listEl = overlay.querySelector('.ha-select-sheet-list');
  const searchEl = overlay.querySelector('.ha-select-sheet-search');

  searchEl?.addEventListener('input', () => {
    if (listEl) listEl.innerHTML = renderListHtml(searchEl.value || '');
  });

  const openedAt = Date.now();
  overlay.addEventListener('click', (ev) => {
    // Guard against trailing synthetic/ghost clicks from the same tap that opened the sheet on mobile WebViews.
    if (Date.now() - openedAt < 250) {
      ev.preventDefault();
      ev.stopPropagation();
      return;
    }
    if (ev.target.closest('[data-sheet-close]')) {
      closeActiveSheet();
      return;
    }
    const itemBtn = ev.target.closest('button[data-sheet-val]');
    if (!itemBtn || itemBtn.disabled) return;
    const nextVal = itemBtn.getAttribute('data-sheet-val') ?? '';
    closeActiveSheet();
    if (sel.isConnected && sel.value !== nextVal) {
      sel.value = nextVal;
      sel.dispatchEvent(new Event('input', { bubbles: true }));
      sel.dispatchEvent(new Event('change', { bubbles: true }));
    }
  });

  document.body.appendChild(overlay);
  activeSheetEl = overlay;

  const selectedEl = listEl?.querySelector('.ha-select-sheet-item.is-selected');
  if (selectedEl) {
    selectedEl.scrollIntoView({ block: 'center' });
  }
}

export function installMobileSelectSheet() {
  if (typeof document === 'undefined' || document.__haMobileSelectSheetInstalled) return;
  document.__haMobileSelectSheetInstalled = true;

  let lastOpenedAt = 0;

  const resolveTargetSelect = (target) => {
    if (!target || typeof target.closest !== 'function') return null;
    if (target.closest('.ha-select-sheet-overlay')) return null;
    const direct = target.closest('select');
    if (direct) return direct;
    const label = target.closest('label');
    if (label) {
      const inner = label.querySelector('select');
      if (inner) return inner;
    }
    return null;
  };

  const isInterceptableSelect = (sel) => Boolean(
    sel && !sel.disabled && !sel.multiple && sel.dataset.nativeSelect !== '1'
  );

  // On mousedown (which fires ONLY on a real tap after touchend, NOT during touch scroll),
  // suppress Android/WebView's native white AlertDialog without interfering with touch scrolling.
  document.addEventListener('mousedown', (ev) => {
    if (!isMobilePickerEnv()) return;
    const sel = resolveTargetSelect(ev.target);
    if (!isInterceptableSelect(sel)) return;
    ev.preventDefault();
    ev.stopPropagation();
    sel.blur();
  }, true);

  // Immediately blur any native `<select>` that receives programmatic or label-forwarded focus
  // on mobile so Android WebView never pops out its native AlertDialog.
  document.addEventListener('focus', (ev) => {
    if (!isMobilePickerEnv()) return;
    const sel = ev.target?.tagName === 'SELECT' ? ev.target : null;
    if (!isInterceptableSelect(sel)) return;
    sel.blur();
  }, true);

  // Open the dark bottom-sheet picker on `click` (after the tap's click is already consumed)
  // for both direct `<select>` taps and wrapping `<label>` taps.
  document.addEventListener('click', (ev) => {
    if (!isMobilePickerEnv()) return;
    const sel = resolveTargetSelect(ev.target);
    if (!isInterceptableSelect(sel)) return;
    ev.preventDefault();
    ev.stopPropagation();
    sel.blur();
    const now = Date.now();
    if (now - lastOpenedAt < 250) return;
    lastOpenedAt = now;
    openMobileSelectSheet(sel);
  }, true);
  document.addEventListener('keydown', (ev) => {
    if (ev.key === 'Escape' && activeSheetEl) {
      closeActiveSheet();
    }
  });
}
