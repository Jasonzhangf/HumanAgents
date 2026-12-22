import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';

import {
  PROVIDER_EDITOR_FIELD_TABLE,
  PROVIDER_FALLBACK_DISPLAY_TABLE,
  PROVIDER_POOL_MENU_ACTION_TABLE,
  PROVIDER_ROLE_GROUP_TABLE,
  PROVIDER_ROUTING_EFFORT_TABLE,
  PROVIDER_SETTINGS_TAB_TABLE,
  resolveProviderFallbackDisplay,
} from '../../docs/ui/operators/provider-kind-table.js';
import { createProviderTab } from '../../docs/ui/components/settings/provider-tab.js';

const ROOT = path.resolve(import.meta.dirname, '../..');

test('provider UI declarative tables form complete disjoint partitions', () => {
  assert.deepEqual(
    PROVIDER_SETTINGS_TAB_TABLE.map((t) => t.id),
    ['routing', 'pool'],
  );
  assert.equal(PROVIDER_ROLE_GROUP_TABLE.worker, 'primary');
  assert.equal(PROVIDER_ROLE_GROUP_TABLE.memory_review, 'secondary');
  assert.equal(PROVIDER_ROLE_GROUP_TABLE.patrol, 'secondary');
  assert.equal(PROVIDER_ROLE_GROUP_TABLE.image_gen, 'secondary');
  assert.equal(PROVIDER_ROLE_GROUP_TABLE.ceo, 'ceo');

  assert.ok(PROVIDER_ROUTING_EFFORT_TABLE.some((r) => r.value === '' && r.label === '默认'));
  assert.ok(PROVIDER_ROUTING_EFFORT_TABLE.some((r) => r.value === 'high'));

  for (const isDisabled of [false, true]) {
    for (const hasFallback of [false, true]) {
      const hits = PROVIDER_FALLBACK_DISPLAY_TABLE.filter((r) =>
        r.when({ isDisabled, hasFallback }),
      );
      assert.equal(hits.length, 1);
    }
  }
  assert.equal(resolveProviderFallbackDisplay({ isDisabled: true, hasFallback: false }).text, '禁用');
  assert.equal(resolveProviderFallbackDisplay({ isDisabled: false, hasFallback: false }).text, '—');
  assert.equal(
    resolveProviderFallbackDisplay({ isDisabled: false, hasFallback: true, fallbackProvider: 'bak', fallbackModel: 'm2' }).text,
    '→ bak / m2',
  );

  assert.ok(PROVIDER_POOL_MENU_ACTION_TABLE.some((a) => a.id === 'probe'));
  assert.ok(PROVIDER_POOL_MENU_ACTION_TABLE.some((a) => a.id === 'discover'));
  assert.ok(PROVIDER_POOL_MENU_ACTION_TABLE.some((a) => a.id === 'delete'));

  for (const kind of ['http', 'codex-oauth', 'agy', 'pi']) {
    assert.ok(Array.isArray(PROVIDER_EDITOR_FIELD_TABLE[kind]?.basic));
    assert.ok(Array.isArray(PROVIDER_EDITOR_FIELD_TABLE[kind]?.advanced));
  }
});

test('V1 provider tab defaults to compact auto-save routing table and compact pool table', async () => {
  const sampleData = {
    defaultProvider: 'codex-main',
    defaultModel: 'gpt-5.4',
    hasLocalCodexAuth: true,
    pool: [
      { id: 'codex-main', label: 'Codex', kind: 'codex-oauth', protocol: 'codex-responses', enabled: true, models: ['gpt-5.4', 'gpt-5.3-codex'], oauthStatus: { authorized: true } },
      { id: 'omlx-local', label: 'Local oMLX', kind: 'http', protocol: 'responses', baseUrl: 'http://127.0.0.1:8000/v1', enabled: true, models: ['qwen3-coder-next'] },
    ],
    projects: [{ id: 'proj-alpha', name: 'Alpha' }],
    subagentDefaults: {
      worker: { provider: 'omlx-local', model: 'qwen3-coder-next', effort: 'high' },
    },
    projectOverrides: {
      'proj-alpha': { defaultProvider: 'omlx-local', defaultModel: 'qwen3-coder-next', subagentDefaults: {} },
    },
  };

  const tab = createProviderTab(
    { activeTab: 'providers', feedbackText: '' },
    {
      modal: { querySelector: () => null, querySelectorAll: () => [] },
      renderModal: async () => {},
      onChanged: async () => {},
      stopOAuthPolling: () => {},
      initialRoutingScope: 'global',
    },
  );

  const rendered = await tab.renderProvidersBody(sampleData);
  const html = rendered.bodyHtml;
  assert.match(html, /class="prov-matrix-table"/);
  assert.match(html, /data-prov-scope-pill="global"/);
  assert.match(html, /data-prov-scope-pill="ceo"/);
  assert.match(html, /data-prov-scope-pill="proj-alpha"/);
  assert.match(html, /更多角色/);
  assert.ok(!html.includes('id="prov-defaults-form"'), 'routing table must not wrap in bottom-submit #prov-defaults-form');
  assert.ok(!html.includes('配置文件真源'), 'verbose config path banner must be removed');
  assert.ok(!html.includes('确认保存全局默认路由'), 'routing table uses auto-save with no bottom save button');
});

test('V1 right-side checkpoint drawer markup and runtime sync calls are removed', () => {
  const indexHtml = fs.readFileSync(path.join(ROOT, 'docs/ui/index.html'), 'utf8');
  assert.ok(!indexHtml.includes('id="ha-session-ckpt-shell"'), 'right-side checkpoint shell must be removed');
  assert.ok(!indexHtml.includes('id="ha-session-ckpt-backdrop"'), 'right-side checkpoint backdrop must be removed');

  const msgListSrc = fs.readFileSync(path.join(ROOT, 'docs/ui/views/session/message-list.js'), 'utf8');
  assert.ok(!msgListSrc.includes('syncSessionCheckpointDrawer('), 'message-list must not sync right-side checkpoint drawer');

  const headerSrc = fs.readFileSync(path.join(ROOT, 'docs/ui/views/session/task-header.js'), 'utf8');
  assert.ok(!headerSrc.includes('syncSessionCheckpointDrawer('), 'task-header must not sync right-side checkpoint drawer');
});
