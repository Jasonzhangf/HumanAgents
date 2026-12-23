import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 35: zterm and hot override actions route through tables", () => {
  const tables = readFileSync(path.join(repoRoot, "crates/ha-operators/src/subjects/s5_tool_sandbox/tool_action_tables.rs"), "utf8");
  assert.match(tables, /@table:protocols object=ZtermFileHubAction module=tool-action/);
  assert.match(tables, /@table:protocols object=ZtermSyncAction module=tool-action/);
  assert.match(tables, /@table:protocols object=HotOverrideTelemetryAction module=tool-action/);
  assert.match(tables, /@table:protocols object=HotOverrideManageAction module=tool-action/);
  assert.match(tables, /ZTERM_FILE_HUB_ACTION_TABLE/);
  assert.match(tables, /ZTERM_SYNC_ACTION_TABLE/);
  assert.match(tables, /HOT_OVERRIDE_TELEMETRY_ACTION_TABLE/);
  assert.match(tables, /HOT_OVERRIDE_MANAGE_ACTION_TABLE/);

  const zterm = readFileSync(path.join(repoRoot, "crates/ha-runtime/src/zterm_bridge.rs"), "utf8");
  assert.match(zterm, /resolve_zterm_file_hub_action\(/);
  assert.match(zterm, /resolve_zterm_sync_action\(/);
  assert.doesNotMatch(zterm, /match action\.trim\(\)\.to_ascii_lowercase\(\)\.as_str\(\)/);

  const hot = readFileSync(path.join(repoRoot, "crates/ha-runtime/src/hot_override.rs"), "utf8");
  assert.match(hot, /resolve_hot_override_telemetry_action\(/);
  assert.match(hot, /resolve_hot_override_manage_action\(/);
  assert.doesNotMatch(hot, /match action \{\s*"summary"/);
  assert.doesNotMatch(hot, /match action \{\s*"list" => Ok\(self\.hot_override_status_json\(\)\)/);
});
