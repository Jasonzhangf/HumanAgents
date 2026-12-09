/**
 * Single-owner sticky-bottom chat scroll operator for Desktop Web UI & Mobile WebView.
 *
 * Guarantees:
 * 1. Entering a live chat ALWAYS scrolls to the very bottom (including after async layout/markdown paint).
 * 2. During live chat updates, stays pinned to the bottom automatically while `stickToBottom === true`.
 * 3. The moment the user scrolls up to read earlier messages (`distanceFromBottom > detachThreshold`),
 *    immediately stops auto-scrolling and never yanks the viewport back down until the user scrolls
 *    back near the bottom (`distanceFromBottom <= reattachThreshold`).
 * 4. Programmatic scrollToBottom calls never falsely trip user-scrollback detection.
 */

const DETACH_THRESHOLD_PX = 72;
const REATTACH_THRESHOLD_PX = 48;

export function resolveScrollableContainer(el) {
  if (!el) return null;
  if (el.scrollHeight > el.clientHeight + 2) return el;
  let cur = el.parentElement;
  while (cur && cur !== document.body && cur !== document.documentElement) {
    const style = typeof window !== 'undefined' ? window.getComputedStyle(cur) : null;
    const oy = style?.overflowY || '';
    if ((oy === 'auto' || oy === 'scroll') && cur.scrollHeight > cur.clientHeight + 2) {
      return cur;
    }
    cur = cur.parentElement;
  }
  return el;
}

export function createStickyScrollController({
  getTarget,
  getStick = null,
  setStick = null,
} = {}) {
  let internalStick = true;
  let programmaticUntil = 0;
  let userTouchedScroll = false;
  let boundEl = null;
  let rafId = null;
  let settleTimer = null;

  const isSticking = () => (typeof getStick === 'function' ? Boolean(getStick()) : internalStick);
  const updateStick = (val) => {
    internalStick = Boolean(val);
    if (typeof setStick === 'function') setStick(internalStick);
  };

  const cancelPendingScroll = () => {
    if (rafId != null && typeof cancelAnimationFrame === 'function') {
      cancelAnimationFrame(rafId);
      rafId = null;
    }
    if (settleTimer != null) {
      clearTimeout(settleTimer);
      settleTimer = null;
    }
  };

  const onUserScrollIntent = () => {
    userTouchedScroll = true;
  };

  const onScroll = () => {
    const el = boundEl;
    if (!el) return;
    // Ignore layout/DOM-mutation scroll events emitted while programmatic scroll is settling
    if (Date.now() < programmaticUntil && !userTouchedScroll) return;
    if (el.clientHeight <= 0 || el.scrollHeight <= el.clientHeight + 2) return;
    const dist = el.scrollHeight - el.scrollTop - el.clientHeight;
    if (dist > DETACH_THRESHOLD_PX) {
      cancelPendingScroll();
      updateStick(false);
    } else if (dist <= REATTACH_THRESHOLD_PX) {
      updateStick(true);
    }
    userTouchedScroll = false;
  };

  const bind = () => {
    const raw = typeof getTarget === 'function' ? getTarget() : null;
    const el = resolveScrollableContainer(raw);
    if (el === boundEl) return el;
    if (boundEl) {
      boundEl.removeEventListener('scroll', onScroll);
      boundEl.removeEventListener('wheel', onUserScrollIntent);
      boundEl.removeEventListener('touchmove', onUserScrollIntent);
    }
    boundEl = el;
    if (boundEl) {
      boundEl.addEventListener('scroll', onScroll, { passive: true });
      boundEl.addEventListener('wheel', onUserScrollIntent, { passive: true });
      boundEl.addEventListener('touchmove', onUserScrollIntent, { passive: true });
    }
    return boundEl;
  };

  const applyBottomOnce = () => {
    const el = bind();
    if (!el) return;
    if (!isSticking()) return;
    programmaticUntil = Date.now() + 260;
    userTouchedScroll = false;
    el.scrollTop = el.scrollHeight;
  };

  const scrollToBottom = ({ forceStick = false } = {}) => {
    if (forceStick) updateStick(true);
    if (!isSticking()) return;
    cancelPendingScroll();
    applyBottomOnce();
    if (typeof requestAnimationFrame === 'function') {
      rafId = requestAnimationFrame(() => {
        rafId = null;
        applyBottomOnce();
      });
    }
    settleTimer = setTimeout(() => {
      settleTimer = null;
      applyBottomOnce();
    }, 120);
  };

  const destroy = () => {
    cancelPendingScroll();
    if (boundEl) {
      boundEl.removeEventListener('scroll', onScroll);
      boundEl.removeEventListener('wheel', onUserScrollIntent);
      boundEl.removeEventListener('touchmove', onUserScrollIntent);
      boundEl = null;
    }
  };

  return {
    bind,
    isSticking,
    setStick: updateStick,
    scrollToBottom,
    destroy,
  };
}
