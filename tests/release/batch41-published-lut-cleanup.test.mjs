import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const read = (rel) => readFileSync(path.join(repoRoot, rel), "utf8");

test("batch 41: AppSDK v0.1.0041 engine/lut operators are wired and local lookup duplicate removed", () => {
  const cargo = read("Cargo.toml");
  assert.match(cargo, /appsdk-table-engine = \{ git = "https:\/\/github\.com\/Jasonzhangf\/routecodex\.git", rev = "c1a255e95c34f57a87df61ed36e4897f766c4b09" \}/);
  assert.match(cargo, /pipeline_runtime = \{ git = "https:\/\/github\.com\/Jasonzhangf\/appsdk\.git", rev = "5fbcede8f4499fc5942e17e3045a2f1a61b88032" \}/);
  assert.match(cargo, /appsdk-chip-compiler = \{ git = "https:\/\/github\.com\/Jasonzhangf\/appsdk\.git", rev = "5fbcede8f4499fc5942e17e3045a2f1a61b88032" \}/);

  const streamFold = read("crates/ha-operators/src/subjects/s5_turn_settlement/stream_fold_op.rs");
  assert.doesNotMatch(streamFold, /fn lookup<T: Copy>/);
  assert.match(streamFold, /lut::lookup_value\(/);

  const qqbot = read("crates/ha-operators/src/qqbot_op.rs");
  assert.match(qqbot, /lut::lookup_value\(/);
  const stats = read("crates/ha-operators/src/subjects/s7_telemetry/stats_op.rs");
  assert.match(stats, /lut::lookup_value\(/);
  const memory = read("crates/ha-operators/src/subjects/s8_knowledge_design/memory_lifecycle_op.rs");
  assert.match(memory, /lut::lookup_value\(/);
  const reconcile = read("crates/ha-operators/src/fsm/memory_reconcile_fsm_op.rs");
  assert.match(reconcile, /lut::lookup_value\(/);
});
