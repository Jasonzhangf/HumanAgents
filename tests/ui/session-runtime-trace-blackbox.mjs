import assert from 'node:assert/strict';
import { once } from 'node:events';
import { execFileSync, spawn } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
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
    const wsRes = await fetch('/api/workspaces', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ name: 'RT-Trace-WS', cwd: wsRoot }),
    });
    if (!wsRes.ok) throw new Error(`POST /api/workspaces failed: ${wsRes.status}`);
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
          directive: '接收显式 Agent 移交并执行',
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

  // Scenario C: Focused Task view + Trace Panel on the `waiting` + `runtimeStatus: "idle"` task
  await page.locator('.top-dock-btn[data-top-dock-toggle="tasks"]').click();
  await page.locator(`.top-dock-popover[data-top-dock-popover="tasks"] .pill-task-row[data-open-drawer-task="${scenarioBSetup.tid}"]`).click();
  await page.locator(`#focused-task-journal-stream[data-journal-task="${scenarioBSetup.tid}"]`).waitFor({ timeout: 8000 });
  await page.waitForTimeout(250);

  const focusedReleasedCheck = await page.evaluate(() => {
    const js = document.getElementById('focused-task-journal-stream');
    return {
      streamState: js?.getAttribute('data-stream-state') || '',
      pulseDots: js?.querySelectorAll('.pulse-dot').length || 0,
      liveTimers: document.querySelectorAll('#agent-session .live-timer, #agent-session .live-activity-timer').length,
      titleText: js?.querySelector('.live-stream-title')?.textContent || '',
      metaText: js?.querySelector('.live-stream-meta')?.textContent || '',
    };
  });
  assert.equal(focusedReleasedCheck.streamState, 'released', 'Scenario C focused view must classify idle waiting task as released');
  assert.equal(focusedReleasedCheck.pulseDots, 0, 'Scenario C focused journal stream must have zero .pulse-dot');
  assert.equal(focusedReleasedCheck.liveTimers, 0, 'Scenario C focused session must have zero ticking timers');
  assert.match(focusedReleasedCheck.titleText, /执行过程（已停止 · 运行时已释放）/);
  assert.match(focusedReleasedCheck.metaText, /止于 /);
  assert.ok(!focusedReleasedCheck.metaText.includes('实时'));
  assert.ok(!focusedReleasedCheck.metaText.includes('前'));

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
  assert.match(scenarioC.metaText, /止于 /);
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

  console.log('PASS: session-runtime-trace-blackbox (Scenarios A–D verified in real Chromium against humanagent-rs)');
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
