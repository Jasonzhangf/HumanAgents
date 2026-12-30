import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
// Deliberately bypass installed binaries and CHIP_NETLIST_BIN overrides.
const SCANNER = path.join(ROOT, 'scripts', 'tools', 'chip-netlist.py');
const TEMP_ROOT = '/Volumes/extension/tmp/humanagent';
const STRICT_FLAGS = ['--strict', '--require-registry', '--enforce-reuse', '--enforce-zero-branch'];
const ERROR_FIELDS = ['topology_errors', 'registry_errors', 'reuse_errors', 'zero_branch_errors'];

// Current ha-types ChipChainSpec/ChipStepSpec and subjects/s5_tool_sandbox/chip.rs
// constructor shape. Two circuits keep every registered L0 function at fan-in 2.
// Function IDs deliberately differ from spec chip IDs: liveness must use step_fn.
function fixture(arity, mutation = {}) {
  const steps = Array.from({ length: arity }, (_, i) => ({
    id: `Stage${arity}_${i + 1}`,
    fn: `step_${arity}_${i + 1}`,
    input: i === 0 ? 'request' : `wire_${i}`,
    output: i === arity - 1 ? 'response' : `wire_${i + 1}`,
  }));
  const circuits = ['Primary', 'Replica'].map((suffix) => `Chain${arity}${suffix}`);
  const spec = circuits.map((id, index) => `
const SPEC_${index}: ChipChainSpec<${arity}> = ChipChainSpec::new(
    "${id}", "request", "response", [
${steps.map((step, i) => `        ChipStepSpec::new("${step.id}", "${mutation.brokenWire && i === 1 ? 'unproduced' : step.input}", "${step.output}", Effect::Pure),`).join('\n')}
    ],
);
`).join('\n');
  const constructors = circuits.map((id, index) => `
fn circuit_${index}() -> impl CompositeChip<ColdPolicy, u32, u32> {
    Chain${arity}::new(
        &SPEC_${index},
${steps.map((step) => `        ${step.fn},`).join('\n')}
    )
}
`).join('\n');
  const registryRows = [
    ...circuits.map((id) => `    ("${id}", "L2", "ColdPolicy", "request", "response", "Pure", "fixture", ""),`),
    ...steps.map((step) => `    ("${step.fn}", "L0", "${mutation.emptyCold ? '()' : 'ColdPolicy'}", "${step.input}", "${step.output}", "Pure", "fixture", ""),`),
  ].join('\n');
  return `// @chip:circuit-pure
use ha_types::chip_chain::{Chain${arity}, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::{CompositeChip, Effect};

struct ColdPolicy { increment: u32 }

// @table:objects
const OBJECTS: &[(&str, &str, &str, &str, &str, &str)] = &[
    ("ChainRequest", "id", "request", "response", "fixture", "no"),
];

${mutation.missingRegistry ? '// registry annotation removed' : '// @table:chips'}
const CHIPS: &[(&str, &str, &str, &str, &str, &str, &str, &str)] = &[
${registryRows}
];

${steps.map((step, i) => `fn ${step.fn}(cold: &ColdPolicy, value: u32) -> Result<u32, String> {
    ${mutation.branch && i === 0 ? 'if value == 0 { return Ok(cold.increment); }\n    ' : ''}Ok(value + cold.increment)
}`).join('\n\n')}
${spec}
${mutation.removeUse ? '' : constructors}
`;
}

function withFixture(t, source) {
  fs.mkdirSync(TEMP_ROOT, { recursive: true });
  const root = fs.mkdtempSync(path.join(TEMP_ROOT, 'chip-netlist-chain-'));
  t.after(() => fs.rmSync(root, { recursive: true }));
  fs.mkdirSync(path.join(root, 'src'));
  fs.writeFileSync(path.join(root, 'src', 'chip.rs'), source);
  return root;
}

function scan(root, flags = STRICT_FLAGS) {
  const args = [SCANNER, 'build', '--root', root, ...flags];
  const result = spawnSync('python3', args, {
    cwd: ROOT,
    encoding: 'utf8',
    maxBuffer: 8 * 1024 * 1024,
  });
  assert.ifError(result.error);
  assert.equal(result.signal, null, result.stderr);
  assert.notEqual(result.stdout.trim(), '', `python3 ${args.join(' ')}\n${result.stderr}`);
  const netlist = JSON.parse(result.stdout);
  const command = `python3 ${args.join(' ')}`;
  console.info(`${command}\nexit=${result.status}; ${ERROR_FIELDS.map((field) =>
    `${field}=${netlist[field].map((error) => error.kind).join(',') || 'none'}`).join('; ')}`);
  return { status: result.status, netlist, command };
}

function assertClean(result) {
  assert.equal(result.status, 0, `${result.command}\n${JSON.stringify(result.netlist, null, 2)}`);
  ERROR_FIELDS.forEach((field) => assert.deepEqual(result.netlist[field], [], field));
}

function errorKinds(result, field) {
  return result.netlist[field].map((error) => error.kind);
}

[2, 3, 4].forEach((arity) => {
  test(`Chain${arity}: canonical strict scanner emits live circuits, topology and actual step_fn`, (t) => {
    const result = scan(withFixture(t, fixture(arity)));
    assertClean(result);
    const { netlist } = result;
    assert.deepEqual(netlist.circuits.map((circuit) => circuit.id).sort(), [
      `Chain${arity}Primary`, `Chain${arity}Replica`,
    ]);
    netlist.circuits.forEach((circuit, index) => {
      assert.equal(circuit.file, 'src/chip.rs');
      assert.equal(circuit.language, 'rust');
      assert.equal(circuit.fn, `circuit_${index}`);
      assert.equal(circuit.cold_input, 'ColdPolicy');
      assert.equal(circuit.entry_port, 'request');
      assert.equal(circuit.exit_port, 'response');
      assert.deepEqual(circuit.chips, Array.from({ length: arity }, (_, i) => ({
        id: `Stage${arity}_${i + 1}`,
        in_port: i === 0 ? 'request' : `wire_${i}`,
        out_port: i === arity - 1 ? 'response' : `wire_${i + 1}`,
        effect: 'Pure',
        step_fn: `step_${arity}_${i + 1}`,
      })));
      assert.deepEqual(circuit.topo_order, circuit.chips.map((chip) => chip.id));
      assert.equal(circuit.wires.length, arity + 1);
    });
    assert.deepEqual(netlist.chip_registry.map((row) => row.chip_id).sort(), [
      `Chain${arity}Primary`, `Chain${arity}Replica`,
      ...Array.from({ length: arity }, (_, i) => `step_${arity}_${i + 1}`),
    ].sort());
    assert.equal(netlist.reuse_metrics.registered_chips, arity + 2);
    Array.from({ length: arity }, (_, i) => `step_${arity}_${i + 1}`).forEach((id) => {
      assert.deepEqual(netlist.reuse_metrics.l0_reuse_fanin[id], [
        `Chain${arity}Primary`, `Chain${arity}Replica`,
      ]);
    });
  });

  test(`Chain${arity}: removing actual Chain use leaves specs but rejects DEAD_REGISTERED_CHIP`, (t) => {
    const root = withFixture(t, fixture(arity, { removeUse: true }));
    const result = scan(root);
    assert.equal(result.status, 2, result.command);
    assert.deepEqual(result.netlist.circuits, []);
    assert.deepEqual(result.netlist.registry_errors.map(({ kind, chip_id }) => ({ kind, chip_id }))
      .sort((a, b) => a.chip_id.localeCompare(b.chip_id)), [
      `Chain${arity}Primary`, `Chain${arity}Replica`,
      ...Array.from({ length: arity }, (_, i) => `step_${arity}_${i + 1}`),
    ].map((chip_id) => ({ kind: 'DEAD_REGISTERED_CHIP', chip_id }))
      .sort((a, b) => a.chip_id.localeCompare(b.chip_id)));
  });

  test(`Chain${arity}: missing @table:chips is MISSING_CHIP_REGISTRY, require-registry is active`, (t) => {
    const root = withFixture(t, fixture(arity, { missingRegistry: true }));
    const result = scan(root);
    assert.equal(result.status, 2, result.command);
    assert.deepEqual(errorKinds(result, 'registry_errors'), ['MISSING_CHIP_REGISTRY']);
    assert.equal(result.netlist.circuits.length, 2);
    assert.deepEqual(result.netlist.chip_registry, []);
    assertClean(scan(root, STRICT_FLAGS.filter((flag) => flag !== '--require-registry')));
  });

  const enforcementCases = [
    { mutation: { brokenWire: true }, flag: '--strict', field: 'topology_errors', kind: 'BROKEN_INPUT_WIRE' },
    { mutation: { emptyCold: true }, flag: '--enforce-reuse', field: 'reuse_errors', kind: 'L0_EMPTY_COLD_POLICY' },
    { mutation: { branch: true }, flag: '--enforce-zero-branch', field: 'zero_branch_errors', kind: 'HANDWRITTEN_BRANCH_IN_CHIP' },
  ];
  enforcementCases.forEach(({ mutation, flag, field, kind }) => {
    test(`Chain${arity}: ${flag} rejects ${kind} rather than acting as a no-op`, (t) => {
      const root = withFixture(t, fixture(arity, mutation));
      // --strict also enforces zero-branch; remove it in the relaxed control
      // so this pair proves --enforce-zero-branch independently.
      const flags = flag === '--enforce-zero-branch'
        ? STRICT_FLAGS.filter((entry) => entry !== '--strict')
        : STRICT_FLAGS;
      const result = scan(root, flags);
      assert.equal(result.status, 2, result.command);
      assert.ok(errorKinds(result, field).includes(kind), `${field}: ${JSON.stringify(result.netlist[field])}`);
      ERROR_FIELDS.filter((entry) => entry !== field).forEach((entry) => {
        assert.deepEqual(result.netlist[entry], [], entry);
      });
      const relaxed = scan(root, flags.filter((entry) => entry !== flag));
      assert.equal(relaxed.status, 0, relaxed.command);
      assert.deepEqual(relaxed.netlist[field], result.netlist[field]);
    });
  });
});
