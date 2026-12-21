import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { buildCheckArgs } from '../../scripts/chip-freeze-gate.mjs';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const DISALLOWED_PRE_105_APPSDK_REVS = new Set([
  'c553ed23e18744e704c18819e45966a78c6244f1',
  'cbf91af14b0158c8bc7b40eeabf79c03ee44f193',
  '87c8b2b0761c16aebf200b51f24336fc7ab6963b',
]);

test('Z0: Cargo.toml pins synchronized 105-operator AppSDK revision, removes local sdk_ops.rs, and locks --enforce-zero-branch', () => {
  const cargoToml = fs.readFileSync(path.join(ROOT, 'Cargo.toml'), 'utf8');
  const runtimeMatch = cargoToml.match(/pipeline_runtime\s*=\s*\{[^}]*rev\s*=\s*"([0-9a-f]{40})"/);
  const compilerMatch = cargoToml.match(/appsdk-chip-compiler\s*=\s*\{[^}]*rev\s*=\s*"([0-9a-f]{40})"/);
  assert.ok(runtimeMatch, 'Cargo.toml must pin pipeline_runtime to a 40-char git revision');
  assert.ok(compilerMatch, 'Cargo.toml must pin appsdk-chip-compiler to a 40-char git revision');
  assert.equal(
    runtimeMatch[1],
    compilerMatch[1],
    'pipeline_runtime and appsdk-chip-compiler must pin the exact same AppSDK revision',
  );
  assert.ok(
    !DISALLOWED_PRE_105_APPSDK_REVS.has(runtimeMatch[1]),
    `Cargo.toml must pin >= 105-operator AppSDK revision (c98f2c95+), got legacy ${runtimeMatch[1]}`,
  );

  assert.equal(
    fs.existsSync(path.join(ROOT, 'crates', 'ha-types', 'src', 'sdk_ops.rs')),
    false,
    'local transition layer crates/ha-types/src/sdk_ops.rs must be deleted once cut over to upstream AppSDK',
  );
  const haTypesLib = fs.readFileSync(path.join(ROOT, 'crates', 'ha-types', 'src', 'lib.rs'), 'utf8');
  assert.doesNotMatch(haTypesLib, /\bmod\s+sdk_ops\b/, 'ha-types/src/lib.rs must not export sdk_ops');

  const checkArgs = buildCheckArgs({ root: ROOT, stamped: true });
  assert.ok(checkArgs.includes('--require-registry'), 'chip-freeze-gate must enforce --require-registry');
  assert.ok(checkArgs.includes('--enforce-reuse'), 'chip-freeze-gate must enforce --enforce-reuse');
  assert.ok(checkArgs.includes('--enforce-zero-branch'), 'chip-freeze-gate must enforce --enforce-zero-branch');
});

test('Z1: shared_chips.rs passes @chip:circuit-pure --enforce-zero-branch directly on upstream AppSDK operators', () => {
  const defaultBin = path.join(os.homedir(), '.local', 'bin', 'chip-netlist');
  const bundledBin = path.join(ROOT, 'scripts', 'tools', 'chip-netlist.py');
  const netlistBin =
    process.env.CHIP_NETLIST_BIN ||
    (fs.existsSync(defaultBin) ? defaultBin : fs.existsSync(bundledBin) ? bundledBin : 'chip-netlist');

  const res = spawnSync(
    netlistBin,
    ['build', '--root', ROOT, '--strict', '--require-registry', '--enforce-reuse', '--enforce-zero-branch'],
    { encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 },
  );
  assert.equal(
    res.status,
    0,
    `chip-netlist strict zero-branch audit failed (exit ${res.status}): ${res.stderr || res.stdout}`,
  );

  const netlist = JSON.parse(res.stdout);
  assert.deepEqual(netlist.topology_errors, []);
  assert.deepEqual(netlist.registry_errors, []);
  assert.deepEqual(netlist.reuse_errors, []);
  assert.deepEqual(netlist.zero_branch_errors, []);

  assert.ok(
    netlist.circuit_pure_files.includes('crates/ha-operators/src/shared_chips.rs'),
    'crates/ha-operators/src/shared_chips.rs must be marked @chip:circuit-pure',
  );
  assert.ok(
    !netlist.circuit_pure_files.includes('crates/ha-types/src/sdk_ops.rs'),
    'deleted crates/ha-types/src/sdk_ops.rs must no longer appear in circuit_pure_files',
  );

  const sharedCircuits = netlist.circuits.filter((c) => c.file === 'crates/ha-operators/src/shared_chips.rs');
  assert.equal(sharedCircuits.length, 13, `expected 13 compiled circuits in shared_chips.rs, got ${sharedCircuits.length}`);
});
