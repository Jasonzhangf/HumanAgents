import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const read = (rel) => fs.readFileSync(path.join(repoRoot, rel), 'utf8');

test('task wire status parsing is table-owned and never defaults unknown/missing status to Queued', () => {
  const typesTask = read('crates/ha-types/src/task.rs');
  const hydrate = read('crates/ha-ui/src/live_sync/hydrate.rs');
  const wireDto = read('crates/ha-ui/src/live_sync/wire_dto.rs');

  assert.match(typesTask, /@table:protocols id=ha_types\.task_status_wire object=TaskStatus direction=inbound/);
  assert.match(typesTask, /TASK_STATUS_WIRE_TABLE/);
  assert.match(typesTask, /@table:protocols id=ha_types\.task_stage_wire object=TaskStage direction=inbound/);
  assert.match(typesTask, /@table:protocols id=ha_types\.subagent_role_wire object=SubagentRole direction=inbound/);

  assert.doesNotMatch(hydrate, /fn parse_task_status_str|fn parse_task_stage_str|fn parse_subagent_role_str/);
  assert.match(hydrate, /TaskStatus::parse_loose\(&detail\.status_label\)/);
  assert.match(wireDto, /TaskStatus::parse_loose\(&raw\)/);
  assert.doesNotMatch(wireDto, /unwrap_or\(TaskStatus::Queued\)/);
  assert.match(wireDto, /ha_types::TaskStage::parse_loose/);
  assert.match(wireDto, /ha_types::SubagentRole::parse_loose/);
});
