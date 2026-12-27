import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const GATE_SCRIPT = path.join(REPO_ROOT, 'scripts', 'slow-evolution-gate.mjs');

function makeTempRoot() {
  const base =
    process.env.HA_TMP_ROOT ||
    (fs.existsSync('/Volumes/extension') ? '/Volumes/extension/tmp/humanagent' : os.tmpdir());
  fs.mkdirSync(base, { recursive: true });
  return fs.mkdtempSync(path.join(base, 'ha-slow-bedrock-test-'));
}

function writeTestManifest(root) {
  const cfgDir = path.join(root, 'config');
  fs.mkdirSync(cfgDir, { recursive: true });
  fs.writeFileSync(
    path.join(cfgDir, 'slow-evolution-bedrock.json'),
    JSON.stringify(
      {
        schema: 'humanagent-slow-evolution-bedrock/v1',
        marker: '// @evolution:slow-bedrock',
        approvalEnv: 'BEDROCK_DEFECT_APPROVED',
        bugPattern: '\\bBUG-[A-Za-z0-9_-]+\\b',
        files: ['crates/ha-store/src/journal.rs'],
        globs: ['crates/ha-runtime/src/turn_loop/**/*.rs'],
      },
      null,
      2,
    ),
  );
}

function runGate(args, env = {}) {
  return spawnSync('node', [GATE_SCRIPT, ...args], {
    encoding: 'utf8',
    env: { ...process.env, BEDROCK_DEFECT_APPROVED: '', ...env },
  });
}

test('non-bedrock file passes without bug id or env approval', () => {
  const root = makeTempRoot();
  try {
    writeTestManifest(root);
    const res = runGate(['--root', root, '--files', 'docs/ui/v2/index.html,crates/ha-ui/src/store.rs']);
    assert.equal(res.status, 0, res.stderr);
    assert.match(res.stdout, /no Tier 1 slow-bedrock files modified/);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test('unapproved bedrock file fails closed with exit 1 and remediation guidance', () => {
  const root = makeTempRoot();
  try {
    writeTestManifest(root);
    const res = runGate(['--root', root, '--files', 'crates/ha-store/src/journal.rs']);
    assert.equal(res.status, 1);
    assert.match(res.stderr, /crates\/ha-store\/src\/journal\.rs/);
    assert.match(res.stderr, /--seal-bedrock/);

    const globRes = runGate(['--root', root, '--files', 'crates/ha-runtime/src/turn_loop/stream/http_sse.rs']);
    assert.equal(globRes.status, 1);
    assert.match(globRes.stderr, /manifest:glob/);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test('bedrock file with BUG-proj-787818a8-0199 in message passes', () => {
  const root = makeTempRoot();
  try {
    writeTestManifest(root);
    const res = runGate([
      '--root',
      root,
      '--files',
      'crates/ha-store/src/journal.rs',
      '--message',
      'fix(store): prevent duplicate WAL flush (BUG-proj-787818a8-0199)',
    ]);
    assert.equal(res.status, 0, res.stderr);
    assert.match(res.stdout, /BUG-proj-787818a8-0199/);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test('bedrock file with BEDROCK_DEFECT_APPROVED=1 passes', () => {
  const root = makeTempRoot();
  try {
    writeTestManifest(root);
    const res = runGate(
      ['--root', root, '--files', 'crates/ha-store/src/journal.rs'],
      { BEDROCK_DEFECT_APPROVED: '1' },
    );
    assert.equal(res.status, 0, res.stderr);
    assert.match(res.stdout, /BEDROCK_DEFECT_APPROVED=1/);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test('marker-based detection catches files containing // @evolution:slow-bedrock', () => {
  const root = makeTempRoot();
  try {
    writeTestManifest(root);
    const markedRel = 'crates/ha-runtime/src/custom_core.rs';
    const markedAbs = path.join(root, markedRel);
    fs.mkdirSync(path.dirname(markedAbs), { recursive: true });
    fs.writeFileSync(markedAbs, '// @evolution:slow-bedrock\npub fn core_step() {}\n');

    const denied = runGate(['--root', root, '--files', markedRel]);
    assert.equal(denied.status, 1);
    assert.match(denied.stderr, /marker:\/\/ @evolution:slow-bedrock/);

    const approved = runGate(['--root', root, '--files', markedRel, '--message', 'BUG-global-0042 fix']);
    assert.equal(approved.status, 0, approved.stderr);
    assert.match(approved.stdout, /BUG-global-0042/);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test('real repository slow-evolution-bedrock manifest entries exist on disk', () => {
  const res = runGate(['--root', REPO_ROOT, '--check-manifest']);
  assert.equal(res.status, 0, res.stderr);
  assert.match(res.stdout, /manifest ok/);
});

test('docs, json, and source prose mentioning the marker do not false-positive', () => {
  const root = makeTempRoot();
  try {
    writeTestManifest(root);
    fs.writeFileSync(path.join(root, 'NOTES.md'), 'Files with `// @evolution:slow-bedrock` are sealed.\n');
    fs.writeFileSync(path.join(root, 'helper.mjs'), 'const m = "// @evolution:slow-bedrock";\n');
    const res = runGate(['--root', root, '--files', 'NOTES.md,helper.mjs,config/slow-evolution-bedrock.json']);
    assert.equal(res.status, 0, res.stderr);
    assert.match(res.stdout, /no Tier 1 slow-bedrock files modified/);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});
