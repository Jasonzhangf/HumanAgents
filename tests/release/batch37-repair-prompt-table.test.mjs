import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 37: delegated repair prompt templates are table rows", () => {
  const source = readFileSync(path.join(repoRoot, "crates/ha-operators/src/subjects/s5_turn_settlement/stream_fold_op.rs"), "utf8");
  assert.match(source, /pub struct DelegatedRepairPromptRule/);
  assert.match(source, /pub template: &'static str/);
  assert.match(source, /render_template\(rule\.template/);
  assert.doesNotMatch(source, /match rule\.kind/);
});
