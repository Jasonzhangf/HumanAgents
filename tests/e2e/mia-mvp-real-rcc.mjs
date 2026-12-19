import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const globalModules = execFileSync('npm', ['root', '-g'], { encoding: 'utf8' }).trim();
const { chromium } = await import(join(globalModules, 'playwright', 'index.mjs'));

const dataRoot = mkdtempSync(join(tmpdir(), 'ha-real-rcc-data-'));
const workspaceRoot = mkdtempSync(join(tmpdir(), 'ha-real-rcc-ws-'));
const binPath = process.env.HUMANAGENT_BIN || join(process.cwd(), 'target', 'release', 'humanagent-rs');

const serve = spawn(binPath, [
  'serve',
  '--rcc-url', 'http://127.0.0.1:4444',
  '--data-root', dataRoot,
  '--workspace', workspaceRoot,
  '--ui-root', join(process.cwd(), 'docs', 'ui'),
  '--port', '0',
], { stdio: ['ignore', 'pipe', 'pipe'] });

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
const page = await browser.newPage({ viewport: { width: 1280, height: 720 } });

try {
  await page.goto(baseUrl, { waitUntil: 'domcontentloaded' });
  await page.waitForSelector('#chat-input');

  // 1. Live RCC Simple QA: must answer directly without creating a Task.
  console.log('[real-rcc] step 1: simple QA');
  await page.fill('#chat-input', 'What is 2+2? Reply with just the number 4.');
  await page.click('#send-btn');
  await page.waitForFunction(() => {
    const msgs = Array.from(document.querySelectorAll('.msg.assistant'));
    return msgs.length > 0 && (msgs[0].textContent?.trim().length ?? 0) > 0;
  }, null, { timeout: 300000 });
  const assistantText = await page.locator('.msg.assistant').first().innerText();
  assert.ok(!assistantText.includes('{"kind"'), `raw JSON leaked to chat UI: ${assistantText}`);
  const tasksAfterQa = await fetch(`${baseUrl}/api/tasks`).then((r) => r.json());
  assert.equal(tasksAfterQa.tasks.length, 0, 'simple QA on live RCC must not create a task');

  // 2. Live RCC Real Tool Execution Task: create file via file.write tool and verify on disk + trace drawer.
  console.log('[real-rcc] step 2: file.write tool task');
  await page.fill('#chat-input', 'Please create a new file named hello-rcc.txt in the workspace containing REAL_RCC_E2E_OK.');
  await page.click('#send-btn');
  await page.waitForSelector('.task-card', { timeout: 300000 });
  await page.waitForFunction(() => {
    const cards = Array.from(document.querySelectorAll('.task-card'));
    return cards.some((c) => c.textContent?.includes('已完成'));
  }, null, { timeout: 360000 });
  const written = readFileSync(join(workspaceRoot, 'hello-rcc.txt'), 'utf8');
  assert.ok(written.includes('REAL_RCC_E2E_OK'), `unexpected file content: ${written}`);

  await page.locator('button[data-trace-task]').first().click();
  await page.waitForSelector('#side-panel:not(.hidden) .trace-item', { timeout: 10000 });
  const traceText = await page.locator('#panel-content').innerText();
  assert.ok(traceText.includes('写入文件') || traceText.includes('hello-rcc.txt'), 'trace drawer must show semantic tool execution');
  await page.click('#close-panel-btn');

  // 3. Live RCC Stop: start a long task and stop it cleanly.
  console.log('[real-rcc] step 3: live stop');
  await page.fill('#chat-input', 'Write a detailed 20-section essay about distributed consensus algorithms and verify each section.');
  await page.click('#send-btn');
  await page.waitForSelector('button[data-stop-task]', { timeout: 240000 });
  await page.locator('button[data-stop-task]').first().click();
  await page.waitForFunction(() => document.body.innerText.includes('已收拢停止'), null, { timeout: 15000 });

  console.log(JSON.stringify({ ok: true, mode: 'live-rcc-4444', baseUrl, fileContent: written.trim() }, null, 2));
} catch (err) {
  console.error('PAGE TEXT AT FAILURE:\n', await page.evaluate(() => document.body.innerText).catch(() => ''));
  console.error('CHAT HISTORY AT FAILURE:\n', JSON.stringify(await fetch(`${baseUrl}/api/chat/history`).then((r) => r.json()).catch(() => ({}))));
  throw err;
} finally {
  await browser.close();
  serve.kill('SIGKILL');
  rmSync(dataRoot, { recursive: true, force: true });
  rmSync(workspaceRoot, { recursive: true, force: true });
}
