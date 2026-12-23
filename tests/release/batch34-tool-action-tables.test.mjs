import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 34: timer and file deliver actions route through tables", () => {
  const tables = readFileSync(path.join(repoRoot, "crates/ha-operators/src/subjects/s5_tool_sandbox/tool_action_tables.rs"), "utf8");
  assert.match(tables, /@table:protocols object=TimerScheduleAction module=tool-action/);
  assert.match(tables, /@table:protocols object=FileDeliverAction module=tool-action/);
  assert.match(tables, /TIMER_SCHEDULE_ACTION_TABLE/);
  assert.match(tables, /FILE_DELIVER_ACTION_TABLE/);
  assert.match(tables, /RECURRING_SCHEDULE_KIND_TABLE/);

  const timer = readFileSync(path.join(repoRoot, "crates/ha-runtime/src/dispatch/patrol_timer.rs"), "utf8");
  assert.match(timer, /resolve_timer_schedule_action\(/);
  assert.match(timer, /is_recurring_schedule_kind\(/);
  assert.doesNotMatch(timer, /match action\.as_str\(\)/);

  const edge = readFileSync(path.join(repoRoot, "crates/ha-runtime/src/dispatch/edge_tools.rs"), "utf8");
  assert.match(edge, /resolve_file_deliver_action\(/);
  assert.doesNotMatch(edge, /match action\.as_str\(\)\s*\{\s*"list"/);
});
