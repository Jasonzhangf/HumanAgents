import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, '../..');

test('model-exposed tool surface converges to 21 universal direct primitives with vdag.exec and edge.op retired', () => {
  const schemaPath = path.join(repoRoot, 'tests/fixtures/ui-schema.json');
  const raw = JSON.parse(fs.readFileSync(schemaPath, 'utf8'));
  const operations = raw.operationRegistry?.operations ?? raw.operations ?? [];
  assert.ok(Array.isArray(operations) && operations.length > 70, 'operation registry must retain canonical and compatibility operations');

  const exposed = operations
    .filter((op) => op.modelTool && op.modelTool.exposeToModel === true)
    .map((op) => op.id)
    .sort();

  assert.ok(
    exposed.length >= 15 && exposed.length <= 21,
    `expected exposed count strictly within [15, 21], got (${exposed.length}): ${exposed.join(', ')}`,
  );

  const expected = [
    'ask.user',
    'checkpoint.op',
    'code.op',
    'edit_file',
    'escalate.op',
    'exec.op',
    'ledger.op',
    'mcp.call',
    'qqbot.send',
    'read_file',
    'read_image',
    'schedule.op',
    'swarm.send',
    'swarm.spawn',
    'swarm.stop',
    'task.op',
    'tool.call',
    'turn.end',
    'user.present',
    'user.reply',
    'write_file',
  ];

  assert.deepStrictEqual(
    exposed,
    expected,
    `expected strictly the 21 universal direct primitives exposed to model, got (${exposed.length}): ${exposed.join(', ')}`,
  );

  for (const retiredId of ['vdag.exec', 'edge.op']) {
    const entry = operations.find((op) => op.id === retiredId);
    assert.strictEqual(
      entry,
      undefined,
      `retired op ${retiredId} must be removed from operation registry`,
    );
  }

  for (const compatId of ['fs.op', 'swarm.op', 'user.op', 'tool.help', 'task.close']) {
    const entry = operations.find((op) => op.id === compatId);
    assert.ok(entry && entry.modelTool, `compat op ${compatId} must remain registered`);
    assert.strictEqual(
      entry.modelTool.exposeToModel,
      false,
      `compat op ${compatId} must have exposeToModel === false`,
    );
  }
});
