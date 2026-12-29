import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { buildCheckArgs, discoverCommittedReceipt, gateBin } from '../../scripts/chip-freeze-gate.mjs';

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

test('gateBin pins the repo chip-change-gate tool over a stale global install', () => {
  const previous = process.env.CHIP_CHANGE_GATE_BIN;
  delete process.env.CHIP_CHANGE_GATE_BIN;
  try {
    const expected = path.resolve(
      path.dirname(fileURLToPath(import.meta.url)),
      '../../scripts/tools/chip-change-gate.py',
    );
    assert.equal(gateBin(), expected);
    process.env.CHIP_CHANGE_GATE_BIN = '/custom/chip-change-gate';
    assert.equal(gateBin(), '/custom/chip-change-gate');
  } finally {
    if (previous === undefined) delete process.env.CHIP_CHANGE_GATE_BIN;
    else process.env.CHIP_CHANGE_GATE_BIN = previous;
  }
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


test('bind-bug reconciles bug_id against the tracked ledger snapshot and rejects forged ids', () => {
  const repo = makeTempRepoDir();
  const gateScript = path.resolve(
    path.dirname(fileURLToPath(import.meta.url)),
    '../../scripts/tools/chip-change-gate.py',
  );
  try {
    const appsdk = path.join(repo, '.appsdk');
    fs.mkdirSync(appsdk, { recursive: true });
    fs.writeFileSync(
      path.join(appsdk, 'bug-ledger-ids.json'),
      JSON.stringify({
        schema: 'humanagent-bug-ledger-ids/v1',
        bug_ids: ['BUG-global-0001'],
      }),
    );
    const receiptPath = path.join(appsdk, 'receipt.json');
    fs.writeFileSync(
      receiptPath,
      JSON.stringify({
        schema: 'appsdk-chip-change-receipt/v1',
        phase: 'repro_red',
        bug_id: null,
        root_cause_layer: null,
        covered_files: [],
        whitebox_repro: { exit_code: 1 },
        blackbox_repro: { exit_code: 1 },
      }),
    );
    const forged = spawnSync(
      'python3',
      [gateScript, 'bind-bug', '--root', repo, '--receipt', receiptPath, '--bug-id', 'BUG-FORGED-9999', '--root-cause-layer', 'chip_operator'],
      { encoding: 'utf8', env: { ...process.env, HOME: repo } },
    );
    assert.notEqual(forged.status, 0, 'forged bug id must be rejected');
    assert.match(forged.stderr, /BUG_ID_NOT_IN_LEDGER/);
    assert.equal(JSON.parse(fs.readFileSync(receiptPath, 'utf8')).phase, 'repro_red');

    const accepted = spawnSync(
      'python3',
      [gateScript, 'bind-bug', '--root', repo, '--receipt', receiptPath, '--bug-id', 'BUG-global-0001', '--root-cause-layer', 'chip_operator'],
      { encoding: 'utf8', env: { ...process.env, HOME: repo } },
    );
    assert.equal(accepted.status, 0, accepted.stderr);
    assert.equal(JSON.parse(fs.readFileSync(receiptPath, 'utf8')).phase, 'bug_bound');
  } finally {
    fs.rmSync(repo, { recursive: true, force: true });
  }
});
