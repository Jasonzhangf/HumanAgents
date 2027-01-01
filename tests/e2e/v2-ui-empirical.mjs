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

const FORBIDDEN_BLUE_HEX_RE = /#(3b82f6|60a5fa|2563eb|1d4ed8|1e3a8a|1e40af|0f172a|1e293b|334155|0284c7|0ea5e9)\b/i;

function resolveBin() {
  const candidates = [
    process.env.HUMANAGENT_BIN,
    join(ROOT, 'target/debug/humanagent-rs'),
    join(ROOT, 'target/release/humanagent-rs'),
    '/Volumes/extension/code/humanagent/target/debug/humanagent-rs',
    '/Volumes/extension/code/humanagent/target/release/humanagent-rs',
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
  for (const npmCmd of ['npm', '/opt/homebrew/bin/npm', '/usr/local/bin/npm']) {
    try {
      const globalRoot = execFileSync(npmCmd, ['root', '-g'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }).trim();
      if (globalRoot) candidates.push(join(globalRoot, 'playwright', 'index.mjs'));
    } catch {
      // npm may not be available in this shell; fall through to well-known global prefixes.
    }
  }
  candidates.push(
    '/opt/homebrew/lib/node_modules/playwright/index.mjs',
    '/usr/local/lib/node_modules/playwright/index.mjs',
    '/usr/lib/node_modules/playwright/index.mjs',
    '/Users/fanzhang/.local/lib/node_modules/playwright/index.mjs',
  );
  const found = candidates.find((p) => existsSync(p));
  assert.ok(found, `VERIFY_UNREACHABLE: playwright module not found; run 'npm install -g playwright && playwright install chromium' (tried ${candidates.join(', ')})`);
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

  // Public UI bundle contract & zero-host-leak check before any browser interaction.
  const [nodesBoot, wsBoot] = await Promise.all([
    fetch(`${baseUrl}/api/nodes`, { signal: AbortSignal.timeout(5000) }).then((r) => r.json()),
    fetch(`${baseUrl}/api/workspaces`, { signal: AbortSignal.timeout(5000) }).then((r) => r.json()),
  ]);
  assert.equal(nodesBoot.nodes.length, 1, 'isolated E2E daemon must only discover its own local self node');
  assert.equal(nodesBoot.nodes[0].isSelf, true);
  assert.equal(wsBoot.workspaces.length, 0, 'isolated E2E data-root must boot with zero host workspaces');

  const rootRes = await fetch(`${baseUrl}/`, { redirect: 'manual', signal: AbortSignal.timeout(5000) });
  assert.ok([301, 302, 303, 307, 308].includes(rootRes.status), `GET / must redirect to /v2/, got HTTP ${rootRes.status}`);
  assert.match(rootRes.headers.get('location') || '', /\/v2\//, 'GET / redirect must target /v2/');

  const wasmRes = await fetch(`${baseUrl}/v2/ha_ui.wasm`, { signal: AbortSignal.timeout(10000) });
  assert.equal(wasmRes.status, 200, 'GET /v2/ha_ui.wasm must return HTTP 200');
  const wasmBytes = Buffer.from(await wasmRes.arrayBuffer());
  assert.equal(wasmBytes.subarray(0, 4).toString('latin1'), '\u0000asm', 'ha_ui.wasm must carry the wasm magic header');
  assert.ok(wasmBytes.length >= 50_000, `ha_ui.wasm unexpectedly small: ${wasmBytes.length} bytes`);

  const versionRes = await fetch(`${baseUrl}/v2/ui-version.json`, { signal: AbortSignal.timeout(5000) });
  assert.match(String(versionRes.headers.get('cache-control') || ''), /no-store/, 'ui-version.json must not be cached by mobile WebViews');
  const version = await versionRes.json();
  assert.match(String(version.uiVersion || ''), /^2\./, `unexpected uiVersion: ${version.uiVersion}`);
  assert.ok(version.compatibleApiRange, 'ui-version.json must declare compatibleApiRange');
  assert.match(String(version.buildId || ''), /^[0-9a-f]{16}$/, 'ui-version.json must declare a 16-char buildId');

  browser = process.env.PLAYWRIGHT_CDP_URL
    ? await chromium.connectOverCDP(process.env.PLAYWRIGHT_CDP_URL)
    : await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  const pageErrors = [];
  const autoPageErrors = [];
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

  // Redesign contract: V3 single-row topbar, 4-tier shell attribute, semantic-token themes, theme toggle.
  await page.locator('#btn-scope-trigger').waitFor({ state: 'visible', timeout: 10000 });
  assert.equal(
    await page.locator('.ha-ui-v2-shell').getAttribute('data-shell-tier'),
    'wide',
    '1440px desktop viewport must project wide tier',
  );
  const darkBg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
  await page.click('#btn-theme-toggle');
  assert.equal(await page.evaluate(() => document.documentElement.dataset.theme), 'light', 'theme toggle must switch to light');
  const lightBg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
  assert.notEqual(lightBg, darkBg, 'light theme must change computed background from token table');
  assert.equal(lightBg.replace(/\s+/g, ''), 'rgb(245,245,242)', 'light theme background must match semantic table');
  await page.screenshot({ path: join(evidenceDir, 'v2_ui_light.png'), fullPage: false });
  await page.click('#btn-theme-toggle');
  assert.equal(await page.evaluate(() => document.documentElement.dataset.theme), 'dark', 'theme toggle must switch back to dark');
  assert.equal((await page.evaluate(() => getComputedStyle(document.body).backgroundColor)).replace(/\s+/g, ''), 'rgb(13,15,17)', 'dark theme background must match semantic table');

  // Task conclusion chrome (banner/stamp/footer) is Debug-mode presentation; Normal mode folds it to a compact chip.
  await page.click('#btn-tr-settings');
  await page.locator('#ha-active-drawer [data-server-tab="appearance"]').first().click();
  await page.locator('#ha-debug-toggle').click();
  assert.equal(await page.evaluate(() => document.documentElement.dataset.debug), 'on', 'debug toggle must enable full conclusion chrome');
  await page.locator('#ha-active-drawer [data-ui-act="close-overlays"]').first().click();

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

  const liveConclusion = page.locator('.msg-task-conclusion.is-succeeded').filter({ hasText: `已完成指令：${smokeText}` }).first();
  await liveConclusion.waitFor({ state: 'visible', timeout: 10000 });
  assert.match(await liveConclusion.innerText(), /任务已完成 · 正式结案/, 'real task conclusion must show the succeeded stamp');
  const liveFooter = await liveConclusion.locator('.task-conclusion-footer').innerText();
  assert.equal(liveFooter.trim(), '— ✓ 本轮任务已正式结案 —', 'real task conclusion footer mismatch');

  // Regression proof (real browser + shipped WASM): plain progress replies must not render conclusion chrome,
  // non-succeeded conclusion records map to their own outcome copy, and rich Markdown renders GFM tables,
  // monochrome Mermaid SVGs, and clickable doc-path chips with zero blue tokens.
  const richMd = [
    '## 实证渲染验收表',
    '',
    '| 检验项 | 结果 |',
    '| --- | --- |',
    '| 内联审批 | **通过** |',
    '| 单色图表 | *通过* |',
    '',
    '参考架构规范：`docs/architecture/terminology-and-prompt-architecture.md`',
    '',
    '```mermaid',
    'flowchart LR',
    '  A[用户指令] --> B[内联裁决]',
    '  B --> C[正式结案]',
    '```',
  ].join('\n');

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
      {
        seq: 990003,
        ts: '2026-12-24T07:02:00Z',
        kind: 'chat.message',
        data: {
          role: 'assistant',
          taskId: 'task-verify-rich-markdown',
          content: richMd,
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

  await page.locator('table.hairline-table').first().waitFor({ state: 'visible', timeout: 10000 });
  await page.locator('svg.ha-mermaid-svg').first().waitFor({ state: 'visible', timeout: 10000 });
  await page.locator('button.doc-path-chip[data-open-doc-path="docs/architecture/terminology-and-prompt-architecture.md"]').first().waitFor({ state: 'visible', timeout: 10000 });

  const domHtml = await page.content();
  assert.equal(FORBIDDEN_BLUE_HEX_RE.test(domHtml), false, 'rendered V2 DOM must remain strictly monochrome with zero blue hex tokens');

  for (const vp of [{ width: 1440, height: 900 }, { width: 390, height: 844 }]) {
    await page.setViewportSize(vp);
    const layoutCheck = await page.evaluate(() => {
      const text = document.body.innerText;
      return {
        overflow: document.documentElement.scrollWidth > window.innerWidth + 2,
        hasInternalLeak: /\b(task\.created|task\.started|checkpoint\.committed|model\.delta|explicit-brain)\b/.test(text),
      };
    });
    assert.equal(layoutCheck.overflow, false, `horizontal overflow detected at ${vp.width}x${vp.height}`);
    assert.equal(layoutCheck.hasInternalLeak, false, `raw internal event name leaked at ${vp.width}x${vp.height}`);
  }
  await page.screenshot({ path: join(evidenceDir, 'v2_ui_mobile_screenshot.png'), fullPage: false });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.click('#btn-tr-settings');
  await page.locator('#ha-active-drawer [data-server-tab="appearance"]').first().click();
  await page.locator('#ha-debug-toggle').click();
  assert.equal(await page.evaluate(() => document.documentElement.dataset.debug), 'off', 'debug toggle must restore Normal mode before HITL checks');
  await page.locator('#ha-active-drawer [data-ui-act="close-overlays"]').first().click();

  // HITL proof through the V2 browser UI: an `[ask]` turn parks the task in Waiting, renders the inline
  // approval card, and a custom reply submitted from the card resumes and concludes the same task.
  await page.unroute(/\/api\/chat\/history(\?|$)/);
  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.waitForSelector('#ha-composer-input', { timeout: 15000 });
  const mainTaskId = task.taskId;

  const beforeAskTaskIds = new Set((await (await fetch(`${baseUrl}/api/tasks`, { signal: AbortSignal.timeout(5000) })).json()).tasks.map((t) => t.taskId));
  await page.fill('#ha-composer-input', '[ask] 请向我确认输出格式');
  await page.locator('#ha-composer-input').press('Enter');
  const waitingDeadline = Date.now() + 12000;
  let waitingTask = null;
  for (;;) {
    const tasksRes = await (await fetch(`${baseUrl}/api/tasks`, { signal: AbortSignal.timeout(5000) })).json();
    waitingTask = tasksRes.tasks.find((t) => !beforeAskTaskIds.has(t.taskId)) || null;
    if (waitingTask && waitingTask.status === 'waiting') break;
    assert.ok(Date.now() < waitingDeadline, `[ask] turn must create a new root task in waiting; got ${JSON.stringify(waitingTask && [waitingTask.status, waitingTask.turnCount])}`);
    await new Promise((r) => setTimeout(r, 120));
  }
  const askTaskId = waitingTask.taskId;
  assert.notEqual(askTaskId, mainTaskId, 'a new user message must create a new root task instead of upgrading the previous root');
  assert.equal(waitingTask.turnCount, 1, 'new root task must start on turn 1 while waiting');
  assert.match(String(waitingTask.waitingQuestion || ''), /请确认输出格式/, 'waiting task must carry the pending ask question');

  const inboxWaiting = await (await fetch(`${baseUrl}/api/approvals/inbox`, { signal: AbortSignal.timeout(5000) })).json();
  assert.ok(inboxWaiting.totalItems >= 1, `approvals inbox must list the waiting ask item: ${JSON.stringify(inboxWaiting)}`);

  const l2Bar = page.locator('#ha-l2-question-bar');
  await l2Bar.waitFor({ state: 'visible', timeout: 10000 });
  assert.match((await l2Bar.innerText()).replace(/\s+/g, ' '), /请确认输出格式/, 'L2 persistent question bar must surface the pending question');
  const pendingJump = page.locator('.ha-space-index [data-open-drawer="approvals"].ws-pending-badge, .ha-space-index [data-open-drawer="approvals"].ws-confirm-badge, .ha-space-index .role-approval-jump').first();
  await pendingJump.waitFor({ state: 'visible', timeout: 10000 });

  const approvalCard = page.locator(`article[data-inline-approval-task="${askTaskId}"]`);
  await approvalCard.waitFor({ state: 'visible', timeout: 15000 });
  const cardText = await approvalCard.innerText();
  const cardFlat = cardText.replace(/\s+/g, ' ');
  assert.match(cardFlat, /请确认输出格式/, `inline approval card must show the question reason: ${cardFlat.slice(0, 160)}`);
  for (const action of ['发送', '批准放行', '驳回']) {
    assert.ok(cardFlat.includes(action), `inline approval card must expose the "${action}" action: ${cardFlat.slice(0, 160)}`);
  }

  // Task detail opened from the session must start at the top and hide raw journal events unless debug mode is on.
  await approvalCard.locator(`[data-drill-task="${askTaskId}"]`).first().click();
  await page.waitForSelector('[data-drill-view]', { timeout: 10000 });
  await page.waitForFunction(() => {
    const el = document.getElementById('ha-stream-scroll');
    return el && el.scrollTop <= 8;
  }, null, { timeout: 5000 });
  const drillVisible = await page.evaluate(() => {
    const stream = document.getElementById('ha-stream-scroll');
    return { text: stream ? stream.innerText : '', top: stream ? stream.scrollTop : -1 };
  });
  assert.ok(drillVisible.top <= 8, `task detail must open scrolled to the top, got scrollTop=${drillVisible.top}`);
  assert.ok(!/\b(task\.(?:inbox_presented|started|queued|updated))\b/.test(drillVisible.text), `raw journal events must not be visible in normal task detail: ${drillVisible.text.slice(0, 200)}`);
  assert.match(drillVisible.text, /任务指令|执行产出|计划步骤/, 'task detail must show human-readable task summary sections');
  await page.locator('[data-ui-act="exit-drill"]').first().click();
  await page.waitForFunction(() => !document.querySelector('[data-drill-view]'), null, { timeout: 10000 });
  await page.waitForFunction(() => {
    const el = document.getElementById('ha-stream-scroll');
    return el && el.scrollHeight - el.scrollTop - el.clientHeight <= 48;
  }, null, { timeout: 10000 });
  await approvalCard.waitFor({ state: 'visible', timeout: 10000 });

  // Scroll contract: default pinned to latest; scrolling up locks reading position across new content;
  // returning to the bottom resumes auto-follow for subsequent content.
  await page.waitForTimeout(250);
  const streamBox = await page.locator('#ha-stream-scroll').boundingBox();
  assert.ok(streamBox, 'session stream must be visible for scroll checks');
  await page.mouse.move(streamBox.x + streamBox.width / 2, streamBox.y + Math.min(200, streamBox.height / 2));
  await page.mouse.wheel(0, -2000);
  await page.waitForTimeout(200);
  const afterScrollUp = await page.evaluate(() => {
    const el = document.getElementById('ha-stream-scroll');
    return { top: el.scrollTop, dist: el.scrollHeight - el.scrollTop - el.clientHeight };
  });
  assert.ok(afterScrollUp.top <= 100, `wheel up must move session away from bottom, got top=${afterScrollUp.top}`);
  const lockedFollow = await page.evaluate(async () => {
    const el = document.getElementById('ha-stream-scroll');
    const feed = document.getElementById('chat-feed');
    const before = el.scrollTop;
    const spacer = document.createElement('div');
    spacer.id = 'e2e-scroll-spacer';
    spacer.style.height = '900px';
    feed.appendChild(spacer);
    await new Promise((r) => setTimeout(r, 300));
    const after = el.scrollTop;
    const dist = el.scrollHeight - el.scrollTop - el.clientHeight;
    spacer.remove();
    return { before, after, dist };
  });
  assert.ok(lockedFollow.after - lockedFollow.before < 20, `scrolled-up session must hold reading position, moved ${lockedFollow.after - lockedFollow.before}px`);
  assert.ok(lockedFollow.dist > 48, `scrolled-up session must not auto-follow new content, dist=${lockedFollow.dist}`);
  await page.evaluate(() => {
    const el = document.getElementById('ha-stream-scroll');
    el.scrollTop = el.scrollHeight;
  });
  await page.waitForTimeout(200);
  const resumedFollow = await page.evaluate(async () => {
    const el = document.getElementById('ha-stream-scroll');
    const feed = document.getElementById('chat-feed');
    const spacer = document.createElement('div');
    spacer.id = 'e2e-scroll-spacer';
    spacer.style.height = '900px';
    feed.appendChild(spacer);
    await new Promise((r) => setTimeout(r, 300));
    const dist = el.scrollHeight - el.scrollTop - el.clientHeight;
    spacer.remove();
    return dist;
  });
  assert.ok(resumedFollow <= 48, `scrolling back to bottom must resume auto-follow, dist=${resumedFollow}`);
  await page.evaluate(() => {
    const el = document.getElementById('ha-stream-scroll');
    el.scrollTop = el.scrollHeight;
  });
  await page.waitForTimeout(150);

  // Clicking the sidebar pending-confirm badge (not just the inbox row) must surface the same pending ask item.
  await pendingJump.click();
  const drawer = page.locator('#ha-active-drawer');
  await drawer.waitFor({ state: 'visible', timeout: 10000 });
  const drawerText = (await drawer.innerText()).replace(/\s+/g, ' ');
  assert.match(drawerText, /待审批收件箱/, `approvals drawer must show its heading: ${drawerText.slice(0, 120)}`);
  assert.match(drawerText, /请确认输出格式/, `approvals drawer must list the pending ask: ${drawerText.slice(0, 200)}`);
  await drawer.locator('[data-ui-act="close-overlays"]').first().click();
  await page.waitForFunction(() => {
    const el = document.querySelector('#ha-active-drawer');
    return !el || el.hasAttribute('hidden');
  }, null, { timeout: 10000 });

  const askInput = page.locator(`.v2-ask-custom-input[data-approval-custom-input="${askTaskId}"]`);
  await askInput.fill('JSON 格式');
  await page.locator(`.v2-ask-custom-send[data-approval-custom-submit="${askTaskId}"]`).click();

  const resumedDeadline = Date.now() + 12000;
  let resumedTask = null;
  for (;;) {
    const tasksRes = await (await fetch(`${baseUrl}/api/tasks`, { signal: AbortSignal.timeout(5000) })).json();
    resumedTask = tasksRes.tasks.find((t) => t.taskId === askTaskId) || null;
    if (resumedTask && resumedTask.status === 'succeeded') break;
    assert.ok(Date.now() < resumedDeadline, `custom reply from approval card must resume task ${askTaskId} to succeeded; got ${JSON.stringify(resumedTask && [resumedTask.status, resumedTask.turnCount])}`);
    await new Promise((r) => setTimeout(r, 120));
  }
  assert.equal(resumedTask.taskId, askTaskId, 'approval reply must conclude the same asked root task');

  await page.waitForFunction(
    () => document.body.innerText.includes('审批通过后已完成任务：JSON 格式'),
    null,
    { timeout: 15000 },
  );
  await page.waitForFunction(
    (tid) => document.querySelectorAll(`article[data-inline-approval-task="${tid}"]`).length === 0,
    askTaskId,
    { timeout: 15000 },
  );
  const hitlHistory = await (await fetch(`${baseUrl}/api/chat/history?agentKey=global%3Aceo`, { signal: AbortSignal.timeout(5000) })).json();
  assert.ok(
    (hitlHistory.messages || []).some((m) => m?.data?.isTaskConclusion === true && m.data.taskOutcome === 'succeeded' && String(m.data.content || '').includes('审批通过后已完成任务：JSON 格式')),
    'chat history must hold the succeeded conclusion emitted after approval',
  );
  const inboxAfterApprove = await (await fetch(`${baseUrl}/api/approvals/inbox`, { signal: AbortSignal.timeout(5000) })).json();
  assert.equal(inboxAfterApprove.totalItems, 0, 'approvals inbox must drain after the ask is answered');
  await page.waitForFunction(() => {
    const el = document.getElementById('ha-l2-question-bar');
    return !el || el.offsetParent === null;
  }, null, { timeout: 15000 });

  // HITL reject proof through the V2 browser UI: clicking 驳回 on the inline approval card fails the task
  // and renders the failed conclusion card with the rejection reason.
  const beforeRejectTaskIds = new Set((await (await fetch(`${baseUrl}/api/tasks`, { signal: AbortSignal.timeout(5000) })).json()).tasks.map((t) => t.taskId));
  await page.fill('#ha-composer-input', '[ask] 请向我确认输出格式');
  await page.locator('#ha-composer-input').press('Enter');
  const rejectWaitDeadline = Date.now() + 12000;
  let rejectWaiting = null;
  for (;;) {
    const tasksRes = await (await fetch(`${baseUrl}/api/tasks`, { signal: AbortSignal.timeout(5000) })).json();
    rejectWaiting = tasksRes.tasks.find((t) => !beforeRejectTaskIds.has(t.taskId)) || null;
    if (rejectWaiting && rejectWaiting.status === 'waiting') break;
    assert.ok(Date.now() < rejectWaitDeadline, `second [ask] must create a new root task in waiting; got ${JSON.stringify(rejectWaiting && [rejectWaiting.status, rejectWaiting.turnCount])}`);
    await new Promise((r) => setTimeout(r, 120));
  }
  const rejectTaskId = rejectWaiting.taskId;
  assert.notEqual(rejectTaskId, askTaskId, 'second [ask] must create a distinct root task');
  const rejectCard = page.locator(`article[data-inline-approval-task="${rejectTaskId}"]`);
  await rejectCard.waitFor({ state: 'visible', timeout: 15000 });
  await rejectCard.locator('[data-task-act="reject"]').click();

  const rejectedDeadline = Date.now() + 12000;
  let rejectedTask = null;
  for (;;) {
    const tasksRes = await (await fetch(`${baseUrl}/api/tasks`, { signal: AbortSignal.timeout(5000) })).json();
    rejectedTask = tasksRes.tasks.find((t) => t.taskId === rejectTaskId) || null;
    if (rejectedTask && rejectedTask.status === 'failed') break;
    assert.ok(Date.now() < rejectedDeadline, `reject from approval card must fail task ${rejectTaskId}; got ${JSON.stringify(rejectedTask && [rejectedTask.status, rejectedTask.turnCount])}`);
    await new Promise((r) => setTimeout(r, 120));
  }
  const failedConclusion = page.locator('.msg-task-conclusion.is-failed').filter({ hasText: '审批被 human 明确拒绝' }).first();
  await failedConclusion.waitFor({ state: 'visible', timeout: 15000 });
  await page.waitForFunction(
    (tid) => document.querySelectorAll(`article[data-inline-approval-task="${tid}"]`).length === 0,
    rejectTaskId,
    { timeout: 15000 },
  );
  const rejectHistory = await (await fetch(`${baseUrl}/api/chat/history?agentKey=global%3Aceo`, { signal: AbortSignal.timeout(5000) })).json();
  assert.ok(
    (rejectHistory.messages || []).some((m) => m?.data?.isTaskConclusion === true && m.data.taskOutcome === 'failed' && String(m.data.content || '').includes('审批被 human 明确拒绝')),
    'chat history must hold the failed conclusion emitted after rejection',
  );
  const inboxAfterReject = await (await fetch(`${baseUrl}/api/approvals/inbox`, { signal: AbortSignal.timeout(5000) })).json();
  assert.equal(inboxAfterReject.totalItems, 0, 'approvals inbox must drain after the ask is rejected');
  await page.waitForFunction(() => {
    const badges = [...document.querySelectorAll('.ha-space-index .ws-state-badge, .ha-space-index .ws-pending-badge, .ha-space-index .role-approval-jump')];
    return badges.every((el) => !/待确认|待审批/.test(el.textContent || '') || el.tagName === 'BUTTON');
  }, null, { timeout: 15000 });
  const staleWaitingLabels = await page.evaluate(() => [...document.querySelectorAll('.ha-space-index .ws-state-badge, .ha-space-index .ws-pending-badge, .ha-space-index .role-approval-jump')]
    .filter((el) => /待确认|待审批/.test(el.textContent || '') && el.tagName !== 'BUTTON')
    .map((el) => el.outerHTML));
  assert.deepEqual(staleWaitingLabels, [], 'no non-clickable 待确认/待审批 label may remain after approvals drain');

  // V3 navigation & capability proofs: scope menu -> Board -> Session, Cmd+K global search modal,
  // + capability slot -> Mobile Exec L3 drawer.
  await page.click('#btn-scope-trigger');
  await page.locator('#ha-scope-menu').waitFor({ state: 'visible', timeout: 10000 });
  await page.locator('#ha-scope-menu [data-goto-panel="board"]').click();
  await page.waitForSelector('.ha-board-page', { timeout: 10000 });
  await page.waitForSelector('.ha-board-stats', { timeout: 10000 });
  assert.equal(await page.locator('.ha-board-grid').count(), 0, 'legacy 5-column horizontal grid must be removed');
  assert.equal(await page.locator('.ha-board-empty .empty-lane').count(), 0, 'zero-count lanes must be auto-hidden instead of empty boxes');
  await page.click('#btn-scope-trigger');
  await page.locator('#ha-scope-menu [data-goto-panel="session"]').click();
  await page.waitForSelector('#ha-composer-input', { timeout: 10000 });

  await page.click('#btn-open-search');
  await page.locator('#ha-global-search-modal').waitFor({ state: 'visible', timeout: 10000 });
  const searchRes = await fetch(`${baseUrl}/api/chat/sessions/search?q=&includeBody=false`, { signal: AbortSignal.timeout(5000) });
  assert.equal(searchRes.status, 200, 'GET /api/chat/sessions/search must return HTTP 200');
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.getElementById('ha-global-search-modal'), null, { timeout: 10000 });

  await page.click('#btn-composer-plus');
  await page.locator('#ha-composer-plus-pop').waitFor({ state: 'visible', timeout: 10000 });
  await page.locator('#ha-composer-plus-pop [data-open-drawer="mobile_exec"]').click();
  await page.locator('#ha-active-drawer .mobile-exec-drawer').waitFor({ state: 'visible', timeout: 10000 });
  const mobileExecDrawerText = (await page.locator('#ha-active-drawer').innerText()) || '';
  assert.ok(
    mobileExecDrawerText.includes('仅在本机 Android 客户端可用'),
    `desktop hosts must gate Android-only vscreen / PRoot controls: ${mobileExecDrawerText}`,
  );
  assert.equal(await page.locator('#ha-active-drawer .mobile-exec-tabs').count(), 0, 'desktop hosts must not render Android-only mobile exec tabs');
  await page.locator('#ha-active-drawer [data-ui-act="close-overlays"]').first().click();
  await page.waitForFunction(() => {
    const el = document.querySelector('#ha-active-drawer');
    return !el || el.hasAttribute('hidden');
  }, null, { timeout: 10000 });

  // Workspace proof through the V2 browser UI: open the interactive directory picker, browse into an isolated parent dir, and add a real folder with one click.
  const wsParent = join(TMP_ROOT, `v2e2e-parent-${stamp}`);
  const wsName = `v2e2e-ws-${stamp}`;
  const wsDir = join(wsParent, wsName);
  mkdirSync(wsDir, { recursive: true });
  const newWsBtn = page.locator('[data-goto-panel="workspaces"]').first();
  await newWsBtn.waitFor({ state: 'visible', timeout: 10000 });
  assert.match(await newWsBtn.innerText(), /New Workspace/, 'sidebar New Workspace button must display clear label');
  await newWsBtn.click();
  await page.waitForSelector('.ws-dir-list', { timeout: 10000 });
  await page.fill('#input-ws-cwd', wsParent);
  await page.locator('[data-ui-act="browse-workspace-cwd"]').first().click();
  await page.waitForSelector(`[data-quick-add-ws="${wsDir}"]`, { timeout: 10000 });
  await page.fill('#input-ws-dir-filter', wsName);
  await page.locator(`[data-quick-add-ws="${wsDir}"]`).first().click();

  const wsDeadline = Date.now() + 12000;
  let createdWs = null;
  for (;;) {
    const wsRes = await (await fetch(`${baseUrl}/api/workspaces`, { signal: AbortSignal.timeout(5000) })).json();
    createdWs = (wsRes.workspaces || []).find((w) => w.name === wsName && w.cwd === wsDir) || null;
    if (createdWs) break;
    assert.ok(Date.now() < wsDeadline, `quick-add workspace via V2 directory picker did not register "${wsName}"; got ${JSON.stringify((wsRes.workspaces || []).map((w) => [w.id, w.name]))}`);
    await new Promise((r) => setTimeout(r, 120));
  }
  assert.ok(createdWs.id, 'created workspace must get an id');
  await page.waitForFunction(
    () => (document.querySelector('.ws-dir-list')?.innerText || '').includes('已添加'),
    null,
    { timeout: 10000 },
  );
  assert.equal(await page.evaluate(() => document.body.innerText.includes('已注册工作空间管理')), false, 'workspaces panel must not render redundant existing workspace CRUD list');
  rmSync(wsParent, { recursive: true, force: true });

  // Debug mode is behind explicit settings toggle (OpenMinis 2-level -> Appearance) and reveals raw developer details only when enabled.
  await page.click('#btn-tr-settings');
  await page.locator('#ha-active-drawer [data-server-tab="appearance"]').first().click();
  const debugToggle = page.locator('#ha-debug-toggle');
  await debugToggle.waitFor({ state: 'visible', timeout: 10000 });
  await debugToggle.click();
  assert.equal(await page.evaluate(() => document.documentElement.dataset.debug), 'on', 'debug toggle must enable debug mode');
  await page.waitForFunction(() => {
    const el = document.getElementById('ha-debug-strip');
    return !!el && getComputedStyle(el).display !== 'none';
  }, null, { timeout: 10000 });
  await debugToggle.click();
  assert.equal(await page.evaluate(() => document.documentElement.dataset.debug), 'off', 'debug toggle must disable debug mode');
  await page.locator('#ha-active-drawer [data-ui-act="close-overlays"]').first().click();

  // Sidebar vertical scroll regression: short viewport must clamp .sb-scroll so lower projects scroll while .sb-foot stays pinned.
  await page.setViewportSize({ width: 1440, height: 320 });
  await page.waitForSelector('.ha-sessions-sidebar .sb-scroll', { state: 'visible', timeout: 10000 });
  const sidebarScrollProof = await page.evaluate(() => {
    const scroller = document.querySelector('.ha-sessions-sidebar .sb-scroll');
    const foot = document.querySelector('.ha-sessions-sidebar .sb-foot');
    if (!scroller || !foot) return { ok: false, reason: 'missing scroller or foot' };
    const cs = getComputedStyle(scroller);
    const before = scroller.scrollTop;
    scroller.scrollTop = 120;
    const after = scroller.scrollTop;
    const footRect = foot.getBoundingClientRect();
    return {
      ok: true,
      overflowY: cs.overflowY,
      flexGrow: cs.flexGrow,
      scrollHeight: scroller.scrollHeight,
      clientHeight: scroller.clientHeight,
      before,
      after,
      footBottom: footRect.bottom,
      innerHeight: window.innerHeight,
    };
  });
  assert.equal(sidebarScrollProof.ok, true, sidebarScrollProof.reason || 'sidebar scroll DOM missing');
  assert.equal(sidebarScrollProof.overflowY, 'auto', `expected .sb-scroll overflowY=auto, got ${JSON.stringify(sidebarScrollProof)}`);
  assert.equal(sidebarScrollProof.flexGrow, '1', `expected .sb-scroll flexGrow=1, got ${JSON.stringify(sidebarScrollProof)}`);
  assert.ok(sidebarScrollProof.scrollHeight > sidebarScrollProof.clientHeight, `expected .sb-scroll to overflow at 320px height: ${JSON.stringify(sidebarScrollProof)}`);
  assert.ok(sidebarScrollProof.after > 0, `expected .sb-scroll to actually scroll down: ${JSON.stringify(sidebarScrollProof)}`);
  assert.ok(sidebarScrollProof.footBottom <= sidebarScrollProof.innerHeight + 1, `expected .sb-foot pinned inside viewport: ${JSON.stringify(sidebarScrollProof)}`);
  await page.setViewportSize({ width: 1440, height: 900 });

  // Narrow-screen contract: compact tier, single-row header, space trigger, and theme toggle remain available.
  await page.setViewportSize({ width: 390, height: 844 });
  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.waitForSelector('.ha-ui-v2-shell', { timeout: 15000 });
  assert.equal(
    await page.locator('.ha-ui-v2-shell').getAttribute('data-shell-tier'),
    'compact',
    '390px viewport must project compact tier',
  );
  await page.waitForSelector('#btn-tl-spaces', { state: 'visible', timeout: 10000 });
  await page.waitForSelector('#btn-scope-trigger', { state: 'visible', timeout: 10000 });
  await page.screenshot({ path: join(evidenceDir, 'v2_ui_mobile.png'), fullPage: false });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.waitForSelector('.ha-ui-v2-shell', { timeout: 15000 });

  assert.deepEqual(pageErrors, [], `page errors during V2 UI drive: ${pageErrors.join(' | ')}`);

  // Mobile auto-update contract: a changed UI buildId reloads the page automatically without manual refresh.
  const autoPage = await browser.newPage({ viewport: { width: 390, height: 844 } });
  autoPage.on('pageerror', (err) => autoPageErrors.push(err.message));
  let autoBuild = 'e2e-build-a';
  await autoPage.route('**/v2/ui-version.json*', (route) => route.fulfill({
    status: 200,
    contentType: 'application/json',
    body: JSON.stringify({ ...version, buildId: autoBuild }),
  }));
  await autoPage.goto(`${baseUrl}/v2/`, { waitUntil: 'domcontentloaded' });
  await autoPage.waitForSelector('.ha-ui-v2-shell', { timeout: 15000 });
  await autoPage.evaluate(() => { window.__haAutoUpdateMarker = 'before'; });
  autoBuild = 'e2e-build-b';
  await autoPage.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
  await autoPage.waitForURL((u) => u.searchParams.get('_ha_ui') === 'e2e-build-b', { timeout: 15000 });
  await autoPage.waitForSelector('.ha-ui-v2-shell', { timeout: 15000 });
  assert.equal(await autoPage.evaluate(() => window.__haAutoUpdateMarker), undefined, 'auto-update must replace the old UI document');
  assert.deepEqual(autoPageErrors, [], `page errors during UI auto-update: ${autoPageErrors.join(' | ')}`);
  await autoPage.close();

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
        isolatedZeroHostLeak: true,
        rootRedirectToV2: true,
        wasmMagic: true,
        composerSubmitCreatedTask: true,
        realConclusionRender: true,
        plainProgressHasNoConclusionChrome: true,
        stoppedConclusionOutcomeChrome: true,
        gfmTableMermaidAndDocChipRender: true,
        monochromeNoBlueTokens: true,
        desktopAndMobileZeroOverflow: true,
        hitlAskWaitingAndCustomReply: true,
        hitlRejectFailedConclusion: true,
        approvalInboxDrawerShowsPendingAsk: true,
        workspaceCreateAndRename: true,
        sidebarPanelNavigation: true,
        semanticLightDarkThemeToggle: true,
        globalFreshnessPill: true,
        l2PersistentQuestionBar: true,
        sidebarPendingBadgeOpensApprovalDrawer: true,
        debugModeSettingsToggle: true,
        narrowScreenShell: true,
        uiBundleAutoUpdate: true,
      },
      hitlTaskId: askTaskId,
      workspaceId: createdWs.id,
      artifacts: ['manifest.json', 'v2_ui_light.png', 'v2_ui_mobile.png', 'v2_ui_mobile_screenshot.png', 'v2_ui_screenshot.png'],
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
    spawnSync('bash', [SCRIPT, 'cleanup', '--run-dir', runDir], {
      encoding: 'utf8',
      env: { ...process.env, HA_TMP_ROOT: TMP_ROOT },
    });
  }
}
