import assert from 'node:assert/strict';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';
// Local runs include the portable dispatch regressions plus installed proof.
import { fixture, denied, id, bug, source } from './chip-feature-ci.test.mjs';

test('installed Feature proof binds the exact local index; committed range verifies clean HEAD without touching the persistent receipt', (t) => {
  const f = fixture(t);
  const path = join(f.root, '.git', 'feature-receipt.json');
  const msg = join(f.dir, 'commit message');
  writeFileSync(msg, `feat: ${id}\n`);
  const args = ['--staged', '--message-file', msg];
  denied(f.run(args, 'unprepared'), /FEATURE_RECEIPT_REQUIRED/);
  assert.equal(existsSync(path), false);
  const prepared = f.run([...args, '--prepare-feature'], 'prepared');
  assert.equal(prepared.status, 0, prepared.stderr);
  const original = readFileSync(path, 'utf8');
  const proof = JSON.parse(original);
  assert.equal(proof.tree, f.tree);
  assert.equal(proof.base, f.base);
  assert.equal(proof.results[id].projected_tree, f.tree);
  assert.equal(proof.results[id].exit_code, 0);
  for (const result of [prepared, f.run(args, 'checked')]) {
    assert.equal(result.status, 0, result.stderr);
    const verdict = JSON.parse(result.stdout);
    assert.equal(verdict.ok, true);
    assert.equal(verdict.gate, 'pass_feature_verified');
    assert.deepEqual(verdict.feature_ids, [id]);
    assert.deepEqual(verdict.touched_chip_files, [source]);
  }
  denied(f.run(['--staged', '--message', `${id} ${bug}`], 'mixed'), /FEATURE_MIXED_MODE/);
  assert.equal(f.git('write-tree').trim(), f.tree);
  assert.equal(f.git('diff', '--name-only'), '');
  f.git('commit', '-qm', `feat: ${id}`);
  assert.equal(f.git('rev-parse', 'HEAD^{tree}').trim(), f.tree);
  const ranged = f.run(['--base', f.base], 'range');
  assert.equal(ranged.status, 0, ranged.stderr);
  const verdict = JSON.parse(ranged.stdout);
  assert.equal(verdict.ok, true);
  assert.equal(verdict.gate, 'pass_feature_verified');
  assert.deepEqual(verdict.feature_ids, [id]);
  assert.deepEqual(verdict.touched_chip_files, [source]);
  assert.equal(readFileSync(path, 'utf8'), original);
  assert.equal(readFileSync(join(f.dir, 'live.log'), 'utf8'), 'live\nlive\n');
  assert.equal(f.git('status', '--porcelain'), '');
});

test('missing Feature ID rejects preparation before acceptance', (t) => {
  const f = fixture(t);
  denied(f.run(['--staged', '--prepare-feature', '--message', 'feat: no feature id'], 'missing-feature-message'), /COMMIT_MSG_MISSING_FEATURE_ID/);
  assert.equal(existsSync(join(f.dir, 'live.log')), false);
  assert.equal(f.git('write-tree').trim(), f.tree);
});
