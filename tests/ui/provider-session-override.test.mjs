import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

import { hydrateAgentIdentityFromSchema } from '../../docs/ui/operators/agent-identity.js';
import {
  planComposerRoutingPersist,
  resolveComposerEffectiveOverride,
} from '../../docs/ui/operators/composer-routing-chips.js';

const schema = JSON.parse(
  fs.readFileSync(path.resolve('tests/fixtures/ui-schema.json'), 'utf8'),
);
hydrateAgentIdentityFromSchema(schema);

test('project session persists project override with syncOpenSessionAgentKey and preserves subagentDefaults', () => {
  const plan = planComposerRoutingPersist({
    agent: { key: 'proj-alpha:explicit', role: 'explicit', projectId: 'proj-alpha' },
    project: { id: 'proj-alpha', name: 'Alpha' },
    selectedProviderId: 'p2',
    selectedModelId: 'm2',
    projectOverrides: {
      'proj-alpha': {
        defaultProvider: 'p1',
        subagentDefaults: { worker: { provider: 'p3', model: 'm3' } },
      },
    },
    roleRouting: {},
  });
  assert.equal(plan.scope, 'project');
  assert.equal(plan.action, 'update_project');
  assert.deepEqual(plan.payload, {
    projectId: 'proj-alpha',
    defaultProvider: 'p2',
    defaultModel: 'm2',
    subagentDefaults: { worker: { provider: 'p3', model: 'm3' } },
    syncOpenSessionAgentKey: 'proj-alpha:explicit',
  });
});

test('CEO session persists routingScope=ceo with syncOpenSessionAgentKey', () => {
  const plan = planComposerRoutingPersist({
    agent: { key: 'global:ceo', role: 'ceo', projectId: 'global' },
    project: { id: 'global', name: 'CEO' },
    selectedProviderId: 'p2',
    selectedModelId: 'm2',
    projectOverrides: {},
    roleRouting: { ceo: { provider: 'p1', model: 'm1' } },
  });
  assert.equal(plan.scope, 'ceo');
  assert.equal(plan.action, 'update_ceo');
  assert.deepEqual(plan.payload, {
    routingScope: 'ceo',
    defaultProvider: 'p2',
    defaultModel: 'm2',
    syncOpenSessionAgentKey: 'global:ceo',
  });
});

test('pinned auditor session is noop', () => {
  const plan = planComposerRoutingPersist({
    agent: { key: 'proj-alpha:auditor', role: 'auditor', projectId: 'proj-alpha' },
    project: { id: 'proj-alpha' },
    selectedProviderId: 'p2',
    selectedModelId: 'm2',
    projectOverrides: {},
    roleRouting: {},
  });
  assert.equal(plan.scope, 'pinned');
  assert.equal(plan.action, 'noop');
});

test('resolveComposerEffectiveOverride resolves CEO role override vs global default', () => {
  const ov = resolveComposerEffectiveOverride({
    agent: { key: 'global:ceo', role: 'ceo', projectId: 'global' },
    project: { id: 'global' },
    projectOverrides: {},
    roleRouting: { ceo: { provider: 'p2', model: 'm2' } },
    defaultProvider: 'p1',
    defaultModel: 'm1',
  });
  assert.equal(ov.scope, 'ceo');
  assert.equal(ov.defaultProvider, 'p2');
  assert.equal(ov.defaultModel, 'm2');
  assert.equal(ov.isOverridden, true);
});
