import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 21: telemetry role class mapping is table-driven", () => {
  const telemetry = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/subjects/s5_turn_context_plan/context_op/telemetry.rs"),
    "utf8",
  );
  assert.match(telemetry, /@table:decisions object=TelemetryRoleClassRule/);
  assert.match(telemetry, /TELEMETRY_ROLE_CLASS_TABLE/);
  assert.match(telemetry, /pub fn telemetry_role_class_from_role\(/);
  assert.doesNotMatch(telemetry, /ConsoleAgentRole::Implicit => Self::Implicit/);
  assert.doesNotMatch(telemetry, /ConsoleAgentRole::TechMaster =>/);
});

test("batch 21: hot override kind metadata and parse aliases are table-driven", () => {
  const policies = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/runtime_policy_tables.rs"),
    "utf8",
  );
  assert.match(policies, /@table:decisions object=HotOverrideKindRule/);
  assert.match(policies, /HOT_OVERRIDE_KIND_TABLE/);
  assert.match(policies, /pub fn hot_override_kind_wire\(/);
  assert.match(policies, /pub fn hot_override_kind_dir_name\(/);
  assert.match(policies, /pub fn parse_hot_override_kind\(/);

  const fsm = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/fsm/hot_override_fsm_op.rs"),
    "utf8",
  );
  assert.match(fsm, /hot_override_kind_wire\(self\)/);
  assert.match(fsm, /hot_override_kind_dir_name\(self\)/);
  assert.match(fsm, /parse_hot_override_kind\(raw\)/);
  assert.doesNotMatch(fsm, /Self::Skill => "skill"/);
  assert.doesNotMatch(fsm, /"skill" \| "skills" => Some\(Self::Skill\)/);
});

test("batch 21: strict table audit remains at zero errors/warnings", () => {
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