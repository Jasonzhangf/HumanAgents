import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');

const Z3F_TARGETS = [
  'crates/ha-operators/src/context_op/browser.rs',
  'crates/ha-operators/src/context_op/static_prompt.rs',
  'crates/ha-operators/src/subjects/s4_swarm_spawn/mod.rs',
  'crates/ha-operators/src/subjects/s7_watchdog_repair_plan/mod.rs',
];

test('Z3F: context_op browser/static_prompt and s4/s7 planning circuits are @chip:circuit-pure zero-branch', () => {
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
  assert.deepEqual(netlist.spec_warnings, []);

  for (const relPath of Z3F_TARGETS) {
    assert.ok(
      netlist.circuit_pure_files.includes(relPath),
      `${relPath} must be registered as @chip:circuit-pure`,
    );
    const count = netlist.circuits.filter((c) => c.file === relPath).length;
    assert.equal(count, 1, `expected 1 compiled circuit in ${relPath}, got ${count}`);
  }
});
