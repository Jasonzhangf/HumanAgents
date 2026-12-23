import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 33: patrol timezone aliases resolve from a declared table", () => {
  const source = readFileSync(path.join(repoRoot, "crates/ha-operators/src/patrol_op.rs"), "utf8");
  assert.match(source, /@table:protocols object=TimezoneOffset module=patrol_op/);
  assert.match(source, /TIMEZONE_OFFSET_TABLE/);
  assert.match(source, /pub fn resolve_timezone_offset\(/);
  assert.doesNotMatch(source, /match tz\s*\{/);
  assert.doesNotMatch(source, /"Asia\/Shanghai"\s*\|/);
});
