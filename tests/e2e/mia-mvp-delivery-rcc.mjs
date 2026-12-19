import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { join } from 'node:path';

const globalModules = execFileSync('npm', ['root', '-g'], { encoding: 'utf8' }).trim();
const { chromium } = await import(join(globalModules, 'playwright', 'index.mjs'));
const evidenceDir = process.env.HA_E2E_EVIDENCE_DIR;
assert.ok(evidenceDir, 'set HA_E2E_EVIDENCE_DIR to a dedicated evidence directory');
mkdirSync(evidenceDir, { recursive: true });

const isolatedHome = mkdtempSync(join(tmpdir(), 'ha-real-rcc-home-'));
const dataRoot = mkdtempSync(join(tmpdir(), 'ha-real-rcc-data-'));
// macOS temporary folders live under /var, where file writes are prohibited.
const workspaceRoot = mkdtempSync(join(homedir(), 'ha-real-rcc-workspace-'));
const binPath = process.env.HUMANAGENT_BIN || join(process.cwd(), 'target', 'release', 'humanagent-rs');
const env = {
  ...process.env,
  APPSDK_SEALED_CHIPS_DIR: process.env.APPSDK_SEALED_CHIPS_DIR || join(homedir(), '.local', 'share', 'appsdk', 'chips', 'sealed'),
  HOME: isolatedHome,
  HUMANAGENT_DATA_ROOT: dataRoot,
  ZTERM_DAEMON_RUNTIME_FILE: 'disabled',
  HUMANAGENT_DISABLE_CLUSTER_DISCOVERY: '1',
};

const serve = spawn(binPath, [
  'serve',
  '--rcc-url', 'http://127.0.0.1:4444',
  '--data-root', dataRoot,
  '--workspace', workspaceRoot,
  '--ui-root', join(process.cwd(), 'docs', 'ui'),
  '--port', '0',
], { cwd: workspaceRoot, stdio: ['ignore', 'pipe', 'pipe'], env });

let stdout = '';
let stderr = '';
serve.stdout.setEncoding('utf8');
serve.stderr.setEncoding('utf8');
serve.stdout.on('data', (chunk) => { stdout += chunk; });
serve.stderr.on('data', (chunk) => { stderr += chunk; });

let browser;
let page;
let baseUrl = '';
const evidence = {
  mode: 'real-rcc-4444',
  browser: 'Chromium via Playwright',
  startedAt: new Date().toISOString(),
  serviceEndpoint: null,
  tasks: [],
};

async function getTasks() {
  const response = await fetch(`${baseUrl}/api/tasks`, { signal: AbortSignal.timeout(10000) });
  assert.equal(response.status, 200, `GET /api/tasks returned ${response.status}`);
  const value = await response.json();
  assert.ok(Array.isArray(value.tasks), 'GET /api/tasks must return tasks[]');
  return value.tasks;
}

async function getTaskDetail(taskId) {
  const response = await fetch(`${baseUrl}/api/tasks/${encodeURIComponent(taskId)}`, { signal: AbortSignal.timeout(10000) });
  assert.equal(response.status, 200, `GET /api/tasks/${taskId} returned ${response.status}`);
  const value = await response.json();
  assert.ok(value.task?.taskId === taskId, `task detail did not return ${taskId}`);
  return value;
}

function descendantsOf(rootId, tasks) {
  const found = new Set([rootId]);
  let changed = true;
  while (changed) {
    changed = false;
    for (const task of tasks) {
      if (task.parentTaskId && found.has(task.parentTaskId) && !found.has(task.taskId)) {
        found.add(task.taskId);
        changed = true;
      }
    }
  }
  return tasks.filter((task) => found.has(task.taskId));
}

function taskSnapshot(task) {
  return {
    taskId: task.taskId,
    parentTaskId: task.parentTaskId || null,
    creatorId: task.creatorId || null,
    agentKey: task.agentKey || null,
    currentOwner: task.currentOwner || null,
    subagentRole: task.subagentRole || null,
    status: task.status || null,
    stage: task.stage || null,
    semanticStage: task.semanticStage || null,
    deliveryOutcome: task.deliveryOutcome || null,
    deliveryVersion: task.deliveryVersion,
    turnCount: task.turnCount ?? null,
    updatedAt: task.updatedAt || null,
    reviewReceipts: task.reviewReceipts || [],
    checkpoint: task.checkpoint || null,
  };
}

async function verifiedDelivery(current) {
  // GET /api/tasks deliberately omits receipts. Confirm the reviewed version
  // against the full task, including on the final read after the root returns.
  for (const t of current) {
    if (t.status !== 'succeeded' || t.deliveryOutcome !== 'verified_delivered'
        || t.subagentRole === 'reviewer') continue;
    const { task } = await getTaskDetail(t.taskId);
    if (task.status !== t.status || task.deliveryOutcome !== t.deliveryOutcome
        || task.deliveryVersion !== t.deliveryVersion) continue;
    const receipt = task.reviewReceipts?.at(-1);
    if (receipt?.verdict === 'ok' && receipt.reviewedTaskId === task.taskId
        && receipt.reviewedDeliveryVersion === task.deliveryVersion && receipt.reportPath
        && current.some(child => child.taskId === receipt.reviewerTaskId
          && child.parentTaskId === task.taskId && child.subagentRole === 'reviewer'
          && child.status === 'succeeded')) return task;
  }
  return null;
}

async function runWorkspaceTask(page, taskSpec) {
  const before = new Map((await getTasks()).map((task) => [task.taskId, task]));
  const historyUrl = `${baseUrl}/api/chat/history?agentKey=${encodeURIComponent(evidence.agentKey)}`;
  const historyBeforeResponse = await fetch(historyUrl, { signal: AbortSignal.timeout(10000) });
  assert.equal(historyBeforeResponse.status, 200, `GET /api/chat/history returned ${historyBeforeResponse.status}`);
  const historyBefore = await historyBeforeResponse.json();
  await page.fill('#chat-input', taskSpec.prompt);
  await page.screenshot({ path: join(evidenceDir, `${taskSpec.id}-input.png`), fullPage: true });
  const [submission] = await Promise.all([
    page.waitForResponse(response => response.url() === `${baseUrl}/api/chat`
      && response.request().method() === 'POST', { timeout: 12 * 60 * 1000 }),
    page.click('#send-btn'),
  ]);
  const submitted = await submission.json();
  writeFileSync(join(evidenceDir, taskSpec.id + '-submission.json'), JSON.stringify({
    status: submission.status(),
    decision: submitted.decision?.kind,
    taskId: submitted.task?.snapshot?.taskId ?? submitted.task?.taskId,
    error: submitted.error,
  }, null, 2));
  assert.ok(submission.ok(), `${taskSpec.id}: POST /api/chat failed with ${submission.status()}`);

  // Keep the 12 minute stall limit per observed stage. Polling, reordered
  // snapshots and timestamp-only updates cannot extend it.
  const stallLimit = 12 * 60 * 1000;
  const deadline = Date.now() + 60 * 60 * 1000;
  let progressDeadline = Date.now() + stallLimit;
  const snapshots = [];
  let rootId = null;
  let previousFingerprint = '';
  let terminalRoot = null;
  let yieldedTurn = 0;
  const currentWork = chain => chain.filter(t => !before.has(t.taskId) || t.turnCount > before.get(t.taskId).turnCount);
  while (Date.now() < Math.min(progressDeadline, deadline)) {
    const tasks = await getTasks();
    const matched = tasks.filter(task => !task.parentTaskId && task.agentKey === evidence.agentKey
      && (!before.has(task.taskId) || task.updatedAt !== before.get(task.taskId).updatedAt));
    assert.ok(matched.length <= 1, 'ambiguous user session');
    if (!rootId && matched.length) rootId = matched[0].taskId;

    if (rootId) {
      const chain = descendantsOf(rootId, tasks);
      const reduced = chain.map(taskSnapshot);
      const fingerprint = JSON.stringify(reduced.map(t => [
        t.taskId, t.status, t.stage, t.turnCount, t.deliveryVersion, t.deliveryOutcome,
        t.checkpoint?.checkpointId, t.reviewReceipts.map(r => r.receiptId),
      ]).sort(([a], [b]) => a.localeCompare(b)));
      if (fingerprint !== previousFingerprint) {
        progressDeadline = Date.now() + stallLimit;
        snapshots.push({ observedAt: new Date().toISOString(), source: 'GET /api/tasks', tasks: reduced });
        writeFileSync(join(evidenceDir, taskSpec.id + '-progress.json'), JSON.stringify(snapshots, null, 2));
        previousFingerprint = fingerprint;
      }
      const root = tasks.find((task) => task.taskId === rootId);
      if (root?.status === 'succeeded' && !(await verifiedDelivery(currentWork(chain)))) {
        // A shared session can yield while a delegated task is still running.
        yieldedTurn = Math.max(yieldedTurn, root.turnCount);
      } else if (root && (['failed', 'cancelled', 'closed', 'stopped'].includes(root.status)
          || (root.status === 'succeeded' && root.turnCount > Math.max(yieldedTurn, before.get(rootId)?.turnCount ?? 0)))) {
        terminalRoot = root;
        break;
      }
    }
    await new Promise((resolve) => setTimeout(resolve, 700));
  }

  assert.ok(rootId, `${taskSpec.id}: submitting through the UI did not create a root Task`);
  assert.ok(terminalRoot, `${taskSpec.id}: verified delivery and subsequent root completion missing after ${Date.now() >= deadline ? 'one hour' : '12 minutes without a task transition'}`);
  assert.equal(terminalRoot.status, 'succeeded', `${taskSpec.id}: root Task ended as ${terminalRoot.status}`);
  const latestTasks = await getTasks();
  const chain = descendantsOf(rootId, latestTasks);
  const current = currentWork(chain);
  // Implicit is a project agent role. Worker and Reviewer are task roles,
  // and can share the same agent key. Never count the root or a Reviewer as the executor.
  const registry = await fetch(`${baseUrl}/api/workspaces`, { signal: AbortSignal.timeout(10000) });
  assert.equal(registry.status, 200, 'cannot verify project agent roles');
  const projects = (await registry.json()).workspaces.flatMap(ws => ws.projects)
    .filter(p => p.agents.some(a => a.key === evidence.agentKey));
  assert.equal(projects.length, 1, 'session must belong to one registered workspace project');
  const agentRoles = new Map(projects[0].agents.map(a => [a.key, a.role]));
  const roles = new Set(current.filter(t => t.taskId !== rootId)
    .map(t => t.subagentRole ?? agentRoles.get(t.agentKey)).filter(Boolean));
  assert.ok(roles.has('worker') || roles.has('implicit'), `${taskSpec.id}: no Implicit/Worker child visible in task tree`);
  assert.ok(roles.has('reviewer'), `${taskSpec.id}: no independent Reviewer child visible in task tree`);

  const detail = await getTaskDetail(rootId);
  const latestRoot = detail.task;
  const delivery = await verifiedDelivery(current);
  assert.ok(delivery, `${taskSpec.id}: missing verified delivery with a current independent review`);
  const receipts = delivery.reviewReceipts;

  const outputFiles = taskSpec.expectedFiles.map((path) => {
    const content = readFileSync(join(workspaceRoot, path), 'utf8');
    assert.ok(content.trim().length > 0, `${taskSpec.id}: ${path} is empty`);
    return { path, content };
  });
  const historyAfterResponse = await fetch(historyUrl, { signal: AbortSignal.timeout(10000) });
  assert.equal(historyAfterResponse.status, 200, `GET /api/chat/history returned ${historyAfterResponse.status}`);
  const historyAfter = await historyAfterResponse.json();
  const historyPages = [historyAfter];
  let cursor = historyAfter;
  while (cursor.hasMoreBefore && cursor.oldestSeq > historyBefore.latestSeq) {
    const older = await fetch(`${historyUrl}&beforeSeq=${cursor.oldestSeq}`, { signal: AbortSignal.timeout(10000) });
    assert.equal(older.status, 200, 'cannot read older chat history');
    const previous = await older.json();
    assert.ok(previous.messages.length && previous.oldestSeq < cursor.oldestSeq, 'history cursor did not advance');
    historyPages.push(previous);
    cursor = previous;
  }
  const messages = historyPages.reverse().flatMap(p => p.messages).filter(m => m.seq > historyBefore.latestSeq);
  const transcript = JSON.stringify(messages);
  assert.ok(transcript.includes(taskSpec.prompt.slice(0, 40)), `${taskSpec.id}: original session history does not retain the submitted request`);
  assert.ok(transcript.includes(rootId), `${taskSpec.id}: original session history does not show the completed root Task`);

  const observedStages = new Set(snapshots.flatMap((snapshot) => snapshot.tasks
    .map((task) => task.semanticStage || task.stage || task.status)
    .filter(Boolean)));
  assert.ok(observedStages.size >= 2, `${taskSpec.id}: API observation saw fewer than two real task stages: ${[...observedStages].join(', ')}`);

  await page.screenshot({ path: join(evidenceDir, `${taskSpec.id}-terminal.png`), fullPage: true });
  const result = {
    id: taskSpec.id,
    prompt: taskSpec.prompt,
    rootTaskId: rootId,
    terminalStatus: latestRoot.status,
    deliveryTaskId: delivery.taskId,
    deliveryOutcome: delivery.deliveryOutcome,
    roles: [...roles],
    reviewReceipts: receipts,
    observedStages: [...observedStages],
    snapshots,
    outputFiles,
    journal: detail.journal,
    trace: detail.trace,
    originalSessionHistoryRetained: true,
    historyPageCount: historyPages.length,
    submittedTurnMessages: messages,
    historyBefore,
    historyAfter,
  };
  evidence.tasks.push(result);
  return result;
}

try {
  baseUrl = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`serve timeout; stdout=${stdout}; stderr=${stderr}`)), 20000);
    const onData = () => {
      const match = /http:\/\/127\.0\.0\.1:\d+/.exec(stdout);
      if (!match) return;
      clearTimeout(timer);
      resolve(match[0]);
    };
    if (/http:\/\/127\.0\.0\.1:\d+/.test(stdout)) {
      clearTimeout(timer);
      resolve(/http:\/\/127\.0\.0\.1:\d+/.exec(stdout)[0]);
      return;
    }
    serve.stdout.on('data', onData);
    serve.once('error', reject);
    serve.once('exit', (code, signal) => reject(new Error(`serve exited before ready: code=${code} signal=${signal}; stderr=${stderr}`)));
  });
  evidence.serviceEndpoint = baseUrl;

  browser = await chromium.launch({ headless: true });
  page = await browser.newPage({ viewport: { width: 1440, height: 1000 } });
  const browserErrors = [];
  page.on('pageerror', (error) => browserErrors.push(String(error)));
  await page.goto(baseUrl, { waitUntil: 'domcontentloaded' });
  await page.waitForSelector('#agent-tab-panel:not(.hidden) .board-hero-bar', { timeout: 15000 });
  await page.click('button.tool-tab[data-panel="session"]');
  await page.addLocatorHandler(page.locator('#ws-modal[data-active-settings-tab="permissions"] button[data-close-settings-modal]').first(), button => button.click());
  await page.click('#add-ws-btn');
  await page.fill('#ws-modal-cwd', workspaceRoot);
  await page.click('#ws-modal-form button[type="submit"]');
  const agent = page.locator('#workspace-tree [data-select-agent]').first();
  await agent.click();
  evidence.agentKey = await agent.getAttribute('data-select-agent');
  await page.waitForSelector('#agent-session:not(.hidden) #chat-input', { state: 'visible', timeout: 15000 });

  const initial = await getTasks();
  assert.equal(initial.length, 0, 'isolated test data root must start with no Tasks');

  await runWorkspaceTask(page, {
    id: 'workspace-inventory',
    prompt: '请在当前工作区独立完成一项完整交付：先盘点工作区现有内容，再创建 deliverables/inventory/report.md 和 deliverables/inventory/verify.py。报告必须准确列出盘点范围、每个发现文件的相对路径和用途，并区分空目录；脚本必须校验报告中列出的文件在本次盘点时存在。请由 Implicit/Worker 实际执行，提交给独立 Reviewer 审查，按意见修订后运行脚本验证，完成正式交付验收，并把最终结果回传到发起本任务的会话。不要只给计划或聊天摘要。',
    expectedFiles: ['deliverables/inventory/report.md', 'deliverables/inventory/verify.py'],
  });

  await page.waitForSelector('#chat-input', { timeout: 10000 });
  await runWorkspaceTask(page, {
    id: 'workspace-release-check',
    prompt: '请在当前工作区独立完成另一项完整交付：创建 deliverables/release/README.md、preflight.sh 和 manifest.json，形成一个本地发布前检查包。README 说明检查步骤与失败处理，preflight.sh 必须实际检查这三个文件齐全、JSON 可解析并输出明确结果，manifest.json 记录这三个交付文件及用途。请由 Implicit/Worker 实际执行，提交给独立 Reviewer 审查，按意见修订后实际运行 preflight.sh，完成正式交付验收，并把最终结果回传到发起本任务的会话。不要复用上一任务的文件或只给计划。',
    expectedFiles: ['deliverables/release/README.md', 'deliverables/release/preflight.sh', 'deliverables/release/manifest.json'],
  });

  assert.deepEqual(browserErrors, [], `Chromium page errors: ${browserErrors.join('\n')}`);
  evidence.finishedAt = new Date().toISOString();
  evidence.ok = true;
} catch (error) {
  evidence.finishedAt = new Date().toISOString();
  evidence.ok = false;
  evidence.error = String(error?.stack || error);
  evidence.serverStdout = stdout;
  evidence.serverStderr = stderr;
  if (page) {
    try {
      await page.screenshot({ path: join(evidenceDir, 'failure.png'), fullPage: true });
    } catch (screenshotError) {
      evidence.screenshotError = String(screenshotError);
    }
    try {
      evidence.browserText = await page.locator('body').innerText({ timeout: 3000 });
    } catch (pageError) {
      evidence.pageReadError = String(pageError);
    }
  }
  throw error;
} finally {
  writeFileSync(join(evidenceDir, 'real-rcc-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  if (browser) await browser.close();
  if (serve.exitCode === null && serve.signalCode === null) {
    serve.kill('SIGTERM');
    await new Promise((resolve) => {
      const timer = setTimeout(resolve, 5000);
      serve.once('exit', () => { clearTimeout(timer); resolve(); });
    });
  }
  rmSync(isolatedHome, { recursive: true, force: true });
  rmSync(dataRoot, { recursive: true, force: true });
  rmSync(workspaceRoot, { recursive: true, force: true });
}
