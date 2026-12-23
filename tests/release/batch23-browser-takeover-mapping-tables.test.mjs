import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 23: browser takeover mappings are table-driven", () => {
  const policies = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/runtime_policy_tables.rs"),
    "utf8",
  );
  assert.match(policies, /@table:decisions object=RemoteWindowInputGateModeRule/);
  assert.match(policies, /REMOTE_WINDOW_INPUT_GATE_MODE_TABLE/);
  assert.match(policies, /pub fn remote_window_input_gate_mode_for_action\(/);
  assert.match(policies, /@table:decisions object=BrowserTakeoverPlanActionRule/);
  assert.match(policies, /BROWSER_TAKEOVER_PLAN_ACTION_TABLE/);
  assert.match(policies, /pub fn browser_takeover_plan_action_for_intent\(/);
  assert.match(policies, /@table:decisions object=BrowserControlPlanModeRule/);
  assert.match(policies, /BROWSER_CONTROL_PLAN_MODE_TABLE/);
  assert.match(policies, /pub fn browser_control_plan_mode_for_mode\(/);

  const takeover = readFileSync(
    path.join(repoRoot, "crates/ha-runtime/src/browser_bridge/takeover.rs"),
    "utf8",
  );
  assert.match(takeover, /remote_window_input_gate_mode_for_action\(\s*action/);
  assert.match(takeover, /browser_takeover_plan_action_for_intent\(\s*intent\.action/);
  assert.match(takeover, /browser_control_plan_mode_for_mode\(\s*rec\.arbitrator\.control_mode/);
  assert.doesNotMatch(takeover, /GateAction::LockObserveOnly => RemoteWindowInputGateMode::ObserveOnly/);
  assert.doesNotMatch(takeover, /BrowserTakeoverIntentAction::RequestTakeover =>/);
  assert.doesNotMatch(takeover, /BrowserControlMode::AgentActive => BrowserControlPlanMode::AgentActive/);
});

test("batch 23: strict table audit remains at zero errors/warnings", () => {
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