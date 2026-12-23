import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, '../..');

test('model-exposed tool surface converges to 12 high-density operators + vdag.exec while preserving legacy compatibility', () => {
  const schemaPath = path.join(repoRoot, 'tests/fixtures/ui-schema.json');
  const raw = JSON.parse(fs.readFileSync(schemaPath, 'utf8'));
  const operations = raw.operationRegistry?.operations ?? raw.operations ?? [];
  assert.ok(Array.isArray(operations) && operations.length > 70, 'operation registry must retain all canonical and legacy operations');

  const exposed = operations
    .filter((op) => op.modelTool && op.modelTool.exposeToModel === true)
    .map((op) => op.id)
    .sort();

  const expected = [
    'checkpoint.op',
    'code.op',
    'edge.op',
    'escalate.op',
    'exec.op',
    'fs.op',
    'ledger.op',
    'schedule.op',
    'swarm.op',
    'task.op',
    'turn.end',
    'user.op',
    'vdag.exec',
  ];

  assert.deepStrictEqual(
    exposed,
    expected,
    `expected strictly 12 high-density ops + vdag.exec exposed to model, got (${exposed.length}): ${exposed.join(', ')}`,
  );

  for (const legacyId of [
    'read_file',
    'write_file',
    'edit_file',
    'exec_command',
    'swarm.spawn',
    'task.close',
    'ask.user',
    'tool.help',
    'tool.call',
  ]) {
    const entry = operations.find((op) => op.id === legacyId);
    assert.ok(entry && entry.modelTool, `legacy op ${legacyId} must remain registered`);
    assert.strictEqual(
      entry.modelTool.exposeToModel,
      false,
      `legacy op ${legacyId} must have exposeToModel === false`,
    );
  }
});
