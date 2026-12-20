import test from 'node:test';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { hydrateUiSchemaFromBackend } from '../../docs/ui/operators/op-table.js';
import {
  buildComposerMcpChipsHtml,
  buildConfiguredMcpRowsHtml,
  buildExternalMcpCandidatesHtml,
  formatMcpSourceBadge,
  normalizeSelectedMcpNames,
} from '../../docs/ui/components/composer-mcp-picker.js';
import { planComposerSubmit } from '../../docs/ui/operators/composer-submit-chips.js';

const UI_SCHEMA_FIXTURE = JSON.parse(await readFile(new URL('../fixtures/ui-schema.json', import.meta.url), 'utf8'));
hydrateUiSchemaFromBackend(UI_SCHEMA_FIXTURE);

const explicitAgent = { key: 'proj-1:explicit', role: 'explicit' };

test('composer-mcp-picker: normalizes selection and builds chip HTML with remove controls', () => {
  assert.deepEqual(normalizeSelectedMcpNames(['  zeta ', 'alpha', '', 'alpha', null]), ['alpha', 'zeta']);
  assert.equal(buildComposerMcpChipsHtml([]), '');

  const html = buildComposerMcpChipsHtml(['beta', 'alpha']);
  assert.match(html, /data-mcp-chip="alpha"/);
  assert.match(html, /data-remove-mcp="alpha"/);
  assert.match(html, /data-mcp-chip="beta"/);
  assert.ok(html.indexOf('alpha') < html.indexOf('beta'));
  assert.equal(formatMcpSourceBadge('humanagent_dir'), '默认目录');
  assert.equal(formatMcpSourceBadge('agents_dir'), '全局目录');
});

test('composer-mcp-picker: renders configured rows and external scan candidates with search filter', () => {
  const emptyHtml = buildConfiguredMcpRowsHtml({ servers: [] });
  assert.match(emptyHtml, /尚未导入任何 MCP 插件/);

  const rowsHtml = buildConfiguredMcpRowsHtml({
    servers: [
      {
        name: 'demo',
        transport: 'stdio',
        command: 'python3',
        description: 'Demo tools',
        scope: 'humanagent',
        enabled: true,
        connected: false,
      },
      {
        name: 'disabled-srv',
        transport: 'streamable_http',
        url: 'http://127.0.0.1:9999/mcp',
        scope: 'project',
        enabled: false,
      },
    ],
    selectedNames: ['demo'],
  });
  assert.match(rowsHtml, /ha-mcp-row is-selected/);
  assert.match(rowsHtml, /data-mcp-toggle="demo" aria-pressed="true"/);
  assert.match(rowsHtml, /data-mcp-delete="demo"/);
  assert.match(rowsHtml, /已禁用/);
  assert.doesNotMatch(rowsHtml, /data-mcp-delete="disabled-srv"/);

  const scanHtml = buildExternalMcpCandidatesHtml({
    sources: [
      { kind: 'humanagent_dir', path: '/data/mcp.d', count: 1 },
      { kind: 'codex', path: '/home/.codex/config.toml', count: 0 },
    ],
    candidates: [
      {
        name: 'dropin-one',
        sourceKind: 'humanagent_dir',
        sourcePath: '/data/mcp.d/dropin.json',
        transport: 'stdio',
        command: 'npx',
        description: 'Local drop-in MCP',
        alreadyConfigured: true,
      },
      {
        name: 'other-cli',
        sourceKind: 'codex',
        sourcePath: '/home/.codex/config.toml',
        transport: 'stdio',
        command: 'uvx',
        alreadyConfigured: false,
      },
    ],
    query: 'dropin',
  });
  assert.match(scanHtml, /默认目录 · 1/);
  assert.match(scanHtml, /dropin-one/);
  assert.match(scanHtml, /已导入/);
  assert.match(scanHtml, /data-mcp-import-only="1"/);
  assert.match(scanHtml, /data-mcp-import-add="1"/);
  assert.doesNotMatch(scanHtml, /other-cli/);
});

test('composer-submit-chips: includes normalized selectedMcpServers only when opted in and never on slash commands', () => {
  const defaultOff = planComposerSubmit({
    trigger: 'submit',
    rawInput: '普通任务',
    agent: explicitAgent,
    selectedMcpServers: [],
  });
  assert.equal('selectedMcpServers' in defaultOff.payload, false);

  const optedIn = planComposerSubmit({
    trigger: 'submit',
    rawInput: '用插件查数据',
    agent: explicitAgent,
    selectedMcpServers: ['zeta', 'alpha', 'alpha', '  '],
  });
  assert.deepEqual(optedIn.payload.selectedMcpServers, ['alpha', 'zeta']);

  const steered = planComposerSubmit({
    trigger: 'steer',
    rawInput: '补充启用工具',
    agent: explicitAgent,
    selectedTaskId: 'task-1',
    selectedMcpServers: ['demo'],
  });
  assert.deepEqual(steered.payload.selectedMcpServers, ['demo']);

  const slash = planComposerSubmit({
    trigger: 'submit',
    rawInput: '/compact',
    agent: explicitAgent,
    selectedMcpServers: ['demo'],
  });
  assert.equal('selectedMcpServers' in slash.payload, false);
});
