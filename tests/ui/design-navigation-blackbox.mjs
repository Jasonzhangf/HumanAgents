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

const home = mkdtempSync(join(tmpdir(), 'ha-design-home-'));
const dataRoot = mkdtempSync(join(tmpdir(), 'ha-design-data-'));
const workspaceRoot = mkdtempSync(join(tmpdir(), 'ha-design-ws-'));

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
  const listRequests = [];
  let listMode = 'fixture';
  const designs = [
    { designId: 'fixture-design-one', title: 'Fixture design one', projectId: 'fixture-project-red', projectName: 'Red fixture', status: 'running', participants: [], rounds: [], roundBudget: 4 },
    { designId: 'fixture-design-two', title: 'Fixture design two', projectId: 'fixture-project-blue', projectName: 'Blue fixture', status: 'running', participants: [], rounds: [], roundBudget: 4 },
  ];

  await page.route('**/api/query/design/list**', async (route) => {
    const requestUrl = new URL(route.request().url());
    listRequests.push(requestUrl.searchParams);
    if (listMode === 'error') {
      await route.fulfill({ status: 503, json: { error: 'fixture list unavailable' } });
      return;
    }
    await route.fulfill({ status: 200, json: { ok: true, designs: listMode === 'empty' ? [] : designs } });
  });

  await page.goto(baseUrl, { waitUntil: 'domcontentloaded' });
  await page.locator('#agent-tab-panel:not(.hidden) .pc-overview').waitFor();
  const splitEntry = await page.evaluate(() => {
    const sessionEl = document.getElementById('agent-session');
    if (sessionEl) sessionEl.dataset.pcZeroReloadToken = 'keep-session-dom';
    return {
      overviewTabActive: Boolean(document.querySelector('button.tool-tab.active[data-panel="overview"]')),
      tabPanelVisible: Boolean(document.querySelector('#agent-tab-panel:not(.hidden)')),
      sessionVisible: Boolean(document.querySelector('#agent-session:not(.hidden)')),
    };
  });
  assert.equal(splitEntry.overviewTabActive, true, 'Overview tab must be active on initial desktop entry');
  assert.equal(splitEntry.tabPanelVisible, true, 'Project Center panel must be visible on initial entry');
  assert.equal(splitEntry.sessionVisible, true, 'Chat Session must stay visible alongside Project Center on desktop');

  await page.locator('button.tool-tab[data-panel="design"]').click();
  await page.locator('.design-session-item[data-design-id="fixture-design-one"]').waitFor();
  const sessionPreserved = await page.evaluate(() => ({
    sameNodeToken: document.getElementById('agent-session')?.dataset.pcZeroReloadToken === 'keep-session-dom',
    sessionStillVisible: Boolean(document.querySelector('#agent-session:not(.hidden)')),
  }));
  assert.equal(sessionPreserved.sameNodeToken, true, 'switching Project Center tabs must not reload #agent-session');
  assert.equal(sessionPreserved.sessionStillVisible, true, 'Session remains visible side-by-side when opening Design');

  const globalQuery = listRequests.at(-1);
  assert.ok(globalQuery, 'opening the global Design view must query the design list');
  assert.notEqual(globalQuery.get('projectId'), 'global', 'global scope must not be encoded as a fake project id');
  assert.equal(globalQuery.has('projectId'), false, 'global scope must request all fixture projects');

  await page.locator('.design-session-item[data-design-id="fixture-design-two"]').click();
  const selected = await page.locator('.design-shell').evaluate((el) => ({
    activeDesignId: el.dataset.activeDesignId,
    projectId: el.querySelector('.design-session-item.active')?.dataset.projectId,
    title: el.querySelector('.design-detail-title')?.textContent?.trim(),
  }));
  assert.equal(selected.activeDesignId, 'fixture-design-two', 'the selected row must open its exact design');
  assert.equal(selected.projectId, 'fixture-project-blue', 'the selected design must retain its owning project');
  assert.match(selected.title || '', /Fixture design two/, 'details must belong to the selected design');

  listMode = 'error';
  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.locator('button.tool-tab[data-panel="design"]').click();
  await page.locator('[role="alert"] button[data-retry-design-list]').waitFor();
  assert.equal(await page.locator('#design-creator-form').count(), 0, 'a failed request must not open the create form');
  assert.equal(await page.getByText(/暂无设计会话/).count(), 0, 'a failed request must not look like an empty list');

  listMode = 'empty';
  await page.locator('[role="alert"] button[data-retry-design-list]').click();
  await page.getByText(/暂无设计会话|暂无设计|还没有设计/).first().waitFor();
  assert.equal(await page.locator('.design-session-item').count(), 0, 'only an explicit empty response may render an empty list');
  console.log('design navigation blackbox: global scope, exact cross-project selection, error, and empty state passed');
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
