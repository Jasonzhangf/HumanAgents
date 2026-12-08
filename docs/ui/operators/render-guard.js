/**
 * Operators layer: sole owner of global IME composition & active-input render guarding.
 * Prevents background SSE / interval re-renders (`innerHTML = ...`) from destroying focused
 * inputs, wiping user keystrokes, or aborting Chinese/CJK IME composition across all views.
 */

const NON_TEXT_INPUT_TYPES = new Set([
  'checkbox',
  'radio',
  'button',
  'submit',
  'reset',
  'file',
  'image',
  'hidden',
]);

const DYNAMIC_RENDER_ROOT_SELECTOR = [
  '#agent-tab-panel',
  '#project-overview',
  '#chat-feed',
  '#active-tasks',
  '#panel-overlay',
  '#debug-pane',
  '#composer-queue-bar',
  '.modal-overlay',
].join(', ');

let imeComposing = false;
let imeSettleUntil = 0;
let listenersInstalled = false;
let idleFlushTimer = null;

/** @type {Map<Element, () => void>} */
const deferredByContainer = new Map();
/** @type {Set<() => void>} */
const globalIdleCallbacks = new Set();

export function isEditableControl(el) {
  if (!el || el.nodeType !== 1) return false;
  if (el.isContentEditable) return true;
  const tag = el.tagName;
  if (tag === 'TEXTAREA' || tag === 'SELECT') return true;
  if (tag === 'INPUT') {
    const type = String(el.getAttribute('type') || el.type || 'text').toLowerCase();
    return !NON_TEXT_INPUT_TYPES.has(type);
  }
  return false;
}

export function isImeComposing() {
  return imeComposing || Date.now() < imeSettleUntil;
}

export function isSelectSheetOpen() {
  return Boolean(typeof document !== 'undefined' && document.querySelector('.ha-select-sheet-overlay'));
}

export function isContainerEditing(containerEl) {
  if (typeof document === 'undefined') return false;
  if (isSelectSheetOpen()) return true;
  const ae = document.activeElement;
  if (!ae || ae === document.body || ae === document.documentElement) {
    return isImeComposing();
  }
  if (!containerEl) {
    return isImeComposing() || isEditableControl(ae);
  }
  if (!containerEl.contains(ae)) return false;
  return isImeComposing() || isEditableControl(ae);
}

export function isGlobalBackgroundRefreshPaused() {
  if (typeof document === 'undefined') return false;
  if (isImeComposing() || isSelectSheetOpen()) return true;
  const ae = document.activeElement;
  if (!ae || ae === document.body || ae === document.documentElement) return false;
  if (ae.tagName === 'SELECT') return true;
  if (!isEditableControl(ae)) return false;
  // Static bottom chat composer (#chat-input) is never innerHTML-replaced by refreshAll(),
  // so only pause background refreshes when editing inside dynamically re-rendered containers.
  return Boolean(ae.closest?.(DYNAMIC_RENDER_ROOT_SELECTOR));
}

function scheduleIdleFlush(delayMs = 140) {
  if (idleFlushTimer) clearTimeout(idleFlushTimer);
  idleFlushTimer = setTimeout(() => {
    idleFlushTimer = null;
    if (isImeComposing() || isSelectSheetOpen()) {
      scheduleIdleFlush(180);
      return;
    }
    if (deferredByContainer.size > 0) {
      for (const [containerEl, retryFn] of Array.from(deferredByContainer.entries())) {
        if (!document.contains(containerEl)) {
          deferredByContainer.delete(containerEl);
          continue;
        }
        if (!isContainerEditing(containerEl)) {
          deferredByContainer.delete(containerEl);
          try {
            retryFn();
          } catch { /* ignore deferred render errors */ }
        }
      }
    }
    if (globalIdleCallbacks.size > 0 && !isGlobalBackgroundRefreshPaused()) {
      const cbs = Array.from(globalIdleCallbacks);
      globalIdleCallbacks.clear();
      for (const cb of cbs) {
        try {
          cb();
        } catch { /* ignore idle callback errors */ }
      }
    }
  }, delayMs);
}

function ensureGlobalListeners() {
  if (listenersInstalled || typeof document === 'undefined') return;
  listenersInstalled = true;
  document.addEventListener('compositionstart', () => {
    imeComposing = true;
    imeSettleUntil = 0;
  }, true);
  document.addEventListener('compositionend', () => {
    imeComposing = false;
    imeSettleUntil = Date.now() + 120;
    scheduleIdleFlush(160);
  }, true);
  document.addEventListener('focusout', () => {
    if (deferredByContainer.size > 0 || globalIdleCallbacks.size > 0) {
      scheduleIdleFlush(140);
    }
  }, true);
}

ensureGlobalListeners();

/**
 * Call right before replacing `containerEl.innerHTML`.
 * Returns `true` when the user is actively typing/composing inside `containerEl`,
 * deferring `retryFn` until focus leaves or IME composition finishes.
 */
export function deferIfEditing(containerEl, retryFn) {
  ensureGlobalListeners();
  if (!containerEl || !isContainerEditing(containerEl)) return false;
  if (typeof retryFn === 'function') {
    deferredByContainer.set(containerEl, retryFn);
  }
  return true;
}

/**
 * Register a one-shot callback to run once global user editing / IME composition finishes.
 */
export function onGlobalEditingIdle(cb) {
  ensureGlobalListeners();
  if (typeof cb !== 'function') return;
  if (!isGlobalBackgroundRefreshPaused()) {
    cb();
    return;
  }
  globalIdleCallbacks.add(cb);
}
