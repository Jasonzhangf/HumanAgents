import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 25: hot override artifact file names are table-driven", () => {
  const policy = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/runtime_policy_tables.rs"),
    "utf8",
  );
  assert.match(policy, /active_filename: "SKILL\.md"/);
  assert.match(policy, /active_filename: "prompt\.md"/);
  assert.match(policy, /active_filename: "manifest\.json"/);
  assert.match(policy, /pub fn hot_override_kind_active_filename\(/);

  const hotOverride = readFileSync(
    path.join(repoRoot, "crates/ha-runtime/src/hot_override.rs"),
    "utf8",
  );
  assert.match(hotOverride, /hot_override_kind_active_filename\(kind\)/);
  assert.doesNotMatch(
    hotOverride,
    /HotOverrideKind::Skill => fs::read_to_string\(asset_dir\.join\("SKILL\.md"\)\)\.ok\(\)/,
  );
  assert.doesNotMatch(
    hotOverride,
    /HotOverrideKind::Prompt => fs::read_to_string\(asset_dir\.join\("prompt\.md"\)\)\.ok\(\)/,
  );
  assert.doesNotMatch(
    hotOverride,
    /HotOverrideKind::Tool => fs::read_to_string\(asset_dir\.join\("manifest\.json"\)\)\.ok\(\)/,
  );
});

test("batch 25: hot override builtin source hint is table-driven", () => {
  const policy = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/runtime_policy_tables.rs"),
    "utf8",
  );
  assert.match(policy, /pub fn hot_override_builtin_source_hint\(/);
  assert.match(policy, /crates\/ha-config\/skills\/\{id\}\/SKILL\.md/);
  assert.match(policy, /crates\/ha-config\/prompts\/items\/role_\{id\}\.md/);

  const hotOverride = readFileSync(
    path.join(repoRoot, "crates/ha-runtime/src/hot_override.rs"),
    "utf8",
  );
  assert.match(hotOverride, /hot_override_builtin_source_hint\(kind, id\)/);
  assert.doesNotMatch(
    hotOverride,
    /HotOverrideKind::Skill => format!\("crates\/ha-config\/skills\/\{id\}\/SKILL\.md"\)/,
  );
});

test("batch 25: strict table audit remains at zero errors/warnings", () => {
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