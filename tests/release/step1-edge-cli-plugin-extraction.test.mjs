import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');

test('ha-runtime core physically removes qqbot, pi_backend, agy_backend, and ext_cli_common into crates/ha-plugins', () => {
  const rtSrc = path.join(REPO_ROOT, 'crates', 'ha-runtime', 'src');
  for (const removed of ['qqbot.rs', 'ext_cli_common.rs', 'pi_backend', 'agy_backend']) {
    assert.equal(
      fs.existsSync(path.join(rtSrc, removed)),
      false,
      `crates/ha-runtime/src/${removed} must be extracted out of ha-runtime core`,
    );
  }

  const rtCargo = fs.readFileSync(path.join(REPO_ROOT, 'crates', 'ha-runtime', 'Cargo.toml'), 'utf8');
  assert.equal(
    rtCargo.includes('ha-plugins'),
    false,
    'ha-runtime Cargo.toml must not depend on ha-plugins',
  );

  const pluginsDir = path.join(REPO_ROOT, 'crates', 'ha-plugins', 'src');
  for (const required of ['lib.rs', 'qqbot.rs', 'ext_cli_common.rs', 'pi_backend/mod.rs', 'agy_backend/mod.rs']) {
    assert.equal(
      fs.existsSync(path.join(pluginsDir, required)),
      true,
      `crates/ha-plugins/src/${required} must exist in the extracted plugin crate`,
    );
  }

  const rtPlugins = fs.readFileSync(path.join(rtSrc, 'plugins.rs'), 'utf8');
  assert.ok(rtPlugins.includes('pub trait CliInferenceBackendPlugin'));
  assert.ok(rtPlugins.includes('pub trait EdgeGatewayPlugin'));
});
