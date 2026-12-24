import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { spawnSync } from 'node:child_process';

function makeFixture(source) {
  const base = process.env.HA_TMP_ROOT || (fs.existsSync('/Volumes/extension') ? '/Volumes/extension/tmp/humanagent' : path.join(process.env.TMPDIR || '/tmp', 'humanagent'));
  fs.mkdirSync(base, { recursive: true });
  const root = fs.mkdtempSync(path.join(base, 'orphan-table-test-'));
  fs.mkdirSync(path.join(root, 'crates', 'x', 'src'), { recursive: true });
  fs.writeFileSync(path.join(root, 'crates', 'x', 'src', 'lib.rs'), source);
  return root;
}

function audit(root) {
  const res = spawnSync(
    'python3',
    ['scripts/tools/table_tool.py', 'audit', '--root', root, '--live', '--check-code', '--strict', '--json'],
    { encoding: 'utf8' },
  );
  return { status: res.status, body: JSON.parse(res.stdout) };
}

// Failure basis: an `@table:decisions` declaration with no consumer used to pass
// `table_tool audit --strict` because only annotation/schema drift was checked.
// Impact: dead PDP tables accumulated in frozen subject modules unnoticed.
// Cost: one small fixture calling the public audit CLI.
test('table audit rejects an orphan @table:decisions declaration and accepts a consumed one', () => {
  const orphanRoot = makeFixture(
    '/// @table:decisions object=Demo\npub const DEMO_TABLE: &[u8] = &[1];\npub fn demo() -> bool { true }\n',
  );
  try {
    const { status, body } = audit(orphanRoot);
    assert.notEqual(status, 0);
    assert.ok(
      body.errors.some((e) => e.code === 'ORPHAN_DECISION_TABLE' && e.detail.includes('DEMO_TABLE')),
      JSON.stringify(body.errors),
    );
  } finally {
    fs.rmSync(orphanRoot, { recursive: true, force: true });
  }

  const consumedRoot = makeFixture(
    '/// @table:decisions object=Demo\npub const DEMO_TABLE: &[u8] = &[1];\npub fn demo() -> bool { DEMO_TABLE[0] == 1 }\n',
  );
  try {
    const { status, body } = audit(consumedRoot);
    assert.equal(status, 0, JSON.stringify(body.errors));
    assert.equal(body.errors.length, 0);
  } finally {
    fs.rmSync(consumedRoot, { recursive: true, force: true });
  }
});
