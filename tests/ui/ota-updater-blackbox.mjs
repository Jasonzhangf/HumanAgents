import test from 'node:test';
import assert from 'node:assert/strict';
import { setImmediate as flush } from 'node:timers/promises';
import { setActiveRouteBaseUrl } from '../../docs/ui/api/client.js';

class Element extends EventTarget {
  classList = { add() {}, remove() {} };
  fields = new Map();
  setAttribute(name, value) { this[name] = value; }
  focus() {}
  querySelector(selector) {
    if (!this.fields.has(selector)) {
      const key = selector.replace(/^[.\[]|\]$/g, '');
      assert.ok(this.innerHTML.includes(key), 'missing ' + selector);
      this.fields.set(selector, new Element());
    }
    return this.fields.get(selector);
  }
  click() {
    this.dispatchEvent(new Event('click'));
    this.onclick?.();
  }
}

async function open(t, target = '') {
  setActiveRouteBaseUrl(target);
  t.after(() => setActiveRouteBaseUrl(''));
  const button = new Element();
  const dialogs = new Set();
  const posts = [];
  const node = { posts, button, reloads: 0, offline: false, boot: -60000, current: 'old' };
  t.mock.timers.enable({ apis: ['Date', 'setTimeout', 'setInterval'] });
  t.mock.method(performance, 'now', () => Date.now());
  globalThis.window = Object.assign(new EventTarget(), {
    location: { origin: 'https://fake.invalid', reload() { node.reloads++; } },
  });
  globalThis.document = {
    createElement: () => new Element(),
    getElementById: id => [...dialogs].find(el => el.id === id),
    body: { appendChild(el) { dialogs.add(el); el.remove = () => dialogs.delete(el); } },
  };
  t.after(() => {
    delete globalThis.window;
    delete globalThis.document;
  });
  t.mock.method(globalThis, 'fetch', async (url, options) => {
    const path = new URL(url, window.location.origin).pathname;
    node.onRequest?.(url);
    if (options.method === 'POST') {
      const body = JSON.parse(options.body);
      posts.push([url, body]);
      if (node.replacement && body.expectedReleaseId !== node.replacement) {
        return Response.json({ error: '待更新版本已变更，请重新确认。' }, { status: 409 });
      }
      node.current = 'activated';
      return Response.json(node.rejection || {
        ok: true, restarting: true, restart: { ok: true },
        applied: { applied: { releaseId: 'pending' }, activated: { releaseId: 'activated' } },
      });
    }
    if (node.offline) {
      node.failedReads = (node.failedReads || 0) + 1;
      throw new TypeError('Failed to fetch');
    }
    if (path === '/api/health') return Response.json({ ok: true });
    if (path === '/api/liveness') {
      node.probedAt = Date.now();
      return Response.json({ ok: true, uptimeMs: Date.now() - node.boot });
    }
    assert.equal(path, '/api/daemon/update/status');
    return Response.json({
      ok: true, currentReleaseId: node.current, activeRunningTasksCount: 2,
      pendingUpdateReady: !posts.length,
      pendingRelease: posts.length ? null : { releaseId: 'pending', version: '2.0' },
    });
  });
  node.tick = async ms => { t.mock.timers.tick(ms); await flush(); };
  node.dialog = () => {
    assert.equal(dialogs.size, 1);
    return document.getElementById('ha-ota-dialog');
  };
  const { initOtaUpdater } = await import('../../docs/ui/operators/ota-updater.js?' + encodeURIComponent(t.name));
  initOtaUpdater({ buttonEl: button });
  await flush();
  button.click();
  await flush();
  return node;
}

test('old health at 1.2 s, outage, new runtime and matching activated release', async t => {
  const n = await open(t);
  // The original WebView path skipped confirmation when window.confirm was absent.
  const confirm = document.getElementById('ha-ota-dialog')?.querySelector('.send-btn');
  confirm?.click();
  confirm?.click();
  await flush();
  await n.tick(1200);
  assert.equal(n.reloads, 0, 'healthy old process must not cause a reload');
  assert.equal(n.probedAt, 1200);
  n.offline = true;
  for (let i = 0; i < 14; i++) await n.tick(1000);
  assert.ok(n.failedReads > 0);
  assert.equal(n.reloads, 0);
  assert.equal(document.getElementById('ha-remote-auth-modal'), undefined);
  n.offline = false;
  n.boot = 15200;
  n.current = 'wrong';
  await n.tick(4000);
  assert.equal(n.reloads, 0);
  assert.doesNotMatch(n.button.textContent, /成功/);
  n.current = 'activated';
  await n.tick(4500);
  assert.match(n.button.textContent, /更新成功/);
  await n.tick(1500);
  assert.equal(n.reloads, 1);
  assert.deepEqual(n.posts, [['/api/op/daemon/local', { op: 'apply_update_restart', expectedReleaseId: 'pending' }]]);
});

test('explicit confirmation is required, repeated taps and cancellation send nothing', async t => {
  const n = await open(t);
  n.button.click();
  await flush();
  assert.equal(n.posts.length, 0);
  const dialog = n.dialog();
  assert.match(dialog.querySelector('[role="status"]').textContent, /2 个任务.*2\.0/);
  dialog.querySelector('.subtle-btn').click();
  await flush();
  assert.equal(n.posts.length, 0);
  assert.equal(n.button.disabled, false);
  assert.equal(document.getElementById('ha-ota-dialog'), undefined);
});

test('a replacement staged while the dialog is open requires fresh confirmation', async t => {
  const n = await open(t);
  window.dispatchEvent(new CustomEvent('ha:daemon-update-ready', {
    detail: { pendingUpdateReady: true, pendingRelease: { releaseId: 'replacement', version: '3.0' } },
  }));
  n.dialog().querySelector('.send-btn').click();
  await flush();
  assert.equal(n.posts.length, 0);
  assert.match(n.dialog().querySelector('[role="status"]').textContent, /重新确认/);
});

test('replacement without SSE rejects the original confirmation once at the write boundary', async t => {
  const n = await open(t);
  n.replacement = 'replacement';
  n.dialog().querySelector('.send-btn').click();
  await flush();
  assert.match(n.dialog().querySelector('[role="status"]').textContent, /待更新版本已变更，请重新确认/);
  assert.deepEqual(n.posts, [['/api/op/daemon/local', { op: 'apply_update_restart', expectedReleaseId: 'pending' }]]);
  assert.equal(n.current, 'old');
  assert.equal(n.reloads, 0);
});

for (const phase of ['liveness', 'status', 'reload']) {
  test('switching nodes during ' + phase + ' stops recovery without refreshing the new node', async t => {
    const target = 'https://original.invalid';
    const n = await open(t, target);
    n.boot = 100;
    n.dialog().querySelector('.send-btn').click();
    await flush();
    const reads = [];
    n.onRequest = url => {
      reads.push(url);
      if (url.endsWith('/' + phase)) setActiveRouteBaseUrl('https://other.invalid');
    };
    await n.tick(1200);
    if (phase === 'reload') {
      assert.match(n.button.textContent, /更新成功/);
      setActiveRouteBaseUrl('https://other.invalid');
    }
    await n.tick(1500);
    assert.equal(n.reloads, 0);
    assert.deepEqual(reads, phase === 'liveness' ? [target + '/api/liveness']
      : [target + '/api/liveness', target + '/api/daemon/update/status']);
    assert.match(n.dialog().querySelector('[role="status"]').textContent, /节点已切换.*原节点/);
    assert.doesNotMatch(n.button.textContent, /成功/);
    assert.deepEqual(n.posts, [[target + '/api/op/daemon/local', { op: 'apply_update_restart', expectedReleaseId: 'pending' }]]);
  });
}

test('rejected restart is visible and never resubmitted', async t => {
  const n = await open(t);
  n.rejection = { ok: false, error: '暂存版本已失效' };
  n.dialog().querySelector('.send-btn').click();
  await flush();
  assert.match(n.dialog().querySelector('[role="status"]').textContent, /暂存版本已失效/);
  n.dialog().querySelector('.subtle-btn').click();
  await flush();
  assert.equal(n.posts.length, 1);
  assert.equal(n.reloads, 0);
  assert.equal(n.button.disabled, false);
});

test('old runtime with activated manifest eventually shows timeout', async t => {
  const n = await open(t);
  n.dialog().querySelector('.send-btn').click();
  await flush();
  for (let i = 0; i < 10; i++) await n.tick(5000);
  assert.match(n.dialog().querySelector('[role="status"]').textContent, /超时/);
  assert.equal(n.posts.length, 1);
  assert.equal(n.reloads, 0);
});
