import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const read = (rel) => fs.readFileSync(path.join(repoRoot, rel), 'utf8');

test('severity priority labels reuse InboxPriority alias table', () => {
  const identity = read('crates/ha-types/src/identity.rs');
  const foldSelection = read('crates/ha-ui/src/ops/fold_selection_op.rs');

  assert.match(identity, /@table:protocols id=ha_types\.inbox_priority_alias object=InboxPriority direction=inbound/);
  assert.match(identity, /pub fn parse_loose/);
  for (const label of ['"p2"', '"medium"', '"normal"', '"blocker"']) {
    assert.match(identity, new RegExp(label), `missing alias ${label}`);
  }

  assert.doesNotMatch(foldSelection, /match raw\.trim\(\)\.to_ascii_lowercase\(\)\.as_str\(\)/);
  assert.match(foldSelection, /InboxPriority::parse_loose/);
  assert.match(foldSelection, /severity_priority_rank/);
});
