import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');

const EXPECTED_UI_V2_REGISTERED_CHIPS = [
  // L0 shared UI atomic primitives (fan-in >= 2 across L1/L2 UI circuits)
  'ui_l0_view_guard',
  'ui_l0_dom_projection',
  // L1 registered shared micro-chips (MC01..MC13)
  'UiV2StatusSemanticChip',
  'UiV2PlanarGroupListChip',
  'UiV2PillTabStripChip',
  'UiV2BentoGridPickerChip',
  'UiV2ToolTraceFoldChip',
  'UiV2PresentDeliverableChip',
  'UiV2TaskActionStripChip',
  'UiV2BatchTriageListChip',
  'UiV2ProviderModelPickerChip',
  'UiV2EndpointAccountChip',
  'UiV2McpPickerChip',
  'UiV2SectionFoldChip',
  'UiV2ActionBarCardChip',
  // L2 registered composite surface circuits (C1..C7)
  'UiV2AppShellCircuit',
  'UiV2SpaceIndexCircuit',
  'UiV2BorderlessStreamCircuit',
  'UiV2ComposerInjectCircuit',
  'UiV2CeoPulseCkptCircuit',
  'UiV2ProjectGlobalPanelsCircuit',
  'UiV2DualLayerSettingsCircuit',
];

function resolveChipNetlistBin() {
  const defaultBin = path.join(os.homedir(), '.local', 'bin', 'chip-netlist');
  const bundledBin = path.join(ROOT, 'scripts', 'tools', 'chip-netlist.py');
  return (
    process.env.CHIP_NETLIST_BIN ||
    (fs.existsSync(defaultBin) ? defaultBin : fs.existsSync(bundledBin) ? bundledBin : 'chip-netlist')
  );
}

test('chip-netlist strict/registry/reuse/zero-branch audit passes and registers all UI V2 chips and circuits', () => {
  const netlistBin = resolveChipNetlistBin();
  const res = spawnSync(
    netlistBin,
    ['build', '--root', ROOT, '--strict', '--require-registry', '--enforce-reuse', '--enforce-zero-branch'],
    { encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 },
  );
  assert.equal(
    res.status,
    0,
    `chip-netlist strict registry/reuse/zero-branch audit failed (exit ${res.status}): ${res.stderr || res.stdout}`,
  );

  const netlist = JSON.parse(res.stdout);
  assert.deepEqual(netlist.topology_errors, []);
  assert.deepEqual(netlist.registry_errors, []);
  assert.deepEqual(netlist.reuse_errors, []);
  assert.deepEqual(netlist.zero_branch_errors, []);

  const registeredIds = new Set(netlist.chip_registry.map((r) => r.chip_id));
  for (const id of EXPECTED_UI_V2_REGISTERED_CHIPS) {
    assert.equal(registeredIds.has(id), true, `missing registered UI V2 chip in @table:chips: ${id}`);
  }

  const haUiCircuits = netlist.circuits.filter((c) => c.file.startsWith('crates/ha-ui/'));
  assert.equal(haUiCircuits.length, 20, `expected 20 compiled L1+L2 circuits in crates/ha-ui, got ${haUiCircuits.length}`);
});
