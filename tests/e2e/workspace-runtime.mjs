import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { once } from 'node:events';
import { spawn } from 'node:child_process';
import { join } from 'node:path';
import { createInterface } from 'node:readline';

// Mia's synchronous fake provider completes before the browser can see a run.
// Hold a real local Responses request until the sidebar has shown that run.
export async function checkWorkspaceRuntime(browser, [binary, ...args], env, workspace) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  const provider = createServer();
  let calls = 0;
  provider.on('request', () => { calls++; });
  let runtime;
  try {
    provider.listen(0, '127.0.0.1');
    await once(provider, 'listening');
    const data = join(env.HOME, 'sidebar-data');
    runtime = spawn(binary, [
      ...args, 'serve', '--provider', 'rcc', '--model', 'fixture',
      '--rcc-url', 'http://127.0.0.1:' + provider.address().port,
      '--data-root', data, '--workspace', workspace,
      '--ui-root', join(process.cwd(), 'docs/ui'), '--port', '0',
    ], { env: { ...env, HUMANAGENT_DATA_ROOT: data }, stdio: ['ignore', 'pipe', 'inherit'] });
    const lines = createInterface({ input: runtime.stdout });
    const [line] = await once(lines, 'line', { signal: AbortSignal.timeout(10000) });
    const base = line.match(/http:\/\/127\.0\.0\.1:\d+/)[0];
    const post = async (path, data) => {
      const response = await page.request.post(base + path, { data });
      assert.ok(response.ok(), await response.text());
      return response.json();
    };
    const { workspace: ws } = await post('/api/op/workspace/new', { op: 'create', name: '活动验证', cwd: workspace });
    const projectId = ws.projects[0].id;
    const explicit = projectId + ':explicit';
    await post('/api/op/agent/' + encodeURIComponent(explicit), { op: 'pause', paused: true });
    const root = await post('/api/tasks', { title: '验证入口', directive: '检查工作区', projectId, agentKey: explicit });
    await page.goto(base, { waitUntil: 'domcontentloaded' });
    await page.addLocatorHandler(page.locator('#ws-modal[data-active-settings-tab="permissions"] button[data-close-settings-modal]').first(), button => button.click());
    const collapsed = page.locator('#workspace-tree .proj-node.collapsed');
    await collapsed.waitFor({ timeout: 5000 });
    const badge = page.locator('[data-workspace-live="' + projectId + '"]');
    assert.equal(await badge.count(), 0);
    const [[request, response], result] = await Promise.all([
      once(provider, 'request', { signal: AbortSignal.timeout(10000) }),
      post('/api/tasks/' + root.taskId + '/kernel-tool', {
        tool: 'task.create', arguments: { title: '活动任务', taskKind: 'simple', directive: '核对原始工作区输入' },
      }).then(value => {
        assert.ok(value.ok, value.output);
        return value;
      }),
    ]);
    const taskId = JSON.parse(result.output).taskId;
    request.resume();
    assert.match(request.url, /responses/);
    await badge.waitFor({ timeout: 6000 });
    assert.equal(await collapsed.count(), 1);
    assert.equal((await badge.innerText()).trim(), '1');
    assert.equal(await badge.getAttribute('data-jump-implicit-runtime'), taskId);
    await badge.click({ timeout: 5000 });
    const focused = page.locator('#agent-session .task-card.selected-focus[data-task-id="' + taskId + '"]');
    await focused.waitFor({ state: 'attached', timeout: 5000 });
    await page.locator('#focused-task-journal-stream[data-journal-task="' + taskId + '"]')
      .filter({ hasText: 'fixture' }).waitFor({ timeout: 5000 });
    response.writeHead(200, { 'Content-Type': 'application/json' });
    response.end(JSON.stringify({ status: 'completed', output: [{
      type: 'function_call', call_id: 'finish', name: 'turn.end',
      arguments: JSON.stringify({ summary: '已核对输入', outcome: 'succeeded', deliveryOutcome: 'investigated_only' }),
    }] }));
    await badge.waitFor({ state: 'detached', timeout: 7000 });
    await focused.filter({ hasText: '已核对输入' }).waitFor({ timeout: 5000 });
    const snapshot = await (await page.request.get(base + '/api/state/snapshot')).json();
    assert.deepEqual(snapshot.projection.projects[projectId].reasoningTasks, []);
    assert.equal(calls, 1);
    console.log('Workspace inference opened and cleared', projectId, taskId);
  } finally {
    provider.closeAllConnections();
    provider.close();
    if (runtime && runtime.exitCode === null && runtime.signalCode === null) {
      const exited = once(runtime, 'exit');
      runtime.kill('SIGTERM');
      await exited;
    }
    await page.close();
  }
}
