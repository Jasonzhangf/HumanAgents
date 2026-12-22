import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 16: runtime cluster node role parse/wire is table-driven", () => {
  const policies = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/runtime_policy_tables.rs"),
    "utf8",
  );
  assert.match(policies, /@table:decisions object=ClusterNodeRole/);
  assert.match(policies, /pub fn parse_cluster_node_role\(/);
  assert.match(policies, /pub fn cluster_node_role_wire\(/);

  const lease = readFileSync(
    path.join(repoRoot, "crates/ha-runtime/src/cluster/lease.rs"),
    "utf8",
  );
  assert.match(lease, /parse_cluster_node_role\(/);
  assert.match(lease, /cluster_node_role_wire\(/);
  assert.doesNotMatch(lease, /match v\.get\("role"\)/);
  assert.doesNotMatch(lease, /match snap\.role/);
});

test("batch 16: UI cluster tab consumes role and connection route label tables", async () => {
  const uiRoute = await import("../../docs/ui/operators/ui-route-table.js");
  assert.ok(Array.isArray(uiRoute.CONNECTION_ROUTE_KIND_LABEL_TABLE));
  assert.equal(typeof uiRoute.formatConnectionRouteLabel, "function");
  assert.equal(uiRoute.formatConnectionRouteLabel("lan"), "LAN");
  assert.equal(uiRoute.formatConnectionRouteLabel("tailscale"), "Tailscale");
  assert.equal(uiRoute.formatConnectionRouteLabel("udp_punch"), "UDP 打洞");
  assert.equal(uiRoute.formatConnectionRouteLabel("relay"), "Relay");
  assert.equal(uiRoute.formatConnectionRouteLabel("unknown"), "未探测");

  const uiSource = readFileSync(
    path.join(repoRoot, "docs/ui/operators/ui-route-table.js"),
    "utf8",
  );
  assert.match(uiSource, /@table:ui object=UiConnectionRouteKind/);

  const clusterTab = readFileSync(
    path.join(repoRoot, "docs/ui/components/settings/cluster-tab.js"),
    "utf8",
  );
  assert.match(clusterTab, /resolveClusterRoleLabel\(/);
  assert.match(clusterTab, /CONNECTION_ROUTE_KIND_LABEL_TABLE/);
  assert.match(clusterTab, /formatConnectionRouteLabel\(/);
  assert.doesNotMatch(clusterTab, /switch \(kind\)/);
  assert.doesNotMatch(clusterTab, /role === 'local_president'/);
});

test("batch 16: strict table audit remains at zero errors/warnings", () => {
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