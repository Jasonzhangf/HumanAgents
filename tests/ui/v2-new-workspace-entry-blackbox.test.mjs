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

test('shipped V2 WASM exposes labeled New Workspace button, top-placed form, and exits drill on open_panel', async () => {
  const wasmBytes = fs.readFileSync(WASM_PATH);
  assert.equal(wasmBytes.subarray(0, 4).toString('latin1'), '\u0000asm');
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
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
          id: 'ws-ha',
          name: 'humanagent',
          cwd: '/Volumes/extension/code/humanagent',
          projects: [{
            id: 'proj-ha',
            name: 'humanagent',
            cwd: '/Volumes/extension/code/humanagent',
            agents: [
              { key: 'proj-ha:explicit', role: 'explicit', name: '交互 Agent' },
              { key: 'proj-ha:implicit', role: 'implicit', name: '后台编排' },
            ],
          }],
        }],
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
        tasks: [{
          taskId: 't-drill-ws',
          projectId: 'proj-ha',
          agentKey: 'proj-ha:implicit',
          title: '运行中任务',
          status: 'running',
          stage: 'in_progress',
          createdAt: '2026-12-25T08:00:00Z',
          updatedAt: '2026-12-25T08:05:00Z',
        }],
      }),
    },
  });

  callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'drill_task', task_id: 't-drill-ws' },
    include_shell_html: true,
  });

  const out = callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'open_panel', panel_tab: 'workspaces' },
    include_shell_html: true,
  });
  const html = out.payload.shellHtml;

  assert.ok(html.includes('class="sb-new-ws-btn" data-goto-panel="workspaces"'), 'Sessions sidebar must include .sb-new-ws-btn button');
  assert.ok(html.includes('data-icon="act_plus"') && html.includes('>New Workspace</span>'), 'New Workspace button must include act_plus icon and New Workspace text');
  assert.ok(html.includes('data-center-stage-tab="workspaces"'), 'open_panel(workspaces) must exit drill and render workspaces panel');

  assert.ok(html.includes('ws-dir-list'), 'workspaces panel must render interactive directory picker');
  assert.ok(html.includes('id="input-ws-cwd"'), 'workspaces panel must keep cwd input synced with picker');
  assert.ok(!html.includes('已注册工作空间管理'), 'workspaces panel must not render redundant existing workspace CRUD list');
});
