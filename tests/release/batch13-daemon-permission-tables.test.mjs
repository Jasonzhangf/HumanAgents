import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 13: daemon permission catalog and activation are consumed from shared operator tables", () => {
  const serviceInstall = readFileSync(
    path.join(repoRoot, "crates/ha-server/src/daemon/service_install.rs"),
    "utf8",
  );
  assert.match(serviceInstall, /ha_operators::daemon_permission_op/);
  assert.match(serviceInstall, /plan_daemon_permissions\(/);
  assert.match(serviceInstall, /resolve_daemon_permission_activation\(/);
  assert.doesNotMatch(serviceInstall, /id:\s*"full_disk_access"\.into\(\)/);
  assert.doesNotMatch(serviceInstall, /match id\s*\{/);
  const op = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/daemon_permission_op.rs"),
    "utf8",
  );
  assert.match(op, /@table:decisions object=DaemonPermission/);
  assert.match(op, /@table:decisions object=DaemonPermissionActivation/);
});

test("batch 13: strict table audit remains at zero errors/warnings", () => {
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