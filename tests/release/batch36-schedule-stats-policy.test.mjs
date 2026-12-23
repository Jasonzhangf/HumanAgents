import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 36: schedule kind and stats range policies are table-driven", () => {
  const patrol = readFileSync(path.join(repoRoot, "crates/ha-operators/src/patrol_op.rs"), "utf8");
  assert.match(patrol, /@table:protocols object=PatrolScheduleKindPolicy module=patrol_op/);
  assert.match(patrol, /PATROL_SCHEDULE_KIND_POLICY_TABLE/);
  assert.match(patrol, /pub fn lookup_patrol_schedule_policy\(/);
  assert.doesNotMatch(patrol, /match schedule\.kind/);

  const stats = readFileSync(path.join(repoRoot, "crates/ha-operators/src/subjects/s7_telemetry/stats_op.rs"), "utf8");
  assert.match(stats, /@table:protocols object=StatsTimeRangeKindPolicy module=stats/);
  assert.match(stats, /STATS_TIME_RANGE_KIND_POLICY_TABLE/);
  assert.match(stats, /pub fn lookup_stats_time_range_policy\(/);
  assert.doesNotMatch(stats, /match spec\.kind/);
});
