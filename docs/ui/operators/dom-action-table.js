/**
 * Operators layer: declarative DOM click/submit action-table dispatchers & shared UI micro-operators.
 * Eliminates imperative `if (e.target.closest(...))` cascades across all `docs/ui/events/**` and views.
 */

/**
 * Compile a `[selector, handler(matchedEl, event, ctx)]` table into a middleware phase function
 * `(e, next) => Promise<void>` compatible with `dom-events.js` pipeline phases.
 * Returning `false` from a handler skips consumption and continues scanning / delegates to `next`.
 */
export function buildPhaseDispatcher(table, onUnmatched = null) {
  return async function dispatchPhase(e, next) {
    const target = e?.target;
    if (target?.closest) {
      for (const [selector, handler] of table) {
        const hit = target.closest(selector);
        if (hit) {
          const res = await handler(hit, e);
          if (res !== false) return;
        }
      }
    }
    if (onUnmatched && (await onUnmatched(e)) === true) return;
    return next?.(e);
  };
}

/**
 * Attach a delegated click (or custom event) table directly to `rootEl`.
 */
export function bindActionTable(rootEl, table, { eventName = 'click', onUnmatched = null } = {}) {
  if (!rootEl) return;
  const dispatch = buildPhaseDispatcher(table, onUnmatched);
  rootEl.addEventListener(eventName, (ev) => {
    void dispatch(ev, null);
  });
}

/**
 * Execute an async button mutation while locking `btn.disabled` and optionally showing `pendingText`.
 */
export async function withBusyButton(btn, pendingText, runFn, { restore = false, finallyFn = null } = {}) {
  const origText = btn ? btn.textContent : '';
  if (btn) {
    btn.disabled = true;
    if (pendingText) btn.textContent = pendingText;
  }
  try {
    return await runFn();
  } finally {
    if (finallyFn) await finallyFn();
    if (restore && btn && document.body.contains(btn)) {
      btn.disabled = false;
      btn.textContent = origText;
    }
  }
}

/**
 * Copy plain text to clipboard with `<textarea>` fallback for non-HTTPS / WebView contexts.
 */
export async function copyTextWithFallback(text) {
  if (navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {}
  }
  const ta = document.createElement('textarea');
  ta.value = text;
  ta.style.cssText = 'position:fixed;opacity:0';
  document.body.appendChild(ta);
  ta.select();
  let ok = false;
  try {
    ok = document.execCommand('copy');
  } catch {}
  ta.remove();
  return ok;
}

export const LONG_PRESS_PAUSE_POLICY = Object.freeze({
  holdMs: 700,
  moveCancelPx: 10,
  hintMs: 1800,
});

/**
 * Identifies pause controls that require a sustained long-press before mutating runtime state.
 */
export function requiresLongPressPause(btn) {
  if (!btn || typeof btn.hasAttribute !== 'function') return false;
  if (btn.getAttribute('data-long-press-pause') === '1') return true;
  if (btn.hasAttribute('data-toggle-project-pause') && btn.getAttribute('data-next-paused') === '1') {
    return true;
  }
  if (btn.hasAttribute('data-emergency-stop-all')) return true;
  return false;
}

/**
 * Attaches delegated long-press guard listeners so short taps and touch scrolling never fire pause controls.
 */
export function bindLongPressPauseGuard(rootEl, { onTrigger, policy = LONG_PRESS_PAUSE_POLICY } = {}) {
  if (!rootEl || typeof rootEl.addEventListener !== 'function') {
    return { cancelActive: () => {}, flashHint: () => {}, dispose: () => {} };
  }
  const hintTimers = new WeakMap();
  let active = null;

  const flashHint = (btn) => {
    if (!btn) return;
    const prev = hintTimers.get(btn);
    if (prev) clearTimeout(prev);
    btn.classList?.add('is-hold-hint');
    btn.setAttribute?.('data-hold-hint', '请长按 0.7 秒暂停');
    const tid = setTimeout(() => {
      hintTimers.delete(btn);
      btn.classList?.remove('is-hold-hint');
    }, policy.hintMs);
    hintTimers.set(btn, tid);
  };

  const cancelActive = ({ showHint = false } = {}) => {
    if (!active) return;
    const cur = active;
    active = null;
    clearTimeout(cur.timerId);
    cur.btn.classList?.remove('is-holding');
    if (showHint) flashHint(cur.btn);
  };

  const onPointerDown = (e) => {
    if (e?.pointerType === 'mouse' && typeof e.button === 'number' && e.button !== 0) return;
    const btn = e?.target?.closest?.('button');
    if (!btn || btn.disabled || !requiresLongPressPause(btn)) return;
    e.stopPropagation?.();
    cancelActive({ showHint: false });
    if (btn.dataset) delete btn.dataset.longPressFired;
    const parsedHold = Number(btn.getAttribute?.('data-long-press-ms'));
    const holdMs = Number.isFinite(parsedHold) && parsedHold > 0 ? parsedHold : policy.holdMs;
    const startX = Number(e.clientX ?? 0);
    const startY = Number(e.clientY ?? 0);
    const pointerId = e.pointerId ?? null;
    btn.classList?.remove('is-hold-hint');
    btn.classList?.add('is-holding');
    const entry = {
      btn,
      pointerId,
      startX,
      startY,
      timerId: 0,
    };
    entry.timerId = setTimeout(() => {
      if (active !== entry) return;
      active = null;
      btn.classList?.remove('is-holding');
      if (btn.dataset) btn.dataset.longPressFired = '1';
      void onTrigger?.(btn, e);
    }, holdMs);
    active = entry;
  };

  const onPointerMove = (e) => {
    if (!active) return;
    if (active.pointerId !== null && e?.pointerId !== undefined && e.pointerId !== active.pointerId) return;
    const dx = Number(e.clientX ?? active.startX) - active.startX;
    const dy = Number(e.clientY ?? active.startY) - active.startY;
    if (Math.hypot(dx, dy) > policy.moveCancelPx) {
      cancelActive({ showHint: false });
    }
  };

  const onPointerEnd = (e) => {
    if (!active) return;
    if (active.pointerId !== null && e?.pointerId !== undefined && e.pointerId !== active.pointerId) return;
    cancelActive({ showHint: e?.type === 'pointerup' });
  };

  const onPointerOut = (e) => {
    if (!active) return;
    if (e?.relatedTarget && active.btn.contains?.(e.relatedTarget)) return;
    cancelActive({ showHint: false });
  };

  const onContextMenu = (e) => {
    const btn = e?.target?.closest?.('button');
    if (btn && requiresLongPressPause(btn)) {
      e.preventDefault?.();
      e.stopPropagation?.();
    }
  };

  rootEl.addEventListener('pointerdown', onPointerDown);
  rootEl.addEventListener('pointermove', onPointerMove);
  rootEl.addEventListener('pointerup', onPointerEnd);
  rootEl.addEventListener('pointercancel', onPointerEnd);
  rootEl.addEventListener('pointerout', onPointerOut);
  rootEl.addEventListener('contextmenu', onContextMenu);

  return {
    cancelActive,
    flashHint,
    dispose: () => {
      cancelActive({ showHint: false });
      rootEl.removeEventListener('pointerdown', onPointerDown);
      rootEl.removeEventListener('pointermove', onPointerMove);
      rootEl.removeEventListener('pointerup', onPointerEnd);
      rootEl.removeEventListener('pointercancel', onPointerEnd);
      rootEl.removeEventListener('pointerout', onPointerOut);
      rootEl.removeEventListener('contextmenu', onContextMenu);
    },
  };
}
