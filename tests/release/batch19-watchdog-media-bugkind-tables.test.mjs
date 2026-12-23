import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 19: watchdog human timeout escalation stage metadata is table-driven", () => {
  const policies = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/runtime_policy_tables.rs"),
    "utf8",
  );
  assert.match(policies, /@table:decisions object=HumanTimeoutEscalationStageRule/);
  assert.match(policies, /HUMAN_TIMEOUT_ESCALATION_STAGE_TABLE/);
  assert.match(policies, /pub fn human_timeout_escalation_stage_rule\(/);

  const stall = readFileSync(
    path.join(repoRoot, "crates/ha-runtime/src/patrol_timer_runtime/watchdog/stall_detect.rs"),
    "utf8",
  );
  assert.match(stall, /human_timeout_escalation_stage_rule\(esc\.stage\)/);
  assert.doesNotMatch(stall, /match esc\.stage/);
  assert.doesNotMatch(stall, /"first_principle_check"\s*,/);
});

test("batch 19: image extension mime mapping is shared table-driven", () => {
  const media = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/media_op.rs"),
    "utf8",
  );
  assert.match(media, /pipeline_runtime::operators::parse_gate::image_mime_for_ext/);
  assert.doesNotMatch(media, /IMAGE_MIME_BY_EXT_TABLE/);
  assert.doesNotMatch(media, /@table:decisions/);

  const lib = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/lib.rs"),
    "utf8",
  );
  assert.match(lib, /pub mod media_op;/);

  const edge = readFileSync(
    path.join(repoRoot, "crates/ha-runtime/src/dispatch/edge_tools.rs"),
    "utf8",
  );
  assert.match(edge, /pipeline_runtime::operators::parse_gate::image_mime_for_ext\(&ext\)/);
  assert.doesNotMatch(edge, /"jpg" \| "jpeg" => "image\/jpeg"/);

  const context = readFileSync(
    path.join(repoRoot, "crates/ha-runtime/src/turn_loop/context.rs"),
    "utf8",
  );
  assert.match(context, /pipeline_runtime::operators::parse_gate::image_mime_for_ext\(&ext\)/);
  assert.doesNotMatch(context, /"png" => "image\/png"/);
});

test("batch 19: bug kind prefix and display label are table-driven", () => {
  const bug = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/bug_op.rs"),
    "utf8",
  );
  assert.match(bug, /@table:decisions object=BugKindPolicyRule/);
  assert.match(bug, /BUG_KIND_POLICY_TABLE/);
  assert.match(bug, /pub fn bug_kind_prefix\(/);
  assert.match(bug, /pub fn bug_kind_label\(/);
  assert.doesNotMatch(bug, /BugKind::Bug => "BUG"/);
  assert.doesNotMatch(bug, /BugKind::Bug => "Bug"/);
});

test("batch 19: strict table audit remains at zero errors/warnings", () => {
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