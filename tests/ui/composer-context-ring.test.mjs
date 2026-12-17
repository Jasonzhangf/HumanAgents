import assert from 'node:assert/strict';
import test from 'node:test';

function makeDomNode() {
  const classes = new Set();
  const attrs = new Map();
  return {
    textContent: '',
    title: '',
    classList: {
      toggle: (name, on) => {
        if (on) classes.add(name);
        else classes.delete(name);
      },
      has: (name) => classes.has(name),
    },
    setAttribute: (k, v) => attrs.set(k, String(v)),
    getAttribute: (k) => attrs.get(k) ?? null,
  };
}

test('renderComposerContextIndicator renders live budget, SVG ring offset, and warn/danger tiers', async () => {
  const nodes = {
    'composer-context-indicator': makeDomNode(),
    'composer-ctx-ring': makeDomNode(),
    'composer-ctx-text': makeDomNode(),
  };
  globalThis.window = globalThis.window || {
    localStorage: { getItem: () => null, setItem: () => {} },
    addEventListener: () => {},
  };
  globalThis.document = {
    getElementById: (id) => nodes[id] ?? null,
    addEventListener: () => {},
    activeElement: null,
    querySelector: () => null,
  };

  const { state } = await import('../../docs/ui/state/store.js');
  const { renderComposerContextIndicator } = await import('../../docs/ui/views/session/composer-bar.js');

  state.agentKey = 'proj-a:explicit';
  state.contextWindowTokens = 262144;
  state.contextBudgetByAgent = new Map();

  // Default fallback without budget
  renderComposerContextIndicator({ key: 'proj-a:explicit' });
  assert.equal(nodes['composer-ctx-text'].textContent, '0% · 262K');
  assert.equal(nodes['composer-ctx-ring'].getAttribute('stroke-dashoffset'), '43.98');
  assert.equal(nodes['composer-context-indicator'].classList.has('warn'), false);
  assert.equal(nodes['composer-context-indicator'].classList.has('danger'), false);

  // Normal observed usage (50%)
  state.contextBudgetByAgent.set('proj-a:explicit', {
    windowTokens: 262144,
    usedTokens: 131072,
    usedPercent: 50.0,
    systemPromptTokens: 4000,
    toolsTokens: 3000,
    checkpointsTotalTokens: 12000,
    liveTurnTokens: 131072,
    isEstimated: false,
  });
  renderComposerContextIndicator({ key: 'proj-a:explicit' });
  assert.equal(nodes['composer-ctx-text'].textContent, '50% · 131K/262K');
  assert.equal(nodes['composer-ctx-ring'].getAttribute('stroke-dashoffset'), '21.99');
  assert.equal(nodes['composer-context-indicator'].classList.has('warn'), false);
  assert.equal(nodes['composer-context-indicator'].classList.has('danger'), false);
  assert.match(nodes['composer-context-indicator'].title, /实测/);

  // Warn threshold (>= 70%)
  state.contextBudgetByAgent.set('proj-a:explicit', {
    windowTokens: 262144,
    usedTokens: 196608,
    usedPercent: 75.0,
    isEstimated: true,
  });
  renderComposerContextIndicator({ key: 'proj-a:explicit' });
  assert.equal(nodes['composer-ctx-text'].textContent, '75% · 197K/262K');
  assert.equal(nodes['composer-context-indicator'].classList.has('warn'), true);
  assert.equal(nodes['composer-context-indicator'].classList.has('danger'), false);
  assert.match(nodes['composer-context-indicator'].title, /估算/);

  // Danger threshold (>= 85%)
  state.contextBudgetByAgent.set('proj-a:explicit', {
    windowTokens: 262144,
    usedTokens: 235930,
    usedPercent: 90.0,
    isEstimated: false,
  });
  renderComposerContextIndicator({ key: 'proj-a:explicit' });
  assert.equal(nodes['composer-context-indicator'].classList.has('warn'), false);
  assert.equal(nodes['composer-context-indicator'].classList.has('danger'), true);
});
