import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const WASM_PATH = path.join(ROOT, 'docs', 'ui', 'v2', 'ha_ui.wasm');
const CSS_PATH = path.join(ROOT, 'docs', 'ui', 'v2', 'styles.css');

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

test('WASM UI Board panel shows worker latest note, filterable Swarm Notes panel, and flat CSS', async () => {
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
          id: 'ws-bn',
          name: 'notesproj',
          cwd: '/srv/notesproj',
          projects: [{
            id: 'proj-bn',
            name: 'notesproj',
            cwd: '/srv/notesproj',
            agents: [
              { key: 'proj-bn:explicit', role: 'explicit', name: '交互' },
              { key: 'proj-bn:implicit', role: 'implicit', name: '后台编排' },
            ],
          }],
        }],
      }),
    },
  });
  callWasm(ex, { cmd: 'dispatch_action', action: { act: 'select_project', project_id: 'proj-bn' } });
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'runtime_status',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        tasks: [{
          taskId: 'task-bb-w1',
          projectId: 'proj-bn',
          agentKey: 'proj-bn:implicit',
          currentOwner: 'proj-bn:implicit',
          subagentRole: 'worker',
          title: '黑盒笔记任务',
          status: 'running',
          stage: 'executing',
          createdAt: '2026-12-30T02:00:00Z',
          updatedAt: '2026-12-30T02:10:00Z',
        }],
      }),
    },
  });

  const openRes = callWasm(ex, { cmd: 'dispatch_action', action: { act: 'open_panel', panel_tab: 'board' } });
  assert.ok(JSON.stringify(openRes.payload.httpEffects).includes('api/projects/proj-bn/swarm-board'), 'opening board must fetch swarm-board');

  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'swarm_board:proj-bn',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        ok: true,
        rootTaskId: 'task-root',
        headSeq: 2,
        totalMessages: 2,
        messages: [
          { seq: 1, ts: '2026-12-30T02:05:00Z', fromTaskId: 'task-bb-w1', fromName: '黑盒笔记任务', fromRole: 'worker', kind: 'progress', text: '进度：已完成调研' },
          { seq: 2, ts: '2026-12-30T02:09:00Z', fromTaskId: 'task-bb-w1', fromName: '黑盒笔记任务', fromRole: 'worker', kind: 'note', text: '教训：优先复用单一写入日志' },
        ],
        latestNotesByTask: {
          'task-bb-w1': { seq: 2, ts: '2026-12-30T02:09:00Z', kind: 'note', text: '教训：优先复用单一写入日志', fromName: '黑盒笔记任务', fromRole: 'worker' },
        },
        roster: [],
      }),
    },
  });

  const layer1Html = callWasm(ex, { cmd: 'render_surface', surface: 'c6' }).payload.html;
  assert.ok(layer1Html.includes('ha-board-card-note'), 'Layer 1 root row must show .ha-board-card-note');
  assert.ok(layer1Html.includes('教训：优先复用单一写入日志'), 'Layer 1 root row must render latest note body');

  callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'board_ui_control', op: 'open_root', value: 'task-bb-w1' },
  });
  const html = callWasm(ex, { cmd: 'render_surface', surface: 'c6' }).payload.html;
  assert.ok(html.includes('data-board-notes="panel"'), 'Layer 2 must render top Team Comm Board');
  assert.ok(html.includes('data-ha-dag="1"'), 'Layer 2 must render shared DAG canvas');
  assert.ok(html.includes('ha-member-card') && html.includes('ha-telemetry-strip') && html.includes('ha-card-notes'), 'Layer 2 must render standalone telemetry member cards with embedded notes');
  assert.ok(html.includes('教训：优先复用单一写入日志'), 'Layer 2 must render note body');

  const css = fs.readFileSync(CSS_PATH, 'utf8');
  const start = css.indexOf('.ha-board-notes-panel');
  assert.ok(start >= 0, 'styles.css must define .ha-board-notes-panel');
  const slice = css.slice(start, start + 2400);
  assert.ok(!slice.includes('box-shadow'), 'board notes CSS must stay flat (no box-shadow)');
  assert.ok(!slice.includes('linear-gradient'), 'board notes CSS must stay flat (no linear-gradient)');
});
