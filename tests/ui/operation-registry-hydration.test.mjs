import assert from 'node:assert/strict';
import test from 'node:test';
import {
  hydrateUiSchemaFromBackend,
  isOperationRegistryHydrated,
  lookupRegisteredOperation,
  resolveRegisteredOperationId,
  listRegisteredHttpGatewayRoutes,
  lookupRegisteredToolLabel,
  lookupRegisteredFileIoKind,
  lookupRegisteredToolSummaryKind,
} from '../../docs/ui/operators/op-table.js';

test('operation registry hydrates from ui-schema and resolves canonical ids and aliases', () => {
  assert.equal(isOperationRegistryHydrated(), false);
  const ok = hydrateUiSchemaFromBackend({
    operationRegistry: {
      schemaVersion: 1,
      operations: [
        { id: 'swarm.spawn', aliases: ['task.create'], surfaces: ['model'] },
        { id: 'task.close', aliases: [], surfaces: ['model', 'httpUi'] },
      ],
      events: [{ event: 'task.updated', mode: 'sse' }],
      httpGatewayRoutes: [{ path: '/api/meta', guard: 'auth_middleware_readonly' }],
      toolDisplay: [{ name: 'swarm.spawn', label: '派发子任务', fileIoKind: '', summaryKind: 'spawn_task' }, { name: 'read_file', label: '读取文件', fileIoKind: 'read', summaryKind: '' }],
    },
  });
  assert.equal(ok, true);
  assert.equal(isOperationRegistryHydrated(), true);
  assert.equal(resolveRegisteredOperationId('task.create'), 'swarm.spawn');
  assert.equal(resolveRegisteredOperationId('task.close'), 'task.close');
  assert.equal(lookupRegisteredOperation('task.create').id, 'swarm.spawn');
  assert.equal(lookupRegisteredOperation('missing'), null);
  assert.deepEqual(listRegisteredHttpGatewayRoutes(), [{ path: '/api/meta', guard: 'auth_middleware_readonly' }]);
  assert.equal(lookupRegisteredToolLabel('task.create'), '派发子任务');
  assert.equal(lookupRegisteredFileIoKind('read_file'), 'read');
  assert.equal(lookupRegisteredToolSummaryKind('task.create'), 'spawn_task');
});
