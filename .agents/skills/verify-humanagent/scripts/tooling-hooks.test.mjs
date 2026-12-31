import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { planAffectedCi } from '../../../../scripts/run-ci.mjs';

const root = fileURLToPath(new URL('../../../../', import.meta.url));
const scratch = '/Volumes/extension/tmp/humanagent';

// These tests execute the real Bash hooks. Process doubles cover only the
// git discovery and node boundary; canonical gate behavior has its own suite.
function withHookFixture(run) {
  mkdirSync(scratch, { recursive: true });
  const dir = mkdtempSync(join(scratch, 'tooling-hooks-'));
  const bin = join(dir, 'bin');
  const log = join(dir, 'calls.jsonl');
  mkdirSync(bin);
  const executable = (name, content) => writeFileSync(join(bin, name), content, { mode: 0o755 });
  executable('git', `#!/bin/sh\ncase "$1" in\nrev-parse) printf '%s\\n' "$HOOK_ROOT";;\nsymbolic-ref) printf '%s\\n' candidate;;\n*) exit 91;;\nesac\n`);
  executable('node', `#!${process.execPath}\nconst fs = require('node:fs');\nconst args = process.argv.slice(2);\nfs.appendFileSync(process.env.HOOK_LOG, JSON.stringify(args) + '\\n');\nif (args[0].endsWith('/chip-freeze-gate.mjs') && process.env.FAIL_FEATURE === '1' && args.includes('--message-file')) {\n  console.error('FEATURE_ACCEPTANCE_FAILED'); process.exit(37);\n}\nif (args[0].endsWith('/slow-evolution-gate.mjs') && process.env.FAIL_BEDROCK === '1') {\n  console.error('BEDROCK_FAILED'); process.exit(38);\n}\n`);
  const message = join(dir, 'actual message.txt');
  writeFileSync(message, 'FEAT-fixture-0001 supported change\n');
  const env = { ...process.env, PATH: `${bin}:${process.env.PATH}`, HOOK_ROOT: dir, HOOK_LOG: log };
  delete env.HA_COMMIT_MESSAGE_FILE;
  const invoke = (hook, args = [], extraEnv = {}) => {
    writeFileSync(log, '');
    const result = spawnSync('bash', [join(root, '.githooks', hook), ...args], { cwd: root, env: { ...env, ...extraEnv }, encoding: 'utf8' });
    const calls = readFileSync(log, 'utf8').trim().split('\n').filter(Boolean).map(line => JSON.parse(line));
    return { ...result, calls };
  };
  try { run({ invoke, message, dir }); } finally { rmSync(dir, { recursive: true }); }
}

test('real pre-commit passes the explicit message file once and keeps all safety gates', () => {
  withHookFixture(({ invoke, message, dir }) => {
    const result = invoke('pre-commit', [], { HA_COMMIT_MESSAGE_FILE: message });
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(result.calls, [
      [join(dir, 'scripts/chip-freeze-gate.mjs'), '--staged', '--message-file', message],
      [join(dir, 'scripts/slow-evolution-gate.mjs'), '--staged', '--message-file', message],
      [join(dir, 'scripts/permission-tool-gate.mjs'), '--staged'],
      [join(dir, 'scripts/quality-gates.mjs')],
    ]);
  });
});

test('Feature failure cannot become a successful no-message Bug retry', () => {
  withHookFixture(({ invoke, message }) => {
    const result = invoke('pre-commit', [], { HA_COMMIT_MESSAGE_FILE: message, FAIL_FEATURE: '1' });
    assert.equal(result.status, 37);
    assert.match(result.stderr, /FEATURE_ACCEPTANCE_FAILED/);
    assert.equal(result.calls.length, 1, 'a second no-message invocation would wrongly succeed');
  });
});

test('pre-commit without a message still runs the canonical and legacy safety gates', () => {
  withHookFixture(({ invoke }) => {
    const result = invoke('pre-commit');
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.calls.length, 4);
    result.calls.slice(0, 3).forEach(args => assert.deepEqual(args.slice(1), ['--staged']));
    assert.ok(result.calls[3][0].endsWith('/scripts/quality-gates.mjs'));
    assert.deepEqual(result.calls[3].slice(1), []);
    const denied = invoke('pre-commit', [], { FAIL_BEDROCK: '1' });
    assert.equal(denied.status, 38);
    assert.equal(denied.calls.length, 2);
    assert.match(denied.stderr, /BEDROCK_FAILED/);
  });
});

test('real commit-msg uses actual Git $1 instead of the optional pre-commit hint', () => {
  withHookFixture(({ invoke, message }) => {
    const result = invoke('commit-msg', [message], { HA_COMMIT_MESSAGE_FILE: '/not/the/actual/message' });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.calls.length, 2);
    result.calls.forEach(args => assert.deepEqual(args.slice(1), ['--staged', '--message-file', message]));
    const denied = invoke('commit-msg', [message], { FAIL_FEATURE: '1' });
    assert.equal(denied.status, 37);
    assert.equal(denied.calls.length, 1);
    assert.match(denied.stderr, /FEATURE_ACCEPTANCE_FAILED/);
  });
});

test('affected CI selects one canonical committed-range gate for hooks, helper and scanner', () => {
  const portable = ['scripts/chip-feature-ci.test.mjs'];
  const features = process.env.CI || process.env.GITHUB_ACTIONS
    ? portable
    : ['scripts/chip-feature-gate.test.mjs', 'scripts/chip-feature-hook.test.mjs'];
  const workflow = readFileSync(join(root, '.github/workflows/ci.yml'), 'utf8');
  assert.ok(workflow.split('\n').some(line => line.trim() ===
    `run: node --test .agents/skills/verify-humanagent/scripts/tooling-hooks.test.mjs ${portable[0]} tests/release/chip-netlist-chain.test.mjs`));
  const paths = [...portable, 'scripts/chip-feature-hook.test.mjs', '.githooks/pre-commit', '.githooks/commit-msg', 'scripts/chip-feature-gate.mjs', 'scripts/chip-feature-gate.test.mjs', 'scripts/tools/chip-change-gate.py', 'tests/release/chip-netlist-chain.test.mjs'];
  paths.forEach(path => {
    const plan = planAffectedCi([path], { projectRoot: root, base: 'immutable-base' });
    const gates = plan.filter(step => step.name === 'chipFreezeGate');
    assert.equal(gates.length, 1, path);
    assert.deepEqual(gates[0].args, ['scripts/chip-freeze-gate.mjs', '--base', 'immutable-base']);
    const tooling = plan.filter(step => step.name === 'tooling:hooks');
    assert.equal(tooling.length, 1, path);
    assert.deepEqual(tooling[0].args, ['--test', '.agents/skills/verify-humanagent/scripts/tooling-hooks.test.mjs', ...features, 'tests/release/chip-netlist-chain.test.mjs']);
    assert.equal(plan.some(step => step.args?.includes('scripts/chip-feature-gate.mjs')), false, 'no double Feature runner');
  });
  const gate = planAffectedCi(['.githooks/pre-commit'], { projectRoot: root }).find(step => step.name === 'chipFreezeGate');
  assert.deepEqual(gate.args, ['scripts/chip-freeze-gate.mjs', '--base', 'HEAD~1']);
});

test('selected CI gate propagates child failure without a fallback invocation', () => {
  withHookFixture(({ dir }) => {
    mkdirSync(join(dir, 'scripts'));
    writeFileSync(join(dir, 'scripts/chip-freeze-gate.mjs'), "console.error('CANDIDATE_GATE_FAILED'); process.exit(39);\n");
    const step = planAffectedCi(['.githooks/commit-msg'], { projectRoot: dir, base: 'immutable-base' }).find(item => item.name === 'chipFreezeGate');
    const result = spawnSync(process.execPath, step.args, { cwd: step.cwd, encoding: 'utf8' });
    assert.equal(result.status, 39);
    assert.match(result.stderr, /CANDIDATE_GATE_FAILED/);
  });
});
