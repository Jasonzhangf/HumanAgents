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

test('V2 live zone shows one animated semantic command line and expands into V1-style nested live-turn details', async () => {
  const { instance } = await WebAssembly.instantiate(fs.readFileSync(WASM_PATH), {});
  const ex = instance.exports;
  assert.equal(callWasm(ex, { cmd: 'boot', viewport_width_px: 390, live_sync: true }).ok, true);
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'workspaces',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        globalProjects: [{ id: 'global', name: '全局总控', agents: [{ key: 'global:ceo', role: 'ceo', name: 'CEO' }] }],
        workspaces: [],
      }),
    },
  });
  const task = {
    taskId: 't-live',
    projectId: 'global',
    agentKey: 'global:ceo',
    title: '批量 Bug 修复收口',
    status: 'running',
    stage: 'in_progress',
    createdAt: '2026-12-24T07:00:00Z',
    updatedAt: '2026-12-24T08:05:00Z',
  };
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'runtime_status',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({ tasks: [task] }),
    },
  });
  const detail = {
    task: { ...task, semanticStage: '执行中', createdAt: '2026-12-24T07:58:00Z' },
    journal: [
      {
        kind: 'tool.call',
        ts: '2026-12-24T08:00:00Z',
        data: {
          name: 'exec_command',
          arguments: {
            command: 'cd /repo && gh pr checks 919 --watch --interval 30',
            shellTool: { displayCommand: 'gh pr checks 919 --watch --interval 30' },
          },
        },
      },
      { kind: 'tool.result', ts: '2026-12-24T08:00:05Z', data: { ok: true, output: 'checks passed' } },
      { kind: 'model.reasoning', ts: '2026-12-24T08:00:10Z', data: { text: 'CI 已通过，准备合并 PR #919' } },
      {
        kind: 'tool.call',
        ts: '2026-12-24T08:00:12Z',
        data: { name: 'exec_command', arguments: { command: 'git push origin fix/bug0043' } },
      },
    ],
  };
  const closed = callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'live_journal:t-live',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify(detail),
    },
    include_shell_html: true,
  });
  const closedHtml = closed.payload.shellHtml;
  assert.ok(closedHtml.includes('class="v2-live-stream"'), 'live zone must render a concise live stream block');
  assert.ok(closedHtml.includes('class="v2-task-dock"'), 'active executors render as a top icon dock');
  assert.ok(closedHtml.includes('v2-task-dock-icon is-live'), 'running executor icons animate');
  assert.ok(!closedHtml.includes('v2-task-dock-label'), 'top dock stays executor-icon only without per-task text rows');
  const feedStart = closedHtml.indexOf('class="chat-feed"');
  const liveZoneStart = closedHtml.indexOf('id="active-tasks"');
  assert.ok(feedStart >= 0 && liveZoneStart > feedStart, 'session chat feed stays separate from live zone');
  assert.ok(!closedHtml.slice(feedStart, liveZoneStart).includes('v2-task-mini-card'), 'task cards do not mix into the conversation feed');
  assert.ok(closedHtml.includes('v2-live-stream-title is-shimmer'), 'executing command line must shimmer dynamically');
  assert.ok(closedHtml.includes('v2-live-step-svg is-spinning'), 'running state must show a spinning icon');
  assert.ok(closedHtml.includes('执行命令 · git push origin fix/bug0043'), 'headline must show the live command semantics');
  assert.ok(closedHtml.includes('v2-live-stream-body'), 'active live turn opens progressive details by default');
  assert.ok(closedHtml.includes('v2-live-stream-steps'), 'live turn lists journal steps');
  assert.ok(closedHtml.includes('v2-live-step-detail'), 'tool steps expose nested command/output details');
  assert.ok(closedHtml.includes('执行命令 · gh pr checks 919'), 'live steps show the actual command');
  assert.ok(closedHtml.includes('checks passed'), 'live step detail includes tool output');
  assert.ok(closedHtml.includes('CI 已通过，准备合并 PR #919'), 'model reasoning is preserved in live turn steps');
  assert.ok(!/v2-live-stream-head[^>]*aria-expanded="false"/.test(closedHtml), 'live headline reflects open state');

  const collapsed = callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'toggle_fold', fold_key: 'live_stream:t-live' },
    include_shell_html: true,
  });
  const collapsedHtml = collapsed.payload.shellHtml;
  assert.ok(!collapsedHtml.includes('v2-live-stream-body'), 'clicking the line collapses live details');

  const css = fs.readFileSync(CSS_PATH, 'utf8');
  assert.ok(css.includes('@keyframes ha-live-spin'), 'spinner animation must ship in generated CSS');
  assert.ok(css.includes('@keyframes v2-white-sheen'), 'shimmer animation must ship in generated CSS');
  assert.ok(css.includes('v2-live-stream-title.is-shimmer'), 'live command line shimmer style must ship');
});
