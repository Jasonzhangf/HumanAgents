import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 40: MCP content block formatting routes through table", () => {
  const source = readFileSync(path.join(repoRoot, "crates/ha-operators/src/mcp_op.rs"), "utf8");
  assert.match(source, /@table:protocols object=McpContentBlockFormat module=mcp_op/);
  assert.match(source, /MCP_CONTENT_BLOCK_TABLE/);
  assert.match(source, /format_mcp_content_block\(block\)/);
  assert.doesNotMatch(source, /match kind \{\s*"text"/);
});
