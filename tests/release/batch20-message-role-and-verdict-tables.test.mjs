import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 20: message role prompt and agy tags are table-driven", () => {
  const policies = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/runtime_policy_tables.rs"),
    "utf8",
  );
  assert.match(policies, /@table:decisions object=MessageRolePromptTagRule/);
  assert.match(policies, /MESSAGE_ROLE_PROMPT_TAG_TABLE/);
  assert.match(policies, /pub fn message_role_prompt_tag\(/);
  assert.match(policies, /pub fn message_role_agy_tag\(/);

  const pi = readFileSync(
    path.join(repoRoot, "crates/ha-runtime/src/pi_backend/mod.rs"),
    "utf8",
  );
  assert.match(pi, /message_role_prompt_tag\(msg\.role\)/);
  assert.doesNotMatch(pi, /MessageRole::User => parts\.push/);

  const agy = readFileSync(
    path.join(repoRoot, "crates/ha-runtime/src/agy_backend/stream_parse.rs"),
    "utf8",
  );
  assert.match(agy, /message_role_agy_tag\(msg\.role\)/);
  assert.doesNotMatch(agy, /MessageRole::Assistant =>/);

  const context = readFileSync(
    path.join(repoRoot, "crates/ha-runtime/src/turn_loop/context.rs"),
    "utf8",
  );
  assert.match(context, /message_role_prompt_tag\(\s*m\.role/);
  assert.doesNotMatch(context, /MessageRole::System => "\[SYSTEM\]"/);
});

test("batch 20: delegated review verdict token mapping is table-driven", () => {
  const policies = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/runtime_policy_tables.rs"),
    "utf8",
  );
  assert.match(policies, /@table:decisions object=ReviewVerdictTokenRule/);
  assert.match(policies, /REVIEW_VERDICT_TOKEN_TABLE/);
  assert.match(policies, /pub fn parse_delegated_review_verdict_token\(/);

  const fold = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/subjects/s5_turn_settlement/stream_fold_op.rs"),
    "utf8",
  );
  assert.match(fold, /parse_delegated_review_verdict_token\(\s*&normalized_val/);
  assert.doesNotMatch(fold, /"ok" => "ok"/);
  assert.doesNotMatch(fold, /"rejected" => "rejected"/);
});

test("batch 20: strict table audit remains at zero errors/warnings", () => {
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