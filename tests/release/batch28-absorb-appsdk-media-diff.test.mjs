import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 28: HumanAgent pins AppSDK v0.1.0041 shared media/diff operators", () => {
  const cargo = readFileSync(path.join(repoRoot, "Cargo.toml"), "utf8");
  assert.match(cargo, /rev = "5fbcede8f4499fc5942e17e3045a2f1a61b88032"/);
  const lock = readFileSync(path.join(repoRoot, "Cargo.lock"), "utf8");
  assert.match(lock, /#5fbcede8f4499fc5942e17e3045a2f1a61b88032/);
  assert.doesNotMatch(cargo, /a4a1333a4bc91a554e15b3fa838bc01d2b37b4e5/);
  assert.doesNotMatch(lock, /a4a1333a4bc91a554e15b3fa838bc01d2b37b4e5/);
});

test("batch 28: internal media MIME and diff status consumers use shared AppSDK operators", () => {
  const media = readFileSync(path.join(repoRoot, "crates/ha-operators/src/media_op.rs"), "utf8");
  assert.match(media, /pipeline_runtime::operators::parse_gate::image_mime_for_ext/);
  assert.doesNotMatch(media, /IMAGE_MIME_BY_EXT_TABLE/);
  assert.doesNotMatch(media, /@table:decisions/);

  const checkpoint = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/subjects/s5_turn_context_plan/checkpoint_tree_op.rs"),
    "utf8",
  );
  assert.match(checkpoint, /keyed_diff_status_letter\(\s*entry\.kind,\s*current_deleted,?\s*\)/s);
  assert.doesNotMatch(checkpoint, /WORKSPACE_DIFF_STATUS_TABLE/);
  assert.doesNotMatch(checkpoint, /@table:decisions object=WorkspaceDiffStatusRule/);

  const edge = readFileSync(path.join(repoRoot, "crates/ha-runtime/src/dispatch/edge_tools.rs"), "utf8");
  assert.match(edge, /pipeline_runtime::operators::parse_gate::image_mime_for_ext\(&ext\)/);
  const context = readFileSync(path.join(repoRoot, "crates/ha-runtime/src/turn_loop/context.rs"), "utf8");
  assert.match(context, /pipeline_runtime::operators::parse_gate::image_mime_for_ext\(&ext\)/);
});

test("batch 28: strict table audit remains at zero errors/warnings", () => {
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
