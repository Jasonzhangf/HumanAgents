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

test('WASM UI renders compact bottom tiles for stabilized tasks, hides them during foreground output, expands on click, and restores on reply', async () => {
  const { instance } = await WebAssembly.instantiate(fs.readFileSync(WASM_PATH), {});
  const ex = instance.exports;
  assert.equal(callWasm(ex, { cmd: 'boot', viewport_width_px: 1280, live_sync: true }).ok, true);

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
          id: 'ws-rc',
          name: 'routecodex',
          cwd: '/srv/routecodex',
          projects: [{
            id: 'proj-rc',
            name: 'routecodex',
            cwd: '/srv/routecodex',
            agents: [
              { key: 'proj-rc:explicit', role: 'explicit', name: '交互' },
              { key: 'proj-rc:implicit', role: 'implicit', name: '后台编排' },
            ],
          }],
        }],
      }),
    },
  });
  callWasm(ex, { cmd: 'dispatch_action', action: { act: 'select_project', project_id: 'proj-rc' } });
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'chat:proj-rc:explicit',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        messages: [
          { seq: 1, kind: 'chat.message', data: { role: 'user', content: '执行审计' } },
          { seq: 2, kind: 'chat.message', data: { role: 'assistant', content: '已交给后台编排。' } },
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
        tasks: [
          {
            taskId: 'task-bg-leader',
            projectId: 'proj-rc',
            agentKey: 'proj-rc:implicit',
            currentOwner: 'proj-rc:implicit',
            sessionId: 'main',
            title: '推进路径切换',
            status: 'running',
            stage: 'executing',
            createdAt: '2026-12-28T06:00:00Z',
            updatedAt: '2026-12-28T08:00:00Z',
            planSteps: [
              { id: 's1', title: '步骤1', status: 'done' },
              { id: 's2', title: '步骤2', status: 'in_progress' },
            ],
          },
        ],
      }),
    },
  });

  const steady = callWasm(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  assert.ok(steady.includes('data-live-tile-dock="bottom"'), 'bottom tile dock must render in steady state');
  assert.ok(steady.includes('data-live-tile-task="task-bg-leader"'), 'background leader must render as compact tile');
  assert.ok(!steady.includes('v2-live-plan-list'), 'collapsed tile must hide full plan checklist');

  callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'toggle_fold', fold_key: 'live_tile:task-bg-leader' },
  });
  const expanded = callWasm(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  assert.ok(expanded.includes('data-live-turn-task="task-bg-leader"'), 'clicking tile expands full card');
  assert.ok(expanded.includes('v2-live-plan-list'), 'expanded card shows plan list');
  assert.ok(expanded.includes('v2-live-inline-collapse'), 'expanded card provides collapse button');

  callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'toggle_fold', fold_key: 'live_tile:task-bg-leader' },
  });
  const collapsedAgain = callWasm(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  assert.ok(collapsedAgain.includes('data-live-tile-task="task-bg-leader"'), 'second click collapses back to tile');

  callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'submit_prompt', text: '项目跟Swift有什么关系？', mode: 'steer' },
  });
  const duringOutput = callWasm(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  assert.ok(duringOutput.includes('项目跟Swift有什么关系？'), 'new prompt renders');
  assert.ok(!duringOutput.includes('data-live-tile-task="task-bg-leader"'), 'background tile hides during foreground output');
  assert.ok(!duringOutput.includes('执行工具'), 'optimistic session.send tool fold suppressed');

  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'chat:proj-rc:explicit',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        messages: [
          { seq: 1, kind: 'chat.message', data: { role: 'user', content: '执行审计' } },
          { seq: 2, kind: 'chat.message', data: { role: 'assistant', content: '已交给后台编排。' } },
          { seq: 3, kind: 'chat.message', data: { role: 'user', content: '项目跟Swift有什么关系？' } },
          { seq: 4, kind: 'chat.message', data: { role: 'assistant', content: '通过 Swift 桥接层连接 macOS。' } },
        ],
        hasMoreBefore: false,
      }),
    },
  });
  const afterReply = callWasm(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  assert.ok(afterReply.includes('通过 Swift 桥接层连接 macOS。'), 'reply renders');
  assert.ok(afterReply.includes('data-live-tile-task="task-bg-leader"'), 'background tile returns after reply settles');

  const css = fs.readFileSync(CSS_PATH, 'utf8');
  const tileRuleStart = css.indexOf('.v2-live-tile-dock');
  assert.ok(tileRuleStart >= 0, 'styles.css must define .v2-live-tile-dock');
  const tileCssSlice = css.slice(tileRuleStart, tileRuleStart + 1200);
  assert.ok(tileCssSlice.includes('.v2-live-tile'), 'styles.css must define .v2-live-tile');
  assert.ok(!tileCssSlice.includes('box-shadow'), 'tile CSS must stay strictly flat (no box-shadow)');
  assert.ok(!tileCssSlice.includes('linear-gradient'), 'tile CSS must stay strictly flat (no linear-gradient)');
});
