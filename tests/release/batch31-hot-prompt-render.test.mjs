import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 31: prompt override rendering templates are table-driven", () => {
  const policies = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/runtime_policy_tables.rs"),
    "utf8",
  );
  assert.match(policies, /@table:protocols object=PromptOverrideRenderRule/);
  assert.match(policies, /PROMPT_OVERRIDE_RENDER_TABLE/);
  assert.match(policies, /pub fn render_prompt_override_prompt\(/);
  assert.match(policies, /ha:dry-run-prompt-override:/);
  assert.match(policies, /ha:hot-prompt-override-replace:/);

  const runtime = readFileSync(path.join(repoRoot, "crates/ha-runtime/src/hot_override.rs"), "utf8");
  assert.match(runtime, /render_prompt_override_prompt\(/);
  assert.doesNotMatch(runtime, /match binding\.mode/);
  assert.doesNotMatch(runtime, /let rendered = match mode/);
});

test("batch 31: strict table audit remains at zero errors/warnings", () => {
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
