import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 24: workspace diff status mapping is table-driven", () => {
  const checkpoint = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/subjects/s5_turn_context_plan/checkpoint_tree_op.rs"),
    "utf8",
  );
  assert.match(checkpoint, /keyed_diff_status_letter\(\s*entry\.kind,\s*current_deleted,?\s*\)/s);
  assert.doesNotMatch(checkpoint, /WORKSPACE_DIFF_STATUS_TABLE/);
  assert.doesNotMatch(checkpoint, /@table:decisions object=WorkspaceDiffStatusRule/);
  assert.doesNotMatch(checkpoint, /KeyedDiffKind::Removed => "R"/);
  assert.doesNotMatch(checkpoint, /KeyedDiffKind::Added => current/);
});

test("batch 24: session/chat slash command mapping is table-driven", () => {
  const intakeOp = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/subjects/s6_escalation_intake/intake_op.rs"),
    "utf8",
  );
  assert.match(intakeOp, /@table:decisions .*object=SessionSlashCommand/);
  assert.match(intakeOp, /SESSION_SLASH_COMMAND_TABLE/);
  assert.match(intakeOp, /pub fn session_slash_command_rule_for_session\(/);
  assert.match(intakeOp, /pub fn session_slash_command_rule_for_chat\(/);

  const intake = readFileSync(
    path.join(repoRoot, "crates/ha-runtime/src/intake.rs"),
    "utf8",
  );
  assert.match(intake, /session_slash_command_rule_for_session\(\s*cmd\.kind/);
  assert.match(intake, /session_slash_command_rule_for_chat\(\s*kind/);
  assert.doesNotMatch(intake, /SessionSlashCommandKind::Compact => ChatSlashCommandKind::Compact/);
  assert.doesNotMatch(intake, /ChatSlashCommandKind::Compact => \(SessionSlashCommandKind::Compact/);
});

test("batch 24: QQ slash command mapping is table-driven", () => {
  const qqbotOp = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/qqbot_op.rs"),
    "utf8",
  );
  assert.match(qqbotOp, /@table:decisions object=QqSlashCommandMappingRule/);
  assert.match(qqbotOp, /QQ_SLASH_COMMAND_MAPPING_TABLE/);
  assert.match(qqbotOp, /pub fn qqbot_slash_command_for_kind\(/);

  const qqbot = readFileSync(
    path.join(repoRoot, "crates/ha-plugins/src/qqbot.rs"),
    "utf8",
  );
  assert.match(qqbot, /qqbot_slash_command_for_kind\(kind\)/);
  assert.doesNotMatch(qqbot, /QqSlashCommandKind::ListTargets => QqbotSlashCommand::ListTargets/);
});

test("batch 24: strict table audit remains at zero errors/warnings", () => {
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