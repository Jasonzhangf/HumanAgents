import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 17: dependency requirement aliases are table-driven", () => {
  const models = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/subjects/s4_execution/dag_sched_op/dependency_models.rs"),
    "utf8",
  );
  assert.match(models, /@table:decisions object=DependencyRequirementAlias/);
  assert.match(models, /pub fn parse_dependency_requirement\(/);

  const mutate = readFileSync(
    path.join(repoRoot, "crates/ha-runtime/src/dispatch/task/mutate.rs"),
    "utf8",
  );
  assert.match(mutate, /parse_dependency_requirement\(/);
  assert.doesNotMatch(mutate, /"legacysuccess" \| "legacy_success"/);
});

test("batch 17: QQ target scope and patrol weekday labels are table-driven", () => {
  const qq = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/qqbot_op.rs"),
    "utf8",
  );
  assert.match(qq, /@table:decisions object=QqTargetScope/);
  assert.match(qq, /pub fn normalize_qq_target_scope\(/);

  const qqRuntime = readFileSync(
    path.join(repoRoot, "crates/ha-plugins/src/qqbot.rs"),
    "utf8",
  );
  assert.match(qqRuntime, /normalize_qq_target_scope\(/);
  assert.doesNotMatch(qqRuntime, /Some\("group"\) => "group"/);

  const patrol = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/patrol_op.rs"),
    "utf8",
  );
  assert.match(patrol, /@table:decisions object=PatrolWeekdayLabel/);
  assert.match(patrol, /pub fn patrol_weekday_label\(/);
  assert.doesNotMatch(patrol, /1 => Some\("一"\)/);
});

test("batch 17: strict table audit remains at zero errors/warnings", () => {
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