import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import './hydrate-ui-schema.mjs';
import { state, findCurrentSelection } from '../../docs/ui/state/store.js';
import { deriveNavLabel } from '../../docs/ui/operators/ui-route-table.js';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const REPO_ROOT = path.resolve(__dirname, '../..');
const UI_ROOT = path.join(REPO_ROOT, 'docs/ui');

function collectJsFiles(dir, out = []) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) collectJsFiles(full, out);
    else if (entry.isFile() && entry.name.endsWith('.js')) out.push(full);
  }
  return out;
}

test('Scenario A: findCurrentSelection follows explicit agentKey project when projId is desynced', () => {
  const prevGlobal = state.globalProjects;
  const prevWs = state.workspaces;
  const prevProjId = state.projId;
  const prevAgentKey = state.agentKey;
  try {
    state.globalProjects = [
      { id: 'global', name: '全局总控', agents: [{ key: 'global:ceo', role: 'ceo', name: 'CEO' }] },
    ];
    state.workspaces = [
      {
        id: 'ws-1',
        name: 'Workspace',
        projects: [
          {
            id: 'proj-48522357',
            name: 'FIClash',
            agents: [
              { key: 'proj-48522357:explicit', role: 'explicit', name: '交互 Agent' },
              { key: 'proj-48522357:tech_master', role: 'tech_master', name: '技术大师 TechMaster' },
            ],
          },
          {
            id: 'proj-cb4a27fd',
            name: 'server',
            agents: [
              { key: 'proj-cb4a27fd:explicit', role: 'explicit', name: '交互 Agent' },
              { key: 'proj-cb4a27fd:tech_master', role: 'tech_master', name: '技术大师 TechMaster' },
            ],
          },
        ],
      },
    ];
    state.projId = 'proj-48522357';
    state.agentKey = 'proj-cb4a27fd:tech_master';

    const sel = findCurrentSelection();
    assert.equal(sel.proj?.id, 'proj-cb4a27fd', 'must not hijack agentKey into mismatched projId');
    assert.equal(sel.agent?.key, 'proj-cb4a27fd:tech_master', 'must preserve requested tech_master agentKey');
  } finally {
    state.globalProjects = prevGlobal;
    state.workspaces = prevWs;
    state.projId = prevProjId;
    state.agentKey = prevAgentKey;
  }
});

test('Scenario B: deriveNavLabel renders tech_master from authoritative role table instead of CEO fallback', () => {
  const label = deriveNavLabel({
    viewMode: 'agent',
    projId: 'proj-cb4a27fd',
    agentKey: 'proj-cb4a27fd:tech_master',
    globalProjects: [],
    workspaces: [],
  });
  assert.ok(
    label.includes('技术大师'),
    `expected deriveNavLabel for tech_master to include '技术大师', got: ${label}`
  );
});

test('Scenario C: no duplicate role tables or hand-written .endsWith role checks outside agent-identity.js', () => {
  const excluded = new Set([
    path.join(UI_ROOT, 'operators/agent-identity.js'),
    path.join(UI_ROOT, 'operators/op-table.js'),
  ]);
  const roleSuffixRe = /\.endsWith\(['"`]:(ceo|explicit|interaction|implicit|memory|patrol|auditor|tech_master|reviewer)['"`]\)/;
  const forbiddenPatterns = [
    { name: 'roleSuffixEndsWith', re: roleSuffixRe },
    { name: 'duplicate resolveAgentRoleFromKey', re: /\bfunction\s+resolveAgentRoleFromKey\b/ },
    { name: 'duplicate findSelectionFromState', re: /\bfunction\s+findSelectionFromState\b/ },
    { name: 'duplicate isInternalBgRoleKey', re: /\bfunction\s+isInternalBgRoleKey\b/ },
    { name: 'duplicate isInternalBgRole', re: /\bconst\s+isInternalBgRole\s*=/ },
    { name: 'duplicate isNonGlobalTask', re: /\bconst\s+isNonGlobalTask\s*=/ },
    { name: 'duplicate virtualPeerAgent', re: /\bconst\s+virtualPeerAgent\s*=/ },
  ];

  const violations = [];
  for (const file of collectJsFiles(UI_ROOT)) {
    if (excluded.has(file)) continue;
    const text = fs.readFileSync(file, 'utf8');
    const rel = path.relative(REPO_ROOT, file);
    for (const { name, re } of forbiddenPatterns) {
      if (re.test(text)) violations.push(`${rel}: ${name}`);
    }
  }
  assert.deepEqual(violations, [], `found duplicate/hand-written identity logic:\n${violations.join('\n')}`);
});
