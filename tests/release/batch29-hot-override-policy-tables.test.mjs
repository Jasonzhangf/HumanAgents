import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 29: hot override kind policy table owns validation, artifact format, and builtin diff source", () => {
  const policies = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/runtime_policy_tables.rs"),
    "utf8",
  );
  assert.match(policies, /@table:decisions object=HotOverrideKindRule/);
  assert.match(policies, /requires_content/);
  assert.match(policies, /requires_manifest/);
  assert.match(policies, /artifact_format/);
  assert.match(policies, /builtin_diff_source/);
  assert.match(policies, /pub fn hot_override_kind_requires_content\(/);
  assert.match(policies, /pub fn hot_override_kind_requires_manifest\(/);
  assert.match(policies, /pub fn hot_override_kind_artifact_format\(/);
  assert.match(policies, /pub fn hot_override_kind_builtin_diff_source\(/);

  const runtime = readFileSync(path.join(repoRoot, "crates/ha-runtime/src/hot_override.rs"), "utf8");
  assert.match(runtime, /hot_override_kind_requires_content\(input\.kind\)/);
  assert.match(runtime, /hot_override_kind_requires_manifest\(input\.kind\)/);
  assert.match(runtime, /hot_override_kind_artifact_format\(input\.kind\)/);
  assert.match(runtime, /hot_override_kind_builtin_diff_source\(kind\)/);
  assert.doesNotMatch(runtime, /match input\.kind/);
  assert.doesNotMatch(runtime, /"overlay" => Some\(PromptOverrideMode::Overlay\)/);
});

test("batch 29: prompt override mode parsing is table-driven", () => {
  const policies = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/runtime_policy_tables.rs"),
    "utf8",
  );
  assert.match(policies, /@table:protocols object=PromptOverrideModeRule/);
  assert.match(policies, /PROMPT_OVERRIDE_MODE_TABLE/);
  assert.match(policies, /pub fn parse_prompt_override_mode\(/);

  const fsm = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/fsm/hot_override_fsm_op.rs"),
    "utf8",
  );
  assert.match(fsm, /pub fn parse\(raw: &str\) -> Option<Self>/);
});

test("batch 29: strict table audit remains at zero errors/warnings", () => {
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
