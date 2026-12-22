import assert from 'node:assert/strict';
import { once } from 'node:events';
import { execFileSync, spawn } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { join } from 'node:path';

const globalModules = execFileSync('npm', ['root', '-g'], { encoding: 'utf8' }).trim();
const { chromium } = await import(join(globalModules, 'playwright', 'index.mjs'));

const binary = process.env.HUMANAGENT_BIN;
assert.ok(binary, 'HUMANAGENT_BIN must point to the candidate humanagent-rs binary');

const screenshotDir = process.env.HA_SCREENSHOT_DIR || '';
if (screenshotDir) {
  mkdirSync(screenshotDir, { recursive: true });
}
async function saveShot(page, name) {
  if (!screenshotDir) return;
  await page.screenshot({ path: join(screenshotDir, name), fullPage: false });
}

const home = mkdtempSync(join(tmpdir(), 'ha-ui-fix-home-'));
const dataRoot = mkdtempSync(join(tmpdir(), 'ha-ui-fix-data-'));
const workspaceRoot = mkdtempSync(join(tmpdir(), 'ha-ui-fix-ws-'));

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
      const match = /http:\/\/127\.0\.0\.1:\d+/.exec(stdout);
      if (!match) return;
      clearTimeout(timer);
      resolve(match[0]);
    });
    server.once('error', reject);
  });

  browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1400, height: 800 } });

  // Complete first-run daemon permissions onboarding if it pops up on macOS so no modal intercepts clicks.
  const docResp = await page.goto(baseUrl, { waitUntil: 'domcontentloaded' });
  const docCacheCtrl = docResp?.headers()?.['cache-control'] || '';
  assert.ok(docCacheCtrl.includes('no-store'), `index.html must include no-store Cache-Control, got ${docCacheCtrl}`);
  const appJsResp = await page.evaluate(async () => {
    const r = await fetch('/app.js?v=1.2.0');
    return { status: r.status, cacheControl: r.headers.get('cache-control') || '' };
  });
  assert.equal(appJsResp.status, 200);
  assert.ok(
    appJsResp.cacheControl.includes('no-cache') && appJsResp.cacheControl.includes('must-revalidate'),
    `app.js must revalidate cleanly, got ${appJsResp.cacheControl}`,
  );
  await page.locator('#agent-tab-panel:not(.hidden) .pc-overview').waitFor();
  await page.waitForTimeout(300);
  const permCompleteBtn = page.locator('#ws-modal:not(.hidden) #perm-complete-btn');
  if (await permCompleteBtn.count() > 0) {
    await permCompleteBtn.click();
    await page.locator('#ws-modal.hidden').waitFor({ state: 'attached', timeout: 5000 });
  } else {
    const closeSettingsBtn = page.locator('#ws-modal:not(.hidden) [data-close-settings-modal]');
    if (await closeSettingsBtn.count() > 0) {
      await closeSettingsBtn.first().click();
      await page.locator('#ws-modal.hidden').waitFor({ state: 'attached', timeout: 5000 });
    }
  }

  // a) Space-aware Project Center tabs & flat 2-pane switching (no 3-pane split):
  //    - Overview opens full-width (`#agent-session` hidden) at 1400x800 and 900x800 with all 9 tabs (`overview`..`browser`) visible and no `More`
  //    - Narrower viewport overflows ONLY genuinely overflowing tabs into `More` while `Session` stays pinned
  //    - Dynamic resize updates cleanly
  const tabsWideExpanded = await page.evaluate(() => {
    const allTabs = [...document.querySelectorAll('#pc-tabs-row button.tool-tab[data-panel]')];
    const visibleTabs = allTabs.filter((b) => !b.classList.contains('pc-tab-overflowed') && b.getBoundingClientRect().width > 0).map((b) => b.dataset.panel);
    const overflowed = allTabs.filter((b) => b.classList.contains('pc-tab-overflowed')).map((b) => b.dataset.panel);
    const moreHidden = document.getElementById('pc-more-wrap')?.classList.contains('hidden');
    const sessionHidden = document.getElementById('agent-session')?.classList.contains('hidden');
    const panelHidden = document.getElementById('agent-tab-panel')?.classList.contains('hidden');
    return { visibleTabs, overflowed, moreHidden, sessionHidden, panelHidden };
  });
  assert.equal(tabsWideExpanded.sessionHidden, true, 'when Project Center tab is open, #agent-session must stay hidden (no 3-pane split)');
  assert.equal(tabsWideExpanded.panelHidden, false, '#agent-tab-panel must be visible');
  assert.deepEqual(
    tabsWideExpanded.visibleTabs,
    ['overview', 'board', 'members', 'graph', 'design', 'bugs', 'tickets', 'patrol', 'browser'],
    'wide Project Center (1400px) must show all 9 tabs directly',
  );
  assert.deepEqual(tabsWideExpanded.overflowed, [], 'wide Project Center must not overflow any tab');
  assert.equal(tabsWideExpanded.moreHidden, true, 'More dropdown must stay hidden when all 9 tabs fit');
  await saveShot(page, 'e2e-01-tabs-wide-1400.png');

  await page.setViewportSize({ width: 900, height: 800 });
  await page.waitForTimeout(180);
  const tabsAt900 = await page.evaluate(() => {
    const allTabs = [...document.querySelectorAll('#pc-tabs-row button.tool-tab[data-panel]')];
    const visibleTabs = allTabs.filter((b) => !b.classList.contains('pc-tab-overflowed') && b.getBoundingClientRect().width > 0).map((b) => b.dataset.panel);
    const overflowed = allTabs.filter((b) => b.classList.contains('pc-tab-overflowed')).map((b) => b.dataset.panel);
    const moreHidden = document.getElementById('pc-more-wrap')?.classList.contains('hidden');
    return { visibleTabs, overflowed, moreHidden };
  });
  assert.equal(tabsAt900.visibleTabs.length, 9, '900px full-pane Project Center must show all 9 tabs');
  assert.deepEqual(tabsAt900.overflowed, [], '900px full-pane must not overflow');
  assert.equal(tabsAt900.moreHidden, true, 'More must stay hidden at 900px full-pane');

  await page.setViewportSize({ width: 520, height: 800 });
  await page.waitForTimeout(180);
  const tabsAt520 = await page.evaluate(() => {
    const row = document.getElementById('pc-tabs-row');
    const rowRight = row ? row.getBoundingClientRect().right : 0;
    const allTabs = [...document.querySelectorAll('#pc-tabs-row button.tool-tab[data-panel]')];
    const visible = allTabs.filter((b) => !b.classList.contains('pc-tab-overflowed') && b.getBoundingClientRect().width > 0);
    const overflowed = allTabs.filter((b) => b.classList.contains('pc-tab-overflowed')).map((b) => b.dataset.panel);
    const moreHidden = document.getElementById('pc-more-wrap')?.classList.contains('hidden');
    const visibleMoreItems = [...document.querySelectorAll('#pc-more-menu [data-panel-more]:not(.hidden)')].map((b) => b.getAttribute('data-panel-more'));
    const maxVisibleRight = Math.max(0, ...visible.map((b) => b.getBoundingClientRect().right));
    return {
      visibleCount: visible.length,
      overflowed,
      moreHidden,
      visibleMoreItems,
      clipped: rowRight > 0 && maxVisibleRight > rowRight + 2,
    };
  });
  assert.ok(tabsAt520.visibleCount >= 4, 'medium 520px viewport must keep fitting tabs visible');
  assert.ok(tabsAt520.overflowed.length > 0 && tabsAt520.overflowed.length < 9, 'medium 520px viewport must overflow only non-fitting tabs');
  assert.equal(tabsAt520.moreHidden, false, 'More dropdown must show when tabs overflow at 520px');
  assert.deepEqual(tabsAt520.visibleMoreItems, tabsAt520.overflowed, 'More menu must list exact overflowing tabs');
  assert.equal(tabsAt520.clipped, false, 'visible tabs must not clip past #pc-tabs-row');

  // Resize back to 900px and confirm overflow clears dynamically
  await page.setViewportSize({ width: 900, height: 800 });
  await page.waitForTimeout(180);
  const tabsRestored900 = await page.evaluate(() => ({
    overflowed: [...document.querySelectorAll('#pc-tabs-row button.tool-tab[data-panel].pc-tab-overflowed')].length,
    moreHidden: document.getElementById('pc-more-wrap')?.classList.contains('hidden'),
  }));
  assert.equal(tabsRestored900.overflowed, 0, 'resizing back to 900px must dynamically un-overflow all tabs');
  assert.equal(tabsRestored900.moreHidden, true, 'More must hide again after resizing up');

  // Create a real project workspace & tasks via real backend APIs for Project Center accuracy & cross-agent checks
  const setupProject = await page.evaluate(async (wsRoot) => {
    const wsRes = await fetch('/api/op/workspace/new', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ op: 'create', name: 'E2E-Center', cwd: wsRoot }),
    });
    if (!wsRes.ok) throw new Error(`POST /api/op/workspace/new failed: ${wsRes.status}`);
    const wsJson = await wsRes.json();
    const projId = wsJson.workspace.projects[0].id;
    const explicitKey = `${projId}:explicit`;

    const bugRes = await fetch('/api/op/bug/new', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ op: 'create', projectId: projId, kind: 'feature', title: 'E2E Feature', description: 'Project Center E2E feature' }),
    });
    if (!bugRes.ok) throw new Error(`POST /api/op/bug/new failed: ${bugRes.status}`);
    const bugJson = await bugRes.json();
    const bugId = bugJson.bug?.bugId || bugJson.bugId;

    // Pause explicit & implicit agents so active/stopped/failed/succeeded tasks stay deterministic
    const implicitKey = `${projId}:implicit`;
    await fetch(`/api/op/agent/${encodeURIComponent(explicitKey)}`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ op: 'pause', paused: true }),
    });
    await fetch(`/api/op/agent/${encodeURIComponent(implicitKey)}`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ op: 'pause', paused: true }),
    });

    // Active root goal -> Implicit leader -> active Worker + Reviewer (dependsOn) + terminal Succeeded/Stopped/Failed children
    const tRootRes = await fetch('/api/tasks', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ title: '活跃主目标节点', directive: '推进活跃目标', projectId: projId, agentKey: explicitKey }),
    });
    if (!tRootRes.ok) throw new Error(`POST /api/tasks (root) failed: ${tRootRes.status}`);
    const tRoot = await tRootRes.json();

    const lRes = await fetch(`/api/tasks/${encodeURIComponent(tRoot.taskId)}/kernel-tool`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        tool: 'task.create',
        arguments: {
          title: '活跃Leader调度',
          directive: '拆解执行子任务',
          taskKind: 'work',
          bugIds: bugId ? [bugId] : [],
        },
      }),
    });
    const lOut = await lRes.json();
    if (!lOut.ok) throw new Error(`task.create leader failed: ${lOut.output}`);
    const leaderId = JSON.parse(lOut.output).taskId;

    const wRes = await fetch(`/api/tasks/${encodeURIComponent(leaderId)}/kernel-tool`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        tool: 'task.create',
        arguments: {
          title: '活跃Worker子任务',
          directive: '执行子任务',
          subagentRole: 'worker',
          taskKind: 'work',
          bugIds: bugId ? [bugId] : [],
        },
      }),
    });
    const wOut = await wRes.json();
    if (!wOut.ok) throw new Error(`task.create worker failed: ${wOut.output}`);
    const workerId = JSON.parse(wOut.output).taskId;

    const rRes = await fetch(`/api/tasks/${encodeURIComponent(leaderId)}/kernel-tool`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        tool: 'task.create',
        arguments: {
          title: '活跃Reviewer子任务',
          directive: '审查子任务',
          subagentRole: 'reviewer',
          taskKind: 'search',
          dependsOn: [workerId],
        },
      }),
    });
    const rOut = await rRes.json();
    if (!rOut.ok) throw new Error(`task.create reviewer failed: ${rOut.output}`);
    const reviewerId = JSON.parse(rOut.output).taskId;

    // Terminal Succeeded child (created on tRoot with taskKind: 'simple' so close_task_by_actor succeeds cleanly)
    const okChildRes = await fetch(`/api/tasks/${encodeURIComponent(tRoot.taskId)}/kernel-tool`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        tool: 'task.create',
        arguments: {
          title: '已成功子任务',
          directive: '已完成验证',
          taskKind: 'simple',
        },
      }),
    });
    const okChildOut = await okChildRes.json();
    if (!okChildOut.ok) throw new Error(`task.create okChild failed: ${okChildOut.output}`);
    const okChildId = JSON.parse(okChildOut.output).taskId;
    const closeOkRes = await fetch(`/api/op/task/${encodeURIComponent(okChildId)}`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ op: 'close', actor: explicitKey, note: '已完成交付' }),
    });
    if (!closeOkRes.ok) throw new Error(`close okChild failed: ${closeOkRes.status} ${await closeOkRes.text()}`);

    // Terminal Stopped child
    const stopChildRes = await fetch(`/api/tasks/${encodeURIComponent(tRoot.taskId)}/kernel-tool`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        tool: 'task.create',
        arguments: {
          title: '已停止子任务',
          directive: '待停止',
          taskKind: 'simple',
        },
      }),
    });
    const stopChildOut = await stopChildRes.json();
    if (!stopChildOut.ok) throw new Error(`task.create stopChild failed: ${stopChildOut.output}`);
    const stopChildId = JSON.parse(stopChildOut.output).taskId;
    const stopRes = await fetch(`/api/op/task/${encodeURIComponent(stopChildId)}`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ op: 'stop', reason: 'e2e stop' }),
    });
    if (!stopRes.ok) throw new Error(`stop stopChild failed: ${stopRes.status} ${await stopRes.text()}`);

    // Terminal Failed child
    const failChildRes = await fetch(`/api/tasks/${encodeURIComponent(tRoot.taskId)}/kernel-tool`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        tool: 'task.create',
        arguments: {
          title: '已失败子任务',
          directive: '触发失败',
          taskKind: 'simple',
        },
      }),
    });
    const failChildOut = await failChildRes.json();
    if (!failChildOut.ok) throw new Error(`task.create failChild failed: ${failChildOut.output}`);
    const failChildId = JSON.parse(failChildOut.output).taskId;
    const failRes = await fetch(`/api/tasks/${encodeURIComponent(tRoot.taskId)}/kernel-tool`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ tool: 'task.close', arguments: { taskId: failChildId, outcome: 'failed', summary: '模拟失败交付' } }),
    });
    const failOut = await failRes.json();
    if (!failOut.ok) throw new Error(`turn.end failChild failed: ${failOut.output}`);
    const failStatusRes = await fetch(`/api/tasks/${encodeURIComponent(failChildId)}?view=compact`);
    const failStatusJson = await failStatusRes.json();

    return { projId, explicitKey, implicitKey, tRootId: tRoot.taskId, leaderId, workerId, reviewerId, failStatus: failStatusJson?.task?.status, failStage: failStatusJson?.task?.stage, failOut };
  }, workspaceRoot);

  // b) Unified bottom `.live-zone`: active intake / task streaming (`tool.started` / `model.text` / live card) in `.live-zone`
  await page.locator('.session-nav-tab[data-panel="session"]').click();
  await page.locator('#agent-session:not(.hidden)').waitFor();
  assert.equal(
    await page.evaluate(() => document.getElementById('agent-tab-panel')?.classList.contains('hidden')),
    true,
    'switching to Session tab must hide #agent-tab-panel (no 3-pane split)',
  );

  const pauseCeo = await page.evaluate(async () => {
    const r = await fetch('/api/op/agent/global%3Aceo', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ op: 'pause', paused: true }),
    });
    return r.ok;
  });
  assert.equal(pauseCeo, true, 'pause CEO agent for live-zone test');

  await page.locator('#chat-input').fill('build live zone feature');
  await page.locator('#send-btn').click();
  await page.locator('details.live-zone .task-card', { hasText: 'build live zone feature' }).waitFor({ timeout: 8000 });

  // Also emit tool.call (`tool.started`) + `model.text` on the live CEO task via real kernel-tool / task journal check
  const liveTaskId = await page.evaluate(async () => {
    const r = await fetch('/api/agents/global%3Aceo/state');
    const j = await r.json();
    const live = (j.tasks || []).find((t) => t.title && t.title.includes('build live zone feature'));
    if (!live) return null;
    await fetch(`/api/tasks/${encodeURIComponent(live.taskId)}/kernel-tool`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        tool: 'task.progress',
        arguments: { summary: '正在执行流式检查', currentStep: 'live-stream-check' },
      }),
    });
    return live.taskId;
  });
  assert.ok(liveTaskId, 'live CEO task must exist');
  await page.waitForTimeout(350);

  const liveZoneCheck = await page.evaluate(() => {
    const lz = document.querySelector('details.live-zone');
    const js = document.getElementById('focused-task-journal-stream');
    return {
      liveZoneOpen: Boolean(lz && lz.open),
      liveZoneText: lz?.textContent || '',
      hasJournalStreamInsideLiveZone: Boolean(lz && js && lz.contains(js)),
    };
  });
  assert.equal(liveZoneCheck.liveZoneOpen, true, 'bottom .live-zone must default open at 900px');
  assert.match(liveZoneCheck.liveZoneText, /build live zone feature/, '.live-zone must display the active task');
  assert.equal(liveZoneCheck.hasJournalStreamInsideLiveZone, true, '#focused-task-journal-stream must render inside unified .live-zone');
  await saveShot(page, 'e2e-02-live-zone.png');

  // Unpause & stop live CEO task cleanly
  await page.evaluate(async (tid) => {
    await fetch(`/api/op/task/${encodeURIComponent(tid)}`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ op: 'stop', reason: 'cleanup before rerun test' }),
    });
    await fetch('/api/op/agent/global%3Aceo', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ op: 'pause', paused: false }),
    });
    await fetch('/api/op/agent/global%3Aimplicit', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ op: 'pause', paused: false }),
    });
    await fetch('/api/op/agent/global%3Aceo', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ op: 'runtime', live: false }),
    });
    await fetch('/api/op/agent/global%3Aceo', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ op: 'runtime', live: true }),
    });
  }, liveTaskId);

  // c) Safe rerun + reload persistence + invalid seq=99999 HTTP 400 + cross-agent #rerun-banner clear
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(baseUrl, { waitUntil: 'domcontentloaded' });
  await page.locator('.session-nav-tab[data-panel="session"]').click();
  await page.locator('#agent-session:not(.hidden)').waitFor();

  for (const prompt of ['first?', 'second?', 'third?']) {
    await page.locator('#chat-input').fill(prompt);
    await page.locator('#send-btn').click();
    await page.locator('.msg.assistant', { hasText: `已直接回答：${prompt}` }).waitFor({ timeout: 8000 });
  }

  // Invalid seq=99999 must return HTTP 400 with zero mutations
  const invalidRerun = await page.evaluate(async () => {
    const res = await fetch('/api/op/agent/global%3Aceo', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ op: 'session_rerun', seq: 99999, input: 'invalid seq probe' }),
    });
    const histRes = await fetch('/api/chat/history?agentKey=global%3Aceo&limit=50');
    const hist = await histRes.json();
    return { status: res.status, messageCount: (hist.messages || []).length };
  });
  assert.equal(invalidRerun.status, 400, 'invalid seq=99999 rerun must return HTTP 400');
  assert.ok(invalidRerun.messageCount >= 6, 'invalid seq=99999 must leave existing chat history untouched');

  // Click rerun on user message #1 (`first?`), verify #rerun-banner opens, then switch to project agent and verify #rerun-banner clears!
  const firstUserMsg = page.locator('.msg.user', { hasText: 'first?' });
  const firstSeq = await firstUserMsg.getAttribute('data-msg-seq');
  assert.ok(firstSeq, 'user message #1 must have data-msg-seq');
  await firstUserMsg.locator('button[data-msg-more-seq]').click();
  await firstUserMsg.locator('button[data-rerun-seq]').click();
  await page.locator('#rerun-banner:not(.hidden)').waitFor();

  {
    const expandProjBtn = page.locator(`button[data-toggle-proj-expand="${setupProject.projId}"][data-is-expanded="0"]`);
    if (await expandProjBtn.count() > 0) {
      await expandProjBtn.click();
    }
    await page.locator(`button.agent-row[data-select-agent="${setupProject.explicitKey}"]`).click();
  }
  await page.waitForTimeout(200);
  const bannerHiddenAfterSwitch = await page.locator('#rerun-banner').evaluate((el) => el.classList.contains('hidden'));
  assert.equal(bannerHiddenAfterSwitch, true, 'switching to another agent must clear #rerun-banner');

  // Switch back to CEO, verify #rerun-banner stays cleared, then actually rerun user message #1 (`first?`)
  await page.locator('button.agent-row[data-select-agent="global:ceo"]').click();
  await page.locator('.msg.user', { hasText: 'first?' }).waitFor();
  assert.equal(
    await page.locator('#rerun-banner').evaluate((el) => el.classList.contains('hidden')),
    true,
    '#rerun-banner must stay cleared when switching back',
  );

  const rerunTargetMsg = page.locator('.msg.user', { hasText: 'first?' });
  await rerunTargetMsg.locator('button[data-msg-more-seq]').click();
  await rerunTargetMsg.locator('button[data-rerun-seq]').click();
  await page.locator('#rerun-banner:not(.hidden)').waitFor();
  await page.route('**/api/op/agent/**', async (route) => {
    const bodyText = route.request().postData() || '';
    if (bodyText.includes('session_rerun')) {
      await new Promise((r) => setTimeout(r, 350));
    }
    await route.continue();
  });
  await page.locator('#chat-input').fill('first-rerun?');
  await page.locator('#send-btn').click();
  await page.locator('.msg.system.rerun-pending-banner').waitFor({ timeout: 2000 });
  const inFlightTexts = await page.locator('#chat-feed .msg').allTextContents();
  assert.equal(inFlightTexts.some((t) => t.includes('second?')), false, 'in-flight rerun preview must hide post-cutoff messages immediately');
  assert.ok(inFlightTexts.some((t) => t.includes('first-rerun?')), 'in-flight rerun preview must show new input at the rollback cut point');
  await page.unroute('**/api/op/agent/**');
  await page.locator('.msg.assistant', { hasText: '已直接回答：first-rerun?' }).waitFor({ timeout: 8000 });

  const afterRerunTexts = await page.locator('#chat-feed .msg').allTextContents();
  assert.ok(afterRerunTexts.some((t) => t.includes('first-rerun?')), 'rerun turn 1 must appear');
  assert.equal(afterRerunTexts.some((t) => t.includes('second?')), false, 'turn 2 must be cleared immediately in UI');
  assert.equal(afterRerunTexts.some((t) => t.includes('third?')), false, 'turn 3 must be cleared immediately in UI');
  assert.equal(afterRerunTexts.some((t) => t.includes('已直接回答：first?')), false, 'old turn 1 reply must be cleared');

  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.locator('.session-nav-tab[data-panel="session"]').click();
  await page.locator('.msg.assistant', { hasText: '已直接回答：first-rerun?' }).waitFor({ timeout: 8000 });
  const afterReloadTexts = await page.locator('#chat-feed .msg').allTextContents();
  assert.ok(afterReloadTexts.some((t) => t.includes('first-rerun?')), 'rerun turn 1 must persist after reload');
  assert.equal(afterReloadTexts.some((t) => t.includes('second?')), false, 'turn 2 must stay cleared after reload');
  assert.equal(afterReloadTexts.some((t) => t.includes('third?')), false, 'turn 3 must stay cleared after reload');
  assert.equal(afterReloadTexts.some((t) => t.includes('已直接回答：first?')), false, 'old turn 1 reply must stay cleared after reload');
  await saveShot(page, 'e2e-03-rerun-reload.png');

  // d) Full latest delivery (>10,000 chars) & collapsible older history (>1,800 chars)
  const histPrompt = `HIST_OLD_DELIVERY ${'B'.repeat(2100)}`;
  await page.locator('#chat-input').fill(histPrompt);
  await page.locator('#send-btn').click();
  await page.locator('.msg.assistant', { hasText: 'HIST_OLD_DELIVERY' }).waitFor({ timeout: 10000 });

  const latestPrompt = `LATEST_FULL_DELIVERY_10K ${'A'.repeat(10500)}`;
  await page.locator('#chat-input').fill(latestPrompt);
  await page.locator('#send-btn').click();
  await page.locator('.msg.assistant', { hasText: 'LATEST_FULL_DELIVERY_10K' }).waitFor({ timeout: 10000 });

  const deliveryCheck = await page.evaluate(() => {
    const msgs = [...document.querySelectorAll('#chat-feed .msg.assistant')];
    const oldMsg = msgs.find((m) => m.textContent?.includes('HIST_OLD_DELIVERY'));
    const latestMsg = msgs.find((m) => m.textContent?.includes('LATEST_FULL_DELIVERY_10K'));
    const oldFold = oldMsg?.querySelector('details.msg-history-fold');
    const latestBodyText = latestMsg?.querySelector('.md-body')?.textContent || '';
    const latestFold = latestMsg?.querySelector('details.msg-history-fold');
    return {
      oldHasFold: Boolean(oldFold),
      oldFoldOpenByDefault: Boolean(oldFold?.open),
      oldFoldFullTextLen: oldFold?.querySelector('.msg-history-full')?.textContent?.length || 0,
      latestHasFold: Boolean(latestFold),
      latestBodyLen: latestBodyText.length,
      latestHasFullTail: latestBodyText.includes('A'.repeat(10500)),
    };
  });
  assert.equal(deliveryCheck.oldHasFold, true, 'older >1800-char assistant delivery must render collapsed <details>');
  assert.equal(deliveryCheck.oldFoldOpenByDefault, false, 'older >1800-char assistant delivery must be collapsed by default');
  assert.ok(deliveryCheck.oldFoldFullTextLen > 2100, 'collapsed <details> must retain full >2100-char historical text');
  assert.equal(deliveryCheck.latestHasFold, false, 'latest >10,000-char assistant delivery must NOT be collapsed');
  assert.ok(deliveryCheck.latestBodyLen > 10500, 'latest >10,000-char assistant delivery must NOT be truncated at 240 or 4000 chars');
  assert.equal(deliveryCheck.latestHasFullTail, true, 'latest delivery must include full 10,500-char payload');

  // Expand collapsed historical delivery and verify it survives reload checks too
  await page.locator('.msg.assistant', { hasText: 'HIST_OLD_DELIVERY' }).locator('summary.msg-history-toggle').click();
  const expandedVisible = await page.locator('.msg.assistant', { hasText: 'HIST_OLD_DELIVERY' }).locator('details.msg-history-fold').evaluate((d) => d.open);
  assert.equal(expandedVisible, true, 'clicking historical delivery toggle must expand full text');
  await saveShot(page, 'e2e-04-full-delivery-collapsible.png');

  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.locator('.session-nav-tab[data-panel="session"]').click();
  await page.locator('#agent-session:not(.hidden)').waitFor();
  await page.locator('.msg.assistant', { hasText: 'LATEST_FULL_DELIVERY_10K' }).waitFor({ timeout: 10000 });
  const deliveryAfterReload = await page.evaluate(() => {
    const msgs = [...document.querySelectorAll('#chat-feed .msg.assistant')];
    const oldMsg = msgs.find((m) => m.textContent?.includes('HIST_OLD_DELIVERY'));
    const latestMsg = msgs.find((m) => m.textContent?.includes('LATEST_FULL_DELIVERY_10K'));
    return {
      oldHasFold: Boolean(oldMsg?.querySelector('details.msg-history-fold')),
      latestHasFullTail: (latestMsg?.querySelector('.md-body')?.textContent || '').includes('A'.repeat(10500)),
    };
  });
  assert.equal(deliveryAfterReload.oldHasFold, true, 'older collapsed delivery must persist after reload');
  assert.equal(deliveryAfterReload.latestHasFullTail, true, 'full >10k latest delivery must persist after reload');

  // e) Session Slash Commands (/compact, /new, /clear) & End-of-task Conclusion Ceremony Card
  // 1) Typing `/` opens #composer-slash-menu
  await page.locator('#chat-input').fill('/');
  await page.locator('#composer-slash-menu:not(.hidden)').waitFor({ timeout: 3000 });
  const slashItems = await page.locator('#composer-slash-menu .composer-slash-cmd').allTextContents();
  assert.deepEqual(slashItems, ['/compact', '/clear', '/new'], 'Slash menu must show /compact, /clear, /new');

  // 2) Run /compact
  await page.locator('#chat-input').fill('/compact 聚焦结案');
  await page.locator('#send-btn').click();
  await page.locator('.msg.msg-compaction-card').waitFor({ timeout: 8000 });
  const compactCount = await page.locator('#chat-feed .msg').count();
  assert.equal(compactCount, 1, '/compact must replace pre-compact history with 1 compaction summary card');

  // 3) Run /new (archives prior shared main session task cleanly)
  await page.locator('#chat-input').fill('/new 结案仪式测试');
  await page.locator('#send-btn').click();
  await page.locator('.msg-session-divider').waitFor({ timeout: 8000 });
  const dividerText = await page.locator('.msg-session-divider').textContent();
  assert.match(dividerText || '', /新会话.*结案仪式测试/, '/new must show new session divider with title');

  // 4) Create fresh Ceremony Delivery Task + child Ceremony Subworker and close cleanly
  await page.evaluate(async () => {
    await fetch('/api/op/agent/global%3Aceo', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ op: 'pause', paused: true }),
    });
    await fetch('/api/op/agent/global%3Aimplicit', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ op: 'pause', paused: true }),
    });
    const tRes = await fetch('/api/tasks', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        title: 'Ceremony Delivery Task',
        directive: 'Verify end-of-task ceremony',
        agentKey: 'global:ceo',
      }),
    });
    const top = await tRes.json();
    const childRes = await fetch(`/api/tasks/${encodeURIComponent(top.taskId)}/kernel-tool`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        tool: 'task.create',
        arguments: { title: 'Ceremony Subworker', directive: 'Collect facts', taskKind: 'simple' },
      }),
    });
    const childJson = await childRes.json();
    if (!childJson.ok) throw new Error(`child task.create failed: ${childJson.output}`);
    const childId = JSON.parse(childJson.output).taskId;
    const childCloseRes = await fetch(`/api/tasks/${encodeURIComponent(top.taskId)}/kernel-tool`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        tool: 'task.close',
        arguments: { taskId: childId, outcome: 'succeeded', deliveryOutcome: 'investigated_only', summary: 'Subworker collected evidence' },
      }),
    });
    const childCloseJson = await childCloseRes.json();
    if (!childCloseJson.ok) throw new Error(`child task.close failed: ${childCloseJson.output}`);
    const topCloseRes = await fetch(`/api/tasks/${encodeURIComponent(top.taskId)}/kernel-tool`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        tool: 'task.close',
        arguments: {
          taskId: top.taskId,
          outcome: 'succeeded',
          deliveryOutcome: 'investigated_only',
          summary: 'Ceremony executive summary',
          userReply: '### 结论摘要\n任务已正式完成。\n\n### 执行来龙去脉\n委派子任务完成证据收集后正式收口。',
        },
      }),
    });
    const topCloseJson = await topCloseRes.json();
    if (!topCloseJson.ok) throw new Error(`top task.close failed: ${topCloseJson.output}`);
    await fetch('/api/op/agent/global%3Aceo', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ op: 'pause', paused: false }),
    });
    await fetch('/api/op/agent/global%3Aimplicit', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ op: 'pause', paused: false }),
    });
  });

  const ceremonyCard = page.locator('.msg.msg-task-conclusion', { hasText: 'Ceremony Delivery Task' });
  await ceremonyCard.locator('.task-conclusion-footer').waitFor({ timeout: 8000 });
  const ceremonyCheck = await ceremonyCard.evaluate((card) => {
    return {
      hasBanner: Boolean(card?.querySelector('.task-conclusion-banner')),
      stamp: card?.querySelector('.task-conclusion-stamp')?.textContent || '',
      footer: card?.querySelector('.task-conclusion-footer')?.textContent || '',
      lineageSteps: [...(card?.querySelectorAll('.task-conclusion-step-chip') || [])].map((el) => el.textContent || ''),
      detailBtn: Boolean(card?.querySelector('button[data-open-task-detail]')),
    };
  });
  assert.equal(ceremonyCheck.hasBanner, true, 'Task conclusion ceremony banner must render');
  assert.match(ceremonyCheck.stamp, /任务已完成/, 'Task conclusion stamp must show completion');
  assert.match(ceremonyCheck.footer, /本轮任务已正式结案/, 'Task conclusion footer must mark end of turn/task');
  assert.ok(ceremonyCheck.lineageSteps.some((t) => t.includes('Ceremony Subworker')), 'Conclusion lineage must display delegated child step');
  assert.equal(ceremonyCheck.detailBtn, true, 'Conclusion card must provide task detail drawer button');

  // 5) Run /clear and verify empty session persists across reload
  await page.locator('#chat-input').fill('/clear');
  await page.locator('#send-btn').click();
  await page.waitForFunction(
    () => document.querySelectorAll('#chat-feed .msg:not(.system), #chat-feed .msg-session-divider').length === 0,
    null,
    { timeout: 8000 },
  );

  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.locator('.session-nav-tab[data-panel="session"]').click();
  await page.locator('#agent-session:not(.hidden)').waitFor();
  const afterClearReloadCount = await page.locator('#chat-feed .msg:not(.system), #chat-feed .msg-session-divider').count();
  assert.equal(afterClearReloadCount, 0, '/clear must persist empty session across page reload');

  // e) Project Center accuracy: Overview active-only goals, Board `已结束` + separated counts, deduplicated Members, Graph DAG first viewport (Y < 400px) without pill wall
  {
    const expandProjBtn = page.locator(`button[data-toggle-proj-expand="${setupProject.projId}"][data-is-expanded="0"]`);
    if (await expandProjBtn.count() > 0) {
      await expandProjBtn.click();
    }
    await page.locator(`button.agent-row[data-select-agent="${setupProject.explicitKey}"]`).click();
  }
  await page.locator('#pc-tabs-row button.tool-tab[data-panel="overview"]').click();
  await page.locator('#agent-tab-panel:not(.hidden) .pc-overview').waitFor({ timeout: 8000 });
  await page.waitForTimeout(250);

  const overviewCheck = await page.evaluate(async (pid) => {
    const res = await fetch(`/api/query/project/center?id=${encodeURIComponent(pid)}`);
    const center = await res.json();
    const activeSectionText = document.querySelector('.pc-overview')?.textContent || '';
    const histSection = document.querySelector('.pc-overview details');
    return {
      apiWorkGoalsCount: (center.overview?.workGoals || []).length,
      apiHistoricalGoalsCount: (center.overview?.historicalGoals || []).length,
      activeSectionText,
      hasHistoricalDetails: Boolean(histSection),
      boardCounts: center.board?.counts || null,
      membersExecution: center.members?.execution || [],
    };
  }, setupProject.projId);
  assert.equal(overviewCheck.apiWorkGoalsCount, 1, `Overview workGoals must include ONLY active root goal (got ${overviewCheck.apiWorkGoalsCount}, hist=${overviewCheck.apiHistoricalGoalsCount}, board=${JSON.stringify(overviewCheck.boardCounts)})`);
  assert.equal(overviewCheck.apiHistoricalGoalsCount, 0, 'before stopping active root, historicalGoals must be 0');
  assert.equal(overviewCheck.boardCounts.done, 1, 'Board counts.done must count ONLY succeeded tasks (never failed/stopped)');
  assert.equal(overviewCheck.boardCounts.failed, 1, `Board counts.failed must count failed task (failStatus=${setupProject.failStatus}, failStage=${setupProject.failStage}, board=${JSON.stringify(overviewCheck.boardCounts)})`);
  assert.equal(overviewCheck.boardCounts.stopped, 1, 'Board counts.stopped must count stopped task');
  assert.equal(overviewCheck.boardCounts.ended, 3, 'Board counts.ended must total done + failed + stopped');

  const execIds = overviewCheck.membersExecution.map((m) => `${m.agentKey}::${m.role}`);
  assert.equal(new Set(execIds).size, execIds.length, 'Members execution list must be deduplicated by canonical member identity');

  // Board tab: labeled `已结束` with separated `成功 / 失败 / 已停止` counts, clean single-row 4-column Kanban, no session chrome clutter
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.locator('#pc-tabs-row button.tool-tab[data-panel="board"]').click();
  await page.locator('.pc-kanban-grid').waitFor({ timeout: 8000 });
  await page.waitForTimeout(120);
  const boardCheck = await page.evaluate(() => {
    const endedKpi = document.querySelector('[data-board-ended-kpi]')?.textContent || '';
    const colTitles = [...document.querySelectorAll('.pc-kanban-col-head > span:first-child')].map((el) => el.textContent?.trim() || '');
    const colBreakdown = document.querySelector('[data-board-col-breakdown]')?.textContent || '';
    const hasStackedSwarm = Boolean(document.querySelector('.swarm-board-panel'));
    const sessionHidden = document.getElementById('agent-session')?.classList.contains('hidden');
    const row1Rect = document.querySelector('.toolbar-wrap > .toolbar-row:first-child')?.getBoundingClientRect();
    const taskPillHidden = document.getElementById('task-pill-bar')?.classList.contains('hidden');
    const debugBarHidden = document.getElementById('debug-bar')?.classList.contains('hidden');
    const cornersHidden = [...document.querySelectorAll('.corner-bottom')].every((el) => el.classList.contains('hidden'));
    const panelRect = document.getElementById('agent-tab-panel')?.getBoundingClientRect();
    const topBarRect = document.querySelector('.pc-board-top-bar')?.getBoundingClientRect();
    const colRects = [...document.querySelectorAll('.pc-kanban-col')].map((el) => el.getBoundingClientRect());
    return {
      endedKpi,
      colTitles,
      colBreakdown,
      hasStackedSwarm,
      sessionHidden,
      row1Height: row1Rect ? row1Rect.height : 999,
      taskPillHidden,
      debugBarHidden,
      cornersHidden,
      panelTop: panelRect ? panelRect.top : 0,
      topBarTop: topBarRect ? topBarRect.top : -1,
      colTops: colRects.map((r) => r.top),
      colCount: colRects.length,
    };
  });
  assert.equal(boardCheck.sessionHidden, true, 'Board tab must stay full-width without showing Session side-by-side');
  assert.equal(boardCheck.hasStackedSwarm, false, 'Kanban Board view must NOT stack Swarm board panel underneath');
  assert.ok(boardCheck.row1Height <= 48, `Header Row 1 must stay single-line (got height=${boardCheck.row1Height})`);
  assert.equal(boardCheck.taskPillHidden, true, '#task-pill-bar must be hidden on Board tab');
  assert.equal(boardCheck.debugBarHidden, true, '#debug-bar must be hidden on Board tab');
  assert.equal(boardCheck.cornersHidden, true, '.corner-bottom buttons must be hidden on Board tab');
  assert.ok(boardCheck.topBarTop >= boardCheck.panelTop - 1, `Board top bar must not be clipped above panel (topBar=${boardCheck.topBarTop}, panel=${boardCheck.panelTop})`);
  assert.equal(boardCheck.colCount, 4, 'Kanban must have 4 columns');
  assert.ok(Math.abs(boardCheck.colTops[0] - boardCheck.colTops[3]) <= 2, `All 4 Kanban columns must align in 1 horizontal row (tops=${JSON.stringify(boardCheck.colTops)})`);
  assert.ok(boardCheck.colTops[0] < 260, `Kanban columns must start high in first viewport (top=${boardCheck.colTops[0]})`);
  assert.match(boardCheck.endedKpi, /已结束\s*3/, 'Board KPI must show 已结束 3');
  assert.match(boardCheck.endedKpi, /成功\s*1\s*\/\s*失败\s*1\s*\/\s*已停止\s*1/, 'Board KPI must show separated 成功 1 / 失败 1 / 已停止 1');
  assert.ok(boardCheck.colTitles.some((t) => t.startsWith('已结束')), 'Board terminal column must be labeled 已结束');
  assert.match(boardCheck.colBreakdown, /成功\s*1\s*\/\s*失败\s*1\s*\/\s*已停止\s*1/, 'Board terminal column header must show separated counts');
  await saveShot(page, 'e2e-05-pc-board-ended.png');

  await page.setViewportSize({ width: 960, height: 800 });
  await page.waitForTimeout(160);
  const board960Check = await page.evaluate(() => {
    const row1Rect = document.querySelector('.toolbar-wrap > .toolbar-row:first-child')?.getBoundingClientRect();
    const colRects = [...document.querySelectorAll('.pc-kanban-col')].map((el) => el.getBoundingClientRect());
    return {
      row1Height: row1Rect ? row1Rect.height : 999,
      colTops: colRects.map((r) => r.top),
      colCount: colRects.length,
    };
  });
  assert.ok(board960Check.row1Height <= 48, `Header Row 1 must stay single-line at 960px (got ${board960Check.row1Height})`);
  assert.equal(board960Check.colCount, 4);
  assert.ok(Math.abs(board960Check.colTops[0] - board960Check.colTops[3]) <= 2, `960px Kanban must keep all 4 columns in 1 horizontal row (no 2x2 wrap, tops=${JSON.stringify(board960Check.colTops)})`);
  await saveShot(page, 'e2e-05b-pc-board-960.png');
  await page.setViewportSize({ width: 1280, height: 800 });

  await page.locator('button[data-board-mode="swarm"]').click();
  await page.locator('.swarm-board-panel').waitFor({ timeout: 5000 });
  assert.equal(
    await page.evaluate(() => document.querySelectorAll('.pc-kanban-grid').length),
    0,
    'Swarm 协作板 mode must render without Kanban grid',
  );

  // Graph tab: DAG visible inside first viewport (`Y < 400px`) without multi-row pill wall
  await page.locator('#pc-tabs-row button.tool-tab[data-panel="graph"]').click();
  await page.locator('.pc-graph-viewport svg.pc-graph-svg').waitFor({ timeout: 8000 });
  await page.waitForTimeout(200);
  const graphCheck = await page.evaluate(() => {
    const svg = document.querySelector('.pc-graph-viewport svg.pc-graph-svg');
    const rect = svg?.getBoundingClientRect();
    const hasFilterPillWall = document.querySelectorAll('.pc-graph-toolbar .pc-filter-pills').length > 0;
    const hasGoalSelect = document.querySelectorAll('[data-graph-leader-select]').length === 1;
    const nodeCount = document.querySelectorAll('.pc-graph-nodes-layer .pc-graph-node').length;
    return {
      svgTop: rect ? rect.top : 9999,
      svgHeight: rect ? rect.height : 0,
      hasFilterPillWall,
      hasGoalSelect,
      nodeCount,
    };
  });
  assert.equal(graphCheck.hasFilterPillWall, false, 'Graph toolbar must NOT render multi-row .pc-filter-pills wall');
  assert.equal(graphCheck.hasGoalSelect, true, 'Graph toolbar must use compact <select> goal selector');
  assert.ok(graphCheck.nodeCount >= 3, 'Graph DAG must render task nodes');
  assert.ok(graphCheck.svgTop < 400 && graphCheck.svgHeight > 80, `Graph DAG must be visible inside first viewport (Y=${graphCheck.svgTop} < 400)`);
  await saveShot(page, 'e2e-06-pc-graph-first-viewport.png');

  // Now stop the active root subtree so the project becomes idle, reload Overview, and verify workGoals=0 & historicalGoals=1
  await page.evaluate(async (ids) => {
    for (const tid of [ids.workerId, ids.reviewerId, ids.leaderId, ids.tRootId]) {
      await fetch(`/api/op/task/${encodeURIComponent(tid)}`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ op: 'stop', reason: 'e2e settle idle' }),
      });
    }
  }, setupProject);
  await page.locator('#pc-tabs-row button.tool-tab[data-panel="overview"]').click();
  await page.locator('.pc-overview details').waitFor({ timeout: 8000 });
  const idleOverviewCheck = await page.evaluate(async (pid) => {
    const res = await fetch(`/api/query/project/center?id=${encodeURIComponent(pid)}`);
    const center = await res.json();
    return {
      workGoals: (center.overview?.workGoals || []).length,
      historicalGoals: (center.overview?.historicalGoals || []).length,
      hasHistoricalDetails: Boolean(document.querySelector('.pc-overview details')),
    };
  }, setupProject.projId);
  assert.equal(idleOverviewCheck.workGoals, 0, 'idle project Overview workGoals must be 0');
  assert.equal(idleOverviewCheck.historicalGoals, 1, 'idle project terminal root must appear in historicalGoals');
  assert.equal(idleOverviewCheck.hasHistoricalDetails, true, 'idle project Overview UI must render collapsible historicalGoals');

  console.log('PASS: ui-tabs-live-rerun-blackbox (all 5 acceptance scenarios + reload + screenshots passed)');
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
