import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 39: skill telemetry tool routing is table-driven", () => {
  const tables = readFileSync(path.join(repoRoot, "crates/ha-operators/src/subjects/s5_tool_sandbox/tool_action_tables.rs"), "utf8");
  assert.match(tables, /@table:protocols object=SkillTelemetryTool module=tool-action/);
  assert.match(tables, /SKILL_TELEMETRY_TOOL_TABLE/);
  assert.match(tables, /extract_skill_telemetry_slugs/);

  const hot = readFileSync(path.join(repoRoot, "crates/ha-runtime/src/hot_override.rs"), "utf8");
  assert.match(hot, /extract_skill_telemetry_slugs\(&call\.name, &call\.arguments\)/);
  assert.doesNotMatch(hot, /match call\.name\.as_str\(\)/);
});
