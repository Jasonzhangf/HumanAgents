import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const read = (rel) => fs.readFileSync(path.join(repoRoot, rel), 'utf8');

test('AgentRuntimeStatus wire parsing is table-owned in ha-types', () => {
  const identity = read('crates/ha-types/src/identity.rs');
  const hydrate = read('crates/ha-ui/src/live_sync/hydrate.rs');

  assert.match(identity, /@table:protocols id=ha_types\.agent_runtime_status_wire object=AgentRuntimeStatus direction=inbound/);
  assert.match(identity, /AGENT_RUNTIME_STATUS_WIRE_TABLE/);
  assert.match(identity, /impl AgentRuntimeStatus[\s\S]*?pub fn parse_loose/);

  assert.doesNotMatch(hydrate, /fn parse_agent_runtime_status/);
  assert.doesNotMatch(hydrate, /let keys = \["busy", "idle", "offline"\]/);
  assert.match(hydrate, /AgentRuntimeStatus::parse_loose/);
});
