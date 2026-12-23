import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 18: cluster node role fsm conversion and ticket report aliases are table-driven", () => {
  const policies = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/runtime_policy_tables.rs"),
    "utf8",
  );
  assert.match(policies, /pub fn cluster_node_role_to_fsm\(/);
  assert.match(policies, /pub fn cluster_node_role_from_fsm\(/);
  assert.match(policies, /@table:decisions object=ClusterTicketReportStatus/);
  assert.match(policies, /pub fn parse_cluster_ticket_report_op\(/);

  const cluster = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/cluster_op.rs"),
    "utf8",
  );
  assert.match(cluster, /cluster_node_role_to_fsm\(/);
  assert.match(cluster, /cluster_node_role_from_fsm\(/);
  assert.match(cluster, /parse_cluster_ticket_report_op\(/);
  assert.doesNotMatch(cluster, /match state\.role/);
  assert.doesNotMatch(cluster, /match decision\.next_role/);
  assert.doesNotMatch(cluster, /"completed" => crate::fsm::CrossMachineTicketOp::Complete/);
});

test("batch 18: bug severity normalization and rank are table-driven", () => {
  const bug = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/bug_op.rs"),
    "utf8",
  );
  assert.match(bug, /@table:decisions object=BugSeverity/);
  assert.match(bug, /BUG_SEVERITY_TABLE/);
  assert.doesNotMatch(bug, /\[P0\], "p0"/);
  assert.doesNotMatch(bug, /"p0" => 0/);
});

test("batch 18: strict table audit remains at zero errors/warnings", () => {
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