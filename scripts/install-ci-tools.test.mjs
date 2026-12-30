import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const scratch = '/Volumes/extension/tmp/humanagent';

test('CI installer provisions only the Linux Actions scratch leaf with runner ownership', () => {
  mkdirSync(scratch, { recursive: true });
  const dir = mkdtempSync(join(scratch, 'ci-tools-test-'));
  try {
    const bin = join(dir, 'bin');
    const log = join(dir, 'calls');
    mkdirSync(bin);
    // Doubles isolate package installation. Real Linux ownership is checked
    // separately in a disposable non-root runner, not claimed by this test.
    for (const name of ['sudo', 'python3', 'npm', 'playwright']) {
      writeFileSync(join(bin, name), `#!/usr/bin/env bash\nprintf '%s' '${name}' >> "$CI_TOOLS_LOG"\nprintf ' <%s>' "$@" >> "$CI_TOOLS_LOG"\nprintf '\\n' >> "$CI_TOOLS_LOG"\n`, { mode: 0o755 });
    }
    const baseEnv = { ...process.env, PATH: `${bin}:${process.env.PATH}`, CI_TOOLS_LOG: log };
    const run = (actions, os) => {
      writeFileSync(log, '');
      const result = spawnSync('bash', ['scripts/install-ci-tools.sh'], {
        cwd: root, env: { ...baseEnv, GITHUB_ACTIONS: actions, RUNNER_OS: os }, encoding: 'utf8',
      });
      assert.equal(result.status, 0, result.stderr);
      return readFileSync(log, 'utf8').trim().split('\n');
    };
    const installCalls = [
      'python3 <scripts/install-appsdk-cli.py>',
      'python3 <scripts/install-appsdk-table-engine.py>',
      'npm <install> <-g> <playwright>',
      'playwright <install> <--with-deps> <chromium>',
    ];
    const uid = spawnSync('id', ['-u'], { encoding: 'utf8' }).stdout.trim();
    const gid = spawnSync('id', ['-g'], { encoding: 'utf8' }).stdout.trim();
    assert.deepEqual(run('true', 'Linux'), [
      `sudo <install> <-d> <-m> <0755> <-o> <${uid}> <-g> <${gid}> </Volumes/extension/tmp/humanagent>`,
      ...installCalls,
    ]);
    assert.deepEqual(run('', 'Linux'), installCalls, 'local Linux must not change ownership');
    assert.deepEqual(run('true', 'macOS'), installCalls, 'macOS must not change the local volume');
    assert.deepEqual(run('', ''), installCalls, 'local setup must keep its existing scratch policy');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
