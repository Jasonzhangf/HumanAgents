import assert from 'node:assert/strict';
import { setTimeout as delay } from 'node:timers/promises';
import { execFileSync, spawn } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { join } from 'node:path';
import { checkWorkspaceActivity } from './workspace-activity.mjs';
import { checkWorkspaceRuntime } from './workspace-runtime.mjs';

const globalModules = execFileSync('npm', ['root', '-g'], { encoding: 'utf8' }).trim();
const { chromium } = await import(join(globalModules, 'playwright', 'index.mjs'));

// Chat output may arrive before the terminal checkpoint is committed.
async function waitForCompletedTurn(baseUrl, turnCount) {
  const deadline = Date.now() + 10000;
  for (;;) {
    const response = await fetch(`${baseUrl}/api/tasks`, { signal: AbortSignal.timeout(5000) });
    assert.equal(response.status, 200);
    const result = await response.json();
    assert.equal(result.tasks.length, 1);
    const task = result.tasks[0];
    if (task.status === 'succeeded' && task.turnCount === turnCount) return result;
    assert.ok(Date.now() < deadline && task.status !== 'failed' && task.turnCount <= turnCount,
      `expected succeeded turn ${turnCount}, got ${task.status} turn ${task.turnCount}`);
    await delay(50);
  }
}

const isolatedHome = mkdtempSync(join(tmpdir(), 'ha-mia-home-'));
const dataRoot = mkdtempSync(join(tmpdir(), 'ha-mia-data-'));
const workspaceRoot = mkdtempSync(join(tmpdir(), 'ha-mia-ws-'));
const extraWorkspaceRoot = join(workspaceRoot, 'sample-proj');
mkdirSync(extraWorkspaceRoot, { recursive: true });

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

// Strictly isolate HOME, HUMANAGENT_DATA_ROOT, and ZTERM_DAEMON_RUNTIME_FILE so the E2E instance
// never touches or cross-talks with a live Mia / ZTerm daemon running on the host machine.
const isolatedEnv = {
  ...process.env,
  APPSDK_SEALED_CHIPS_DIR: process.env.APPSDK_SEALED_CHIPS_DIR || join(homedir(), '.local', 'share', 'appsdk', 'chips', 'sealed'),
  HOME: isolatedHome,
  HUMANAGENT_DATA_ROOT: dataRoot,
  ZTERM_DAEMON_RUNTIME_FILE: 'disabled',
  HUMANAGENT_DISABLE_CLUSTER_DISCOVERY: '1',
};

const serve = spawn(spawnCmd, spawnArgs, {
  stdio: ['ignore', 'pipe', 'pipe'],
  env: isolatedEnv,
});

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
  // Verify backend data-root & node discovery scope isolation before UI actions.
  const [nodesBoot, wsBoot] = await Promise.all([
    fetch(`${baseUrl}/api/nodes`).then((r) => r.json()),
    fetch(`${baseUrl}/api/workspaces`).then((r) => r.json()),
  ]);
  assert.equal(nodesBoot.nodes.length, 1, 'isolated E2E instance must only discover its own local self node');
  assert.equal(nodesBoot.nodes[0].isSelf, true, 'single discovered node must be local self');
  assert.equal(wsBoot.workspaces.length, 0, 'isolated E2E data-root must boot with zero host workspaces');

  const page = await browser.newPage({ viewport: { width: 1280, height: 720 } });
  await page.goto(baseUrl, { waitUntil: 'domcontentloaded' });

  // Project Center and Session share the main pane. Switching tabs must keep the session mounted.
  await page.waitForSelector('#agent-tab-panel:not(.hidden) .pc-overview', { timeout: 10000 });
  const defaultEntry = await page.evaluate(() => {
    const sessionEl = document.getElementById('agent-session');
    if (sessionEl) sessionEl.dataset.miaZeroReloadSentinel = 'alive';
    return {
      overviewTabActive: Boolean(document.querySelector('button.tool-tab.active[data-panel="overview"]')),
      tabPanelVisible: Boolean(document.querySelector('#agent-tab-panel:not(.hidden)')),
      sessionHidden: sessionEl?.classList.contains('hidden'),
      allDesktopTabsVisible: ['overview', 'board', 'members', 'graph', 'design', 'bugs', 'tickets', 'patrol', 'browser']
        .every((id) => Boolean(document.querySelector(`button.tool-tab[data-panel="${id}"]`))),
    };
  });
  assert.equal(defaultEntry.overviewTabActive, true, 'Overview tab must be active on formal default entry');
  assert.equal(defaultEntry.tabPanelVisible, true, 'Project Center tab panel must be visible on formal default entry');
  assert.equal(defaultEntry.sessionHidden, true, 'Overview must occupy the main pane with Session hidden');
  assert.equal(defaultEntry.allDesktopTabsVisible, true, 'all 9 Project Center tabs must be directly shown on desktop');

  // Verify the project Board toolbar renders without reloading Session.
  const boardToolbar = page.locator('#agent-tab-panel:not(.hidden) [data-board-toolbar][data-board-scope="project"] [data-board-ended-kpi]');
  await page.addLocatorHandler(page.locator('#ws-modal[data-active-settings-tab="permissions"] button[data-close-settings-modal]').first(), button => button.click());
  await page.click('button.tool-tab[data-panel="board"]');
  await boardToolbar.waitFor({ state: 'visible', timeout: 10000 });
  const afterBoardSwitch = await page.evaluate(() => ({
    sessionUntouched: document.getElementById('agent-session')?.dataset.miaZeroReloadSentinel === 'alive',
    sessionHidden: document.getElementById('agent-session')?.classList.contains('hidden'),
  }));
  assert.equal(afterBoardSwitch.sessionUntouched, true, 'switching Project Center tabs must not reload #agent-session');
  assert.equal(afterBoardSwitch.sessionHidden, true, 'Board must occupy the main pane with Session hidden');

  // Collapse Project Center via Session tab to verify independent Session-only mode.
  await page.click('button.tool-tab[data-panel="session"]');
  await page.locator('#agent-session:not(.hidden) #chat-input').waitFor({ state: 'visible', timeout: 10000 });
  assert.equal(await page.locator('#agent-session').getAttribute('data-mia-zero-reload-sentinel'), 'alive');
  assert.equal(await page.locator('#agent-tab-panel').isHidden(), true);
  await page.locator('#global-proj-list [data-select-agent="global:ceo"]').click();
  await page.waitForSelector('#agent-session:not(.hidden) #chat-input', { state: 'visible', timeout: 10000 });

  // Gate 1: Complex task with transient retry executes to succeeded on same taskId.
  await page.fill('#chat-input', '实现并验证重试任务 [retry]');
  await page.click('#send-btn');
  await page.waitForFunction(
    () => document.body.innerText.includes('已完成指令：实现并验证重试任务 [retry]'),
    null,
    { timeout: 15000 },
  );
  const tasksAfterG1 = await waitForCompletedTurn(baseUrl, 1);
  assert.equal(tasksAfterG1.tasks.length, 1);
  const mainSessionTaskId = tasksAfterG1.tasks[0].taskId;
  assert.equal(tasksAfterG1.tasks[0].status, 'succeeded');
  assert.equal(tasksAfterG1.tasks[0].retryCount, 2);
  assert.equal(tasksAfterG1.tasks[0].turnCount, 1);

  // Verify retry telemetry is observable in the real UI Trace drawer without polluting user chat timeline.
  await page.click('#corner-trace-btn');
  await page.waitForSelector('#side-panel:not(.hidden) .trace-rich-shell', { timeout: 10000 });
  await page.waitForFunction(
    () => {
      const panel = document.querySelector('#panel-content');
      const txt = panel ? panel.innerText : '';
      return txt.includes('已自动退避重试 2 次并完成') && txt.includes('已完成指令：实现并验证重试任务 [retry]');
    },
    null,
    { timeout: 10000 },
  );
  assert.equal(
    await page.locator('#panel-content button').count(),
    0,
    'read-only trace drawer must not contain write action buttons after Gate 1',
  );
  await page.click('#close-panel-btn');
  await page.waitForSelector('#side-panel.hidden', { state: 'attached', timeout: 5000 });

  // Gate 2: Simple QA answers directly without creating or re-running a task; complex directive
  // dispatches immediately with zero confirmation modal and reuses the single persistent Main Session.
  await page.fill('#chat-input', '什么是 HumanAgent？');
  await page.click('#send-btn');
  await page.waitForFunction(
    () => document.body.innerText.includes('已直接回答：什么是 HumanAgent？'),
    null,
    { timeout: 10000 },
  );
  const tasksAfterQa = await fetch(`${baseUrl}/api/tasks`).then((r) => r.json());
  assert.equal(tasksAfterQa.tasks.length, 1, 'simple QA must not create a new task');
  assert.equal(tasksAfterQa.tasks[0].turnCount, 1, 'simple QA must not advance task turnCount');

  await page.fill('#chat-input', '重构配置加载器');
  await page.click('#send-btn');
  await page.waitForFunction(
    () => document.body.innerText.includes('已完成指令：重构配置加载器'),
    null,
    { timeout: 10000 },
  );
  const tasksAfterComplex = await waitForCompletedTurn(baseUrl, 2);
  assert.equal(tasksAfterComplex.tasks.length, 1, 'CEO Main Session reuses its single persistent root task without confirmation modal');
  assert.equal(tasksAfterComplex.tasks[0].taskId, mainSessionTaskId);
  assert.equal(tasksAfterComplex.tasks[0].status, 'succeeded');
  assert.equal(tasksAfterComplex.tasks[0].turnCount, 2);

  // Gate 4: ask.user -> waiting -> inline textarea answer -> same taskId resumes to succeeded.
  await page.fill('#chat-input', '执行需要确认的任务 [ask]');
  await page.click('#send-btn');
  await page.waitForSelector('form.waiting-form[data-waiting-task] textarea.waiting-reply-textarea', {
    state: 'visible',
    timeout: 10000,
  });
  const waitingTaskId = await page.getAttribute('form.waiting-form[data-waiting-task]', 'data-waiting-task');
  assert.equal(waitingTaskId, mainSessionTaskId);
  await page.fill('form.waiting-form[data-waiting-task] textarea.waiting-reply-textarea', 'JSON 格式');
  await page.click('form.waiting-form[data-waiting-task] button[type="submit"]');
  await page.waitForFunction(
    () => document.body.innerText.includes('审批通过后已完成任务：JSON 格式'),
    null,
    { timeout: 10000 },
  );
  const resumedTask = await fetch(`${baseUrl}/api/tasks/${encodeURIComponent(waitingTaskId)}`).then((r) => r.json());
  assert.equal(resumedTask.task.status, 'succeeded');
  assert.equal(resumedTask.task.taskId, waitingTaskId);
  assert.equal(resumedTask.task.turnCount, 3);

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

  // Gate 5: Single-page entry, vertical sidebar (Global default + add Workspace->Project->Agents),
  // Global Dashboard overview, Project Board & Agent Session navigation, Debug 5-layer context drawer,
  // and read-only trace drawer (zero write buttons).
  await page.setViewportSize({ width: 1280, height: 720 });
  assert.equal(
    await page.locator('#workspace-tree .proj-node').count(),
    0,
    'isolated default runtime must start with zero user workspaces before adding one',
  );
  const initialAgentRows = await page.locator('.agent-stack .agent-row').count();
  assert.equal(initialAgentRows, 3, 'default global control center starts with CEO + Implicit + Auditor');

  await page.click('#add-ws-btn');
  await page.waitForSelector('#ws-modal:not(.hidden) .ws-modal-dialog #ws-modal-form', { timeout: 5000 });
  const modalOpaque = await page.evaluate(() => {
    const dlg = document.querySelector('#ws-modal .ws-modal-dialog');
    const bg = dlg ? getComputedStyle(dlg).backgroundColor : '';
    return Boolean(bg && bg !== 'rgba(0, 0, 0, 0)' && bg !== 'transparent');
  });
  assert.equal(modalOpaque, true, 'workspace modal dialog must have an opaque background to prevent overlap');

  // Use dedicated workspace directory outside `dataRoot` (runtime forbids registering `dataRoot` as a code workspace).
  await page.fill('#ws-modal-cwd', extraWorkspaceRoot);
  const autoWsName = await page.inputValue('#ws-modal-name');
  assert.equal(autoWsName, 'sample-proj', 'workspace name must auto-fill from cwd basename');
  await page.click('#ws-modal-form button[type="submit"]');
  await page.waitForFunction(
    () => document.querySelectorAll('.agent-stack .agent-row').length >= 7,
    null,
    { timeout: 10000 },
  );

  await page.locator('[data-edit-ws]').first().click();
  await page.waitForSelector('#ws-modal:not(.hidden) #ws-modal-form', { timeout: 5000 });
  await page.fill('#ws-modal-name', 'E2E Renamed WS');
  await page.click('#ws-modal-form button[type="submit"]');
  await page.waitForFunction(
    () => document.body.innerText.includes('E2E Renamed WS'),
    null,
    { timeout: 10000 },
  );

  // Return to CEO session to inspect 5-layer Debug Context drawer for the executed session.
  await page.locator('#global-proj-list [data-select-agent="global:ceo"]').click();
  await page.waitForSelector('#agent-session:not(.hidden) #chat-input', { state: 'visible', timeout: 10000 });
  if (await page.locator('#debug-bar').isHidden()) await page.click('#debug-toggle-btn');
  await page.locator('#open-context-btn').click();
  await page.waitForSelector('#side-panel:not(.hidden) .ctx-layer', { timeout: 10000 });
  assert.equal(await page.locator('#side-panel .ctx-layer').count(), 5, 'Debug context drawer must show 5 ordered layers');
  await page.click('#close-panel-btn');
  await page.waitForSelector('#side-panel.hidden', { state: 'attached', timeout: 5000 });

  // Open Global Dashboard, switch the new workspace from Overview to Board, then enter its agent session.
  await page.locator('[data-open-global-dashboard]').click();
  await page.waitForSelector('#project-overview:not(.hidden) .global-dashboard-root .dash-block', { timeout: 10000 });

  await page.locator('#workspace-tree [data-select-proj]').first().click();
  await page.waitForSelector('#agent-tab-panel:not(.hidden) .pc-overview', { timeout: 10000 });
  await page.locator('#agent-session.hidden #chat-input').waitFor({ state: 'attached', timeout: 10000 });
  await page.click('button.tool-tab[data-panel="board"]');
  await boardToolbar.waitFor({ state: 'visible', timeout: 10000 });
  await page.locator('#workspace-tree [data-select-agent]').first().click();
  await page.waitForSelector('#agent-session:not(.hidden) #chat-input', { state: 'visible', timeout: 10000 });

  // Switch back to CEO session and verify read-only Trace drawer contains zero write action buttons.
  await page.locator('#global-proj-list [data-select-agent="global:ceo"]').click();
  await page.waitForSelector('#agent-session:not(.hidden) #chat-input', { state: 'visible', timeout: 10000 });
  await page.click('#corner-trace-btn');
  await page.waitForSelector('#side-panel:not(.hidden) .trace-rich-shell[data-trace-task]', { timeout: 10000 });
  const traceWriteButtons = await page.locator('#panel-content button').count();
  assert.equal(traceWriteButtons, 0, 'read-only trace drawer must not contain write action buttons');

  await checkWorkspaceActivity(page);
  await checkWorkspaceRuntime(browser, customBin ? [customBin] : [spawnCmd, cliPath], isolatedEnv, extraWorkspaceRoot);
  console.log(JSON.stringify({ ok: true, gatesPassed: 5, baseUrl, isolatedDataRoot: dataRoot }, null, 2));
} finally {
  await browser.close();
  serve.kill('SIGTERM');
  rmSync(isolatedHome, { recursive: true, force: true });
  rmSync(dataRoot, { recursive: true, force: true });
  rmSync(workspaceRoot, { recursive: true, force: true });
}
