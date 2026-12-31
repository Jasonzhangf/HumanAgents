import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const read = (rel) => fs.readFileSync(path.join(repoRoot, rel), 'utf8');

test('PlanStepStatus wire parsing and labels are table-owned in ha-types', () => {
  const typesTask = read('crates/ha-types/src/task.rs');
  const hydrate = read('crates/ha-ui/src/live_sync/hydrate.rs');
  const wireDto = read('crates/ha-ui/src/live_sync/wire_dto.rs');

  assert.match(typesTask, /@table:protocols id=ha_types\.plan_step_status_wire object=PlanStepStatus direction=bidirectional/);
  assert.match(typesTask, /PLAN_STEP_STATUS_WIRE_TABLE/);
  assert.match(typesTask, /@table:protocols id=ha_types\.plan_step_status_legacy_alias object=PlanStepStatusLegacyAlias direction=inbound/);
  assert.match(typesTask, /PLAN_STEP_STATUS_LEGACY_ALIAS_TABLE/);
  assert.match(typesTask, /pub fn parse_loose/);
  assert.match(typesTask, /pub fn wire_label/);

  assert.doesNotMatch(wireDto, /fn parse_plan_step_status/);
  assert.match(wireDto, /PlanStepStatus::parse_loose/);
  assert.doesNotMatch(hydrate, /appsdk_table_engine::find_rule\(\s*&\s*\[\s*\(ha_types::PlanStepStatus::Pending/);
  assert.match(hydrate, /status\.wire_label\(\)/);
});
