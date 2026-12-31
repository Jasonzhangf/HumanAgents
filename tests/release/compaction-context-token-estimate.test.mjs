import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const read = (rel) => fs.readFileSync(path.join(repoRoot, rel), 'utf8');

test('post-compaction context telemetry uses full assembled context estimate', () => {
  const context = read('crates/ha-runtime/src/turn_loop/context.rs');
  const terminal = read('crates/ha-runtime/src/turn_loop/terminal_compaction.rs');
  const intake = read('crates/ha-runtime/src/intake.rs');

  assert.match(context, /fn estimate_context_tokens_for_snapshot/);
  assert.match(context, /estimate_context_tokens_for_snapshot_with_fold_receipt\(/);
  assert.doesNotMatch(context, /checkpoint\.summary\.len\(\) \+ c\.detail\.len\(\)\)\.div_ceil\(4\)/);

  assert.doesNotMatch(terminal, /let after_tokens = \(saved\.summary\.len\(\) \+ saved\.detail\.len\(\)\)\.div_ceil\(4\);/);
  assert.match(terminal, /estimate_context_tokens_for_snapshot_with_fold_receipt/);

  assert.doesNotMatch(intake, /commit_context_fold_boundary\([\s\S]*?Some\(0\)/);
});
