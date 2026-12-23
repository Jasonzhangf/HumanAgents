import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 22: intake failure messages are table-driven", () => {
  const intake = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/subjects/s6_escalation_intake/intake_op.rs"),
    "utf8",
  );
  assert.match(intake, /@table:decisions object=IntakeFailureMessageRule/);
  assert.match(intake, /INTAKE_FAILURE_MESSAGE_TABLE/);
  assert.match(intake, /pub fn intake_failure_message\(/);
  assert.match(intake, /intake_failure_message\(reason\)/);
  assert.doesNotMatch(intake, /Endpoint => "无法连接模型/);
  assert.doesNotMatch(intake, /InvalidMode => "不支持该消息发送方式/);
});

test("batch 22: manager handoff deny message templates are table-driven", () => {
  const taskFsm = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/fsm/task_fsm_op.rs"),
    "utf8",
  );
  assert.match(taskFsm, /@table:decisions object=ManagerHandoffDenyMessageRule/);
  assert.match(taskFsm, /MANAGER_HANDOFF_DENY_MESSAGE_TABLE/);
  assert.match(taskFsm, /pub fn manager_handoff_deny_message_template\(/);
  assert.match(taskFsm, /manager_handoff_deny_message_template\(reason\)/);
  assert.doesNotMatch(taskFsm, /NotPersistedManager => \{/);
  assert.doesNotMatch(taskFsm, /OppositeDecisionRecorded => \{/);
});

test("batch 22: strict table audit remains at zero errors/warnings", () => {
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