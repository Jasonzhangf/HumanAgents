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

test('shipped V2 WASM sidebar presents canonical 交互 / 后台编排 / Worker role taxonomy without raw implicit', async () => {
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
          id: 'ws-route',
          name: 'routecodex',
          cwd: '/root/routecodex',
          projects: [{
            id: 'proj-route',
            name: 'routecodex',
            cwd: '/root/routecodex',
            agents: [
              { key: 'proj-route:explicit', role: 'explicit', name: '交互 Agent' },
              { key: 'proj-route:implicit', role: 'implicit', name: '后台编排' },
            ],
          }],
        }],
      }),
    },
  });
  const ingestOut = callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'runtime_status',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        tasks: [
          {
            taskId: 'task-orch-peek',
            projectId: 'proj-route',
            agentKey: 'proj-route:implicit',
            currentOwner: 'proj-route:implicit',
            title: '独立只读复核：V3 构建审计',
            status: 'running',
            stage: 'in_progress',
            progressNote: '独立只读复核：V3 构建审计',
            createdAt: '2026-12-24T08:00:00Z',
            updatedAt: '2026-12-24T08:05:00Z',
          },
          {
            taskId: 'task-orch-parent',
            projectId: 'proj-route',
            agentKey: 'proj-route:implicit',
            title: '后台编排主任务',
            status: 'running',
            stage: 'in_progress',
            createdAt: '2026-12-24T07:00:00Z',
            updatedAt: '2026-12-24T08:04:00Z',
          },
          {
            taskId: 'task-worker-child',
            parentTaskId: 'task-orch-parent',
            projectId: 'proj-route',
            agentKey: 'proj-route:implicit',
            subagentRole: 'worker',
            title: 'Worker 子任务执行',
            status: 'running',
            stage: 'in_progress',
            createdAt: '2026-12-24T07:30:00Z',
            updatedAt: '2026-12-24T08:03:00Z',
          },
        ],
      }),
    },
    include_shell_html: true,
  });
  const html = ingestOut.payload.shellHtml;
  assert.ok(!html.includes('ws-peek-name">implicit<'), 'sidebar peek must not show raw `implicit`');
  assert.ok(html.includes('ws-peek-name">后台编排<'), 'sidebar peek must show canonical `后台编排`');
  assert.ok(
    html.includes('<span class="role-label-text">交互</span>')
      && html.includes('<span class="role-label-text">后台编排</span>'),
    'role headers must use canonical `交互` / `后台编排`',
  );
  assert.ok(
    html.includes('role-kind-interactive') && html.includes('role-kind-orchestrator'),
    'role headers must carry taxonomy color classes for clear hierarchy',
  );
  assert.ok(html.includes('role-task-tree'), 'role task trees must be marked for hierarchy-specific styling');
  assert.ok(
    html.includes('class="proj-folder-icon"') && html.includes('data-icon="act_folder"'),
    'workspace project header must use a folder icon like a file-tree parent',
  );
  assert.ok(!html.includes('>交互 Agent<'), 'role headers must not mix `交互 Agent` into the canonical taxonomy');
  assert.ok(html.includes('>Worker<'), 'worker subtask must retain canonical `Worker` role tag');
});
