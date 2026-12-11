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
