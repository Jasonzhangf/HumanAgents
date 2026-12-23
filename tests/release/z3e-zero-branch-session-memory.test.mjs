import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const TARGETS = [
  'crates/ha-operators/src/subjects/s11_projection/s11_session_live_projection.rs',
  'crates/ha-operators/src/subjects/s8_knowledge_design/s8_memory_approval_plan.rs',
];

test('Z3E: s11 session live projection and s8 memory approval are @chip:circuit-pure zero-branch circuits', () => {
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
  assert.equal(res.status, 0, `chip-netlist failed: ${res.stderr || res.stdout}`);
  const netlist = JSON.parse(res.stdout);
  assert.deepEqual(netlist.zero_branch_errors, []);
  for (const rel of TARGETS) {
    assert.ok(
      netlist.circuit_pure_files.includes(rel),
      `${rel} must be registered as @chip:circuit-pure`,
    );
    assert.ok(netlist.file_index[rel], `${rel} must remain indexed by chip-netlist`);
  }
});
