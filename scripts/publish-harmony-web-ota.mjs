#!/usr/bin/env node
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync, copyFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

const { values: cliArgs } = parseArgs({
  options: {
    'web-dir': { type: 'string' },
    'dist-dir': { type: 'string' },
    'build-only': { type: 'boolean', default: false },
    'manifest-url': { type: 'string' },
  },
  strict: true,
});

const scriptDir = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(scriptDir, '..');
const webDir = cliArgs['web-dir'] ? resolve(cliArgs['web-dir']) : resolve(repoRoot, 'docs/ui/v2');
const distDir = cliArgs['dist-dir']
  ? resolve(cliArgs['dist-dir'])
  : '/Volumes/extension/tmp/humanagent/harmony-ota-dist';
const buildOnly = Boolean(cliArgs['build-only']);

const RELAY_SSH_HOST = process.env.ZTERM_RELAY_SSH_HOST || '159.75.134.56';
const RELAY_SSH_USER = process.env.ZTERM_RELAY_SSH_USER || 'root';
const RELAY_SSH_KEY = process.env.ZTERM_RELAY_SSH_KEY || join(homedir(), '.ssh/claw.pem');
const RELAY_UPDATES_DIR = process.env.ZTERM_RELAY_UPDATES_DIR || '/var/lib/zterm-traversal-relay/updates';
const MANIFEST_NAME = 'humanagent-harmony-web-latest.json';
const RELAY_MANIFEST_URL =
  cliArgs['manifest-url'] ||
  process.env.HA_HARMONY_OTA_MANIFEST_URL ||
  `https://relay.codewhisper.cc:18443/relay/updates/${MANIFEST_NAME}`;

const CORE_FILES = ['index.html', 'styles.css', 'ha_ui.wasm', 'ui-version.json'];

function sha256File(filePath) {
  return createHash('sha256').update(readFileSync(filePath)).digest('hex');
}

function main() {
  const versionMetaPath = join(webDir, 'ui-version.json');
  if (!existsSync(versionMetaPath)) {
    throw new Error(`Missing ui-version.json at ${versionMetaPath}`);
  }
  const uiMeta = JSON.parse(readFileSync(versionMetaPath, 'utf8'));
  const buildId = String(uiMeta.buildId || '').trim();
  if (!buildId) {
    throw new Error(`Invalid ui-version.json (missing buildId): ${versionMetaPath}`);
  }

  const appJsonPath = resolve(repoRoot, 'clients/harmony/AppScope/app.json5');
  const appJson = JSON.parse(readFileSync(appJsonPath, 'utf8'));
  const versionName = String(appJson?.app?.versionName || '').trim();
  const versionCode = Number(appJson?.app?.versionCode || 0);
  if (!versionName || !Number.isSafeInteger(versionCode) || versionCode <= 0) {
    throw new Error(`Invalid clients/harmony/AppScope/app.json5: ${appJsonPath}`);
  }

  for (const rel of CORE_FILES) {
    const full = join(webDir, rel);
    if (!existsSync(full)) {
      throw new Error(`Missing required UI asset: ${full}`);
    }
  }

  mkdirSync(distDir, { recursive: true });
  const stageDir = join(distDir, `stage-${buildId.slice(0, 8)}-${process.pid}`);
  rmSync(stageDir, { recursive: true, force: true });
  mkdirSync(stageDir, { recursive: true });
  for (const rel of CORE_FILES) {
    copyFileSync(join(webDir, rel), join(stageDir, rel));
  }

  const zipName = `humanagent-harmony-web-${versionName}-${buildId.slice(0, 8)}.zip`;
  const zipPath = join(distDir, zipName);
  rmSync(zipPath, { force: true });
  execFileSync('zip', ['-rq', zipPath, ...CORE_FILES], { cwd: stageDir, stdio: 'inherit' });
  rmSync(stageDir, { recursive: true, force: true });

  const sha256 = sha256File(zipPath);
  const size = statSync(zipPath).size;
  const manifest = {
    uiVersion: String(uiMeta.uiVersion || '2.0.0-wasm'),
    apiVersion: String(uiMeta.apiVersion || '1.1.0'),
    compatibleApiRange: String(uiMeta.compatibleApiRange || '>=1.0.0 <2.0.0'),
    versionName,
    versionCode,
    buildId,
    zipUrl: zipName,
    sha256,
    size,
    publishedAt: new Date().toISOString(),
    notes: [],
  };
  const manifestPath = join(distDir, MANIFEST_NAME);
  writeFileSync(manifestPath, `${JSON.stringify(manifest, null, 2)}\n`);

  console.log('[ha-harmony-web-ota] packaged');
  console.log(`- versionName: ${versionName} (${versionCode})`);
  console.log(`- buildId: ${buildId}`);
  console.log(`- zip: ${zipPath}`);
  console.log(`- sha256: ${sha256}`);
  console.log(`- size: ${size}`);

  if (buildOnly) {
    return;
  }

  if (!existsSync(RELAY_SSH_KEY)) {
    throw new Error(`Missing SSH key for relay publish: ${RELAY_SSH_KEY}`);
  }
  execFileSync(
    'scp',
    ['-o', 'IdentitiesOnly=yes', '-i', RELAY_SSH_KEY, manifestPath, zipPath, `${RELAY_SSH_USER}@${RELAY_SSH_HOST}:${RELAY_UPDATES_DIR}/`],
    { stdio: 'inherit' },
  );
  const remoteRaw = execFileSync('curl', ['-fsS', `${RELAY_MANIFEST_URL}?t=${Date.now()}`], { encoding: 'utf8' });
  const remoteManifest = JSON.parse(remoteRaw);
  if (remoteManifest.buildId !== buildId || remoteManifest.sha256 !== sha256) {
    throw new Error(`Relay ${MANIFEST_NAME} mismatch: ${remoteRaw}`);
  }
  const zipUrl = `${RELAY_MANIFEST_URL.replace(new RegExp(`/${MANIFEST_NAME}$`), '')}/${zipName}`;
  execFileSync('curl', ['-fsSI', zipUrl], { stdio: 'inherit' });
  console.log(`[ha-harmony-web-ota] published ${RELAY_MANIFEST_URL}`);
}

main();
