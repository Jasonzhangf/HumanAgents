import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');

const SOURCE_ASSERTIONS = [
  ['crates/ha-config/src/cli_flag_table.rs', 'pub fn read_flag(', true],
  ['crates/ha-config/src/cli_flag_table.rs', 'pub fn read_multi_flag(', true],
  ['crates/ha-config/src/cli_flag_table.rs', 'pub fn has_flag(', true],
  ['crates/ha-config/src/cli_flag_table.rs', 'pub fn read_project_flag(', true],
  ['crates/ha-server/src/cli_client.rs', 'fn read_flag(', false],
  ['crates/ha-server/src/cli_client.rs', 'fn read_multi_flag(', false],
  ['crates/ha-server/src/cli_client.rs', 'fn has_flag(', false],
  ['crates/ha-server/src/cli_client.rs', 'fn read_project_flag(', false],
  ['crates/ha-operators/src/subjects/s5_turn_settlement/stream_fold_op.rs', 'pub fn should_use_agent_agy_session_scope(', false],
  ['crates/ha-operators/src/pi_cli_op.rs', 'pub fn should_use_agent_pi_session_scope(', false],
  ['crates/ha-operators/src/cli_backend_op.rs', 'pub fn should_use_agent_cli_session_scope(', true],
  ['crates/ha-runtime/src/agy_backend/cli_args.rs', 'should_use_agent_agy_session_scope', false],
  ['crates/ha-runtime/src/agy_backend/cli_args.rs', 'should_use_agent_cli_session_scope(', true],
  ['crates/ha-runtime/src/pi_backend/cli_args.rs', 'should_use_agent_pi_session_scope', false],
  ['crates/ha-runtime/src/pi_backend/cli_args.rs', 'should_use_agent_cli_session_scope(', true],
];

test('batch 4: netlist stays strict/registry/reuse/zero-branch clean and duplicate helpers are consolidated', () => {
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
    `chip-netlist strict audit failed (exit ${res.status}): ${res.stderr || res.stdout}`,
  );

  const netlist = JSON.parse(res.stdout);
  assert.deepEqual(netlist.topology_errors, []);
  assert.deepEqual(netlist.registry_errors, []);
  assert.deepEqual(netlist.reuse_errors, []);
  assert.deepEqual(netlist.zero_branch_errors, []);
  assert.equal(netlist.summary.empty_cold_circuits, 0);
  assert.equal(netlist.summary.single_chip_circuits, 0);

  for (const [relPath, needle, expected] of SOURCE_ASSERTIONS) {
    const source = fs.readFileSync(path.join(ROOT, relPath), 'utf8');
    assert.equal(
      source.includes(needle),
      expected,
      `${relPath} ${expected ? 'must retain' : 'still retains duplicate implementation'}: ${needle}`,
    );
  }
});
