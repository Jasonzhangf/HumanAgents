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
  assert.ok(found, `VERIFY_UNREACHABLE: humanagent-rs binary not found; build with 'cargo build --bin humanagent-rs' (tried ${candidates.join(', ')})`);
  return found;
}

function resolvePlaywright() {
  if (process.env.PLAYWRIGHT_MODULE_PATH && existsSync(process.env.PLAYWRIGHT_MODULE_PATH)) {
    return process.env.PLAYWRIGHT_MODULE_PATH;
  }
  const candidates = [];
  try {
    const globalRoot = execFileSync('npm', ['root', '-g'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }).trim();
    candidates.push(join(globalRoot, 'playwright', 'index.mjs'));
  } catch {
    // npm may not be available in this shell; fall through to well-known global prefixes.
  }
  candidates.push(
    '/opt/homebrew/lib/node_modules/playwright/index.mjs',
    '/usr/local/lib/node_modules/playwright/index.mjs',
    '/usr/lib/node_modules/playwright/index.mjs',
  );
  const found = candidates.find((p) => existsSync(p));
  assert.ok(found, `VERIFY_UNREACHABLE: playwright module not found; run 'npm install -g playwright && playwright install chromium' (tried ${candidates.join(', ')})`);
  return found;
}

function runVerify(sub, args) {
  const res = spawnSync('bash', [SCRIPT, sub, ...args], { encoding: 'utf8', timeout: 60000 });
  if (res.status !== 0) {
    throw new Error(`verify-humanagent.sh ${sub} failed (exit ${res.status})\nstdout:\n${res.stdout}\nstderr:\n${res.stderr}`);
  }
  return JSON.parse(res.stdout.trim());
}

const bin = resolveBin();
const playwrightModule = resolvePlaywright();
const { chromium } = await import(playwrightModule);

const stamp = `v2e2e-${Date.now()}-${process.pid}`;
const runDir = join(TMP_ROOT, `verify-${stamp}`);
const evidenceDir = join(TMP_ROOT, `evidence-${stamp}`);
mkdirSync(evidenceDir, { recursive: true });

let launched = null;
let browser = null;
try {
  launched = runVerify('launch', ['--run-dir', runDir, '--bin', bin]);
  assert.equal(launched.ok, true, 'launch must succeed');
  const baseUrl = launched.baseUrl;

  // Public UI bundle contract before any browser interaction.
  const rootRes = await fetch(`${baseUrl}/`, { redirect: 'manual', signal: AbortSignal.timeout(5000) });
  assert.ok([301, 302, 303, 307, 308].includes(rootRes.status), `GET / must redirect to /v2/, got HTTP ${rootRes.status}`);
  assert.match(rootRes.headers.get('location') || '', /\/v2\//, 'GET / redirect must target /v2/');

  const wasmRes = await fetch(`${baseUrl}/v2/ha_ui.wasm`, { signal: AbortSignal.timeout(10000) });
  assert.equal(wasmRes.status, 200, 'GET /v2/ha_ui.wasm must return HTTP 200');
  const wasmBytes = Buffer.from(await wasmRes.arrayBuffer());
  assert.equal(wasmBytes.subarray(0, 4).toString('latin1'), '\u0000asm', 'ha_ui.wasm must carry the wasm magic header');
  assert.ok(wasmBytes.length >= 50_000, `ha_ui.wasm unexpectedly small: ${wasmBytes.length} bytes`);

  const version = await (await fetch(`${baseUrl}/v2/ui-version.json`, { signal: AbortSignal.timeout(5000) })).json();
  assert.match(String(version.uiVersion || ''), /^2\./, `unexpected uiVersion: ${version.uiVersion}`);
  assert.ok(version.compatibleApiRange, 'ui-version.json must declare compatibleApiRange');

  browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  const pageErrors = [];
  const wasmResponses = [];
  page.on('pageerror', (err) => pageErrors.push(err.message));
  page.on('response', (res) => {
    const path = new URL(res.url()).pathname;
    if (path.endsWith('/ha_ui.wasm')) wasmResponses.push(res.status());
  });

  await page.goto(`${baseUrl}/v2/`, { waitUntil: 'domcontentloaded' });
  await page.waitForSelector('.ha-ui-v2-shell', { timeout: 15000 });
  await page.waitForSelector('#ha-composer-input', { timeout: 15000 });
  assert.equal(wasmResponses.at(-1), 200, 'browser must load /v2/ha_ui.wasm with HTTP 200');

  // Real user path: submit a chat message through the WASM composer and wait for the fake-provider turn.
  const smokeText = `verify-humanagent v2 smoke check ${Date.now()}`;
  await page.fill('#ha-composer-input', smokeText);
  await page.locator('#ha-composer-input').press('Enter');
  await page.waitForFunction(
    (text) => document.body.innerText.includes(`已完成指令：${text}`),
    smokeText,
    { timeout: 15000 },
  );

  const deadline = Date.now() + 10000;
  let task = null;
  for (;;) {
    const tasksRes = await (await fetch(`${baseUrl}/api/tasks`, { signal: AbortSignal.timeout(5000) })).json();
    task = tasksRes.tasks.find((t) => t.directive === smokeText || t.title === smokeText) || null;
    if (task && task.status === 'succeeded') break;
    assert.ok(Date.now() < deadline, `chat task did not reach succeeded for "${smokeText}"; tasks=${JSON.stringify(tasksRes.tasks.map((t) => [t.title, t.status]))}`);
    await new Promise((r) => setTimeout(r, 100));
  }
  assert.equal(task.status, 'succeeded');

  const liveConclusion = await page.locator('.msg-task-conclusion.is-succeeded').filter({ hasText: `已完成指令：${smokeText}` }).first();
  await liveConclusion.waitFor({ state: 'visible', timeout: 10000 });
  assert.match(await liveConclusion.innerText(), /任务已完成 · 正式结案/, 'real task conclusion must show the succeeded stamp');
  const liveFooter = await liveConclusion.locator('.task-conclusion-footer').innerText();
  assert.equal(liveFooter.trim(), '— ✓ 本轮任务已正式结案 —', 'real task conclusion footer mismatch');

  // Regression proof (real browser + shipped WASM): plain progress replies must not render conclusion chrome,
  // while non-succeeded conclusion records must map to their own outcome copy.
  await page.route(/\/api\/chat\/history(\?|$)/, async (route) => {
    const response = await route.fetch();
    const json = await response.json();
    json.messages = json.messages || [];
    json.messages.push(
      {
        seq: 990001,
        ts: '2026-12-24T07:00:00Z',
        kind: 'chat.message',
        data: {
          role: 'assistant',
          taskId: 'task-verify-plain-progress',
          content: '构建与烟测都通过了，但执行方还没完成安装与真实验收。',
        },
      },
      {
        seq: 990002,
        ts: '2026-12-24T07:01:00Z',
        kind: 'chat.message',
        data: {
          role: 'assistant',
          taskId: 'task-verify-stopped-conclusion',
          content: '本轮任务已停止。',
          isTaskConclusion: true,
          taskOutcome: 'stopped',
        },
      },
    );
    await route.fulfill({ response, json });
  });

  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.waitForSelector('.ha-ui-v2-shell', { timeout: 15000 });
  const plainArticle = page.locator('article.is-plain-assistant').filter({ hasText: '构建与烟测都通过了' }).first();
  await plainArticle.waitFor({ state: 'visible', timeout: 10000 });
  assert.equal(await plainArticle.locator('.task-conclusion-banner').count(), 0, 'plain progress reply must not render a conclusion banner');
  assert.equal(await plainArticle.locator('.task-conclusion-footer').count(), 0, 'plain progress reply must not render a conclusion footer');
  assert.ok(!(await plainArticle.innerText()).includes('正式结案'), 'plain progress reply text must not claim case closure');

  const stoppedArticle = page.locator('article.msg-task-conclusion.is-stopped').filter({ hasText: '本轮任务已停止。' }).first();
  await stoppedArticle.waitFor({ state: 'visible', timeout: 10000 });
  assert.match(await stoppedArticle.innerText(), /任务已停止 · 已结束/, 'stopped conclusion must show its own stamp');
  assert.equal((await stoppedArticle.locator('.task-conclusion-footer').innerText()).trim(), '— ■ 本轮任务已停止 —');

  assert.deepEqual(pageErrors, [], `page errors during V2 UI drive: ${pageErrors.join(' | ')}`);

  await page.screenshot({ path: join(evidenceDir, 'v2_ui_screenshot.png'), fullPage: false });
  writeFileSync(
    join(evidenceDir, 'manifest.json'),
    JSON.stringify({
      ok: true,
      step: 'v2-ui-empirical',
      timestamp: new Date().toISOString(),
      baseUrl,
      taskId: task.taskId,
      taskStatus: task.status,
      wasmBytes: wasmBytes.length,
      uiVersion: version.uiVersion,
      checks: {
        rootRedirectToV2: true,
        wasmMagic: true,
        composerSubmitCreatedTask: true,
        realConclusionRender: true,
        plainProgressHasNoConclusionChrome: true,
        stoppedConclusionOutcomeChrome: true,
      },
      artifacts: ['manifest.json', 'v2_ui_screenshot.png'],
    }, null, 2),
  );

  const cleanup = runVerify('cleanup', ['--run-dir', runDir, '--evidence-dir', evidenceDir]);
  launched = null;
  assert.equal(cleanup.proofSurvived, true, 'evidence proof must survive cleanup');
  const manifest = JSON.parse(readFileSync(join(evidenceDir, 'manifest.json'), 'utf8'));
  console.log(JSON.stringify({ ...manifest, evidenceDir }, null, 2));
} catch (err) {
  console.error(err?.stack || String(err));
  process.exitCode = 1;
} finally {
  if (browser) await browser.close().catch(() => {});
  if (launched) {
    spawnSync('bash', [SCRIPT, 'cleanup', '--run-dir', runDir], { encoding: 'utf8' });
  }
}