import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 43: ACP runtime event projection routes through declarative kind table", () => {
  const source = readFileSync(path.join(repoRoot, "crates/ha-operators/src/acp_op.rs"), "utf8");
  assert.match(source, /@table:protocols object=AcpEventProjection module=acp_op/);
  assert.match(source, /pub const ACP_EVENT_KIND_TABLE/);
  assert.match(source, /lut::lookup_value\(ACP_EVENT_KIND_TABLE/);
  assert.match(source, /fn project_acp_message_chunk\(/);
  assert.match(source, /fn project_acp_permission_request\(/);
  assert.doesNotMatch(source, /match kind\s*\{\s*"model\.delta"/);
  assert.doesNotMatch(source, /"model\.delta" \| "chat\.delta"/);
});
