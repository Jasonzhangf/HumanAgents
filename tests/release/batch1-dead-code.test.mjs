import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');

const SOURCE_ASSERTIONS = [
  ['crates/ha-operators/src/wasm_chips/sse_decode.rs', 'pub fn incomplete(', false],
  ['crates/ha-runtime/src/patrol_timer_runtime/watchdog/stall_detect.rs', 'pub fn detect_zombie_lifecycle_tasks(', false],
  ['crates/ha-types/src/ontology/s5_turn_verification.rs', 'fn non_empty(', false],
  ['crates/ha-types/src/ontology/s6_escalation_intake.rs', 'fn non_empty(', false],
  ['crates/ha-server/src/daemon/ota_upgrade.rs', 'fn copy_dir_recursive(', false],
  ['crates/ha-runtime/src/hot_override.rs', 'fn copy_dir_files(', false],
  ['docs/ui/operators/agent-identity.js', 'isAgentIdentityHydrated', false],
  ['docs/ui/operators/agent-identity.js', 'getAgentRoleIdentityMap', false],
  ['docs/ui/operators/agent-identity.js', 'isControlPlaneRole', false],
  ['docs/ui/operators/agent-identity.js', 'isGlobalBgSingletonRole', false],
  ['docs/ui/operators/agent-identity.js', 'isReviewerRole', false],
  ['docs/ui/operators/op-table.js', 'formatLocaleDateTime', false],
  ['docs/ui/operators/panel-lifecycle.js', 'createPanelCurrentGuard', false],
  ['docs/ui/views/stats-view.js', 'function fmtPct(', false],
  ['docs/ui/operators/session-stream-chips.js', 'function formatCompactTokenCount(', false],
  ['docs/ui/operators/session-stream-chips.js', 'formatCompactTokenCount', true],
  ['docs/ui/api/bridge.js', 'export function isLoopbackHost(', true],
  ['docs/ui/operators/remote-auth-guard.js', 'function isLoopbackHost(', false],
];

test('batch 1: netlist stays strict/registry/reuse/zero-branch clean and dead/duplicate code is removed', () => {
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
      `${relPath} ${expected ? 'must retain' : 'still retains removed symbol'}: ${needle}`,
    );
  }
});