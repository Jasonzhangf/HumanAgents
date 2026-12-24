import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');

test('release gate: Rust workspace crates and externalized prompts exist', () => {
  const requiredCrates = [
    'crates/ha-types/Cargo.toml',
    'crates/ha-config/Cargo.toml',
    'crates/ha-store/Cargo.toml',
    'crates/ha-operators/Cargo.toml',
    'crates/ha-runtime/Cargo.toml',
    'crates/ha-plugins/Cargo.toml',
    'crates/ha-ui/Cargo.toml',
    'crates/ha-server/Cargo.toml',
  ];
  for (const rel of requiredCrates) {
    assert.equal(fs.existsSync(path.join(ROOT, rel)), true, `missing crate manifest: ${rel}`);
  }

  const requiredPromptItems = [
    'core_identity.md',
    'role_ceo.md',
    'role_explicit.md',
    'role_implicit.md',
    'role_memory.md',
  ];
  for (const p of requiredPromptItems) {
    assert.equal(
      fs.existsSync(path.join(ROOT, 'crates/ha-config/prompts/items', p)),
      true,
      `missing externalized prompt item: crates/ha-config/prompts/items/${p}`,
    );
  }
  for (const legacyPrompt of ['base.md', 'ceo.md', 'explicit.md', 'implicit.md', 'memory.md']) {
    assert.equal(
      fs.existsSync(path.join(ROOT, 'crates/ha-config/prompts', legacyPrompt)),
      false,
      `legacy uncompiled top-level prompt must remain ablated: crates/ha-config/prompts/${legacyPrompt}`,
    );
  }
});

test('release gate: V2 WASM UI assets exist and V1 handwritten UI remains ablated', () => {
  for (const rel of ['docs/ui/v2/index.html', 'docs/ui/v2/styles.css', 'docs/ui/v2/ha_ui.wasm', 'docs/ui/v2/ui-version.json']) {
    assert.equal(fs.existsSync(path.join(ROOT, rel)), true, `missing UI asset: ${rel}`);
  }
  for (const dead of ['docs/ui/index.html', 'docs/ui/app.js', 'docs/ui/api', 'docs/ui/views', 'docs/ui/operators']) {
    assert.equal(fs.existsSync(path.join(ROOT, dead)), false, `legacy V1 UI artifact must remain ablated: ${dead}`);
  }
  for (const dead of ['tsconfig.json', 'packages/kernel', 'packages/app', 'packages/code-intel', 'scripts/release-build.mjs']) {
    assert.equal(fs.existsSync(path.join(ROOT, dead)), false, `legacy TS artifact must remain ablated: ${dead}`);
  }
});

test('release gate: crate dependency topology keeps ha-operators free of ha-store and ha-runtime free of ha-plugins', () => {
  const opsCargo = fs.readFileSync(path.join(ROOT, 'crates/ha-operators/Cargo.toml'), 'utf8');
  const opsProdDeps = opsCargo.split('[dev-dependencies]')[0] || '';
  assert.equal(
    /ha-store\s*=/.test(opsProdDeps),
    false,
    'ha-operators [dependencies] must not depend on ha-store (use JournalSink trait in ha-types)',
  );

  const rtCargo = fs.readFileSync(path.join(ROOT, 'crates/ha-runtime/Cargo.toml'), 'utf8');
  const rtProdDeps = rtCargo.split('[dev-dependencies]')[0] || '';
  assert.equal(
    /ha-plugins\s*=/.test(rtProdDeps),
    false,
    'ha-runtime [dependencies] must not depend on edge/CLI plugin crate ha-plugins',
  );
});
