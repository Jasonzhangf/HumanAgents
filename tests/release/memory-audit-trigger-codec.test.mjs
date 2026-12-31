import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const read = (rel) => fs.readFileSync(path.join(repoRoot, rel), 'utf8');

test('MemoryAuditTriggerMode config parsing uses shared ha-types wire table', () => {
  const identity = read('crates/ha-types/src/identity.rs');
  const loader = read('crates/ha-config/src/loader/mod.rs');

  assert.match(identity, /@table:protocols id=ha_types\.memory_audit_trigger_mode_wire object=MemoryAuditTriggerMode direction=inbound/);
  assert.match(identity, /MEMORY_AUDIT_TRIGGER_MODE_WIRE_TABLE/);
  assert.match(identity, /impl MemoryAuditTriggerMode[\s\S]*?pub fn parse_loose/);

  assert.doesNotMatch(loader, /match raw\.trim\(\)\.to_ascii_lowercase\(\)\.as_str\(\)\s*\{\s*"daily"/);
  assert.match(loader, /MemoryAuditTriggerMode::parse_loose/);
});
