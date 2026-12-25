import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const WASM_PATH = path.join(ROOT, 'docs', 'ui', 'v2', 'ha_ui.wasm');
const CSS_PATH = path.join(ROOT, 'docs', 'ui', 'v2', 'styles.css');
const TRANSIENT_ERR = 'error sending request for url (http://127.0.0.1:4444/v1/responses)';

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

async function renderTaskJournal(status, journal) {
  const wasmBytes = fs.readFileSync(WASM_PATH);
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
          id: 'ws-fi',
          name: 'FIClash',
          cwd: '/srv/FIClash',
          projects: [{
            id: 'proj-fi',
            name: 'FIClash',
            cwd: '/srv/FIClash',
            agents: [
              { key: 'proj-fi:explicit', role: 'explicit', name: '交互' },
              { key: 'proj-fi:implicit', role: 'implicit', name: '后台编排' },
            ],
          }],
        }],
      }),
    },
  });
  callWasm(ex, { cmd: 'dispatch_action', action: { act: 'select_project', project_id: 'proj-fi' } });
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'runtime_status',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        tasks: [{
          taskId: 'task-c0693522',
          projectId: 'proj-fi',
          agentKey: 'proj-fi:implicit',
          currentOwner: 'proj-fi:implicit',
          title: '降级鸿蒙Flutter至3.44.9并构建HAP',
          status,
          stage: status,
          createdAt: '2026-12-24T12:00:00Z',
          updatedAt: '2026-12-24T12:39:25Z',
        }],
      }),
    },
  });
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'task_detail:task-c0693522',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        task: {
          taskId: 'task-c0693522',
          projectId: 'proj-fi',
          agentKey: 'proj-fi:implicit',
          currentOwner: 'proj-fi:implicit',
          title: '降级鸿蒙Flutter至3.44.9并构建HAP',
          status,
          stage: status,
          createdAt: '2026-12-24T12:00:00Z',
          updatedAt: '2026-12-24T12:39:25Z',
        },
        journal,
      }),
    },
  });
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'toggle_fold', fold_key: 'task_dock:task-c0693522' },
    include_shell_html: true,
  });
  const out = callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'toggle_fold', fold_key: 'live_stream:task-c0693522' },
    include_shell_html: true,
  });
  return out.payload.shellHtml;
}

test('shipped V2 WASM displays transient retry error in red while retrying and clears it after recovery', async () => {
  const css = fs.readFileSync(CSS_PATH, 'utf8');
  assert.ok(
    css.includes('.v2-live-stream-title.is-error') && css.includes('var(--status-danger)'),
    'styles.css must color .v2-live-stream-title.is-error with var(--status-danger)',
  );

  const retryingHtml = await renderTaskJournal('running', [
    { kind: 'task.retry', ts: '2026-12-24T12:28:13Z', data: { attempt: 1, delayMs: 1700, error: TRANSIENT_ERR } },
  ]);
  assert.ok(retryingHtml.includes('class="v2-live-stream-head is-error"'), 'active retry must render is-error head');
  assert.ok(retryingHtml.includes('class="v2-live-stream-title is-error"'), 'active retry must render is-error title');
  assert.ok(retryingHtml.includes(TRANSIENT_ERR), 'active retry must display the transient error text');

  const recoveredHtml = await renderTaskJournal('ready_for_review', [
    { kind: 'task.retry', ts: '2026-12-24T12:28:13Z', data: { attempt: 1, delayMs: 1700, error: TRANSIENT_ERR } },
    { kind: 'model.reasoning', ts: '2026-12-24T12:38:36Z', data: { text: '继续核实构建产物与签名状态' } },
    { kind: 'tool.call', ts: '2026-12-24T12:39:25Z', data: { name: 'shell_exec', arguments: { command: 'ls -la build/ohos' } } },
    { kind: 'tool.result', ts: '2026-12-24T12:39:25Z', data: { ok: true, output: 'app-signed.hap' } },
    { kind: 'checkpoint', ts: '2026-12-24T12:39:25Z', data: { summary: '阶段2完成并提交' } },
    { kind: 'task.handoff', ts: '2026-12-24T12:39:25Z', data: { outcome: 'ready_for_review' } },
  ]);
  assert.ok(!recoveredHtml.includes(TRANSIENT_ERR), 'recovered task must clear transient retry error');
  assert.ok(!recoveredHtml.includes('v2-live-stream-head is-error'), 'recovered task must clear is-error head');
  assert.ok(!recoveredHtml.includes('v2-live-stream-title is-error'), 'recovered task must clear is-error title');
});
