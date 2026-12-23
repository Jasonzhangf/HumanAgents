import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { spawnSync } from 'node:child_process';

const ROOT = process.cwd();

test('shared macos-codesign.sh exists and rejects ad-hoc identities', () => {
  const helper = path.join(ROOT, 'scripts/lib/macos-codesign.sh');
  assert.equal(fs.existsSync(helper), true, 'scripts/lib/macos-codesign.sh must exist');

  for (const bad of ['-', 'adhoc', 'ad-hoc', 'ADHOC']) {
    const res = spawnSync(
      'bash',
      ['-c', `source "${helper}"; ha_resolve_macos_sign_identity "${bad}"`],
      { encoding: 'utf8' },
    );
    assert.notEqual(res.status, 0, `identity "${bad}" must be rejected`);
  }

  if (process.platform === 'darwin') {
    const ok = spawnSync(
      'bash',
      ['-c', `source "${helper}"; ha_resolve_macos_sign_identity ""`],
      { encoding: 'utf8' },
    );
    assert.equal(ok.status, 0, `auto-discovery must succeed on macOS: ${ok.stderr}`);
    const id = ok.stdout.trim();
    assert.match(id, /^[0-9A-Fa-f]{40}$/, `expected 40-hex SHA-1 identity, got: ${id}`);
  }
});

test('install-mac.sh does not default to ad-hoc and fails fast on HUMANAGENT_MAC_SIGN_IDENTITY=-', () => {
  const script = path.join(ROOT, 'clients/macos/scripts/install-mac.sh');
  const content = fs.readFileSync(script, 'utf8');
  assert.equal(
    content.includes('HUMANAGENT_MAC_SIGN_IDENTITY:--'),
    false,
    'install-mac.sh must not default HUMANAGENT_MAC_SIGN_IDENTITY to "-"',
  );
  const res = spawnSync('bash', [script], {
    env: { ...process.env, HUMANAGENT_MAC_SIGN_IDENTITY: '-' },
    encoding: 'utf8',
  });
  assert.notEqual(res.status, 0, 'install-mac.sh must reject ad-hoc "-" immediately');
});

test('build-cua-app.sh rejects --identity - and uses shared helper', () => {
  const script = path.join(ROOT, 'scripts/build-cua-app.sh');
  const content = fs.readFileSync(script, 'utf8');
  assert.equal(
    content.includes('macos-codesign.sh'),
    true,
    'build-cua-app.sh must source scripts/lib/macos-codesign.sh',
  );
  const res = spawnSync('bash', [script, '--identity', '-'], { encoding: 'utf8' });
  assert.notEqual(res.status, 0, 'build-cua-app.sh must reject --identity - immediately');
});

test('service_install.rs never uses ad-hoc codesign and enforces strict verification', () => {
  const src = fs.readFileSync(
    path.join(ROOT, 'crates/ha-server/src/daemon/service_install.rs'),
    'utf8',
  );
  assert.equal(
    /"--sign",\s*"-"/.test(src),
    false,
    'service_install.rs must never pass "--sign", "-"',
  );
  assert.equal(
    src.includes('"--verify"') && src.includes('"--strict"') && src.includes('"--deep"'),
    true,
    'service_install.rs must run codesign --verify --strict --deep',
  );
});

test('install-macos-signed.sh is the single fixed workflow and forbids ad-hoc', () => {
  const script = path.join(ROOT, 'scripts/install-macos-signed.sh');
  assert.equal(fs.existsSync(script), true, 'scripts/install-macos-signed.sh must exist');
  const st = fs.statSync(script);
  assert.equal((st.mode & 0o111) !== 0, true, 'scripts/install-macos-signed.sh must be executable');

  const content = fs.readFileSync(script, 'utf8');
  assert.equal(
    content.includes('macos-codesign.sh'),
    true,
    'install-macos-signed.sh must source scripts/lib/macos-codesign.sh',
  );

  const resFlag = spawnSync('bash', [script, '--identity', '-'], { encoding: 'utf8' });
  assert.notEqual(resFlag.status, 0, 'install-macos-signed.sh must reject --identity -');

  const resEnv = spawnSync('bash', [script], {
    env: { ...process.env, HUMANAGENT_MAC_SIGN_IDENTITY: '-' },
    encoding: 'utf8',
  });
  assert.notEqual(resEnv.status, 0, 'install-macos-signed.sh must reject HUMANAGENT_MAC_SIGN_IDENTITY=-');

  const agentsMd = fs.readFileSync(path.join(ROOT, 'AGENTS.md'), 'utf8');
  assert.equal(
    agentsMd.includes('scripts/install-macos-signed.sh'),
    true,
    'AGENTS.md must document scripts/install-macos-signed.sh as the fixed macOS signed workflow',
  );
});
