import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';

import {
  PROVIDER_EDITOR_FIELD_TABLE,
  PROVIDER_EFFECTIVE_EFFORT_TABLE,
  PROVIDER_EFFECTIVE_FALLBACK_TABLE,
  PROVIDER_EFFECTIVE_ROUTE_TABLE,
  PROVIDER_FALLBACK_DISPLAY_TABLE,
  PROVIDER_POOL_MENU_ACTION_TABLE,
  PROVIDER_ROLE_GROUP_TABLE,
  PROVIDER_ROUTING_EFFORT_TABLE,
  PROVIDER_SETTINGS_TAB_TABLE,
  resolveEffectiveProviderEffort,
  resolveEffectiveProviderFallback,
  resolveEffectiveProviderRoute,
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

test('provider effective inheritance tables are MECE disjoint partitions', () => {
  const matchBool = (ruleVal, actual) => ruleVal === null || ruleVal === undefined || ruleVal === actual;

  // 3 * 2^5 = 96 states for effective route table
  for (const scopeKind of ['global', 'ceo', 'project']) {
    for (const isDefaultRow of [false, true]) {
      for (const hasRowOverride of [false, true]) {
        for (const projDefOverridesRole of [false, true]) {
          for (const hasGlobalRole of [false, true]) {
            for (const hasGlobalDef of [false, true]) {
              const hits = PROVIDER_EFFECTIVE_ROUTE_TABLE.filter((r) => (
                matchBool(r.scopeKind, scopeKind)
                && matchBool(r.isDefaultRow, isDefaultRow)
                && matchBool(r.hasRowOverride, hasRowOverride)
                && matchBool(r.projDefOverridesRole, projDefOverridesRole)
                && matchBool(r.hasGlobalRole, hasGlobalRole)
                && matchBool(r.hasGlobalDef, hasGlobalDef)
              ));
              assert.equal(
                hits.length,
                1,
                `PROVIDER_EFFECTIVE_ROUTE_TABLE matched ${hits.length} for scope=${scopeKind} def=${isDefaultRow} row=${hasRowOverride} pdef=${projDefOverridesRole} gRole=${hasGlobalRole} gDef=${hasGlobalDef}`,
              );
            }
          }
        }
      }
    }
  }

  // 2^4 = 16 states for effective effort table
  for (const isProject of [false, true]) {
    for (const hasRowEffort of [false, true]) {
      for (const hasGlobalRoleEffort of [false, true]) {
        for (const hasBuiltInEffort of [false, true]) {
          const hits = PROVIDER_EFFECTIVE_EFFORT_TABLE.filter((r) => (
            matchBool(r.isProject, isProject)
            && matchBool(r.hasRowEffort, hasRowEffort)
            && matchBool(r.hasGlobalRoleEffort, hasGlobalRoleEffort)
            && matchBool(r.hasBuiltInEffort, hasBuiltInEffort)
          ));
          assert.equal(
            hits.length,
            1,
            `PROVIDER_EFFECTIVE_EFFORT_TABLE matched ${hits.length} for proj=${isProject} row=${hasRowEffort} gRole=${hasGlobalRoleEffort} bi=${hasBuiltInEffort}`,
          );
        }
      }
    }
  }

  // 2^6 = 64 states for effective fallback table
  for (const rowDisabled of [false, true]) {
    for (const rowHasFallback of [false, true]) {
      for (const isProject of [false, true]) {
        for (const projAutoDisablesFallback of [false, true]) {
          for (const globalRoleDisabled of [false, true]) {
            for (const globalRoleHasFallback of [false, true]) {
              const hits = PROVIDER_EFFECTIVE_FALLBACK_TABLE.filter((r) => (
                matchBool(r.rowDisabled, rowDisabled)
                && matchBool(r.rowHasFallback, rowHasFallback)
                && matchBool(r.isProject, isProject)
                && matchBool(r.projAutoDisablesFallback, projAutoDisablesFallback)
                && matchBool(r.globalRoleDisabled, globalRoleDisabled)
                && matchBool(r.globalRoleHasFallback, globalRoleHasFallback)
              ));
              assert.equal(
                hits.length,
                1,
                `PROVIDER_EFFECTIVE_FALLBACK_TABLE matched ${hits.length}`,
              );
            }
          }
        }
      }
    }
  }

  // Smoke-check helper outputs
  const fiWorker = resolveEffectiveProviderRoute({
    scopeKind: 'project',
    isDefaultRow: false,
    rowProvider: '',
    rowModel: '',
    projDefProvider: 'omlx-local',
    projDefModel: 'qwen3-coder-next',
    globalRoleProvider: 'rcc-responses',
    globalRoleModel: 'deepseek-v4.1-flash',
    globalDefProvider: 'codex-main',
    globalDefModel: 'gpt-5.4',
  });
  assert.equal(fiWorker.effectiveProvider, 'omlx-local');
  assert.equal(fiWorker.effectiveModel, 'qwen3-coder-next');
  assert.equal(fiWorker.originLabel, '继承项目默认');
  assert.equal(fiWorker.isInherited, true);

  const fiEff = resolveEffectiveProviderEffort({
    isProject: true,
    rowEffort: '',
    globalRoleEffort: 'high',
    builtInEffort: 'high',
  });
  assert.equal(fiEff.value, 'high');
  assert.equal(fiEff.originLabel, '继承全局角色');

  const fiFb = resolveEffectiveProviderFallback({
    rowFailoverStrategy: '',
    rowFallbackProvider: '',
    rowFallbackModel: '',
    isProject: true,
    projAutoDisablesFallback: true,
    globalRoleFailoverStrategy: 'on_failure',
    globalRoleFallbackProvider: 'codex-main',
    globalRoleFallbackModel: 'gpt-5.3-codex',
  });
  assert.equal(fiFb.text, '禁用');
  assert.equal(fiFb.originLabel, '随项目覆盖禁用');
});

test('V1 provider routing table shows resolved effective model and inheritance origin across scopes', async () => {
  const sampleData = {
    defaultProvider: 'codex-main',
    defaultModel: 'gpt-5.4',
    hasLocalCodexAuth: true,
    pool: [
      { id: 'codex-main', label: 'Codex', kind: 'codex-oauth', protocol: 'codex-responses', enabled: true, models: ['gpt-5.4', 'gpt-5.3-codex'] },
      { id: 'omlx-local', label: 'Local oMLX', kind: 'http', protocol: 'responses', baseUrl: 'http://127.0.0.1:8000/v1', enabled: true, models: ['qwen3-coder-next', 'qwen3-32b'] },
      { id: 'rcc-responses', label: 'RCC', kind: 'http', protocol: 'responses', baseUrl: 'http://127.0.0.1:4444', enabled: true, models: ['deepseek-v4.1-flash'] },
    ],
    projects: [
      { id: 'proj-ficlash', name: 'FIClash' },
      { id: 'proj-beta', name: 'Beta' },
    ],
    subagentDefaults: {
      worker: {
        provider: 'rcc-responses',
        model: 'deepseek-v4.1-flash',
        effort: 'high',
        fallbackProvider: 'codex-main',
        fallbackModel: 'gpt-5.3-codex',
        failoverStrategy: 'on_failure',
      },
    },
    projectOverrides: {
      FIClash: {
        defaultProvider: 'omlx-local',
        defaultModel: 'qwen3-coder-next',
        subagentDefaults: {},
      },
    },
  };

  const makeTab = (scope) => createProviderTab(
    { activeTab: 'providers', feedbackText: '' },
    {
      modal: { querySelector: () => null, querySelectorAll: () => [] },
      renderModal: async () => {},
      onChanged: async () => {},
      stopOAuthPolling: () => {},
      initialRoutingScope: scope,
    },
  );

  // FIClash with ONLY 项目默认 set
  const fiHtml = (await makeTab('proj-ficlash').renderProvidersBody(sampleData)).bodyHtml;
  assert.match(fiHtml, /omlx-local \/ qwen3-coder-next/);
  assert.match(fiHtml, /项目默认/);
  assert.match(fiHtml, /继承项目默认/);
  assert.ok(!fiHtml.includes('>继承全局<'), 'must not display vague bare 继承全局');
  assert.match(fiHtml, /继承全局角色/);
  assert.match(fiHtml, /随项目覆盖禁用/);

  // Beta with NO override
  const betaHtml = (await makeTab('proj-beta').renderProvidersBody(sampleData)).bodyHtml;
  assert.match(betaHtml, /codex-main \/ gpt-5\.4/);
  assert.match(betaHtml, /继承全局默认/);
  assert.match(betaHtml, /rcc-responses \/ deepseek-v4\.1-flash/);
  assert.match(betaHtml, /继承全局角色/);
  assert.match(betaHtml, /→ codex-main \/ gpt-5\.3-codex/);

  // Global scope
  const globalHtml = (await makeTab('global').renderProvidersBody(sampleData)).bodyHtml;
  assert.match(globalHtml, /全局默认/);
  assert.match(globalHtml, /继承全局默认/);
  assert.match(globalHtml, /角色指定/);
});
