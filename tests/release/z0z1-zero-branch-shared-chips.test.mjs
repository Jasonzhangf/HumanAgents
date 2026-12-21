import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { buildCheckArgs } from '../../scripts/chip-freeze-gate.mjs';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const EXPECTED_APPSDK_OPERATORS_REV = 'cbf91af14b0158c8bc7b40eeabf79c03ee44f193';

test('Z0: Cargo.toml pins AppSDK v0.1.0026 operators revision and chip-freeze-gate locks --enforce-zero-branch', () => {
  const cargoToml = fs.readFileSync(path.join(ROOT, 'Cargo.toml'), 'utf8');
  assert.match(
    cargoToml,
    new RegExp(`pipeline_runtime\\s*=\\s*\\{[^}]*rev\\s*=\\s*"${EXPECTED_APPSDK_OPERATORS_REV}"`),
    `Cargo.toml must pin pipeline_runtime to ${EXPECTED_APPSDK_OPERATORS_REV}`,
  );
  assert.match(
    cargoToml,
    new RegExp(`appsdk-chip-compiler\\s*=\\s*\\{[^}]*rev\\s*=\\s*"${EXPECTED_APPSDK_OPERATORS_REV}"`),
    `Cargo.toml must pin appsdk-chip-compiler to ${EXPECTED_APPSDK_OPERATORS_REV}`,
  );

  const checkArgs = buildCheckArgs({ root: ROOT, stamped: true });
  assert.ok(checkArgs.includes('--require-registry'), 'chip-freeze-gate must enforce --require-registry');
  assert.ok(checkArgs.includes('--enforce-reuse'), 'chip-freeze-gate must enforce --enforce-reuse');
  assert.ok(checkArgs.includes('--enforce-zero-branch'), 'chip-freeze-gate must enforce --enforce-zero-branch');
});

test('Z1: shared_chips.rs and sdk_ops.rs pass @chip:circuit-pure --enforce-zero-branch with 0 handwritten if/match branches', () => {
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
    netlist.circuit_pure_files.includes('crates/ha-types/src/sdk_ops.rs'),
    'crates/ha-types/src/sdk_ops.rs must be marked @chip:circuit-pure',
  );

  const sharedCircuits = netlist.circuits.filter((c) => c.file === 'crates/ha-operators/src/shared_chips.rs');
  assert.equal(sharedCircuits.length, 13, `expected 13 compiled circuits in shared_chips.rs, got ${sharedCircuits.length}`);
});
