import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { homedir, tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';

const binary = process.env.HUMANAGENT_BIN;
assert.ok(binary, 'set HUMANAGENT_BIN to the candidate binary');
const modules = execFileSync('npm', ['root', '-g'], { encoding: 'utf8' }).trim();
const { chromium } = await import(join(modules, 'playwright', 'index.mjs'));
const home = mkdtempSync(join(tmpdir(), 'ha-boot-graph-'));
const data = join(home, 'data');
const checks = [];
const business = [];
const release = Promise.withResolvers();
const alert = '启动复查发现依赖仍未解除，请检查上游任务。';
let issueProject;
let server;
let base;

const provider = createServer((req, res) => {
  let raw = '';
  req.setEncoding('utf8').on('data', chunk => { raw += chunk; });
  req.on('end', async () => {
    const body = JSON.parse(raw);
    const session = req.headers['session-id'];
    if (body.tools?.length) {
      // Keep each ordinary request running across process exit.
      business.push({ session, body });
      return;
    }
    checks.push({ body, session });
    await release.promise;
    const issue = session === 'ha-boot-graph-' + issueProject + ':explicit' ? alert : null;
    res.writeHead(200, { 'Content-Type': 'text/event-stream' });
    const delta = { type: 'response.output_text.delta', delta: JSON.stringify({ issue }) };
    res.end('event: response.output_text.delta\ndata: ' + JSON.stringify(delta)
      + '\n\nevent: response.completed\ndata: {"type":"response.completed","response":{"status":"completed"}}\n\n');
  });
});

async function start() {
  server = spawn(binary, [
    'serve', '--provider', 'rcc', '--model', 'fixture',
    '--rcc-url', 'http://127.0.0.1:' + provider.address().port,
    '--data-root', data, '--workspace', home, '--ui-root', join(process.cwd(), 'docs/ui'), '--port', '0',
  ], { env: { ...process.env,
    APPSDK_SEALED_CHIPS_DIR: process.env.APPSDK_SEALED_CHIPS_DIR || join(homedir(), '.local', 'share', 'appsdk', 'chips', 'sealed'),
    HOME: home, HUMANAGENT_DATA_ROOT: data,
    HUMANAGENT_DISABLE_CLUSTER_DISCOVERY: '1', ZTERM_DAEMON_RUNTIME_FILE: 'disabled' },
    stdio: ['ignore', 'pipe', 'inherit'] });
  const lines = createInterface({ input: server.stdout });
  const [line] = await once(lines, 'line', { signal: AbortSignal.timeout(10000) });
  base = line.match(/http:\/\/127\.0\.0\.1:\d+/)[0];
}

async function stop() {
  if (!server || server.exitCode !== null || server.signalCode !== null) return;
  const exited = once(server, 'exit');
  server.kill('SIGTERM');
  await exited;
}

async function api(path, body) {
  const res = await fetch(base + '/api/' + path, {
    signal: AbortSignal.timeout(5000),
    ...(body && { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }),
  });
  const json = await res.json();
  assert.ok(res.ok && json.ok !== false, JSON.stringify(json));
  return json;
}

async function waitFor(reason, predicate) {
  const deadline = Date.now() + 8000;
  while (!await predicate()) {
    assert.ok(Date.now() < deadline, reason + ', checks=' + checks.length + ', ordinary=' + business.length);
    await delay(50);
  }
}

async function project(name) {
  const cwd = join(home, name);
  mkdirSync(cwd);
  return (await api('workspaces', { name, cwd })).workspace.projects[0].id;
}
const root = (projectId, title) => api('tasks', {
  title, directive: 'private-body-' + title, projectId, agentKey: projectId + ':explicit',
});
const history = async id => (await api('chat/history?agentKey=' + id + '%3Aexplicit')).messages;
const stateOf = id => api('agents/' + id + '%3Aexplicit/state');
const ids = async () => (await api('tasks')).tasks.map(t => t.taskId).sort();

async function verifyAlert(projectId) {
  const browser = await chromium.launch({ headless: true });
  try {
    const page = await browser.newPage({ viewport: { width: 1440, height: 1250 } });
    await page.addLocatorHandler(page.locator('#ws-modal[data-active-settings-tab="permissions"] button[data-close-settings-modal]').first(), button => button.click());
    await page.goto(base, { waitUntil: 'domcontentloaded' });
    await page.locator('[data-toggle-proj-expand="' + projectId + '"]').click({ timeout: 5000 });
    await page.locator('#workspace-tree [data-select-agent="' + projectId + ':explicit"]').click({ timeout: 5000 });
    const message = page.locator('#agent-session').getByText(alert, { exact: true });
    await message.waitFor({ timeout: 5000 });
    assert.ok(await message.evaluate(el => {
      const box = el.getBoundingClientRect();
      return el.contains(document.elementFromPoint(box.x + 3, box.y + box.height / 2));
    }), 'issue must be visible in the original project session');
    if (process.env.HA_SCREENSHOT_DIR) {
      await page.screenshot({ path: join(process.env.HA_SCREENSHOT_DIR, 'boot-graph.png') });
    }
  } finally {
    await browser.close();
  }
}

try {
  provider.listen(0, '127.0.0.1');
  await once(provider, 'listening');
  await start();
  issueProject = await project('concern');
  const normal = await project('healthy');
  await project('empty');
  const paused = await project('paused');
  await api('op/agent/' + paused + '%3Aexplicit', { op: 'pause', paused: true });
  await root(paused, 'paused');
  const pausedProject = await project('paused-project');
  await api('op/project/' + pausedProject, { op: 'pause', paused: true });
  await root(pausedProject, 'paused-project');
  const first = await root(issueProject, 'first');
  const quiet = await root(normal, 'healthy');
  const lead = await api('tasks/' + first.taskId + '/kernel-tool', {
    tool: 'task.create', arguments: { title: '并发负责人', taskKind: 'simple', directive: 'private-body-leader' },
  });
  const leader = JSON.parse(lead.output).taskId;
  const result = await api('tasks/' + leader + '/kernel-tool', {
    tool: 'task.create', arguments: { title: '正在执行的子任务', taskKind: 'simple', directive: 'private-body-worker', subagentRole: 'worker' },
  });
  const worker = JSON.parse(result.output).taskId;
  const workerCalls = () => business.filter(r => r.session === 'ha-task-' + worker).length;
  const hasWorker = () => business.some(r => r.session === 'ha-task-' + worker && JSON.stringify(r.body).includes('private-body-worker'));
  await waitFor('worker never reached provider', hasWorker);
  const before = await ids();
  const prior = await history(issueProject);
  const healthy = await history(normal);
  assert.equal(checks.length, 0);
  await stop();
  business.length = 0;
  await start();
  await waitFor('worker did not resume', hasWorker);
  await waitFor('missing project graph review after restart', () => checks.length >= 2);
  // The existing recovery path sends its own owner wakeups before the check.
  const inboxes = new Map();
  for (const id of [issueProject, normal]) inboxes.set(id, (await stateOf(id)).inbox);
  release.resolve();
  await waitFor('no issue in original explicit session', async () => (await history(issueProject)).some(m => m.data.content === alert));
  await verifyAlert(issueProject);
  assert.deepEqual(await ids(), before);
  assert.deepEqual(await history(normal), healthy);
  const added = (await history(issueProject)).slice(prior.length);
  assert.deepEqual(added.map(m => [m.data.role, m.data.content]), [['assistant', alert]]);
  for (const projectId of [issueProject, normal]) {
    const state = await stateOf(projectId);
    assert.equal(state.ticketsTotal, 0);
    assert.deepEqual(state.approvals, []);
    assert.deepEqual(state.inbox, inboxes.get(projectId));
    const matches = checks.filter(c => c.session === 'ha-boot-graph-' + projectId + ':explicit');
    assert.equal(matches.length, 1);
    const [{ body }] = matches;
    assert.equal(body.input.length, 2);
    const facts = JSON.parse(body.input.at(-1).content);
    assert.equal(facts.projectId, projectId);
    assert.ok(!JSON.stringify(body).includes('private-body-'));
    assert.ok(business.every(r => !r.body.input.some(m => m.content === body.input[0].content)));
    // A project main session and its independently dispatched Leader are separate Graph roots.
    const roots = projectId === normal ? [quiet.taskId] : [first.taskId, leader];
    assert.deepEqual(facts.graphs.map(g => g.rootTaskId).sort(), roots.sort());
    const nodes = facts.graphs.flatMap(g => g.nodes.map(n => n.taskId));
    assert.deepEqual(nodes.sort(), (projectId === normal ? roots : [...roots, worker]).sort());
    if (projectId === issueProject) {
      const branch = facts.graphs.find(g => g.rootTaskId === leader);
      assert.equal(branch.nodes.find(n => n.taskId === worker).parentTaskId, leader);
    }
  }
  assert.equal(checks.length, 2);
  const bootSessions = checks.map(c => c.session).sort();
  assert.equal(workerCalls(), 1, 'duplicate Worker recovery');
  console.log('PASS boot graph', { issueProject, normal, worker, checks: checks.length, workerCalls: workerCalls() });

  // Only seed the isolated daemon's clock history. Let the real restart and
  // public decision endpoint drive the gate and all recovery work.
  const decide = allowInference => api('op/runtime/global', { op: 'resolve_startup_gate', allowInference });
  for (const allow of [true, false]) {
    await stop();
    business.length = checks.length = 0;
    writeFileSync(join(data, 'startup-history.json'), JSON.stringify(Array(10).fill(Math.floor(Date.now() / 1000))));
    await start();
    assert.equal((await api('query/runtime/startup_gate')).gate.paused, true);
    assert.equal(checks.length + business.length, 0);
    assert.equal((await decide(allow)).gate.paused, false);
    await decide(true); // A repeated resolution must not resurrect a denial or replay an approval.
    if (allow) {
      await waitFor('missing recovery after startup approval', () => hasWorker() && checks.length >= 2);
      await waitFor('missing issue after approval', async () =>
        (await history(issueProject)).filter(m => m.data.content === alert).length === 2);
    }
    assert.deepEqual(await ids(), before);
    assert.equal(workerCalls(), allow ? 1 : 0);
    assert.deepEqual(checks.map(c => c.session).sort(), allow ? bootSessions : []);
    assert.equal(business.length > 0, allow);
    console.log('PASS startup gate', { allow, checks: checks.length, workerCalls: workerCalls() });
  }
} finally {
  provider.closeAllConnections();
  provider.close();
  await stop();
  rmSync(home, { recursive: true, force: true });
}
