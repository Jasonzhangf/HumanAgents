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
    'crates/ha-server/Cargo.toml',
    'crates/ha-ui/Cargo.toml',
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

test('release gate: pure Rust WASM UI V2 bundle exists without legacy JS or TS artifacts', () => {
  for (const rel of ['docs/ui/index.html', 'docs/ui/ha_ui.wasm', 'docs/ui/styles.css', 'docs/ui/ui-version.json', 'clients/shared-bridge/bridge.js']) {
    assert.equal(fs.existsSync(path.join(ROOT, rel)), true, `missing UI V2 asset: ${rel}`);
  }
  for (const dead of ['docs/ui/app.js', 'docs/ui/api/client.js', 'docs/ui/jsconfig.json', 'tsconfig.json', 'packages/kernel', 'packages/app', 'packages/code-intel', 'scripts/release-build.mjs']) {
    assert.equal(fs.existsSync(path.join(ROOT, dead)), false, `legacy JS/TS artifact must remain ablated: ${dead}`);
  }
});

test('release gate: ha-operators has no production dependency on ha-store', () => {
  const cargoToml = fs.readFileSync(path.join(ROOT, 'crates/ha-operators/Cargo.toml'), 'utf8');
  const depsSection = cargoToml.split('[dev-dependencies]')[0] || '';
  assert.equal(
    /ha-store\s*=/.test(depsSection),
    false,
    'ha-operators [dependencies] must not depend on ha-store (use JournalSink trait in ha-types)',
  );
});
