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
  assert.ok(staged.includes('--run-live'), 'CI/pre-merge check must re-run the receipt whitebox/blackbox commands');

  const ranged = buildCheckArgs({ root: '/repo', range: 'origin/main...HEAD', message: 'BUG-X root-cause: operator' });
  assert.ok(ranged.includes('--range'));
  assert.ok(ranged.includes('--commit-msg'));
  assert.ok(ranged.includes('--enforce-zero-branch'));

  const explicit = buildCheckArgs({ root: '/repo', files: ['crates/ha-operators/src/subjects/mod.rs'] });
  assert.ok(explicit.includes('--files'));
  assert.ok(explicit.includes('--enforce-zero-branch'));
});

test('discoverCommittedReceipt only accepts receipts present in the candidate change', () => {
  const repo = makeTempRepoDir();
  try {
    const appsdk = path.join(repo, '.appsdk');
    fs.mkdirSync(appsdk, { recursive: true });

    const matchingReceiptName = '.appsdk/chip-change-receipt-a-match.json';
    const matchingReceipt = path.join(repo, matchingReceiptName);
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

    const historicalOnly = discoverCommittedReceipt(repo, {
      files: ['crates/ha-ui/src/chips/target.rs'],
    });
    assert.equal(
      historicalOnly,
      '',
      'a historical receipt not part of this candidate diff must never be reused',
    );

    const matchedWithReceipt = discoverCommittedReceipt(repo, {
      files: ['crates/ha-ui/src/chips/target.rs', matchingReceiptName],
    });
    assert.equal(
      matchedWithReceipt,
      matchingReceipt,
      'a receipt added/updated in the same candidate diff is accepted when covered_files intersect',
    );

    const noMatchArgs = buildCheckArgs({
      root: repo,
      files: ['crates/ha-ui/src/chips/target.rs', matchingReceiptName],
    });
    assert.ok(noMatchArgs.includes('--run-live'));
    const receiptIdx = noMatchArgs.indexOf('--receipt');
    assert.ok(receiptIdx > 0, 'candidate receipt present in the diff must be passed through');
    assert.equal(noMatchArgs[receiptIdx + 1], matchingReceipt);
  } finally {
    fs.rmSync(repo, { recursive: true, force: true });
  }
});

test('discoverCommittedReceipt rejects .ha-scratch for range checks but keeps local priority', () => {
  const repo = makeTempRepoDir();
  try {
    const scratchDir = path.join(repo, '.ha-scratch');
    fs.mkdirSync(scratchDir, { recursive: true });
    const scratchReceipt = path.join(scratchDir, 'chip-change-receipt.json');
    fs.writeFileSync(scratchReceipt, JSON.stringify({ phase: 'verified_green', covered_files: [] }));

    const localPick = discoverCommittedReceipt(repo, { files: ['crates/ha-ui/src/chips/target.rs'] });
    assert.equal(localPick, scratchReceipt, '.ha-scratch/chip-change-receipt.json remains a local convenience');

    const rangePick = discoverCommittedReceipt(repo, { range: 'origin/main...HEAD' });
    assert.notEqual(rangePick, scratchReceipt, 'range candidate checks must ignore local scratch receipts');
  } finally {
    fs.rmSync(repo, { recursive: true, force: true });
  }
});
