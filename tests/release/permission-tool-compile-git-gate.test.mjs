import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { join, resolve } from 'node:path';
import { runPermissionToolGate, scanRustFile, verifyCompileGateIntegrity } from '../../scripts/permission-tool-gate.mjs';

const REPO_ROOT = resolve(import.meta.dirname, '..', '..');

test('permission-tool-gate passes on entire repo and verifies G11 compile-gate integrity', () => {
  const integrity = verifyCompileGateIntegrity(REPO_ROOT);
  assert.deepEqual(integrity, [], `compile gate integrity failed: ${integrity.join('\n')}`);

  const result = runPermissionToolGate({ root: REPO_ROOT, all: true });
  assert.equal(result.ok, true, `repo violations:\n${result.violations.join('\n')}`);
});

test('permission-tool-gate rejects handwritten tool, path, and role permission checks', () => {
  const g11a = scanRustFile(
    'crates/ha-runtime/src/dispatch/sample.rs',
    'pub fn bad(call: &ToolCall) { if call.name == "read_image" {} }\n',
  );
  assert.ok(g11a.some((v) => v.includes('[G11a]')), `expected G11a, got: ${g11a}`);

  const g11b = scanRustFile(
    'crates/ha-server/src/routes/sample.rs',
    'pub fn bad() { let allowed_roots = ["/tmp"]; let _ = allowed_roots; }\n',
  );
  assert.ok(g11b.some((v) => v.includes('[G11b]')), `expected G11b, got: ${g11b}`);

  const g11c = scanRustFile(
    'crates/ha-plugins/src/sample.rs',
    'pub fn bad(role: ConsoleAgentRole) { if role == ConsoleAgentRole::Patrol {} }\n',
  );
  assert.ok(g11c.some((v) => v.includes('[G11c]')), `expected G11c, got: ${g11c}`);

  const opsTool = scanRustFile(
    'crates/ha-operators/src/tool_ops/sample.rs',
    'pub fn bad(call: &ToolCall) { match call.name.as_str() { _ => {} } }\n',
  );
  assert.ok(opsTool.some((v) => v.includes('[G11a]')), `expected G11a in tool_ops, got: ${opsTool}`);

  const clean = scanRustFile(
    'crates/ha-runtime/src/dispatch/clean.rs',
    'pub fn good(cap: &ToolCapabilityPolicyRow) { if cap.cua_desktop_exec {} }\n// call.name == "read_image"\n#[cfg(test)]\nmod tests { fn ok() { let allowed_roots = 1; } }\n',
  );
  assert.deepEqual(clean, [], `expected clean file to pass, got: ${clean}`);
});

test('permission-tool-gate CLI exits non-zero on synthetic violating file', () => {
  const tmpBase = '/Volumes/extension/tmp/humanagent';
  mkdirSync(tmpBase, { recursive: true });
  const dir = mkdtempSync(join(tmpBase, 'perm-gate-cli-'));
  try {
    const file = join(dir, 'crates/ha-runtime/src/dispatch/bad.rs');
    mkdirSync(join(dir, 'crates/ha-runtime/src/dispatch'), { recursive: true });
    writeFileSync(file, 'pub fn bad(call: &ToolCall) { if call.name == "read_image" {} }\n');
    const res = spawnSync(
      'node',
      [join(REPO_ROOT, 'scripts/permission-tool-gate.mjs'), '--files', 'crates/ha-runtime/src/dispatch/bad.rs', '--skip-integrity'],
      { cwd: dir, encoding: 'utf8' },
    );
    assert.notEqual(res.status, 0, 'CLI must reject handwritten tool-name branch');
    assert.match(res.stderr, /\[G11a\]/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
