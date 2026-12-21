import test from 'node:test';
import assert from 'node:assert/strict';
import { buildCheckArgs } from '../../scripts/chip-freeze-gate.mjs';

test('chip freeze gate delegates to chip-change-gate check', () => {
  const staged = buildCheckArgs({ root: '/repo', stamped: true, receipt: '/tmp/r.json' });
  assert.deepEqual(staged.slice(0, 4), ['check', '--root', '/repo', '--staged']);
  assert.ok(staged.includes('--require-registry'));
  assert.ok(staged.includes('--enforce-reuse'));
  assert.ok(staged.includes('--enforce-zero-branch'));

  const ranged = buildCheckArgs({ root: '/repo', range: 'origin/main...HEAD', message: 'BUG-X root-cause: operator' });
  assert.ok(ranged.includes('--range'));
  assert.ok(ranged.includes('--commit-msg'));
  assert.ok(ranged.includes('--enforce-zero-branch'));

  const explicit = buildCheckArgs({ root: '/repo', files: ['crates/ha-operators/src/subjects/mod.rs'] });
  assert.ok(explicit.includes('--files'));
  assert.ok(explicit.includes('--enforce-zero-branch'));
});
