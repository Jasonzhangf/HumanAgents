import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const read = (rel) => fs.readFileSync(path.join(repoRoot, rel), 'utf8');

test('ClientPlatform aliases are declared in @table:protocols and parsed through table engine', () => {
  const src = read('crates/ha-ui/src/ops/client_bridge_op.rs');
  assert.match(src, /@table:protocols id=ha_ui\.client_platform_wire object=ClientPlatform direction=inbound/);
  assert.match(src, /CLIENT_PLATFORM_WIRE_TABLE/);
  assert.match(src, /CLIENT_PLATFORM_WIRE_TABLE[\s\S]*?find_alias_ci/);
  assert.doesNotMatch(src, /match raw\.trim\(\)\.to_ascii_lowercase\(\)\.as_str\(\)/);
});
