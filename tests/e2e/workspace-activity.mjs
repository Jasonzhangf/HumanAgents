import assert from 'node:assert/strict';
import { join } from 'node:path';

// Reuse Mia's isolated workspace. Control only the snapshot responses so that
// runtime changes are observable even when the fake provider finishes instantly.
export async function checkWorkspaceActivity(page) {
  const sidebar = page.locator('#sidebar');
  const projectId = await page.locator('#workspace-tree [data-select-proj]').getAttribute('data-select-proj');
  const agentKey = projectId + ':implicit';
  const worker = { agentKey, taskId: 'worker-a', title: '整理验收记录并汇总长时间运行的工作区任务', subagentRole: 'worker' };
  const reviewer = { agentKey, taskId: 'review-b', title: '独立复核结果', subagentRole: 'reviewer' };
  let targets = [reviewer];
  const snapshot = await (await page.request.get(new URL('/api/state/snapshot', page.url()).href)).json();
  let version = snapshot.tasksVersion + 1;
  const detail = { ...worker, projectId, status: 'running', directive: '从完整任务记录中读取的验收内容' };
  await page.route('**/api/tasks/worker-a?view=compact', route =>
    route.fulfill({ json: { task: detail, tasksVersion: version } }));
  await page.route(/\/api\/(state\/snapshot|liveness)(\?|$)/, async route => {
    const result = route.request().url().includes('/state/snapshot')
      ? structuredClone(snapshot)
      : await (await route.fetch()).json();
    result.tasksVersion = result.projection.tasksVersion = version;
    result.projection.projects[projectId] = { liveCount: 1, waitingCount: 1, reasoningTasks: targets };
    result.projection.agents[agentKey] = {
      activeTaskIds: targets.map(t => t.taskId), reasoningCount: targets.length,
      runtimeStatus: targets.length ? 'busy' : 'idle',
    };
    // The bounded task window omits the worker. Opening it must not select its visible sibling.
    if (result.activeTasks) result.activeTasks = targets.slice(0, 1).map(t => ({ ...t, projectId, status: 'running' }));
    await route.fulfill({ json: result });
  });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.reload({ waitUntil: 'domcontentloaded' });
  const badge = sidebar.locator('[data-workspace-live="' + projectId + '"]');
  await sidebar.locator('#workspace-tree .proj-node.collapsed').waitFor({ timeout: 5000 });
  assert.equal(await badge.isVisible(), true, 'collapsed workspace needs an activity button');
  assert.equal((await badge.innerText()).trim(), '1');
  await badge.click();
  const current = page.locator('#agent-session:not(.hidden) .nav-crumb.current');
  await current.filter({ hasText: reviewer.title }).waitFor({ timeout: 5000 });

  targets = [reviewer, worker];
  version++;
  await page.locator('#global-proj-list [data-select-agent="global:ceo"]').click();
  await badge.filter({ hasText: '2' }).waitFor({ timeout: 5000 });
  const handle = await page.locator('#sidebar-resizer').boundingBox();
  await page.mouse.move(handle.x + 1, handle.y + 10);
  await page.mouse.down();
  await page.mouse.move(120, handle.y + 10);
  await page.mouse.up();
  await badge.click();
  const choices = sidebar.locator('.workspace-live-list .workspace-live-item');
  assert.equal(await choices.count(), 2);
  const width = await sidebar.evaluate(el => [el.clientWidth, el.scrollWidth]);
  assert.ok(width[0] <= 180, 'narrow sidebar must be exercised');
  assert.equal(width[0], width[1], 'workspace list must not scroll sideways');
  if (process.env.HA_SCREENSHOT_DIR) {
    await sidebar.screenshot({ path: join(process.env.HA_SCREENSHOT_DIR, 'workspace-activity.png') });
  }
  await choices.filter({ hasText: worker.title }).click();
  await current.filter({ hasText: '整理验收记录' }).waitFor({ timeout: 5000 });
  await page.locator('#agent-session .caller-input[data-task-id="worker-a"]')
    .filter({ hasText: detail.directive }).waitFor({ timeout: 5000 });

  targets = [];
  version++;
  await page.locator('#global-proj-list [data-select-agent="global:ceo"]').click();
  await badge.waitFor({ state: 'detached', timeout: 5000 });
  await page.setViewportSize({ width: 1280, height: 440 });
  const before = await sidebar.evaluate(el => el.scrollTop);
  await page.mouse.move(90, 140);
  await page.mouse.wheel(120, 200);
  await page.waitForFunction(y => document.querySelector('#sidebar').scrollTop > y, before, { timeout: 3000 });
  assert.equal(await sidebar.evaluate(el => el.scrollLeft), 0);
}
