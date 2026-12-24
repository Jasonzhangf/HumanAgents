import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { planAffectedCi } from '../../scripts/run-ci.mjs';

test('public PDP/PEP permission blackbox is wired into manifest and affected CI', () => {
  const manifest = JSON.parse(fs.readFileSync('.appsdk/project.json', 'utf8'));
  assert.match(
    manifest.blackbox_test_command,
    /cargo test -p ha-server --test pdp_pep_permission_blackbox/,
    'blackbox_test_command must include the public HTTP permission blackbox suite',
  );
  assert.match(
    manifest.blackbox_test_command,
    /pnpm run verify:self-proof/,
    'blackbox_test_command must include the real public-entry self-proof',
  );
  for (const crate of ['ha-operators', 'ha-runtime', 'ha-server']) {
    const names = planAffectedCi([`crates/${crate}/src/lib.rs`], { projectRoot: process.cwd() }).map((s) => s.name);
    assert.ok(names.includes('verify:self-proof'), `${crate} changes must run public-entry verify:self-proof in affected CI`);
  }
  const testSource = fs.readFileSync('crates/ha-server/tests/pdp_pep_permission_blackbox.rs', 'utf8');
  assert.match(testSource, /\/api\/op\/workspace\/new/);
  assert.match(testSource, /\/api\/tasks\/\{task_id\}\/kernel-tool/);
  assert.match(testSource, /comm\.send/);
  assert.match(testSource, /timer\.schedule/);
  assert.match(testSource, /patrol\.create/);
});
