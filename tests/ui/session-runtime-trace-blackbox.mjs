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

const home = mkdtempSync(join(tmpdir(), 'ha-rt-trace-home-'));
const dataRoot = mkdtempSync(join(tmpdir(), 'ha-rt-trace-data-'));
const workspaceRoot = mkdtempSync(join(tmpdir(), 'ha-rt-trace-ws-'));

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
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  await page.goto(baseUrl, { waitUntil: 'domcontentloaded' });
  await page.locator('#agent-tab-panel:not(.hidden) .pc-overview').waitFor({ timeout: 10000 });
  await page.waitForTimeout(250);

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

  // Scenario A: Paused/Queued prompt in .live-zone -> must render queued state with ZERO .pulse-dot and ZERO .live-timer
  await page.locator('.session-nav-tab[data-panel="session"]').click();
  await page.locator('#agent-session:not(.hidden)').waitFor({ timeout: 5000 });

  const pauseCeo = await page.evaluate(async () => {
    const r = await fetch('/api/op/agent/global%3Aceo', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ op: 'pause', paused: true }),
    });
    return r.ok;
  });
  assert.equal(pauseCeo, true, 'pause CEO agent for Scenario A');

  await page.locator('#chat-input').fill('queued runtime check');
  await page.locator('#send-btn').click();
  await page.locator('details.live-zone .task-card', { hasText: 'queued runtime check' }).waitFor({ timeout: 8000 });

  const queuedLiveTaskId = await page.evaluate(async () => {
    const r = await fetch('/api/agents/global%3Aceo/state');
    const j = await r.json();
    const live = (j.tasks || []).find((t) => t.title && t.title.includes('queued runtime check'));
    if (!live) return null;
    await fetch(`/api/tasks/${encodeURIComponent(live.taskId)}/kernel-tool`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        tool: 'task.progress',
        arguments: { summary: '排队等待执行中', currentStep: 'queued-check' },
      }),
    });
    return live.taskId;
  });
  assert.ok(queuedLiveTaskId, 'queued CEO task must exist');
  await page.waitForTimeout(350);

  const scenarioA = await page.evaluate(() => {
    const lz = document.querySelector('details.live-zone');
    const js = document.getElementById('focused-task-journal-stream');
    return {
      liveZoneOpen: Boolean(lz && lz.open),
      hasJournalStreamInsideLiveZone: Boolean(lz && js && lz.contains(js)),
      streamPulseDots: js?.querySelectorAll('.pulse-dot').length || 0,
      liveZonePulseDots: lz?.querySelectorAll('.pulse-dot').length || 0,
      liveTimers: lz?.querySelectorAll('.live-timer, .live-activity-timer').length || 0,
      streamTitleText: js?.querySelector('.live-stream-title')?.textContent || '',
      streamMetaText: js?.querySelector('.live-stream-meta')?.textContent || '',
    };
  });
  assert.equal(scenarioA.liveZoneOpen, true, 'Scenario A: .live-zone must open');
  assert.equal(scenarioA.hasJournalStreamInsideLiveZone, true, 'Scenario A: #focused-task-journal-stream must be inside .live-zone');
  assert.equal(scenarioA.streamPulseDots, 0, 'Scenario A: queued stream must have zero .pulse-dot');
  assert.equal(scenarioA.liveZonePulseDots, 0, 'Scenario A: queued .live-zone must have zero .pulse-dot');
  assert.equal(scenarioA.liveTimers, 0, 'Scenario A: queued .live-zone must have zero live timers');
  assert.match(scenarioA.streamTitleText, /执行过程（排队待执行）/, 'Scenario A: queued stream title mismatch');
  assert.match(scenarioA.streamMetaText, /止于 /, 'Scenario A: queued stream meta must freeze at 止于');

  await page.evaluate(async (tid) => {
    await fetch(`/api/op/task/${encodeURIComponent(tid)}`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ op: 'stop', reason: 'cleanup Scenario A' }),
    });
  }, queuedLiveTaskId);

  // Scenario B: Idle Explicit Agent with handed-off `waiting` + `runtimeStatus: "idle"` task (user screenshot scenario)
  const scenarioBSetup = await page.evaluate(async (wsRoot) => {
    const wsRes = await fetch('/api/op/workspace/new', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ op: 'create', name: 'RT-Trace-WS', cwd: wsRoot }),
    });
    if (!wsRes.ok) throw new Error(`POST /api/op/workspace/new failed: ${wsRes.status}`);
    const wsJson = await wsRes.json();
    const projId = wsJson.workspace.projects[0].id;
    const explicitKey = `${projId}:explicit`;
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

    const tRes = await fetch('/api/tasks', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        title: '空闲等待回传的显式任务',
        directive: '测试显式会话空闲时不再把执行过程标为实时',
        projectId: projId,
        agentKey: explicitKey,
      }),
    });
    const created = await tRes.json();
    const tid = created.taskId;

    await fetch(`/api/tasks/${encodeURIComponent(tid)}/kernel-tool`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        tool: 'task.progress',
        arguments: { summary: '准备移交子任务', currentStep: 'handoff-prep' },
      }),
    });
    const spawnRes = await fetch(`/api/tasks/${encodeURIComponent(tid)}/kernel-tool`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        tool: 'swarm.spawn',
        arguments: {
          title: '隐式执行子任务',
          directive: '接收交互 Agent 移交并执行',
          taskKind: 'simple',
        },
      }),
    });
    const spawnJson = await spawnRes.json();
    if (!spawnJson.ok) throw new Error(`swarm.spawn failed: ${spawnJson.output}`);
    const endRes = await fetch(`/api/tasks/${encodeURIComponent(tid)}/kernel-tool`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        tool: 'turn.end',
        arguments: {
          outcome: 'succeeded',
          deliveryOutcome: 'handed_off',
          summary: '已移交隐式处理，释放当前运行时',
        },
      }),
    });
    const endJson = await endRes.json();
    if (!endJson.ok) throw new Error(`turn.end failed: ${endJson.output}`);

    const snapRes = await fetch(`/api/tasks/${encodeURIComponent(tid)}`);
    const snapJson = await snapRes.json();
    return { projId, explicitKey, tid, task: snapJson.task };
  }, workspaceRoot);

  assert.equal(scenarioBSetup.task.status, 'waiting', 'Explicit task must enter waiting after handed_off turn.end');
  assert.equal(scenarioBSetup.task.runtimeStatus, 'idle', 'Explicit task runtimeStatus must be idle');

  const expandBtn = page.locator(`button[data-toggle-proj-expand="${scenarioBSetup.projId}"][data-is-expanded="0"]`);
  if (await expandBtn.count() > 0) {
    await expandBtn.click();
  } else {
    const projRow = page.locator(`.proj-row[data-select-proj="${scenarioBSetup.projId}"]`);
    await projRow.waitFor({ timeout: 8000 });
    await projRow.click();
  }
  const explicitRowBtn = page.locator(`button.agent-row[data-select-agent="${scenarioBSetup.explicitKey}"]`);
  await explicitRowBtn.waitFor({ timeout: 8000 });
  await explicitRowBtn.click();
  await page.locator('#agent-session:not(.hidden)').waitFor({ timeout: 8000 });
  await page.waitForTimeout(300);

  const scenarioB = await page.evaluate(() => {
    const badgeText = document.getElementById('liveness-badge')?.textContent || '';
    const topTasksBtnText = document.querySelector('.top-dock-btn[data-top-dock-toggle="tasks"]')?.textContent || '';
    const streamEl = document.getElementById('focused-task-journal-stream');
    const liveZoneEl = document.querySelector('details.live-zone');
    return {
      badgeText,
      topTasksBtnText,
      hasStream: Boolean(streamEl),
      hasLiveZone: Boolean(liveZoneEl),
      liveZoneHeadText: liveZoneEl?.querySelector('.live-zone-head')?.textContent || '',
      sessionPulseDots: document.querySelectorAll('#agent-session .pulse-dot').length,
      sessionLiveTimers: document.querySelectorAll('#agent-session .live-timer, #agent-session .live-activity-timer').length,
    };
  });
  assert.match(scenarioB.badgeText, /空闲/, 'Scenario B: explicit agent header must show 空闲');
  assert.match(scenarioB.topTasksBtnText, /进行/, 'Scenario B: unfinished waiting task must remain in top 任务 dock');
  assert.equal(scenarioB.hasStream, false, 'Scenario B: idle explicit session must not render live execution stream');
  assert.equal(scenarioB.sessionPulseDots, 0, 'Scenario B: idle explicit session must have zero .pulse-dot');
  assert.equal(scenarioB.sessionLiveTimers, 0, 'Scenario B: idle explicit session must have zero ticking timers');
  if (scenarioB.hasLiveZone) {
    assert.match(scenarioB.liveZoneHeadText, /排队待执行/, 'Scenario B: paused delegated child in .live-zone must say 排队待执行, not 正在运行');
  }

  // Scenario C: Top Dock 任务 row opens TaskDetailDrawer (keeping Main Session pure!), and Trace Panel shows `released` state
  await page.locator('.top-dock-btn[data-top-dock-toggle="tasks"]').click();
  await page.locator(`.top-dock-popover[data-top-dock-popover="tasks"] .pill-task-row[data-open-drawer-task="${scenarioBSetup.tid}"]`).click();
  await page.locator(`#ha-standalone-task-detail-drawer .pc-task-detail-drawer[data-drawer-task-id="${scenarioBSetup.tid}"]`).waitFor({ timeout: 8000 });

  // Clicking 任务 row kept Explicit Main Session untouched (top-dock-bar remains, zero breadcrumb bar)
  const drawerPurityCheck = await page.evaluate(() => ({
    hasBreadcrumb: Boolean(document.querySelector('#chat-feed .nav-breadcrumb-bar')),
    hasTopDockBar: Boolean(document.querySelector('#task-pill-bar .top-dock-bar')),
  }));
  assert.equal(drawerPurityCheck.hasBreadcrumb, false, 'opening TaskDetailDrawer from Top Dock must keep Main Session clean');
  assert.equal(drawerPurityCheck.hasTopDockBar, true, 'Main Session must retain Top Dock bar');

  // Clicking "查看会话 →" on explicit task inside drawer keeps Main Session pure and pushes 0 self-loop navStack
  await page.locator(`#ha-standalone-task-detail-drawer [data-drawer-open-session="${scenarioBSetup.tid}"]`).click();
  await page.waitForTimeout(250);
  const explicitDrillCheck = await page.evaluate(() => ({
    overlayGone: !document.getElementById('ha-standalone-task-detail-drawer'),
    hasTopDockBar: Boolean(document.querySelector('#task-pill-bar .top-dock-bar')),
    hasBreadcrumb: Boolean(document.querySelector('#chat-feed .nav-breadcrumb-bar')),
  }));
  assert.equal(explicitDrillCheck.overlayGone, true, '查看会话 must close TaskDetailDrawer overlay');
  assert.equal(explicitDrillCheck.hasTopDockBar, true, 'drilling to explicit task must stay in pure Main Session');
  assert.equal(explicitDrillCheck.hasBreadcrumb, false, 'drilling from explicit main session to explicit task must not push self-loop breadcrumb');

  // Open Trace panel directly and verify released state
  await page.evaluate((tid) => {
    const btn = document.createElement('button');
    btn.setAttribute('data-trace-task', tid);
    document.body.appendChild(btn);
    btn.click();
    btn.remove();
  }, scenarioBSetup.tid);
  await page.locator(`.trace-rich-shell[data-trace-task="${scenarioBSetup.tid}"]`).waitFor({ timeout: 8000 });
  await page.waitForTimeout(250);

  const scenarioC = await page.evaluate((tid) => {
    const shell = document.querySelector(`.trace-rich-shell[data-trace-task="${tid}"]`);
    return {
      streamState: shell?.getAttribute('data-stream-state') || '',
      pulseDots: shell?.querySelectorAll('.pulse-dot').length || 0,
      liveTimers: shell?.querySelectorAll('.live-timer, .live-activity-timer').length || 0,
      titleText: shell?.querySelector('.live-stream-title')?.textContent || '',
      metaText: shell?.querySelector('.live-stream-meta')?.textContent || '',
      zoneText: shell?.querySelector('.live-zone-head')?.textContent || '',
    };
  }, scenarioBSetup.tid);
  assert.equal(scenarioC.streamState, 'released', 'Scenario C: trace panel must classify idle waiting task as released');
  assert.equal(scenarioC.pulseDots, 0, 'Scenario C: released trace panel must have zero .pulse-dot');
  assert.equal(scenarioC.liveTimers, 0, 'Scenario C: released trace panel must have zero ticking timers');
  assert.match(scenarioC.titleText, /执行过程（已停止 · 运行时已释放）/);
  assert.match(scenarioC.zoneText, /运行时已释放（任务未完成）/);
  assert.match(scenarioC.metaText, /^止于 /);
  assert.ok(
    scenarioC.metaText.indexOf('止于 ') < scenarioC.metaText.indexOf('共 '),
    `Scenario C: released meta must place timestamp before step count: ${scenarioC.metaText}`,
  );
  assert.ok(!scenarioC.metaText.includes('实时'), 'Scenario C: released trace panel must not say 实时');
  assert.ok(!scenarioC.metaText.includes('前'), 'Scenario C: released trace panel must not show ticking relative time');

  // Scenario D: Stop the task -> transitions to `closed` in Trace panel
  await page.evaluate(async (tid) => {
    const r = await fetch(`/api/op/task/${encodeURIComponent(tid)}`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ op: 'stop', reason: 'Scenario D stop transition' }),
    });
    if (!r.ok) throw new Error(`stop failed: ${r.status}`);
    const btn = document.createElement('button');
    btn.setAttribute('data-trace-task', tid);
    document.body.appendChild(btn);
    btn.click();
    btn.remove();
  }, scenarioBSetup.tid);

  await page.waitForFunction(
    (tid) => document.querySelector(`.trace-rich-shell[data-trace-task="${tid}"]`)?.getAttribute('data-stream-state') === 'closed',
    scenarioBSetup.tid,
    { timeout: 8000 },
  );
  const scenarioD = await page.evaluate((tid) => {
    const shell = document.querySelector(`.trace-rich-shell[data-trace-task="${tid}"]`);
    return {
      streamState: shell?.getAttribute('data-stream-state') || '',
      pulseDots: shell?.querySelectorAll('.pulse-dot').length || 0,
      titleText: shell?.querySelector('.live-stream-title')?.textContent || '',
    };
  }, scenarioBSetup.tid);
  assert.equal(scenarioD.streamState, 'closed');
  assert.equal(scenarioD.pulseDots, 0);
  assert.match(scenarioD.titleText, /执行过程（已收拢）/);

  // Scenario E: Unified Session Route Table & Category Purity in Real Browser
  // 1) Click 隐式 Agent directly in sidebar -> ZERO breadcrumb bar, ZERO ← 返回交互 Agent
  const implicitKey = `${scenarioBSetup.projId}:implicit`;
  const implicitRowBtn = page.locator(`button.agent-row[data-select-agent="${implicitKey}"]`);
  await implicitRowBtn.waitFor({ timeout: 8000 });
  await implicitRowBtn.click();
  await page.waitForTimeout(300);
  const directImplicitCheck = await page.evaluate(() => ({
    hasBreadcrumb: Boolean(document.querySelector('#chat-feed .nav-breadcrumb-bar')),
    hasReturnExplicitBtn: (document.getElementById('chat-feed')?.textContent || '').includes('← 返回交互 Agent'),
    siblingButtons: [...document.querySelectorAll('#chat-feed .implicit-rt-bar button[data-switch-sibling-task]')].length,
    siblingRoleChips: [...document.querySelectorAll('#chat-feed .implicit-rt-bar .role-chip')].map((el) => el.getAttribute('data-role-chip')),
  }));
  assert.equal(directImplicitCheck.hasBreadcrumb, false, 'Scenario E1: direct sidebar click on implicit agent must NOT show fake breadcrumb bar');
  assert.equal(directImplicitCheck.hasReturnExplicitBtn, false, 'Scenario E1: implicit view must NOT render ← 返回交互 Agent button');
  assert.ok(directImplicitCheck.siblingButtons >= 1, 'Scenario E1: implicit view must use data-switch-sibling-task buttons');
  assert.ok(directImplicitCheck.siblingRoleChips.includes('lead'), `Scenario E1: .implicit-rt-bar must render lead role chip, got ${JSON.stringify(directImplicitCheck.siblingRoleChips)}`);

  // Switch sibling task -> still ZERO breadcrumb bar
  await page.locator('#chat-feed .implicit-rt-bar button[data-switch-sibling-task]').first().click();
  await page.waitForTimeout(200);
  assert.equal(
    await page.evaluate(() => Boolean(document.querySelector('#chat-feed .nav-breadcrumb-bar'))),
    false,
    'Scenario E1: switching sibling task must NOT push breadcrumb bar',
  );

  // 2) Open Board -> open implicit child task in TaskDetailDrawer -> "查看会话 →" -> 1-step back to Board
  await page.locator('button.tool-tab[data-panel="board"]').click();
  await page.locator('#agent-tab-panel:not(.hidden)').waitFor({ timeout: 8000 });
  await page.locator('.pc-kanban-card[data-board-open-task], tr.pc-list-row[data-board-open-task]').first().waitFor({ timeout: 8000 });
  const implicitBoardCard = page.locator('[data-board-open-task]', { hasText: '隐式执行子任务' }).first();
  await implicitBoardCard.click();
  await page.locator('#side-panel:not(.hidden) .pc-task-detail-drawer').waitFor({ timeout: 8000 });
  await page.locator('#side-panel [data-drawer-open-session]').click();
  await page.locator('#agent-session:not(.hidden)').waitFor({ timeout: 8000 });
  await page.waitForTimeout(250);

  const boardDrillCheck = await page.evaluate(() => ({
    backText: document.querySelector('#chat-feed .nav-back-btn')?.textContent || '',
    crumbCount: document.querySelectorAll('#chat-feed .nav-crumb-trail .nav-crumb').length,
    streamMetaText: document.querySelector('#focused-task-journal-stream .live-stream-meta')?.textContent || '',
  }));
  assert.match(boardDrillCheck.backText, /任务板/, 'Scenario E2: drilling from Board must show ← 返回（... · 任务板）');
  assert.equal(boardDrillCheck.crumbCount, 2, 'Scenario E2: breadcrumb must have exactly [Board, CurrentTask]');
  if (boardDrillCheck.streamMetaText && boardDrillCheck.streamMetaText !== '加载中…') {
    const stepPos = boardDrillCheck.streamMetaText.indexOf('共 ');
    const actMatch = /^(?:最近活动 |止于 |无活动)/.exec(boardDrillCheck.streamMetaText);
    assert.ok(actMatch && (stepPos === -1 || stepPos > 0), `Scenario E2: stream meta must place activity timestamp first: ${boardDrillCheck.streamMetaText}`);
  }

  // Click Back -> returns directly to Board with 0 remaining breadcrumbs!
  await page.locator('#chat-feed .nav-back-btn').click();
  await page.locator('#agent-tab-panel:not(.hidden)').waitFor({ timeout: 8000 });
  const backToBoardCheck = await page.evaluate(() => ({
    panelHidden: document.getElementById('agent-tab-panel')?.classList.contains('hidden'),
    sessionHidden: document.getElementById('agent-session')?.classList.contains('hidden'),
    activeBoardTab: document.querySelector('button.tool-tab[data-panel="board"]')?.classList.contains('active'),
  }));
  assert.equal(backToBoardCheck.panelHidden, false, 'Scenario E2: Back must restore Board panel');
  assert.equal(backToBoardCheck.sessionHidden, true, 'Scenario E2: Back must hide Session pane');
  assert.equal(backToBoardCheck.activeBoardTab, true, 'Scenario E2: Board tab must be active after returning');

  // Scenario F: Sidebar displays standby Lead (`waiting`) with `lead` chip FIRST and distinct `worker` chip without flashing
  await page.evaluate(async ({ projId, explicitKey, implicitKey }) => {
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
    const expRes = await fetch('/api/tasks', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        title: 'Scenario F 显式母任务',
        directive: '移交隐式 Lead 并发派发 worker',
        projectId: projId,
        agentKey: explicitKey,
      }),
    });
    const expJson = await expRes.json();
    const freshExpTid = expJson.taskId;
    if (!freshExpTid) throw new Error(`Scenario F create explicit task failed: ${JSON.stringify(expJson)}`);
    const leadRes = await fetch(`/api/tasks/${encodeURIComponent(freshExpTid)}/kernel-tool`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        tool: 'swarm.spawn',
        arguments: {
          title: 'Lead待命调度任务',
          directive: '拆解并发 worker 后待命',
          taskKind: 'simple',
        },
      }),
    });
    const leadJson = await leadRes.json();
    if (!leadJson.ok) throw new Error(`Scenario F spawn lead failed: ${leadJson.output}`);
    const parsedLead = JSON.parse(leadJson.output);
    const leadTid = parsedLead.taskId || parsedLead.snapshot?.taskId;
    if (!leadTid) throw new Error(`Scenario F missing lead taskId: ${leadJson.output}`);
    const spawnW = await fetch(`/api/tasks/${encodeURIComponent(leadTid)}/kernel-tool`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        tool: 'swarm.spawn',
        arguments: {
          title: '并行Worker任务',
          directive: '执行只读扫描',
          role: 'worker',
          taskKind: 'simple',
        },
      }),
    });
    const spawnWJson = await spawnW.json();
    if (!spawnWJson.ok) throw new Error(`Scenario F spawn worker failed: ${spawnWJson.output}`);
    const endLead = await fetch(`/api/tasks/${encodeURIComponent(leadTid)}/kernel-tool`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        tool: 'turn.end',
        arguments: {
          outcome: 'succeeded',
          deliveryOutcome: 'handed_off',
          summary: '已派发 worker 并待命',
        },
      }),
    });
    const endLeadJson = await endLead.json();
    if (!endLeadJson.ok) throw new Error(`Scenario F turn.end failed: ${endLeadJson.output}`);
  }, { projId: scenarioBSetup.projId, explicitKey: scenarioBSetup.explicitKey, implicitKey });

  await page.locator(`[data-local-project="${scenarioBSetup.projId}"] .implicit-rt-row:has-text("Lead待命调度任务") .rt-dot.standby`).waitFor({ timeout: 8000 });
  await page.locator(`[data-local-project="${scenarioBSetup.projId}"] .implicit-rt-row:has-text("并行Worker任务") .role-chip-worker`).waitFor({ timeout: 8000 });
  const sidebarRoleCheck = await page.evaluate((projId) => {
    const rows = [...document.querySelectorAll(`[data-local-project="${projId}"] .implicit-rt-list .implicit-rt-row`)];
    return rows.map((row) => ({
      roleChip: row.querySelector('.role-chip')?.getAttribute('data-role-chip') || '',
      roleText: row.querySelector('.role-chip')?.textContent?.trim() || '',
      hasStandbyDot: Boolean(row.querySelector('.rt-dot.standby')),
      hasFlashingWaitingDot: Boolean(row.querySelector('.rt-dot.waiting')),
      statusText: row.querySelector('.implicit-rt-main .muted')?.textContent?.trim() || '',
      title: row.querySelector('.implicit-rt-title')?.textContent?.trim() || '',
    }));
  }, scenarioBSetup.projId);
  const leadIdx = sidebarRoleCheck.findIndex((r) => r.roleChip === 'lead' && r.title.includes('Lead待命调度任务'));
  const workerIdx = sidebarRoleCheck.findIndex((r) => r.roleChip === 'worker' && r.title.includes('并行Worker任务'));
  assert.ok(leadIdx >= 0, `Scenario F: standby Lead row must appear in sidebar: ${JSON.stringify(sidebarRoleCheck)}`);
  assert.ok(workerIdx > leadIdx, `Scenario F: standby Lead row (${leadIdx}) must appear BEFORE worker child (${workerIdx})`);
  assert.equal(sidebarRoleCheck[leadIdx].roleText, 'lead', 'Scenario F: Lead chip must show text lead');
  assert.equal(sidebarRoleCheck[leadIdx].hasStandbyDot, true, 'Scenario F: standby Lead must show calm .rt-dot.standby');
  assert.equal(sidebarRoleCheck[leadIdx].hasFlashingWaitingDot, false, 'Scenario F: standby Lead must NOT flash .rt-dot.waiting');
  assert.notEqual(sidebarRoleCheck[leadIdx].statusText, '待审批', 'Scenario F: standby Lead status must not say 待审批');
  assert.equal(sidebarRoleCheck[workerIdx].roleText, 'worker', 'Scenario F: worker chip must show text worker');

  console.log('PASS: session-runtime-trace-blackbox (Scenarios A–F verified in real Chromium against humanagent-rs)');
} finally {
  if (browser) await browser.close();
  if (server.exitCode === null && server.signalCode === null) {
    server.kill('SIGTERM');
    await once(server, 'exit');
  }
  rmSync(home, { recursive: true, force: true });
  rmSync(dataRoot, { recursive: true, force: true });
  rmSync(workspaceRoot, { recursive: true, force: true });
}
