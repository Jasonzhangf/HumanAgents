import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const WASM_PATH = path.join(ROOT, 'docs', 'ui', 'v2', 'ha_ui.wasm');

function callWasm(exportsObj, cmdObj) {
  const enc = new TextEncoder();
  const dec = new TextDecoder();
  const inputBytes = enc.encode(JSON.stringify(cmdObj));
  const ptr = exportsObj.ha_ui_alloc(inputBytes.length);
  try {
    new Uint8Array(exportsObj.memory.buffer, ptr, inputBytes.length).set(inputBytes);
    const outLen = exportsObj.ha_ui_dispatch(ptr, inputBytes.length);
    const outPtr = exportsObj.ha_ui_output_ptr();
    return JSON.parse(dec.decode(new Uint8Array(exportsObj.memory.buffer, outPtr, outLen)));
  } finally {
    exportsObj.ha_ui_dealloc(ptr, inputBytes.length);
  }
}

test('WASM UI uses authoritative projection as single source for global, project, and drawer worker counts', async () => {
  const { instance } = await WebAssembly.instantiate(fs.readFileSync(WASM_PATH), {});
  const ex = instance.exports;
  assert.equal(callWasm(ex, { cmd: 'boot', viewport_width_px: 1440, live_sync: true }).ok, true);

  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'workspaces',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        workspaces: [
          {
            id: 'ws-a',
            name: 'proj-a',
            cwd: '/srv/a',
            projects: [{ id: 'proj-a', name: 'Alpha', cwd: '/srv/a', agents: [{ key: 'proj-a:explicit', role: 'explicit', name: '交互' }] }],
          },
          {
            id: 'ws-b',
            name: 'proj-b',
            cwd: '/srv/b',
            projects: [{ id: 'proj-b', name: 'Beta', cwd: '/srv/b', agents: [{ key: 'proj-b:explicit', role: 'explicit', name: '交互' }] }],
          },
        ],
      }),
    },
  });

  // Authoritative projection reports 3 active workers in proj-a, while activeTasks only has 2.
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'state_snapshot',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        tasksVersion: 50,
        projection: {
          tasksVersion: 50,
          global: { liveCount: 3, waitingCount: 0, activeProjectCount: 1 },
          projects: {
            'proj-a': {
              liveCount: 3,
              waitingCount: 0,
              isBusy: true,
              reasoningTasks: [
                { agentKey: 'proj-a:implicit', taskId: 'w-1', title: 'Worker 1', subagentRole: 'worker' },
                { agentKey: 'proj-a:implicit', taskId: 'w-2', title: 'Worker 2', subagentRole: 'worker' },
                { agentKey: 'proj-a:implicit', taskId: 'w-3', title: 'Worker 3 Missing', subagentRole: 'worker' },
              ],
            },
          },
          agents: {},
        },
        activeTasks: [
          { taskId: 'w-1', title: 'Worker 1', projectId: 'proj-a', agentKey: 'proj-a:implicit', sessionId: 'main', subagentRole: 'worker', status: 'running', runtimeStatus: 'busy', ownerEpoch: 1 },
          { taskId: 'w-2', title: 'Worker 2', projectId: 'proj-a', agentKey: 'proj-a:implicit', sessionId: 'main', subagentRole: 'worker', status: 'running', runtimeStatus: 'busy', ownerEpoch: 1 },
        ],
      }),
    },
  });
  const c1First = callWasm(ex, { cmd: 'render_surface', surface: 'c1' }).payload.html;
  const c2First = callWasm(ex, { cmd: 'render_surface', surface: 'c2' }).payload.html;
  assert.match(c1First, /3 Workers/, `topbar must show authoritative 3 Workers, got snippet: ${c1First.slice(0, 600)}`);
  assert.match(c2First, /后台 \+1|3 workers/, `sidebar must account for w-3, got snippet: ${c2First.slice(0, 600)}`);

  // Real-time SSE task.started updates projection to 4 workers (3 in proj-a + 1 in proj-b).
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_sse_event',
      event_name: 'update',
      seq: 51,
      data_json: JSON.stringify({
        seq: 51,
        kind: 'task.started',
        data: {
          taskId: 'w-4',
          tasksVersion: 51,
          projection: {
            tasksVersion: 51,
            global: { liveCount: 4, waitingCount: 0, activeProjectCount: 2 },
            projects: {
              'proj-a': {
                liveCount: 3,
                waitingCount: 0,
                isBusy: true,
                reasoningTasks: [
                  { agentKey: 'proj-a:implicit', taskId: 'w-1', title: 'Worker 1', subagentRole: 'worker' },
                  { agentKey: 'proj-a:implicit', taskId: 'w-2', title: 'Worker 2', subagentRole: 'worker' },
                  { agentKey: 'proj-a:implicit', taskId: 'w-3', title: 'Worker 3 Missing', subagentRole: 'worker' },
                ],
              },
              'proj-b': {
                liveCount: 1,
                waitingCount: 0,
                isBusy: true,
                reasoningTasks: [
                  { agentKey: 'proj-b:implicit', taskId: 'w-4', title: 'Worker 4 Beta', subagentRole: 'worker' },
                ],
              },
            },
            agents: {},
          },
        },
      }),
    },
  });

  callWasm(ex, { cmd: 'dispatch_action', action: { act: 'open_preview', kind: 'global_workers', target: '' } });
  const c1Second = callWasm(ex, { cmd: 'render_surface', surface: 'c1' }).payload.html;
  assert.match(c1Second, /4 Workers/, `topbar must update live to 4 Workers on SSE task.started`);
  assert.match(c1Second, /Worker 3 Missing/, 'drawer must include Worker 3 Missing from authoritative projection');
  assert.match(c1Second, /Worker 4 Beta/, 'drawer must include Worker 4 Beta from SSE projection');
});

test('WASM UI prevents stale projection double counting, unifies non-self-source tech_master, and shows waiting instead of completed', async () => {
  const { instance } = await WebAssembly.instantiate(fs.readFileSync(WASM_PATH), {});
  const ex = instance.exports;
  assert.equal(callWasm(ex, { cmd: 'boot', viewport_width_px: 1440, live_sync: true }).ok, true);

  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'workspaces',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        workspaces: [
          {
            id: 'ws-a',
            name: 'Alpha',
            cwd: '/srv/a',
            projects: [{ id: 'proj-a', name: 'Alpha', cwd: '/srv/a', agents: [{ key: 'proj-a:explicit', role: 'explicit', name: '交互' }] }],
          },
          {
            id: 'ws-b',
            name: 'Beta',
            cwd: '/srv/b',
            projects: [{ id: 'proj-b', name: 'Beta', cwd: '/srv/b', agents: [{ key: 'proj-b:explicit', role: 'explicit', name: '交互' }] }],
          },
        ],
      }),
    },
  });
  callWasm(ex, { cmd: 'dispatch_action', action: { act: 'select_project', project_id: 'proj-a' } });
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'agent_sessions:proj-a:explicit',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        agentKey: 'proj-a:explicit',
        sessions: [{ sessionId: 'main', title: 'Alpha 主会话', isMain: true, hasLiveTask: false, acceptsExternalIngress: true, lastMessagePreview: 'ok', updatedAt: '2026-12-30T03:00:00Z', archived: false }],
      }),
    },
  });
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'agent_sessions:proj-b:explicit',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        agentKey: 'proj-b:explicit',
        sessions: [{ sessionId: 'main', title: 'Beta 主会话', isMain: true, hasLiveTask: false, acceptsExternalIngress: true, lastMessagePreview: 'ok', updatedAt: '2026-12-30T03:00:00Z', archived: false }],
      }),
    },
  });

  // Initial snapshot v50: proj-a has running w-old, proj-b has running w-b.
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'state_snapshot',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        tasksVersion: 50,
        projection: {
          tasksVersion: 50,
          global: { liveCount: 2, waitingCount: 0, activeProjectCount: 2 },
          projects: {
            'proj-a': { liveCount: 1, waitingCount: 0, isBusy: true, reasoningTasks: [{ agentKey: 'proj-a:implicit', taskId: 'w-old', title: 'Old', subagentRole: 'worker' }] },
            'proj-b': { liveCount: 1, waitingCount: 0, isBusy: true, reasoningTasks: [{ agentKey: 'proj-b:implicit', taskId: 'w-b', title: 'Beta Lead', subagentRole: 'worker' }] },
          },
          agents: {},
        },
        activeTasks: [
          { taskId: 'w-old', title: 'Old', projectId: 'proj-a', agentKey: 'proj-a:implicit', sessionId: 'main', subagentRole: 'worker', status: 'running', runtimeStatus: 'busy', ownerEpoch: 1 },
          { taskId: 'w-b', title: 'Beta Lead', projectId: 'proj-b', agentKey: 'proj-b:implicit', sessionId: 'main', subagentRole: 'worker', status: 'running', runtimeStatus: 'busy', ownerEpoch: 1 },
        ],
      }),
    },
  });

  // Newer projectionless runtime_status v55: w-old succeeded, w-tm running under proj-a:tech_master, w-b paused to waiting/idle.
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'runtime_status',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        tasksVersion: 55,
        tasksHasMore: true,
        tasks: [
          { taskId: 'w-old', title: 'Old', projectId: 'proj-a', agentKey: 'proj-a:implicit', sessionId: 'main', subagentRole: 'worker', status: 'succeeded', runtimeStatus: 'offline', ownerEpoch: 2 },
          { taskId: 'w-exp', title: 'Root Exp', projectId: 'proj-a', agentKey: 'proj-a:explicit', sessionId: 'main', status: 'running', runtimeStatus: 'busy', ownerEpoch: 1 },
          { taskId: 'w-tm', title: 'Shared TM Worker', projectId: 'proj-a', agentKey: 'proj-a:tech_master', parentTaskId: 'w-exp', sessionId: 'main', subagentRole: 'worker', status: 'running', runtimeStatus: 'busy', ownerEpoch: 1 },
          { taskId: 'w-b', title: 'Beta Lead', projectId: 'proj-b', agentKey: 'proj-b:implicit', sessionId: 'main', subagentRole: 'worker', status: 'waiting', runtimeStatus: 'idle', ownerEpoch: 2 },
        ],
      }),
    },
  });

  const c1 = callWasm(ex, { cmd: 'render_surface', surface: 'c1' }).payload.html;
  const c2 = callWasm(ex, { cmd: 'render_surface', surface: 'c2' }).payload.html;
  assert.match(c1, /2 Workers/, `topbar must show exactly 2 Workers (w-exp + w-tm), not ghost w-old or waiting w-b`);
  const projABlk = c2.split('<div class="proj-node ').find((b) => b.includes('data-select-project="proj-a"')) || '';
  const projBBlk = c2.split('<div class="proj-node ').find((b) => b.includes('data-select-project="proj-b"')) || '';
  assert.match(projABlk, /2 workers/, `proj-a shared session must include w-tm: ${projABlk}`);
  assert.doesNotMatch(projABlk, /后台 \+1/, `proj-a must NOT show phantom 后台 +1: ${projABlk}`);
  assert.match(projBBlk, /后台待命 1/, `proj-b must show 后台待命 1 when delegated task is waiting: ${projBBlk}`);
  assert.doesNotMatch(projBBlk, /等待 \d|dot wait/, `left sidebar must hide yellow 等待 badges and wait dot: ${projBBlk}`);
  assert.doesNotMatch(projBBlk, /已完成|dot unread/, `proj-b must NOT show 已完成 when delegated task is waiting: ${projBBlk}`);
});

test('WASM UI right pane mirrors left sidebar waiting state with section header, amber dot, status pill, tab dot, and Board count', async () => {
  const { instance } = await WebAssembly.instantiate(fs.readFileSync(WASM_PATH), {});
  const ex = instance.exports;
  assert.equal(callWasm(ex, { cmd: 'boot', viewport_width_px: 1440, live_sync: true }).ok, true);

  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'workspaces',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        workspaces: [{
          id: 'ws-news',
          name: 'News',
          cwd: '/srv/news',
          projects: [{ id: 'proj-news', name: '每日科技早晚报', cwd: '/srv/news', agents: [{ key: 'proj-news:explicit', role: 'explicit', name: '交互' }] }],
        }],
      }),
    },
  });
  callWasm(ex, { cmd: 'dispatch_action', action: { act: 'select_project', project_id: 'proj-news' } });
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'state_snapshot',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        tasksVersion: 90,
        projection: {
          tasksVersion: 90,
          global: { liveCount: 0, waitingCount: 2, activeProjectCount: 0 },
          projects: { 'proj-news': { liveCount: 0, waitingCount: 2, isBusy: false, reasoningTasks: [] } },
          agents: {},
        },
        activeTasks: [
          { taskId: 'w-timer', title: '恢复 Ego 后台采集', projectId: 'proj-news', agentKey: 'proj-news:implicit', sessionId: 'main', status: 'waiting', runtimeStatus: 'idle', waitingOnTimer: true, semanticStage: '等待定时唤醒', planSteps: [{ id: 's1', title: 'tick', status: 'in_progress' }], ownerEpoch: 1 },
          { taskId: 'w-exp', title: '核查早报补交', projectId: 'proj-news', agentKey: 'proj-news:explicit', sessionId: 'main', status: 'waiting', runtimeStatus: 'idle', planSteps: [{ id: 's1', title: 'check', status: 'skipped' }], ownerEpoch: 1 },
        ],
      }),
    },
  });

  const c2 = callWasm(ex, { cmd: 'render_surface', surface: 'c2' }).payload.html;
  const c3 = callWasm(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  assert.match(c2, /定时 1/, `left sidebar must show 定时 1`);
  assert.match(c2, /后台待命 1/, `left sidebar must show 后台待命 1`);
  assert.doesNotMatch(c2, /等待 \d|dot wait/, `left sidebar must hide yellow 等待 badges and wait dot: ${c2}`);
  assert.match(c3, /v2-live-section-head/, `right pane must render section header`);
  assert.match(c3, /后台待命（1）· 定时（1）/, `right pane section header must separate 后台待命（1）· 定时（1）`);
  assert.match(c3, /data-live-tile-task="w-timer"/, `waiting timer task must default to capsule`);
  assert.match(c3, /data-live-tile-task="w-exp"/, `waiting explicit standby task must default to capsule`);
  assert.match(c3, /v2-live-breathe-dot is-wait/, `waiting capsules must use amber is-wait dot`);
  assert.match(c3, /等待定时唤醒/, `waiting capsule must show semantic stage`);
  const interTab = (c3.split('data-session-subview="interactive"')[1] || '').split('</button>')[0];
  assert.match(interTab, /dot wait/, `interactive tab dot must be wait when only waiting tasks exist: ${interTab}`);
  assert.doesNotMatch(interTab, /dot live/, `interactive tab dot must NOT be hardcoded live: ${interTab}`);
  const boardTab = (c3.split('data-session-subview="board"')[1] || '').split('</button>')[0];
  assert.match(boardTab, /session-view-count">2</, `Board tab count must show 2 active online tasks: ${boardTab}`);
});

test('WASM UI resets tasksVersion/projection on refresh_live_state, avoids phantom 运行中 after hydration, and recovers from offline pill', async () => {
  const { instance } = await WebAssembly.instantiate(fs.readFileSync(WASM_PATH), {});
  const ex = instance.exports;
  assert.equal(callWasm(ex, { cmd: 'boot', viewport_width_px: 1440, live_sync: true }).ok, true);

  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'workspaces',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        workspaces: [{
          id: 'ws-r',
          name: 'Restart',
          cwd: '/srv/r',
          projects: [
            { id: 'proj-r', name: 'humanagent', cwd: '/srv/r', agents: [{ key: 'proj-r:explicit', role: 'explicit', name: '交互' }] },
            { id: 'proj-idle', name: '每日科技早晚报', cwd: '/srv/news', agents: [{ key: 'proj-idle:explicit', role: 'explicit', name: '交互' }] },
          ],
        }],
      }),
    },
  });
  callWasm(ex, { cmd: 'dispatch_action', action: { act: 'select_project', project_id: 'proj-r' } });
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'agent_sessions:proj-idle:explicit',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        agentKey: 'proj-idle:explicit',
        sessions: [{ sessionId: 'main', title: '早报主会话', isMain: true, hasLiveTask: true, acceptsExternalIngress: true, lastMessagePreview: 'done', updatedAt: '2026-12-30T13:10:00Z', archived: false }],
      }),
    },
  });
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'state_snapshot',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        ok: true,
        tasksVersion: 5000,
        projection: {
          tasksVersion: 5000,
          global: { liveCount: 0, waitingCount: 2, activeProjectCount: 0 },
          projects: {
            'proj-r': { liveCount: 0, waitingCount: 1, isBusy: false, reasoningTasks: [] },
            'proj-idle': { liveCount: 0, waitingCount: 1, isBusy: false, reasoningTasks: [] },
          },
          agents: {},
        },
        activeTasks: [
          { taskId: 'w-r', title: 'Worker R', projectId: 'proj-r', agentKey: 'proj-r:implicit', subagentRole: 'worker', sessionId: 'main', status: 'waiting', runtimeStatus: 'idle', ownerEpoch: 1 },
          { taskId: 'w-idle', title: 'Review Item', projectId: 'proj-idle', agentKey: 'proj-idle:implicit', sessionId: 'main', status: 'ready_for_review', runtimeStatus: 'idle', ownerEpoch: 1 },
        ],
      }),
    },
  });

  // Daemon restart resets tasksVersion 5000 -> 10.
  callWasm(ex, { cmd: 'dispatch_action', action: { act: 'refresh_live_state' } });
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'state_snapshot',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        ok: true,
        tasksVersion: 10,
        projection: {
          tasksVersion: 10,
          global: { liveCount: 1, waitingCount: 1, activeProjectCount: 1 },
          projects: {
            'proj-r': {
              liveCount: 1,
              waitingCount: 0,
              isBusy: true,
              reasoningTasks: [{ agentKey: 'proj-r:implicit', taskId: 'w-r', title: 'Worker R', subagentRole: 'worker' }],
            },
            'proj-idle': { liveCount: 0, waitingCount: 1, isBusy: false, reasoningTasks: [] },
          },
          agents: {},
        },
        activeTasks: [
          { taskId: 'w-r', title: 'Worker R', projectId: 'proj-r', agentKey: 'proj-r:implicit', subagentRole: 'worker', sessionId: 'main', status: 'running', runtimeStatus: 'busy', semanticStage: '运行中', ownerEpoch: 2 },
          { taskId: 'w-idle', title: 'Review Item', projectId: 'proj-idle', agentKey: 'proj-idle:implicit', sessionId: 'main', status: 'ready_for_review', runtimeStatus: 'idle', ownerEpoch: 1 },
        ],
      }),
    },
  });

  const c1 = callWasm(ex, { cmd: 'render_surface', surface: 'c1' }).payload.html;
  const c2 = callWasm(ex, { cmd: 'render_surface', surface: 'c2' }).payload.html;
  const c3 = callWasm(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  assert.match(c1, /1 Workers/, `top bar must show 1 Workers after restart refresh: ${c1}`);
  assert.doesNotMatch(c1, /待执行/, `top bar must NOT fall back to 待执行: ${c1}`);
  const projRBlk = c2.split('<div class="proj-node ').find((b) => b.includes('data-select-project="proj-r"')) || '';
  const projIdleBlk = c2.split('<div class="proj-node ').find((b) => b.includes('data-select-project="proj-idle"')) || '';
  assert.match(projRBlk, /1 worker/, `left sidebar must show 1 worker for proj-r: ${projRBlk}`);
  assert.doesNotMatch(projIdleBlk, /运行中|等待 \d|dot wait/, `hydrated idle project with stale hasLiveTask must NOT show phantom 运行中: ${projIdleBlk}`);
  assert.match(c3, /v2-live-tile v2-live-capsule-row is-live/, `running worker must render green is-live capsule: ${c3}`);
  assert.doesNotMatch(c3, /v2-live-inline-status is-wait">运行中</, `must NOT render orange 运行中 badge: ${c3}`);

  const indexHtml = fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'v2', 'index.html'), 'utf8');
  assert.match(indexHtml, /function markDirectTransportOnline\(\)/, 'index.html must define markDirectTransportOnline() to clear stuck offline pill on reconnect');
});
