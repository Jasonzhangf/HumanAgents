import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');

const Z3G_TARGETS = [
  'crates/ha-ui/src/micro_chips/action_bar_card.rs',
  'crates/ha-ui/src/micro_chips/batch_triage_list.rs',
  'crates/ha-ui/src/micro_chips/bento_grid_picker.rs',
  'crates/ha-ui/src/micro_chips/endpoint_account.rs',
  'crates/ha-ui/src/micro_chips/mcp_picker.rs',
  'crates/ha-ui/src/micro_chips/pill_tab_strip.rs',
  'crates/ha-ui/src/micro_chips/planar_group_list.rs',
  'crates/ha-ui/src/micro_chips/present_deliverable.rs',
  'crates/ha-ui/src/micro_chips/provider_model_picker.rs',
  'crates/ha-ui/src/micro_chips/section_fold.rs',
  'crates/ha-ui/src/micro_chips/status_semantic.rs',
  'crates/ha-ui/src/micro_chips/task_action_strip.rs',
  'crates/ha-ui/src/micro_chips/tool_trace_fold.rs',
];

test('Z3G: ha-ui micro_chips circuits are @chip:circuit-pure zero-branch', () => {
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

  for (const relPath of Z3G_TARGETS) {
    assert.ok(
      netlist.circuit_pure_files.includes(relPath),
      `${relPath} must be registered as @chip:circuit-pure`,
    );
    const count = netlist.circuits.filter((c) => c.file === relPath).length;
    assert.equal(count, 1, `expected 1 compiled circuit in ${relPath}, got ${count}`);
  }
});
