import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 14: swarm role labels and patrol schedule alias are table-driven", () => {
  const policies = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/runtime_policy_tables.rs"),
    "utf8",
  );
  assert.match(policies, /@table:decisions object=SwarmRoleDisplayLabel/);
  assert.match(policies, /@table:decisions object=PatrolScheduleKindAlias/);
  assert.match(policies, /pub fn resolve_swarm_role_display_label\(/);
  assert.match(policies, /pub fn parse_patrol_schedule_kind\(/);

  const contextMemory = readFileSync(
    path.join(repoRoot, "crates/ha-runtime/src/dispatch/context_memory.rs"),
    "utf8",
  );
  assert.match(contextMemory, /resolve_swarm_role_display_label\(/);
  assert.doesNotMatch(
    contextMemory.slice(
      contextMemory.indexOf("fn classify_swarm_role_label"),
      contextMemory.indexOf("fn classify_swarm_role_label") + 1400,
    ),
    /match snap\.subagent_role|match ConsoleAgentRole/,
  );

  const patrolJobs = readFileSync(
    path.join(repoRoot, "crates/ha-runtime/src/patrol_jobs.rs"),
    "utf8",
  );
  assert.match(patrolJobs, /parse_patrol_schedule_kind\(/);
  assert.doesNotMatch(patrolJobs, /match kind_raw\.as_str\(\)/);
});

test("batch 14: UI delegated feed role check consumes identity parse table", () => {
  const feed = readFileSync(
    path.join(repoRoot, "docs/ui/components/live-delegated-feed.js"),
    "utf8",
  );
  assert.match(feed, /parseAgentKeyIdentity\(/);
  assert.doesNotMatch(feed, /\.endsWith\(['"]:tech_master['"]\)/);
});

test("batch 14: strict table audit remains at zero errors/warnings", () => {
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