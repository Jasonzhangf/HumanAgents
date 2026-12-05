import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const { chromium } = await import('/opt/homebrew/lib/node_modules/playwright/index.mjs');

const dataRoot = mkdtempSync(join(tmpdir(), 'ha-mia-data-'));
const workspaceRoot = mkdtempSync(join(tmpdir(), 'ha-mia-ws-'));
const customBin = process.env.HUMANAGENT_BIN;
const cliPath = join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js');
const spawnCmd = customBin || process.execPath;
const spawnArgs = customBin
  ? [
      'serve',
      '--provider', 'fake',
      '--data-root', dataRoot,
      '--workspace', workspaceRoot,
      '--ui-root', join(process.cwd(), 'docs', 'ui'),
      '--port', '0',
    ]
  : [
      cliPath,
      'serve',
      '--provider', 'fake',
      '--data-root', dataRoot,
      '--workspace', workspaceRoot,
      '--ui-root', join(process.cwd(), 'docs', 'ui'),
      '--port', '0',
    ];

const serve = spawn(spawnCmd, spawnArgs, { stdio: ['ignore', 'pipe', 'pipe'] });

let stdout = '';
let stderr = '';
serve.stdout.setEncoding('utf8');
serve.stderr.setEncoding('utf8');
serve.stdout.on('data', (c) => { stdout += c; });
serve.stderr.on('data', (c) => { stderr += c; });

const baseUrl = await new Promise((resolve, reject) => {
  const timer = setTimeout(() => reject(new Error(`serve timeout: ${stderr}`)), 10000);
  serve.stdout.on('data', () => {
    const m = /http:\/\/127\.0\.0\.1:\d+/.exec(stdout);
    if (!m) return;
    clearTimeout(timer);
    resolve(m[0]);
  });
  serve.once('error', reject);
});

const browser = await chromium.launch({ headless: true });

try {
  const page = await browser.newPage({ viewport: { width: 1280, height: 720 } });
  await page.goto(baseUrl, { waitUntil: 'domcontentloaded' });
  await page.waitForSelector('#chat-input');

  // Gate 1: Complex task with transient retry executes to succeeded on same taskId.
  await page.fill('#chat-input', '实现并验证重试任务 [retry]');
  await page.click('#send-btn');
  await page.waitForFunction(() => {
    const text = document.body.innerText;
    return text.includes('已完成') && text.includes('已自动退避重试');
  }, { timeout: 15000 });
  const tasksAfterG1 = await fetch(`${baseUrl}/api/tasks`).then((r) => r.json());
  assert.equal(tasksAfterG1.tasks.length, 1);
  assert.equal(tasksAfterG1.tasks[0].status, 'succeeded');
  assert.equal(tasksAfterG1.tasks[0].retryCount, 2);

  // Gate 2: Simple QA answers directly without creating a task; complex directive dispatches with no second confirm.
  await page.fill('#chat-input', '什么是 HumanAgent？');
  await page.click('#send-btn');
  await page.waitForFunction(() => document.body.innerText.includes('已直接回答：什么是 HumanAgent？'), { timeout: 10000 });
  const tasksAfterQa = await fetch(`${baseUrl}/api/tasks`).then((r) => r.json());
  assert.equal(tasksAfterQa.tasks.length, 1, 'simple QA must not create a task');

  await page.fill('#chat-input', '重构配置加载器');
  await page.click('#send-btn');
  await page.waitForFunction(() => document.body.innerText.includes('已完成指令：重构配置加载器'), { timeout: 10000 });
  const tasksAfterComplex = await fetch(`${baseUrl}/api/tasks`).then((r) => r.json());
  assert.equal(tasksAfterComplex.tasks.length, 2, 'complex directive must create task without confirmation modal');

  // Gate 4: ask.user -> waiting -> inline answer -> same taskId resumes to succeeded.
  await page.fill('#chat-input', '执行需要确认的任务 [ask]');
  await page.click('#send-btn');
  await page.waitForSelector('.waiting-form input', { timeout: 10000 });
  const waitingTaskId = await page.getAttribute('.waiting-form', 'data-waiting-task');
  assert.ok(waitingTaskId);
  await page.fill('.waiting-form input', 'JSON 格式');
  await page.click('.waiting-form button[type="submit"]');
  await page.waitForFunction(() => document.body.innerText.includes('已根据补充信息完成任务：JSON 格式'), { timeout: 10000 });
  const resumedTask = await fetch(`${baseUrl}/api/tasks/${encodeURIComponent(waitingTaskId)}`).then((r) => r.json());
  assert.equal(resumedTask.task.status, 'succeeded');
  assert.equal(resumedTask.task.taskId, waitingTaskId);

  // Gate 3: Desktop 1280x720 & Mobile 390x844 semantic Chinese stages, no raw internal event names, no horizontal overflow.
  for (const vp of [{ width: 1280, height: 720 }, { width: 390, height: 844 }]) {
    await page.setViewportSize(vp);
    const check = await page.evaluate(() => {
      const text = document.body.innerText;
      return {
        overflow: document.documentElement.scrollWidth > window.innerWidth + 2,
        hasStage: text.includes('已完成'),
        hasInternalLeak: /\b(task\.created|task\.started|checkpoint\.committed|model\.delta|explicit-brain)\b/.test(text),
      };
    });
    assert.equal(check.overflow, false, `horizontal overflow at ${vp.width}x${vp.height}`);
    assert.equal(check.hasStage, true, `missing semantic stage at ${vp.width}x${vp.height}`);
    assert.equal(check.hasInternalLeak, false, `internal event leaked at ${vp.width}x${vp.height}`);
  }

  // Gate 5: Single-page entry, vertical sidebar (CEO default workspace + add Workspace->Project->Agents), Project Overview, Debug context drawer, and read-only trace drawer.
  await page.setViewportSize({ width: 1280, height: 720 });
  assert.equal(await page.locator('.agent-stack .agent-row').count(), 1, 'default workspace must start with CEO only');
  await page.click('#add-ws-btn');
  await page.waitForSelector('#ws-modal:not(.hidden) .ws-modal-dialog #ws-modal-form', { timeout: 5000 });
  const modalOpaque = await page.evaluate(() => {
    const dlg = document.querySelector('#ws-modal .ws-modal-dialog');
    const bg = dlg ? getComputedStyle(dlg).backgroundColor : '';
    return Boolean(bg && bg !== 'rgba(0, 0, 0, 0)' && bg !== 'transparent');
  });
  assert.equal(modalOpaque, true, 'workspace modal dialog must have an opaque background to prevent overlap');
  await page.fill('#ws-modal-cwd', dataRoot);
  const autoWsName = await page.inputValue('#ws-modal-name');
  assert.ok(autoWsName.length > 0, 'workspace name must auto-fill from cwd basename');
  await page.click('#ws-modal-form button[type="submit"]');
  await page.waitForFunction(() => document.querySelectorAll('.agent-stack .agent-row').length >= 4, null, { timeout: 10000 });
  await page.locator('[data-edit-ws]').first().click();
  await page.waitForSelector('#ws-modal:not(.hidden) #ws-modal-form', { timeout: 5000 });
  await page.fill('#ws-modal-name', 'E2E Renamed WS');
  await page.click('#ws-modal-form button[type="submit"]');
  await page.waitForFunction(() => document.body.innerText.includes('E2E Renamed WS'), null, { timeout: 10000 });
  await page.locator('#open-context-btn').click();
  await page.waitForSelector('#side-panel:not(.hidden) .ctx-layer', { timeout: 10000 });
  assert.equal(await page.locator('#side-panel .ctx-layer').count(), 5, 'Debug context drawer must show 5 ordered layers');
  await page.click('#close-panel-btn');

  await page.locator('[data-select-proj]').first().click();
  await page.waitForSelector('#project-overview:not(.hidden) .overview-card', { timeout: 10000 });
  await page.locator('[data-select-agent]').first().click();

  await page.locator('button[data-trace-task]').first().click();
  await page.waitForSelector('#side-panel:not(.hidden) .trace-item', { timeout: 10000 });
  const traceWriteButtons = await page.locator('#panel-content button').count();
  assert.equal(traceWriteButtons, 0, 'read-only trace drawer must not contain write action buttons');

  console.log(JSON.stringify({ ok: true, gatesPassed: 5, baseUrl }, null, 2));
} finally {
  await browser.close();
  serve.kill('SIGTERM');
  rmSync(dataRoot, { recursive: true, force: true });
  rmSync(workspaceRoot, { recursive: true, force: true });
}
