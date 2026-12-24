import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';

const TMP_ROOT =
  process.env.HA_TMP_ROOT ||
  (existsSync('/Volumes/extension')
    ? '/Volumes/extension/tmp/humanagent'
    : join(homedir(), '.cache/humanagent-verify'));
mkdirSync(TMP_ROOT, { recursive: true });

let playwrightPath = process.env.PLAYWRIGHT_MODULE_PATH;
if (!playwrightPath || !existsSync(playwrightPath)) {
  const candidates = [];
  for (const npmCmd of ['npm', '/opt/homebrew/bin/npm', '/usr/local/bin/npm']) {
    try {
      const root = execFileSync(npmCmd, ['root', '-g'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }).trim();
      if (root) candidates.push(join(root, 'playwright', 'index.mjs'));
    } catch {
      // fall through
    }
  }
  candidates.push(
    '/opt/homebrew/lib/node_modules/playwright/index.mjs',
    '/usr/local/lib/node_modules/playwright/index.mjs',
    '/usr/lib/node_modules/playwright/index.mjs',
  );
  playwrightPath = candidates.find((p) => existsSync(p));
}
assert.ok(playwrightPath, 'VERIFY_UNREACHABLE: playwright module not found');
const { chromium } = await import(playwrightPath);

const isolatedHome = mkdtempSync(join(TMP_ROOT, 'ha-real-rcc-home-'));
const dataRoot = mkdtempSync(join(TMP_ROOT, 'ha-real-rcc-data-'));
const workspaceRoot = mkdtempSync(join(TMP_ROOT, 'ha-real-rcc-ws-'));
const binPath = process.env.HUMANAGENT_BIN || join(process.cwd(), 'target', 'release', 'humanagent-rs');
const sealedDir =
  process.env.APPSDK_SEALED_CHIPS_DIR ||
  (existsSync(join(homedir(), '.local/share/appsdk/chips/sealed'))
    ? join(homedir(), '.local/share/appsdk/chips/sealed')
    : '/Users/fanzhang/.local/share/appsdk/chips/sealed');

const serve = spawn(binPath, [
  'serve',
  '--rcc-url', 'http://127.0.0.1:4444',
  '--data-root', dataRoot,
  '--workspace', workspaceRoot,
  '--ui-root', join(process.cwd(), 'docs', 'ui'),
  '--port', '0',
], {
  stdio: ['ignore', 'pipe', 'pipe'],
  env: {
    ...process.env,
    HOME: isolatedHome,
    HUMANAGENT_DATA_ROOT: dataRoot,
    ZTERM_DAEMON_RUNTIME_FILE: 'disabled',
    HUMANAGENT_DISABLE_CLUSTER_DISCOVERY: '1',
    APPSDK_SEALED_CHIPS_DIR: sealedDir,
  },
});

let stdout = '';
let stderr = '';
serve.stdout.setEncoding('utf8');
serve.stderr.setEncoding('utf8');
serve.stdout.on('data', (c) => { stdout += c; });
serve.stderr.on('data', (c) => { stderr += c; });

const baseUrl = await new Promise((resolve, reject) => {
  const timer = setTimeout(() => reject(new Error(`serve timeout: ${stderr}`)), 15000);
  serve.stdout.on('data', () => {
    const m = /http:\/\/127\.0\.0\.1:\d+/.exec(stdout);
    if (!m) return;
    clearTimeout(timer);
    resolve(m[0]);
  });
  serve.once('error', reject);
});

const browser = await chromium.launch({ headless: true });
const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });

try {
  await page.goto(`${baseUrl}/v2/`, { waitUntil: 'domcontentloaded' });
  await page.waitForSelector('.ha-ui-v2-shell', { timeout: 15000 });
  await page.waitForSelector('#ha-composer-input', { timeout: 15000 });

  // 1. Live RCC Simple QA via V2 WASM composer
  console.log('[real-rcc] step 1: simple QA');
  await page.fill('#ha-composer-input', 'What is 2+2? Reply with just the number 4.');
  await page.locator('#ha-composer-input').press('Enter');
  await page.waitForFunction(() => {
    const msgs = Array.from(document.querySelectorAll('article.msg.assistant'));
    return msgs.length > 0 && (msgs[0].textContent?.trim().length ?? 0) > 0;
  }, null, { timeout: 300000 });
  const assistantText = await page.locator('article.msg.assistant').first().innerText();
  assert.ok(!assistantText.includes('{"kind"'), `raw JSON leaked to chat UI: ${assistantText}`);

  // 2. Live RCC Real Tool Execution Task in isolated onboarded workspace
  console.log('[real-rcc] step 2: file write tool task');
  const wsRes = await fetch(`${baseUrl}/api/op/workspace/new`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ op: 'create', name: 'RealRccWS', cwd: workspaceRoot }),
  }).then((r) => r.json());
  const projectId = wsRes.workspace.projects[0].id;
  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.waitForSelector('.ha-ui-v2-shell', { timeout: 15000 });
  await page.locator(`[data-select-project="${projectId}"]`).first().click();
  await page.waitForSelector('#ha-composer-input', { timeout: 10000 });

  await page.fill('#ha-composer-input', 'Please create a new file named hello-rcc.txt in the workspace containing REAL_RCC_E2E_OK.');
  await page.locator('#ha-composer-input').press('Enter');
  await page.waitForFunction(() => document.body.innerText.includes('正式结案') || document.body.innerText.includes('REAL_RCC_E2E_OK'), null, { timeout: 360000 });
  const written = readFileSync(join(workspaceRoot, 'hello-rcc.txt'), 'utf8');
  assert.ok(written.includes('REAL_RCC_E2E_OK'), `unexpected file content: ${written}`);

  console.log(JSON.stringify({ ok: true, mode: 'live-rcc-4444', baseUrl, fileContent: written.trim() }, null, 2));
} catch (err) {
  console.error('PAGE TEXT AT FAILURE:\n', await page.evaluate(() => document.body.innerText).catch(() => ''));
  console.error('CHAT HISTORY AT FAILURE:\n', JSON.stringify(await fetch(`${baseUrl}/api/chat/history`).then((r) => r.json()).catch(() => ({}))));
  throw err;
} finally {
  await browser.close();
  serve.kill('SIGTERM');
  rmSync(isolatedHome, { recursive: true, force: true });
  rmSync(dataRoot, { recursive: true, force: true });
  rmSync(workspaceRoot, { recursive: true, force: true });
}
