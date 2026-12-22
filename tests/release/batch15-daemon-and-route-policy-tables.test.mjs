import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 15: daemon auto-permission directories are table-driven", () => {
  const op = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/daemon_permission_op.rs"),
    "utf8",
  );
  assert.match(op, /@table:decisions object=DaemonAutoPermissionDir/);
  assert.match(op, /pub fn daemon_auto_permission_dirs\(/);

  const install = readFileSync(
    path.join(repoRoot, "crates/ha-server/src/daemon/service_install.rs"),
    "utf8",
  );
  assert.match(install, /daemon_auto_permission_dirs\(/);
  assert.doesNotMatch(install, /\[\s*"releases",\s*"logs",\s*"tasks",\s*"workspace",\s*"security"\s*\]/);
  assert.doesNotMatch(install, /if sub == "security"/);
});

test("batch 15: route selection mode and transport route kind mappings are table-driven", () => {
  const fsm = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/fsm/connection_route_fsm_op.rs"),
    "utf8",
  );
  assert.match(fsm, /@table:decisions object=TransportRouteKind/);
  assert.match(fsm, /@table:decisions object=RouteSelectionMode/);
  assert.match(fsm, /pub fn parse_loose/);

  const transport = readFileSync(
    path.join(repoRoot, "crates/ha-runtime/src/cluster/transport.rs"),
    "utf8",
  );
  assert.doesNotMatch(transport, /match m_norm\.as_str\(\)/);
  assert.doesNotMatch(transport, /"auto" => RouteSelectionMode::Auto/);
  assert.match(transport, /RouteSelectionMode::parse_loose/);
});

test("batch 15: strict table audit remains at zero errors/warnings", () => {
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