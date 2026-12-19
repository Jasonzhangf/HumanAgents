import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';

import {
  buildModelListRowsHtml,
  buildProviderListRowsHtml,
  collectProviderModels,
  openComposerProviderPicker,
} from '../../docs/ui/components/composer-provider-picker.js';

function createFakeElement(tag) {
  const listeners = new Map();
  let innerHtml = '';
  const el = {
    tagName: String(tag || 'DIV').toUpperCase(),
    className: '',
    isConnected: true,
    attrs: new Map(),
    children: [],
    setAttribute(k, v) { this.attrs.set(k, String(v)); },
    getAttribute(k) { return this.attrs.get(k) ?? null; },
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    removeEventListener(type, fn) {
      const arr = listeners.get(type);
      if (!arr) return;
      const idx = arr.indexOf(fn);
      if (idx >= 0) arr.splice(idx, 1);
    },
    dispatch(type, event) {
      for (const fn of (listeners.get(type) || [])) {
        fn(event);
      }
    },
    remove() {
      this.isConnected = false;
    },
    scrollIntoView() {},
    querySelector(sel) {
      if (sel === '#ha-picker-model-list') {
        return {
          set innerHTML(val) { innerHtml = val; },
          get innerHTML() { return innerHtml; },
          querySelector() { return null; },
        };
      }
      return null;
    },
    get innerHTML() { return innerHtml; },
    set innerHTML(val) { innerHtml = String(val); },
  };
  return el;
}

test('collectProviderModels merges pool and runtime provider models without duplicates', () => {
  const models = collectProviderModels(
    'rcc-responses',
    [{ id: 'rcc-responses', model: 'auto', models: ['m-a', 'm-b'] }],
    [{ id: 'rcc-responses', model: 'auto', models: ['m-b', 'm-c'] }],
  );
  assert.deepEqual(models, ['m-b', 'm-c', 'auto', 'm-a']);
});

test('provider and model list builders render drill-in arrows, counts, and search filtering', () => {
  const provHtml = buildProviderListRowsHtml({
    providers: [
      { id: 'codex-oauth', kind: 'codex-oauth', label: 'Codex', model: 'gpt-6.2-sol', isDefault: true },
      { id: 'rcc-responses', kind: 'http', label: 'RCC Responses', model: 'auto' },
    ],
    providerPool: [
      { id: 'codex-oauth', kind: 'codex-oauth', models: ['gpt-6.2-sol', 'gpt-6.2-astra'] },
      { id: 'rcc-responses', kind: 'http', models: ['auto'] },
    ],
    activeProviderId: 'rcc-responses',
    effectiveDefaultProviderId: 'codex-oauth',
    effectiveDefaultModelId: 'gpt-6.2-sol',
    hasProjectOverride: true,
  });
  assert.match(provHtml, /跟随全局默认/);
  assert.match(provHtml, /2 个模型/);
  assert.match(provHtml, /1 个模型/);
  assert.match(provHtml, /data-picker-provider="codex-oauth"/);
  assert.match(provHtml, /data-picker-provider="rcc-responses"/);
  assert.match(provHtml, /ha-picker-arrow/);

  const filteredModels = buildModelListRowsHtml({
    provider: { id: 'codex-oauth', model: 'gpt-6.2-sol' },
    models: ['gpt-6.2-sol', 'gpt-6.2-astra', 'claude-opus-5-5-medium'],
    selectedModelId: 'gpt-6.2-astra',
    isActiveProvider: true,
    query: 'astra',
  });
  assert.match(filteredModels, /gpt-6\.2-astra/);
  assert.doesNotMatch(filteredModels, /claude-opus-5-5-medium/);
});

test('openComposerProviderPicker walks Step 1 -> Step 2, auto-discovers sparse models, and emits full selection', async () => {
  const prevDoc = globalThis.document;
  const bodyChildren = [];
  const docListeners = new Map();
  globalThis.document = {
    createElement: (tag) => createFakeElement(tag),
    body: {
      appendChild(node) { bodyChildren.push(node); },
    },
    addEventListener(type, fn) {
      if (!docListeners.has(type)) docListeners.set(type, []);
      docListeners.get(type).push(fn);
    },
    removeEventListener(type, fn) {
      const arr = docListeners.get(type);
      if (!arr) return;
      const idx = arr.indexOf(fn);
      if (idx >= 0) arr.splice(idx, 1);
    },
  };

  const selections = [];
  const openedSettings = [];
  const discoveredCalls = [];
  const updatedPools = [];

  try {
    const overlay = openComposerProviderPicker({
      providers: [{ id: 'rcc-anthropic', kind: 'http', label: 'RCC Anthropic', model: 'auto' }],
      providerPool: [{ id: 'rcc-anthropic', kind: 'http', model: 'auto', models: ['auto'] }],
      activeProjectId: 'proj-alpha',
      activeProjectName: 'Alpha',
      selectedProviderId: '',
      selectedModelId: '',
      effectiveDefaultProviderId: 'rcc-responses',
      effectiveDefaultModelId: 'auto',
      discoverModelsFn: async (req) => {
        discoveredCalls.push(req);
        return {
          ok: true,
          persisted: true,
          models: ['auto', 'claude-sonnet-5-5', 'claude-opus-5-5'],
          pool: [{ id: 'rcc-anthropic', kind: 'http', model: 'auto', models: ['auto', 'claude-sonnet-5-5', 'claude-opus-5-5'] }],
        };
      },
      onPoolUpdated: (pool) => updatedPools.push(pool),
      onSelect: (sel) => selections.push(sel),
      onOpenProjectSettings: (pid) => openedSettings.push(pid),
    });

    assert.equal(bodyChildren.length, 1);
    assert.match(overlay.innerHTML, /选择 Provider/);
    assert.match(overlay.innerHTML, /在系统设置中细化该项目配置/);

    // Step 1 -> click provider enters Step 2 without selecting or closing.
    const fakeProvBtn = { getAttribute: (k) => (k === 'data-picker-provider' ? 'rcc-anthropic' : null) };
    overlay.dispatch('click', {
      target: { closest: (sel) => (sel === 'button[data-picker-provider]' ? fakeProvBtn : null) },
    });
    assert.equal(selections.length, 0);
    assert.equal(overlay.isConnected, true);

    // Wait for auto-discovery microtasks.
    await new Promise((r) => setTimeout(r, 10));
    assert.equal(discoveredCalls.length, 1);
    assert.equal(discoveredCalls[0].persist, true);
    assert.equal(updatedPools.length, 1);
    assert.match(overlay.innerHTML, /claude-sonnet-5-5/);
    assert.match(overlay.innerHTML, /3 个可用模型/);

    // Step 2 -> pick model emits { providerId, modelId } and closes.
    const fakeModelBtn = { getAttribute: (k) => (k === 'data-picker-model' ? 'claude-sonnet-5-5' : null) };
    overlay.dispatch('click', {
      target: { closest: (sel) => (sel === 'button[data-picker-model]' ? fakeModelBtn : null) },
    });
    assert.deepEqual(selections, [{ providerId: 'rcc-anthropic', modelId: 'claude-sonnet-5-5' }]);
    assert.equal(overlay.isConnected, false);

    // Open again and verify project settings jump button.
    const overlay2 = openComposerProviderPicker({
      providers: [{ id: 'rcc-anthropic', kind: 'http', label: 'RCC Anthropic', model: 'auto' }],
      providerPool: [{ id: 'rcc-anthropic', kind: 'http', model: 'auto', models: ['auto', 'm2'] }],
      activeProjectId: 'proj-alpha',
      activeProjectName: 'Alpha',
      onOpenProjectSettings: (pid) => openedSettings.push(pid),
    });
    overlay2.dispatch('click', {
      target: { closest: (sel) => (sel === '[data-picker-open-settings]' ? {} : null) },
    });
    assert.deepEqual(openedSettings, ['proj-alpha']);
    assert.equal(overlay2.isConnected, false);
  } finally {
    globalThis.document = prevDoc;
  }
});

test('provider pool list exposes per-row and discover-all model buttons, and mobile sheet covers Harmony', () => {
  const poolListSrc = fs.readFileSync(new URL('../../docs/ui/components/settings/provider/pool-list.js', import.meta.url), 'utf8');
  assert.match(poolListSrc, /data-prov-row-discover=/);
  assert.match(poolListSrc, /id="prov-discover-all-btn"/);

  const mobileSheetSrc = fs.readFileSync(new URL('../../docs/ui/components/mobile-select-sheet.js', import.meta.url), 'utf8');
  assert.match(mobileSheetSrc, /HumanAgentHarmony/);
  assert.match(mobileSheetSrc, /platform === 'harmony'/);

  const indexSrc = fs.readFileSync(new URL('../../docs/ui/index.html', import.meta.url), 'utf8');
  assert.match(indexSrc, /id="composer-provider-picker-btn"/);
  assert.match(indexSrc, /id="composer-project-override-btn"/);
});
