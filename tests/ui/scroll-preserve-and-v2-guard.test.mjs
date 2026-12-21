import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { withPreservedScroll } from '../../docs/ui/operators/scroll-preserve.js';

const ROOT = path.resolve(import.meta.dirname, '..', '..');

test('scroll-preserve captures and restores scrollable ancestor (.center-shell) and root across innerHTML redraw', async () => {
  const listeners = new Map();
  const centerShell = {
    tagName: 'DIV',
    className: 'center-shell',
    scrollTop: 420,
    scrollLeft: 0,
    parentElement: null,
    addEventListener(type, fn) {
      listeners.set(type, fn);
    },
    removeEventListener(type) {
      listeners.delete(type);
    },
  };
  const projectOverview = {
    tagName: 'DIV',
    id: 'project-overview',
    className: '',
    scrollTop: 15,
    scrollLeft: 0,
    parentElement: centerShell,
    querySelectorAll() {
      return [];
    },
  };

  let rafCb = null;
  const prevRaf = globalThis.requestAnimationFrame;
  globalThis.requestAnimationFrame = (cb) => {
    rafCb = cb;
    return 1;
  };
  try {
    withPreservedScroll(projectOverview, () => {
      // Simulate ArkWeb resetting ancestor & root scrollTop on innerHTML replacement.
      projectOverview.scrollTop = 0;
      centerShell.scrollTop = 0;
    });
    assert.equal(projectOverview.scrollTop, 15, 'root scrollTop must restore immediately');
    assert.equal(centerShell.scrollTop, 420, 'ancestor .center-shell scrollTop must restore immediately');
    // Simulate ArkWeb layout pass resetting scrollTop again before next animation frame.
    centerShell.scrollTop = 0;
    assert.equal(typeof rafCb, 'function', 'requestAnimationFrame verification should be scheduled');
    rafCb();
    assert.equal(centerShell.scrollTop, 420, 'ancestor .center-shell scrollTop must restore on next frame if user did not scroll');
  } finally {
    globalThis.requestAnimationFrame = prevRaf;
  }
});

test('scroll-preserve does not override user scroll arriving before requestAnimationFrame', () => {
  const listeners = new Map();
  const centerShell = {
    tagName: 'DIV',
    className: 'center-shell',
    scrollTop: 300,
    scrollLeft: 0,
    parentElement: null,
    addEventListener(type, fn) {
      listeners.set(type, fn);
    },
    removeEventListener(type) {
      listeners.delete(type);
    },
  };
  const root = {
    tagName: 'DIV',
    id: 'project-overview',
    scrollTop: 0,
    scrollLeft: 0,
    parentElement: centerShell,
    querySelectorAll() {
      return [];
    },
  };
  let rafCb = null;
  const prevRaf = globalThis.requestAnimationFrame;
  globalThis.requestAnimationFrame = (cb) => {
    rafCb = cb;
    return 1;
  };
  try {
    withPreservedScroll(root, () => {
      centerShell.scrollTop = 0;
    });
    // User starts scrolling before rAF fires.
    listeners.get('touchstart')?.();
    centerShell.scrollTop = 580;
    rafCb();
    assert.equal(centerShell.scrollTop, 580, 'must never fight a new user scroll');
  } finally {
    globalThis.requestAnimationFrame = prevRaf;
  }
});

test('V2 index.html and styles.css contain equality, in-place drawer, drill pin, and touch-scroll guards', () => {
  const html = fs.readFileSync(path.join(ROOT, 'docs/ui/v2/index.html'), 'utf8');
  const css = fs.readFileSync(path.join(ROOT, 'docs/ui/v2/styles.css'), 'utf8');
  const inboxJs = fs.readFileSync(path.join(ROOT, 'docs/ui/views/approval-inbox.js'), 'utf8');

  assert.match(html, /isContainerActivelyScrolling/);
  assert.match(html, /scrollState\.deferredShellHtml/);
  assert.match(html, /curBody\.innerHTML = nextBodyHtml/);
  assert.match(html, /data-drill-view/);
  assert.match(html, /isUserAction/);
  assert.match(html, /ingest_http_response/);
  assert.match(html, /curBackdrop\.setAttribute\('data-ui-act'/);
  assert.match(html, /ev\.target\.closest\('\.ha-overlay-backdrop'\)/);
  assert.match(html, /act: 'close_overlays'/);

  assert.match(css, /-webkit-overflow-scrolling:\s*touch/);
  assert.match(css, /overscroll-behavior:\s*contain/);
  assert.match(css, /overflow-anchor:\s*none/);

  assert.match(inboxJs, /ensureInboxScrollGuards/);
  assert.match(inboxJs, /isInboxActivelyScrolling/);
});
