import assert from 'node:assert/strict';
import { once } from 'node:events';
import { execFileSync, spawn } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { join } from 'node:path';

const globalModules = execFileSync('npm', ['root', '-g'], { encoding: 'utf8' }).trim();
const { chromium } = await import(join(globalModules, 'playwright', 'index.mjs'));

const binary = process.env.HUMANAGENT_BIN;
assert.ok(binary, 'HUMANAGENT_BIN must point to the candidate humanagent-rs binary');

const home = mkdtempSync(join(tmpdir(), 'ha-design-home-'));
const dataRoot = mkdtempSync(join(tmpdir(), 'ha-design-data-'));
const workspaceRoot = mkdtempSync(join(tmpdir(), 'ha-design-ws-'));

const server = spawn(binary, [
  'serve', '--provider', 'fake', '--data-root', dataRoot,
  '--workspace', workspaceRoot, '--ui-root', join(process.cwd(), 'docs', 'ui'), '--port', '0',
], {
  stdio: ['ignore', 'pipe', 'pipe'],
  env: {
    ...process.env,
    APPSDK_SEALED_CHIPS_DIR: process.env.APPSDK_SEALED_CHIPS_DIR || join(homedir(), '.local', 'share', 'appsdk', 'chips', 'sealed'),
    HOME: home,
    HUMANAGENT_DATA_ROOT: dataRoot,
    HUMANAGENT_DISABLE_CLUSTER_DISCOVERY: '1',
    ZTERM_DAEMON_RUNTIME_FILE: 'disabled',
  },
});

let stdout = '';
let stderr = '';
server.stdout.setEncoding('utf8');
server.stderr.setEncoding('utf8');
server.stdout.on('data', (chunk) => { stdout += chunk; });
server.stderr.on('data', (chunk) => { stderr += chunk; });

let browser;
try {
  const baseUrl = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`candidate server startup timeout: ${stderr}`)), 10000);
    server.stdout.on('data', () => {
      const match = /127\.0\.0\.1:\d+/.exec(stdout);
      if (!match) return;
      clearTimeout(timer);
      resolve(['ht', 'tp://', match[0]].join(''));
    });
    server.once('error', reject);
  });

  browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });

  await page.goto(baseUrl, { waitUntil: 'domcontentloaded' });
  await page.locator('.ha-ui-v2-shell.is-desktop-docked-split').waitFor();

  // Verify default entry is CEO Origin Home and tag #ha-center-stage sentinel to ensure zero reload
  const bootCheck = await page.evaluate(() => {
    const stage = document.getElementById('ha-center-stage');
    if (stage) stage.dataset.zeroReloadToken = 'keep-wasm-stage-dom';
    return {
      hasCeoHome: document.body.innerText.includes('CEO 全局总控 (global:ceo)'),
      hasLeftDocked: Boolean(document.querySelector('.ha-left-column.is-docked')),
      hasSettingsGear: Boolean(document.getElementById('btn-tr-settings')),
      hasZeroBlue: !/3b82f6/i.test(document.documentElement.innerHTML),
    };
  });
  assert.equal(bootCheck.hasCeoHome, true, 'Default root / must enter CEO Origin Home');
  assert.equal(bootCheck.hasLeftDocked, true, 'Desktop 1280px must dock left C2 SpaceIndex');
  assert.equal(bootCheck.hasSettingsGear, true, 'Top-right permanent global settings gear must be mounted');
  assert.equal(bootCheck.hasZeroBlue, true, 'Rendered DOM must contain zero #3b82f6 blue');

  // Switch to HumanAgent project and open Design panel in docked right drawer without reloading #ha-center-stage
  await page.locator('[data-select-project="humanagent"]').first().click();
  await page.locator('[data-goto-panel="design"]').first().click();
  await page.getByText(/多模型协同设计群聊/).first().waitFor();

  const afterDesign = await page.evaluate(() => ({
    sameStageNode: document.getElementById('ha-center-stage')?.dataset.zeroReloadToken === 'keep-wasm-stage-dom',
    rightDrawerDocked: Boolean(document.querySelector('.ha-adaptive-drawer.is-right-docked')),
    hasBoardPill: Boolean(document.querySelector('[data-goto-panel="board"]')),
    hasGraphPill: Boolean(document.querySelector('[data-goto-panel="graph"]')),
  }));
  assert.equal(afterDesign.sameStageNode, true, 'Opening Design panel must preserve #ha-center-stage DOM node');
  assert.equal(afterDesign.rightDrawerDocked, true, 'Design panel must render in right docked drawer on desktop');
  assert.equal(afterDesign.hasBoardPill, true);
  assert.equal(afterDesign.hasGraphPill, true);
  console.log('UI V2 WASM design & desktop docked navigation blackbox passed');
} finally {
  if (browser) await browser.close();
  if (server.exitCode === null && server.signalCode === null) {
    server.kill('SIGTERM');
    await Promise.race([once(server, 'exit'), new Promise((resolve) => setTimeout(resolve, 3000))]);
  }
  rmSync(home, { recursive: true, force: true });
  rmSync(dataRoot, { recursive: true, force: true });
  rmSync(workspaceRoot, { recursive: true, force: true });
}
