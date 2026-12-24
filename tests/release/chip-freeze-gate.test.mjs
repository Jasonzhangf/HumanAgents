import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { buildCheckArgs, discoverCommittedReceipt } from '../../scripts/chip-freeze-gate.mjs';

function makeTempRepoDir() {
  const base =
    process.env.HA_TMP_ROOT ||
    (fs.existsSync('/Volumes/extension') ? '/Volumes/extension/tmp/humanagent' : os.tmpdir());
  fs.mkdirSync(base, { recursive: true });
  return fs.mkdtempSync(path.join(base, 'ha-chip-freeze-test-'));
}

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

test('discoverCommittedReceipt never falls back to unrelated historical receipts and picks matching covered_files', () => {
  const repo = makeTempRepoDir();
  try {
    const appsdk = path.join(repo, '.appsdk');
    fs.mkdirSync(appsdk, { recursive: true });

    const matchingReceipt = path.join(appsdk, 'chip-change-receipt-a-match.json');
    fs.writeFileSync(
      matchingReceipt,
      JSON.stringify({
        phase: 'verified_green',
        covered_files: ['crates/ha-ui/src/chips/target.rs'],
        whitebox_green: { ran_at: '2026-12-23T01:00:00Z' },
      }),
    );
    const unrelatedLaterReceipt = path.join(appsdk, 'chip-change-receipt-z-unrelated.json');
    fs.writeFileSync(
      unrelatedLaterReceipt,
      JSON.stringify({
        phase: 'verified_green',
        covered_files: ['crates/ha-operators/src/subjects/other.rs'],
        whitebox_green: { ran_at: '2026-12-23T02:00:00Z' },
      }),
    );

    const noMatch = discoverCommittedReceipt(repo, { files: ['scripts/release-gate.sh'] });
    assert.equal(noMatch, '', 'non-intersecting files must not select an unrelated historical receipt');

    const noMatchArgs = buildCheckArgs({ root: repo, files: ['scripts/release-gate.sh'] });
    assert.equal(noMatchArgs.includes('--receipt'), false);

    const matched = discoverCommittedReceipt(repo, { files: ['crates/ha-ui/src/chips/target.rs'] });
    assert.equal(matched, matchingReceipt, 'must select receipt whose covered_files intersect touched files');

    const scratchDir = path.join(repo, '.ha-scratch');
    fs.mkdirSync(scratchDir, { recursive: true });
    const scratchReceipt = path.join(scratchDir, 'chip-change-receipt.json');
    fs.writeFileSync(scratchReceipt, JSON.stringify({ phase: 'verified_green', covered_files: [] }));
    const scratchPick = discoverCommittedReceipt(repo, { files: ['crates/ha-ui/src/chips/target.rs'] });
    assert.equal(scratchPick, scratchReceipt, '.ha-scratch/chip-change-receipt.json remains highest priority');
  } finally {
    fs.rmSync(repo, { recursive: true, force: true });
  }
});
