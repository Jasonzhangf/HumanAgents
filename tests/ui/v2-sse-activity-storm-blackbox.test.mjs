import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const WASM_PATH = path.join(ROOT, 'docs', 'ui', 'v2', 'ha_ui.wasm');
const INDEX_PATH = path.join(ROOT, 'docs', 'ui', 'v2', 'index.html');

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

test('WASM UI and index.html throttle background HTTP hydration and avoid SSE activity storms', async () => {
  const indexHtml = fs.readFileSync(INDEX_PATH, 'utf8');
  assert.match(
    indexHtml,
    /processWasmResponse\(res,\s*isBackgroundAction,\s*false\)/,
    'background HTTP responses must pass isBackgroundAction so followup GETs are debounced',
  );
  const snapDebounce = Number((indexHtml.match(/SSE_SNAPSHOT_DEBOUNCE_MS\s*=\s*(\d+)/) || [])[1] || 0);
  const journalDebounce = Number((indexHtml.match(/SSE_JOURNAL_DEBOUNCE_MS\s*=\s*(\d+)/) || [])[1] || 0);
  assert.ok(snapDebounce >= 1000, `SSE_SNAPSHOT_DEBOUNCE_MS must be >= 1000, got ${snapDebounce}`);
  assert.ok(journalDebounce >= 800, `SSE_JOURNAL_DEBOUNCE_MS must be >= 800, got ${journalDebounce}`);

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
            projects: [{ id: 'proj-a', name: 'proj-a', cwd: '/srv/a', agents: [{ key: 'proj-a:explicit', role: 'explicit', name: '交互' }] }],
          },
          {
            id: 'ws-b',
            name: 'proj-b',
            cwd: '/srv/b',
            projects: [{ id: 'proj-b', name: 'proj-b', cwd: '/srv/b', agents: [{ key: 'proj-b:explicit', role: 'explicit', name: '交互' }] }],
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
      tag: 'state_snapshot',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        tasksVersion: 100,
        activeTasks: [
          { taskId: 'task-active', title: 'Active', projectId: 'proj-a', agentKey: 'proj-a:explicit', sessionId: 'main', ownerEpoch: 2, status: 'running' },
          { taskId: 'task-other', title: 'Other', projectId: 'proj-b', agentKey: 'proj-b:explicit', sessionId: 'main', ownerEpoch: 2, status: 'running' },
        ],
      }),
    },
  });

  const otherEv = callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_sse_event',
      event_name: 'update',
      seq: 101,
      data_json: JSON.stringify({ seq: 101, kind: 'tool.completed', data: { taskId: 'task-other' } }),
    },
  });
  assert.deepEqual(otherEv.payload.httpEffects || [], [], 'other-project tool.completed must not emit HTTP GETs');

  const activeEv = callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_sse_event',
      event_name: 'update',
      seq: 102,
      data_json: JSON.stringify({ seq: 102, kind: 'tool.completed', data: { taskId: 'task-active' } }),
    },
  });
  const activeTags = (activeEv.payload.httpEffects || []).map((e) => e.tag);
  assert.deepEqual(activeTags, ['live_journal:task-active']);
});
