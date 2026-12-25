// E2E: React UI (/v3/) and legacy WASM UI (/v2/) coexist on one daemon and switch dynamically.
// Flow: / -> /v2/ with injected switcher -> click switcher -> /v3/ renders & chats ->
// views (board / approvals / settings) render -> theme toggles -> switch back to /v2/ -> / redirects to /v2/.
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { join, resolve } from 'node:path';

const ROOT = resolve(import.meta.dirname, '..', '..');
const SCRIPT = join(ROOT, '.agents/skills/verify-humanagent/scripts/verify-humanagent.sh');
const TMP_ROOT =
  process.env.HA_TMP_ROOT ||
  (existsSync('/Volumes/extension')
    ? '/Volumes/extension/tmp/humanagent'
    : join(homedir(), '.cache/humanagent-verify'));

function resolveBin() {
  const candidates = [
    process.env.HUMANAGENT_BIN,
    join(ROOT, 'target/debug/humanagent-rs'),
    join(ROOT, 'target/release/humanagent-rs'),
  ].filter(Boolean);
  const found = candidates.find((p) => existsSync(p));
  assert.ok(found, `humanagent-rs binary not found; build with 'cargo build --bin humanagent-rs' (tried ${candidates.join(', ')})`);
  return found;
}

function resolvePlaywright() {
  if (process.env.PLAYWRIGHT_MODULE_PATH && existsSync(process.env.PLAYWRIGHT_MODULE_PATH)) {
    return process.env.PLAYWRIGHT_MODULE_PATH;
  }
  const candidates = [];
  for (const npmCmd of ['npm', '/opt/homebrew/bin/npm', '/usr/local/bin/npm']) {
    try {
      const globalRoot = execFileSync(npmCmd, ['root', '-g'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }).trim();
      if (globalRoot) candidates.push(join(globalRoot, 'playwright', 'index.mjs'));
    } catch {
      // npm may be absent; fall back to well-known global prefixes.
    }
  }
  candidates.push(
    '/opt/homebrew/lib/node_modules/playwright/index.mjs',
    '/usr/local/lib/node_modules/playwright/index.mjs',
    '/usr/lib/node_modules/playwright/index.mjs',
    '/Users/fanzhang/.local/lib/node_modules/playwright/index.mjs',
  );
  const found = candidates.find((p) => existsSync(p));
  assert.ok(found, `playwright module not found; run 'npm install -g playwright && playwright install chromium' (tried ${candidates.join(', ')})`);
  return found;
}

function runVerify(sub, args) {
  const res = spawnSync('bash', [SCRIPT, sub, ...args], {
    encoding: 'utf8',
    timeout: 60000,
    env: { ...process.env, HA_TMP_ROOT: TMP_ROOT },
  });
  if (res.status !== 0) {
    throw new Error(`verify-humanagent.sh ${sub} failed (exit ${res.status})\nstdout:\n${res.stdout}\nstderr:\n${res.stderr}`);
  }
  return JSON.parse(res.stdout.trim());
}

const bin = resolveBin();
const playwrightModule = resolvePlaywright();
const { chromium } = await import(playwrightModule);

const stamp = `v3e2e-${Date.now()}-${process.pid}`;
const runDir = join(TMP_ROOT, `verify-${stamp}`);
const evidenceDir = join(TMP_ROOT, `evidence-${stamp}`);
mkdirSync(evidenceDir, { recursive: true });

let launched = null;
let browser = null;
const pageErrors = [];

try {
  launched = runVerify('launch', ['--run-dir', runDir, '--bin', bin]);
  assert.equal(launched.ok, true, 'launch must succeed');
  const baseUrl = launched.baseUrl;

  browser = await chromium.launch({ headless: true });
  const context = await browser.newContext({ viewport: { width: 1360, height: 860 } });
  const page = await context.newPage();
  page.on('pageerror', (err) => pageErrors.push(String(err)));

  // 1. `/` defaults to legacy UI and the legacy page carries the switcher pill.
  await page.goto(`${baseUrl}/`, { waitUntil: 'domcontentloaded' });
  await page.waitForURL(/\/v2\//, { timeout: 10000 });
  const switcher = page.locator('#ha-ui-variant-switcher');
  await switcher.waitFor({ state: 'visible', timeout: 15000 });
  assert.match(await switcher.innerText(), /切换到新版 UI/);
  const modeBefore = await (await context.request.get(`${baseUrl}/api/ui/mode`)).json();
  assert.deepEqual(
    { mode: modeBefore.mode, active: modeBefore.active, legacy: modeBefore.available?.legacy, next: modeBefore.available?.next },
    { mode: 'legacy', active: 'legacy', legacy: true, next: true },
  );
  await page.screenshot({ path: join(evidenceDir, '01-legacy-with-switcher.png') });

  // 2. Click the switcher -> persisted as next, lands on /v3/ React app.
  await switcher.click();
  await page.waitForURL(/\/v3\//, { timeout: 15000 });
  await page.locator('[data-ui-variant="next"]').waitFor({ state: 'visible', timeout: 15000 });
  const modeAfter = await (await context.request.get(`${baseUrl}/api/ui/mode`)).json();
  assert.equal(modeAfter.mode, 'next');
  assert.equal(modeAfter.active, 'next');
  // `/` now points to the React build.
  const rootResp = await context.request.get(`${baseUrl}/`, { maxRedirects: 0 });
  assert.ok([302, 307].includes(rootResp.status()), `expected redirect, got ${rootResp.status()}`);
  assert.match(rootResp.headers().location || '', /^\/v3\//);
  // Sidebar shows global agents (CEO) and projects.
  await page.getByText('HumanAgent', { exact: false }).first().waitFor({ timeout: 10000 });
  await page.getByText('CEO', { exact: false }).first().waitFor({ timeout: 10000 });
  // No switcher pill is injected into the React app.
  assert.equal(await page.locator('#ha-ui-variant-switcher').count(), 0);
  // Build meta carries a real 16-hex buildId.
  const buildId = await page.locator('meta[name="ha-ui-build-id"]').getAttribute('content');
  assert.match(buildId ?? '', /^[0-9a-f]{16}$/);
  await page.screenshot({ path: join(evidenceDir, '02-v3-session.png') });

  // 3. Send a chat message and see the streamed task conclusion appear.
  const composer = page.locator('textarea').first();
  await composer.waitFor({ state: 'visible', timeout: 10000 });
  await composer.fill('E2E 共存切换冒烟验证');
  await composer.press('Enter');
  await page.getByText('已完成指令：E2E 共存切换冒烟验证', { exact: false }).first().waitFor({ timeout: 20000 });
  await page.screenshot({ path: join(evidenceDir, '03-v3-chat-conclusion.png') });

  // 4. Board / approvals / settings views all render.
  await page.getByRole('tab', { name: /任务板/ }).click();
  await page.getByText('任务板', { exact: false }).first().waitFor({ timeout: 10000 });
  await page.getByPlaceholder('搜索标题 / Task ID…').waitFor({ state: 'visible', timeout: 10000 });
  await page.screenshot({ path: join(evidenceDir, '04-v3-board.png') });

  await page.getByRole('tab', { name: /审批/ }).click();
  await page.getByText('审批中心', { exact: false }).first().waitFor({ timeout: 10000 });
  await page.screenshot({ path: join(evidenceDir, '05-v3-approvals.png') });

  await page.getByRole('tab', { name: /设置/ }).click();
  await page.getByText('界面版本 · 新旧共存', { exact: false }).first().waitFor({ timeout: 10000 });
  await page.screenshot({ path: join(evidenceDir, '06-v3-settings.png') });

  // 5. Theme toggle flips data-theme attribute.
  const themeBefore = await page.evaluate(() => document.documentElement.dataset.theme);
  await page.locator('button[title*="主题"]').first().click();
  const themeAfter = await page.evaluate(() => document.documentElement.dataset.theme);
  assert.notEqual(themeBefore, themeAfter, 'theme toggle must flip data-theme');
  await page.screenshot({ path: join(evidenceDir, '07-v3-settings-light.png') });
  await page.locator('button[title*="主题"]').first().click();

  // 6. Switch back to legacy from Settings -> lands on /v2/, `/` redirects to /v2/ again.
  await page.getByRole('button', { name: /切回旧版 UI/ }).click();
  await page.waitForURL(/\/v2\//, { timeout: 15000 });
  await page.locator('#ha-ui-variant-switcher').waitFor({ state: 'visible', timeout: 15000 });
  const modeBack = await (await context.request.get(`${baseUrl}/api/ui/mode`)).json();
  assert.equal(modeBack.mode, 'legacy');
  const rootResp2 = await context.request.get(`${baseUrl}/`, { maxRedirects: 0 });
  assert.ok([302, 307].includes(rootResp2.status()), `expected redirect, got ${rootResp2.status()}`);
  assert.match(rootResp2.headers().location || '', /^\/v2\//);
  await page.screenshot({ path: join(evidenceDir, '08-legacy-again.png') });

  // 7. Invalid mode is rejected and does not alter persisted mode.
  const bad = await context.request.put(`${baseUrl}/api/ui/mode`, { data: { mode: 'bogus' } });
  assert.equal(bad.status(), 400);
  assert.equal((await (await context.request.get(`${baseUrl}/api/ui/mode`)).json()).mode, 'legacy');

  assert.deepEqual(pageErrors, [], `unexpected page errors: ${pageErrors.join(' | ')}`);
  writeFileSync(join(evidenceDir, 'result.json'), JSON.stringify({ ok: true, baseUrl, modeBefore, modeAfter, modeBack, buildId }, null, 2));
  console.log(JSON.stringify({ ok: true, evidenceDir, buildId, checks: 7 }));
} finally {
  if (browser) await browser.close().catch(() => {});
  if (launched) {
    try {
      runVerify('cleanup', ['--run-dir', runDir]);
    } catch {
      // best effort cleanup
    }
  }
  if (process.env.HA_KEEP_EVIDENCE !== '1' && existsSync(evidenceDir)) {
    const resultFile = join(evidenceDir, 'result.json');
    const ok = existsSync(resultFile) && JSON.parse(readFileSync(resultFile, 'utf8')).ok === true;
    if (ok) rmSync(evidenceDir, { recursive: true, force: true });
  }
}
