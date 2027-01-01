import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';

const repoRoot = join(import.meta.dirname, '..', '..', '..');
const scriptPath = join(repoRoot, 'scripts', 'publish-harmony-web-ota.mjs');

test('publish-harmony-web-ota.mjs --build-only generates valid manifest and zip with matching sha256', () => {
  const distDir = `/Volumes/extension/tmp/humanagent/test-harmony-ota-dist-${process.pid}`;
  rmSync(distDir, { recursive: true, force: true });
  mkdirSync(distDir, { recursive: true });
  try {
    execFileSync(process.execPath, [scriptPath, '--build-only', '--dist-dir', distDir], {
      cwd: repoRoot,
      stdio: 'pipe',
    });
    const manifestPath = join(distDir, 'humanagent-harmony-web-latest.json');
    assert.ok(existsSync(manifestPath));
    const manifest = JSON.parse(readFileSync(manifestPath, 'utf8'));
    assert.ok(manifest.buildId && manifest.buildId.length >= 8);
    assert.ok(manifest.versionName && manifest.versionCode > 0);
    assert.match(manifest.sha256, /^[a-f0-9]{64}$/);
    const zipPath = join(distDir, manifest.zipUrl);
    assert.ok(existsSync(zipPath));
    const actualSha = createHash('sha256').update(readFileSync(zipPath)).digest('hex');
    assert.equal(actualSha, manifest.sha256);
    assert.ok(manifest.size > 0);
  } finally {
    rmSync(distDir, { recursive: true, force: true });
  }
});
