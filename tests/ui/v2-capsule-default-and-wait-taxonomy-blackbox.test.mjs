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

test('WASM UI defaults background/handed-off/standby/ticket tasks under interactive agent to capsules and separates human todo, background standby, and scheduled timers', async () => {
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
        globalProjects: [{ id: 'global', name: '全局总控', agents: [{ key: 'global:ceo', role: 'ceo', name: 'CEO' }] }],
        workspaces: [{
          id: 'ws-news',
          name: 'everyday-news',
          cwd: '/srv/everyday-news',
          projects: [{
            id: 'proj-news',
            name: '每日科技早晚报',
            cwd: '/srv/everyday-news',
            agents: [
              { key: 'proj-news:explicit', role: 'explicit', name: '交互' },
              { key: 'proj-news:implicit', role: 'implicit', name: '后台编排' },
            ],
          }],
        }],
      }),
    },
  });
  callWasm(ex, { cmd: 'dispatch_action', action: { act: 'select_project', project_id: 'proj-news' } });
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'chat:proj-news:explicit',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        messages: [
          { seq: 1, kind: 'chat.message', data: { role: 'user', content: '看早晚报任务' } },
          { seq: 2, kind: 'chat.message', data: { role: 'assistant', content: '后台已接手。' } },
        ],
        hasMoreBefore: false,
      }),
    },
  });

  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'runtime_status',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        pendingTimers: [
          { timerId: 'tmr-0800', projectId: 'proj-news', agentKey: 'proj-news:explicit' },
          { timerId: 'tmr-2000', projectId: 'proj-news', agentKey: 'proj-news:explicit' },
        ],
        tasks: [
          {
            taskId: 't-imp-blocked',
            projectId: 'proj-news',
            agentKey: 'proj-news:implicit',
            currentOwner: 'proj-news:implicit',
            sessionId: 'main',
            title: '后台协同让出任务',
            status: 'blocked',
            stage: 'blocked_escalated',
            error: 'Yield to worker',
            createdAt: '2026-12-30T08:00:00Z',
            updatedAt: '2026-12-30T08:05:00Z',
          },
          {
            taskId: 't-exp-standby',
            projectId: 'proj-news',
            agentKey: 'proj-news:explicit',
            currentOwner: 'proj-news:explicit',
            creatorId: 'user',
            sessionId: 'main',
            title: '核查 08:00 早报待命',
            status: 'waiting',
            runtimeStatus: 'idle',
            createdAt: '2026-12-30T08:00:00Z',
            updatedAt: '2026-12-30T08:06:00Z',
          },
          {
            taskId: 't-exp-handed',
            projectId: 'proj-news',
            agentKey: 'proj-news:explicit',
            currentOwner: 'proj-news:implicit',
            creatorId: 'user',
            sessionId: 'main',
            title: '已转交后台运行',
            status: 'running',
            stage: 'executing',
            createdAt: '2026-12-30T08:00:00Z',
            updatedAt: '2026-12-30T08:07:00Z',
          },
        ],
      }),
    },
  });

  const c3 = callWasm(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  for (const tid of ['t-imp-blocked', 't-exp-standby', 't-exp-handed']) {
    assert.ok(c3.includes(`data-live-tile-task="${tid}"`), `${tid} must render as compact capsule by default`);
    assert.ok(!c3.includes(`data-live-turn-task="${tid}"`), `${tid} must NOT auto-expand into inline card`);
  }

  const c2 = callWasm(ex, { cmd: 'render_surface', surface: 'c2' }).payload.html;
  assert.ok(c2.includes('定时 2'), `sidebar must render explicit 定时 2 badge: ${c2}`);
  assert.ok(c2.includes('后台待命'), `sidebar must render 后台待命 instead of conflated 等待 N: ${c2}`);
  assert.ok(!c2.includes('等待 2'), `sidebar must not render conflated 等待 2: ${c2}`);
});
