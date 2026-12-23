import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 42: user_reply presentation kind normalization and fallback route through tables", () => {
  const source = readFileSync(path.join(repoRoot, "crates/ha-operators/src/subjects/s6_escalation_intake/user_reply_op.rs"), "utf8");
  assert.match(source, /@table:protocols object=PresentKindRule module=user_reply_op/);
  assert.match(source, /@table:protocols object=PresentExtKindRule module=user_reply_op/);
  assert.match(source, /lut::lookup_value\(PRESENT_KIND_TABLE/);
  assert.match(source, /lut::lookup_value\(PRESENT_EXT_KIND_TABLE/);
  assert.match(source, /fn normalize_file_item\(/);
  assert.match(source, /fn format_fallback_html\(/);
  assert.doesNotMatch(source, /match item\.kind\.as_str\(\)\s*\{/);
  assert.doesNotMatch(source, /match kind\s*\{\s*"html_file"/);
});
