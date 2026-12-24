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

test('shipped V2 WASM uses Codex 24x24 hollow SVG icons across topbar, sidebar, roles, and stream cards', async () => {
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
  const out = callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'runtime_status',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        tasks: [
          {
            taskId: 't-imp',
            projectId: 'proj-ha',
            agentKey: 'proj-ha:implicit',
            title: '图标表重构',
            status: 'running',
            stage: 'in_progress',
            createdAt: '2026-12-24T08:00:00Z',
            updatedAt: '2026-12-24T08:05:00Z',
          },
          {
            taskId: 't-wrk',
            parentTaskId: 't-imp',
            projectId: 'proj-ha',
            agentKey: 'proj-ha:implicit',
            subagentRole: 'worker',
            title: 'SVG 替换',
            status: 'running',
            stage: 'in_progress',
            createdAt: '2026-12-24T08:01:00Z',
            updatedAt: '2026-12-24T08:05:00Z',
          },
        ],
      }),
    },
    include_shell_html: true,
  });
  const html = out.payload.shellHtml;
  assert.ok(html.includes('viewBox="0 0 24 24"'), 'must emit 24x24 Codex hollow SVG icons');
  assert.ok(html.includes('stroke="currentColor"'), 'must use currentColor stroke');
  assert.ok(!html.includes('viewBox="0 0 20 20"'), 'must not leave legacy 20x20 icons in shell');
  assert.ok(html.includes('data-icon="act_theme"') && !html.includes('◐ 主题'), 'theme toggle must be icon-only');
  assert.ok(html.includes('data-icon="sys_gear"') && !html.includes('⚙ 系统设置'), 'settings button must be icon-only');
  assert.ok(html.includes('data-icon="agent_ceo"') && html.includes('data-icon="agent_explicit"') && html.includes('data-icon="agent_implicit"'), 'role rows must emit distinct Codex role icons');
  assert.ok(html.includes('data-icon="p_inbox"') && html.includes('data-icon="p_overview"') && html.includes('data-icon="p_stats"') && html.includes('data-icon="p_nodes"'), 'global nav rows must emit Codex icons');
});
