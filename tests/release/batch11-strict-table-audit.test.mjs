import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const tableTool =
  process.env.TABLE_TOOL ||
  path.join(
    process.env.HOME || "",
    ".agents/skills/table-driven-architecture/scripts/table_tool.py",
  );

function run(cmd, args) {
  return spawnSync(cmd, args, {
    cwd: repoRoot,
    encoding: "utf8",
    timeout: 120_000,
    maxBuffer: 64 * 1024 * 1024,
    env: { ...process.env, CARGO_TARGET_DIR: "/Volumes/extension/tmp/humanagent/target" },
  });
}

test("batch 11: table audit strict has zero errors and zero repo warnings", () => {
  const res = run("python3", [
    tableTool,
    "audit",
    "--root",
    ".",
    "--live",
    "--check-code",
    "--strict",
  ]);
  const output = `${res.stdout}\n${res.stderr}`;
  assert.equal(res.status, 0, output);
  assert.match(output, /Audit result: 0 errors, 0 warnings/, output);
  assert.doesNotMatch(output, /\[ERROR\]/, output);
  assert.doesNotMatch(output, /\[WARN\]\s+UNDECLARED_OBJECT/, output);
  assert.doesNotMatch(output, /\[WARN\]\s+UNPROTECTED_ROUTE_OP/, output);
  assert.doesNotMatch(output, /\[WARN\]\s+WILD_STATE_BRANCH/, output);
});

test("batch 11: protocol metadata tables extract non-empty unique keys", () => {
  const res = run("python3", [tableTool, "extract", "--root", ".", "--json"]);
  assert.equal(res.status, 0, `${res.stdout}\n${res.stderr}`);
  const payload = JSON.parse(res.stdout);
  assert.equal(payload.ok, true);
  assert.equal(payload.parseErrors.length, 0);
  const protocols = payload.tables.protocols || [];
  const cuaRows = protocols.filter((row) =>
    String(row.Source || "").includes("crates/ha-cua/src/tables.rs"),
  );
  assert.ok(cuaRows.length >= 150, `expected extracted CUA rows, got ${cuaRows.length}`);
  assert.ok(cuaRows.every((row) => row.WireKey && row.WireKey.trim() !== ""));
  const cliRows = protocols.filter((row) =>
    String(row.Source || "").includes("crates/ha-config/src/cli_flag_table.rs"),
  );
  assert.ok(cliRows.length >= 20, `expected extracted CLI flag rows, got ${cliRows.length}`);
  assert.ok(cliRows.every((row) => row.WireKey && row.WireKey.trim() !== ""));
});

test("batch 11: strict chip netlist remains clean and role policy is table-keyed", () => {
  const netlist = spawnSync(
    path.join(process.env.HOME || "", ".local/bin/chip-netlist"),
    [
      "build",
      "--root",
      ".",
      "--strict",
      "--require-registry",
      "--enforce-reuse",
      "--enforce-zero-branch",
    ],
    {
      cwd: repoRoot,
      encoding: "utf8",
      timeout: 120_000,
      maxBuffer: 64 * 1024 * 1024,
      env: { ...process.env, CARGO_TARGET_DIR: "/Volumes/extension/tmp/humanagent/target" },
    },
  );
  const output = `${netlist.stdout}\n${netlist.stderr}`;
  assert.equal(netlist.status, 0, output);
  assert.doesNotMatch(output, /"[^"]*errors":\s*[1-9]/, output);
  const policy = spawnSync(
    "grep",
    ["-n", 'role_key == "ceo"', "crates/ha-operators/src/subjects/s10_provider_routing/policy.rs"],
    { cwd: repoRoot, encoding: "utf8" },
  );
  assert.notEqual(policy.status, 0, "policy.rs must not hardcode role_key == ceo");
});