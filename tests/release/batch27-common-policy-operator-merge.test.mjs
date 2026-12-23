import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 27: common policy operator owns managed exec and evolution label tables", () => {
  const common = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/runtime_policy_tables.rs"),
    "utf8",
  );
  assert.match(common, /@table:decisions object=ManagedExecStatusLabelRule/);
  assert.match(common, /@table:decisions object=ManagedExecKindLabelRule/);
  assert.match(common, /@table:decisions object=EvolutionStatusLabelRule/);
  assert.match(common, /pub fn managed_exec_status_zh\(/);
  assert.match(common, /pub fn managed_exec_kind_label\(/);
  assert.match(common, /pub fn evolution_status_label\(/);
});

test("batch 27: internal FSM modules reuse common operator instead of duplicate tables", () => {
  const managedExec = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/fsm/managed_exec_fsm_op.rs"),
    "utf8",
  );
  assert.doesNotMatch(managedExec, /const MANAGED_EXEC_STATUS_LABEL_TABLE/);
  assert.doesNotMatch(managedExec, /const MANAGED_EXEC_KIND_LABEL_TABLE/);
  assert.match(managedExec, /pub use crate::runtime_policy_tables::\{/);
  assert.match(managedExec, /managed_exec_status_zh/);
  assert.match(managedExec, /managed_exec_kind_label/);
  assert.match(managedExec, /managed_exec_kind_label\(job\.kind, job\.device\.as_deref\(\)\)/);

  const evolution = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/fsm/tech_master_evolution_fsm_op.rs"),
    "utf8",
  );
  assert.doesNotMatch(evolution, /const EVOLUTION_STATUS_LABEL_TABLE/);
  assert.match(evolution, /pub use crate::runtime_policy_tables::evolution_status_label;/);
  assert.match(evolution, /evolution_status_label\(status\)/);
  assert.match(evolution, /evolution_status_label\(state\.status\)/);
});

test("batch 27: strict table audit remains at zero errors/warnings", () => {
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