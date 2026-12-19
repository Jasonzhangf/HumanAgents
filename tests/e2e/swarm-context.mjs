import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { homedir, tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';
import { buildTaskJournalStreamView } from '../../docs/ui/views/session/message-list.js';

const binary = process.env.HUMANAGENT_BIN;
assert.ok(binary, 'set HUMANAGENT_BIN to the candidate binary');
const home = mkdtempSync(join(tmpdir(), 'ha-swarm-context-'));
const data = join(home, 'data');
const workspace = join(home, 'source');
const path = join(workspace, 'shared.txt');
const calls = [];
// Keep responses pending until the test releases them. Observing two open
// calls at once proves independent execution without a timing assumption.
const provider = createServer((req, res) => {
  let raw = '';
  req.setEncoding('utf8').on('data', chunk => { raw += chunk; });
  req.on('end', () => {
    const body = JSON.parse(raw);
    calls.push({ session: req.headers['session-id'], body, res });
  });
});
let server;
let base;
async function api(route, body) {
  const response = await fetch(base + '/api/' + route, {
    signal: AbortSignal.timeout(5000),
    ...(body && { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }),
  });
  const json = await response.json();
  assert.ok(response.ok && json.ok !== false, JSON.stringify(json));
  return json;
}
const tool = (id, name, args) => api('tasks/' + id + '/kernel-tool', { tool: name, arguments: args });
async function dispatch(id, title, directive, args = {}) {
  const result = await tool(id, 'swarm.spawn', { taskKind: 'simple', title, directive, ...args });
  return JSON.parse(result.output).taskId;
}
const requests = id => calls.filter(c => c.session === 'ha-task-' + id);
async function request(id, index = 0) {
  const until = Date.now() + 6000;
  while (!requests(id)[index]) {
    assert.ok(Date.now() < until, 'missing request ' + index + ' for ' + id);
    await delay(25);
  }
  return requests(id)[index];
}
function invoke(call, name, args) {
  assert.ok(call.body.tools.some(t => t.name === name), 'model lacks tool ' + name);
  call.res.writeHead(200, { 'Content-Type': 'application/json' });
  call.res.end(JSON.stringify({ status: 'completed', output: [{
    type: 'function_call', call_id: 'call-' + calls.indexOf(call), name, arguments: JSON.stringify(args),
  }] }));
}
const read = call => invoke(call, 'read_file', { path });
const text = call => JSON.stringify(call.body.input);
async function compact(id, initial, call) {
  read(call);
  const summary = await request(id, 2);
  assert.equal(summary.body.tools?.length || 0, 0);
  const pair = (request, source) => {
    const items = request.body.input.filter(m => m.call_id);
    assert.deepEqual(items.map(m => [m.type, m.call_id]), [
      ['function_call', 'call-' + calls.indexOf(source)],
      ['function_call_output', 'call-' + calls.indexOf(source)],
    ]);
    assert.ok(items[1].output.includes('shared-proof-647'));
  };
  pair(summary, initial);
  const delta = { type: 'response.output_text.delta', delta: '证据记录'.repeat(550) + 'next-step-625' };
  summary.res.writeHead(200, { 'Content-Type': 'text/event-stream' });
  summary.res.end('event: response.output_text.delta\ndata: ' + JSON.stringify(delta)
    + '\n\nevent: response.completed\ndata: {"type":"response.completed","response":{"status":"completed"}}\n\n');
  const resumed = await request(id, 3);
  pair(resumed, call);
  const { entries } = await api('tasks/' + id + '/journal');
  const checkpoint = entries.find(e => e.kind === 'checkpoint' && e.data.outcome === 'continued');
  assert.ok(checkpoint?.data.checkpointId);
  const notice = '<checkpoint-resume checkpointId="' + checkpoint.data.checkpointId + '" retainedSteps="1">';
  assert.equal(resumed.body.input.filter(m => m.content?.includes(notice)).length, 1);
  return resumed;
}

try {
  mkdirSync(data);
  mkdirSync(workspace);
  writeFileSync(path, 'shared-proof-647');
  writeFileSync(join(data, 'config.toml'), '[execution]\ncheckpoint_interval_steps = 2\ncompact_keep_recent_steps = 1\n');
  provider.listen(0, '127.0.0.1');
  await once(provider, 'listening');
  server = spawn(binary, [
    'serve', '--provider', 'rcc', '--model', 'fixture',
    '--rcc-url', 'http://127.0.0.1:' + provider.address().port,
    '--data-root', data, '--workspace', workspace, '--ui-root', join(process.cwd(), 'docs/ui'), '--port', '0',
  ], { env: { ...process.env,
    APPSDK_SEALED_CHIPS_DIR: process.env.APPSDK_SEALED_CHIPS_DIR || join(homedir(), '.local', 'share', 'appsdk', 'chips', 'sealed'),
    HOME: home, HUMANAGENT_DATA_ROOT: data,
    HUMANAGENT_DISABLE_CLUSTER_DISCOVERY: '1', ZTERM_DAEMON_RUNTIME_FILE: 'disabled' },
    stdio: ['ignore', 'pipe', 'inherit'] });
  const lines = createInterface({ input: server.stdout });
  const [line] = await once(lines, 'line', { signal: AbortSignal.timeout(10000) });
  base = line.match(/http:\/\/127\.0\.0\.1:\d+/)[0];
  const { workspace: ws } = await api('workspaces', { name: '并行验证', cwd: workspace });
  const projectId = ws.projects[0].id;
  const { taskId: root } = await api('tasks', {
    title: '入口', directive: 'explicit-history-619', projectId, agentKey: projectId + ':explicit',
  });
  const leader = await dispatch(root, '拆分并行调查', 'leader-history-620');
  const first = await dispatch(leader, '读证据一', '只读 shared.txt 前半段', { role: 'worker', forkFromTaskId: leader });
  const second = await dispatch(leader, '读证据二', '只读 shared.txt 后半段', { role: 'worker' });
  const later = await dispatch(leader, '依赖交付', '消费第一份调查', { role: 'worker', dependsOn: [first] });
  const [a, b, manager] = await Promise.all([request(first), request(second), request(leader)]);
  assert.equal(requests(later).length, 0);
  await tool(leader, 'swarm.send', { taskId: first, message: 'directed-621', deliveryMode: 'queue', deliveryEventId: 'tap-621' });
  const board = await tool(leader, 'swarm.post', { kind: 'status', text: 'board-body-622', mentions: [first] });
  const postedSeq = JSON.parse(board.output).seq;
  await tool(root, 'swarm.send', { toAgentKey: projectId + ':implicit', subject: 'notice-title-623', message: 'private-body-624', wake: false });
  read(a);
  read(b);
  read(manager);
  const [a1, b1, m1] = await Promise.all([request(first, 1), request(second, 1), request(leader, 1)]);
  for (const [initial, next] of [[a, a1], [b, b1], [manager, m1]]) {
    assert.deepEqual(next.body.input.slice(0, initial.body.input.length), initial.body.input,
      'a dynamic notification must not rewrite the prompt prefix');
  }
  for (const call of [a1, b1]) {
    assert.ok(call.body.input.some(m => m.type === 'function_call_output' && m.output.includes('shared-proof-647')));
  }
  console.log('PASS concurrent reads', first, second);
  const [resumed, leaderNext] = await Promise.all([compact(first, a, a1), compact(leader, manager, m1)]);
  const tail = a1.body.input.slice(a1.body.input.findLastIndex(m => m.type === 'function_call_output') + 1);
  const notices = tail.filter(m => m.role === 'user').map(m => m.content).join('\n');
  const locator = /swarm\.board\(seqs=\[(\d+)\]\)/.exec(notices);
  console.log('notification evidence', {
    inheritedParent: text(a).includes('leader-history-620'), direct: notices.includes('directed-621'),
    board: locator?.[1], repeatedInbox: text(leaderNext).includes('notice-title-623'),
    retainedNextStep: text(resumed).includes('next-step-625'),
  });
  for (const child of [a, b, resumed]) {
    assert.ok(!/leader-history-620|explicit-history-619|private-body-624/.test(text(child)), 'parent context leaked into the worker');
  }
  assert.equal(notices.split('directed-621').length - 1, 1);
  assert.ok(!notices.includes('<latest-user-decisions>'));
  assert.ok(!text(b1).includes('directed-621'));
  assert.ok(m1.body.input.at(-1).content.includes('notice-title-623'));
  for (const call of [a1, b1, m1, resumed, leaderNext]) {
    assert.ok(!/board-body-622|private-body-624/.test(text(call)), 'notification injected the private body');
  }
  assert.ok(!text(leaderNext).includes('notice-title-623'));
  assert.equal(Number(locator?.[1]), postedSeq, 'missing Board tool reference after the first tool batch');
  const { entries } = await api('tasks/' + first + '/journal');
  for (const [source, label] of [
    ['swarm_directed', 'Agent 定向任务指令'],
    ['swarm_board', 'Swarm Board 通知'],
  ]) {
    const input = entries.find(e => e.kind === 'task.input' && e.data.source === source);
    assert.equal(input?.data.isHumanOrigin, false, source);
    const { rowsHtml } = buildTaskJournalStreamView({}, [input]);
    assert.ok(rowsHtml.includes(label) && rowsHtml.includes('is-internal'), rowsHtml);
    assert.ok(!rowsHtml.includes('is-human') && !rowsHtml.includes('board-body-622'), rowsHtml);
  }
  console.log('PASS directed and Board inputs share model and UI origin');
  assert.ok(!text(resumed).includes(locator[0]), 'Board notification repeated after compaction');
  assert.ok(text(resumed).includes('next-step-625'));
  console.log('PASS independent context, dynamic notifications and full checkpoint handoff');
  invoke(resumed, 'swarm__board', { seqs: [Number(locator[1])] });
  const boardRead = await request(first, 4);
  assert.ok(!text(boardRead).includes('<checkpoint-resume'), 'checkpoint reminder repeated after successful response');
  assert.ok(boardRead.body.input.some(m => m.type === 'function_call_output' && m.output.includes('board-body-622')),
    'Worker must be able to retrieve the referenced Board message through its own tool');
  assert.equal(requests(later).length, 0);
  invoke(boardRead, 'turn__end', { summary: '调查完成', outcome: 'succeeded', deliveryOutcome: 'handed_off' });
  await request(later);
  console.log('PASS Board lookup and dependency wakeup', later);
} finally {
  provider.closeAllConnections();
  provider.close();
  if (server && server.exitCode === null && server.signalCode === null) {
    const exited = once(server, 'exit');
    server.kill('SIGTERM');
    await exited;
  }
  rmSync(home, { recursive: true, force: true });
}
