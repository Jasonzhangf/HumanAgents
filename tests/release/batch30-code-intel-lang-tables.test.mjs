import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 30: code-intel language extension and filter mappings are table-driven", () => {
  const symbols = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/code_intel/engine/symbols.rs"),
    "utf8",
  );
  assert.match(symbols, /@table:protocols object=CodeIntelLangSpec module=code_intel dir=spec/);
  assert.match(symbols, /@table:protocols object=CodeIntelLangFilterRule module=code_intel dir=spec/);
  assert.match(symbols, /CODE_INTEL_LANG_SPEC_TABLE/);
  assert.match(symbols, /CODE_INTEL_LANG_FILTER_TABLE/);
  assert.match(symbols, /pub\(super\) fn from_ext\(ext: &str\)/);
  assert.match(symbols, /pub\(super\) fn matches_filter\(self, filter: &str\)/);
  assert.doesNotMatch(symbols, /match ext\.to_ascii_lowercase\(\)\.as_str\(\)/);
  assert.doesNotMatch(symbols, /match filter\.to_ascii_lowercase\(\)\.as_str\(\)/);
  assert.doesNotMatch(symbols, /matches!\(self, Lang::TsJs \| Lang::Rust \| Lang::Python \| Lang::Cpp\)/);
});

test("batch 30: strict table audit remains at zero errors/warnings", () => {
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
