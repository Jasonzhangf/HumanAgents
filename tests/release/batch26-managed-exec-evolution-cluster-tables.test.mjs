import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 26: managed exec status and kind labels are table-driven", () => {
  const common = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/runtime_policy_tables.rs"),
    "utf8",
  );
  assert.match(common, /@table:decisions object=ManagedExecStatusLabelRule/);
  assert.match(common, /@table:decisions object=ManagedExecKindLabelRule/);
  assert.match(common, /pub fn managed_exec_status_zh\(/);
  assert.match(common, /pub fn managed_exec_kind_label\(/);

  const managedExec = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/fsm/managed_exec_fsm_op.rs"),
    "utf8",
  );
  assert.match(managedExec, /pub use crate::runtime_policy_tables::\{managed_exec_kind_label, managed_exec_status_zh\};/);
  assert.doesNotMatch(managedExec, /ManagedExecStatus::Running => "运行中"/);
  assert.doesNotMatch(managedExec, /ManagedExecKind::LocalShell => "local_shell"\.to_string\(\)/);
});

test("batch 26: tech master evolution status labels are table-driven", () => {
  const common = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/runtime_policy_tables.rs"),
    "utf8",
  );
  assert.match(common, /@table:decisions object=EvolutionStatusLabelRule/);
  assert.match(common, /pub fn evolution_status_label\(/);

  const evolution = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/fsm/tech_master_evolution_fsm_op.rs"),
    "utf8",
  );
  assert.match(evolution, /pub use crate::runtime_policy_tables::evolution_status_label;/);
  assert.match(evolution, /evolution_status_label\(status\)/);
  assert.match(evolution, /evolution_status_label\(state\.status\)/);
  assert.doesNotMatch(evolution, /EvolutionStatus::Base => "base"/);
  assert.doesNotMatch(evolution, /EvolutionStatus::RolledBack => "rolled_back"/);
});

test("batch 26: cluster role conversions reuse runtime policy table", () => {
  const cluster = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/cluster_op.rs"),
    "utf8",
  );
  assert.match(cluster, /cluster_node_role_to_fsm\(role\)/);
  assert.match(cluster, /cluster_node_role_from_fsm\(role\)/);
  assert.doesNotMatch(
    cluster,
    /ClusterNodeRole::ActiveCeo => crate::fsm::ClusterRoleState::ActiveCeo/,
  );
  assert.doesNotMatch(
    cluster,
    /crate::fsm::ClusterRoleState::ActiveCeo => ClusterNodeRole::ActiveCeo/,
  );
});

test("batch 26: strict table audit remains at zero errors/warnings", () => {
  const tableTool =
    process.env.TABLE_TOOL ||
    path.join(process.env.HOME || "", ".agents/skills/table-driven-architecture/scripts/table_tool.py");
  const res = spawnSync(
    "python3",
    [tableTool, "audit", "--root", ".", "--live", "--check-code", "--strict"],
    { cwd: repoRoot, encoding: "utf8", timeout: 120_000, maxBuffer: 64 * 1024 * 1024 },
  );
  const output = `${res.stdout}\n${res.stderr}`;
  assert.equal(res.status, 0, output);
  assert.match(output, /Audit result: 0 errors, 0 warnings/, output);
});