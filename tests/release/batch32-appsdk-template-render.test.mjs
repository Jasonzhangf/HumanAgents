import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const APPSDK_REV = "5fbcede8f4499fc5942e17e3045a2f1a61b88032";

test("batch 32: HumanAgent consumes AppSDK v0.1.0041 render_template", () => {
  const cargo = readFileSync(path.join(repoRoot, "Cargo.toml"), "utf8");
  assert.match(cargo, new RegExp(`rev = "${APPSDK_REV}"`));
  const lock = readFileSync(path.join(repoRoot, "Cargo.lock"), "utf8");
  assert.match(lock, new RegExp(`#${APPSDK_REV}`));
  assert.doesNotMatch(cargo, /4985ac6c2c6f74d959a81a63914fefacba28cf42/);
});

test("batch 32: template expansion call sites use shared render_template", () => {
  const policies = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/runtime_policy_tables.rs"),
    "utf8",
  );
  assert.match(policies, /parse_gate::render_template/);
  assert.doesNotMatch(policies, /fn expand_template_placeholders/);
  assert.doesNotMatch(policies, /\.replace\("\{id\}"/);
  assert.doesNotMatch(policies, /\.replace\("\{device\}"/);
  const taskFsm = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/fsm/task_fsm_op.rs"),
    "utf8",
  );
  assert.match(taskFsm, /parse_gate::render_template/);
  assert.doesNotMatch(taskFsm, /\.replace\("\{task_id\}"/);
  const server = readFileSync(
    path.join(repoRoot, "crates/ha-server/src/daemon/service_install.rs"),
    "utf8",
  );
  assert.match(server, /parse_gate::render_template/);
  assert.doesNotMatch(server, /\.replace\("\{target\}"/);
});

test("batch 32: strict table audit remains at zero errors/warnings", () => {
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
