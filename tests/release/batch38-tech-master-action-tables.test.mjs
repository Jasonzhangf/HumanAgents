import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 38: tech master evolution actions route through tables", () => {
  const tables = readFileSync(path.join(repoRoot, "crates/ha-operators/src/subjects/s5_tool_sandbox/tool_action_tables.rs"), "utf8");
  assert.match(tables, /@table:protocols object=TechMasterEvolutionInspectAction module=tool-action/);
  assert.match(tables, /@table:protocols object=TechMasterEvolutionTransitionAction module=tool-action/);
  assert.match(tables, /TECH_MASTER_EVOLUTION_INSPECT_ACTION_TABLE/);
  assert.match(tables, /TECH_MASTER_EVOLUTION_TRANSITION_ACTION_TABLE/);

  const runtime = readFileSync(
    path.join(repoRoot, "crates/ha-runtime/src/dispatch/tech_master_evolution.rs"),
    "utf8",
  );
  assert.match(runtime, /resolve_tech_master_evolution_inspect_action\(action\)/);
  assert.match(runtime, /resolve_tech_master_evolution_transition_action\(action\)/);
  assert.doesNotMatch(runtime, /match action \{\s*"status"/);
  assert.doesNotMatch(runtime, /match action \{\s*"promote"/);
});
