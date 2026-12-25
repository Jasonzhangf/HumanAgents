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

test('V2 default chat streams live prose and thinking inline while tool trace details stay folded in the executor popover', async () => {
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
      { kind: 'model.reasoning', ts: '2026-12-24T08:00:10Z', data: { text: 'CI 已通过，**准备合并** PR #919' } },
      { kind: 'model.text', ts: '2026-12-24T08:00:11Z', data: { text: '当前进展：`gh pr checks` 通过，继续收口。' } },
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
  assert.ok(closedHtml.includes('class="v2-task-dock"'), 'active executors render as a top icon dock');
  assert.ok(closedHtml.includes('v2-task-dock-icon is-live'), 'running executor icons animate');
  assert.ok(!closedHtml.includes('v2-task-dock-label'), 'top dock stays executor-icon only without per-task text rows');
  const feedStart = closedHtml.indexOf('class="chat-feed"');
  const liveZoneStart = closedHtml.indexOf('id="active-tasks"');
  assert.ok(feedStart >= 0 && liveZoneStart > feedStart, 'session chat feed stays separate from live zone');
  const feedHtml = closedHtml.slice(feedStart, liveZoneStart);
  assert.ok(!feedHtml.includes('v2-task-mini-card'), 'task cards do not mix into the conversation feed');
  assert.ok(feedHtml.includes('v2-live-inline-turn'), 'live turn text renders directly inside the conversation feed');
  assert.ok(feedHtml.includes('v2-live-thinking-body md-prose'), 'thinking renders as markdown in the live turn');
  assert.ok(feedHtml.includes('<strong>准备合并</strong>'), 'thinking markdown is parsed, not shown as raw text');
  assert.ok(feedHtml.includes('v2-live-inline-prose'), 'live prose renders in the main conversation body');
  assert.ok(feedHtml.includes('<code class="code-inline">gh pr checks</code>'), 'live prose markdown is parsed');
  assert.ok(!feedHtml.includes('v2-live-step-list'), 'tool steps stay out of the default live conversation body');
  assert.ok(!closedHtml.includes('class="v2-live-stream"'), 'collapsed live stream block is not rendered in the default chat feed');

  const dockOpen = callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'toggle_fold', fold_key: 'task_dock:t-live' },
    include_shell_html: true,
  });
  const dockHtml = dockOpen.payload.shellHtml;
  assert.ok(dockHtml.includes('class="v2-live-stream"'), 'executor popover exposes the detailed live stream block');
  assert.ok(!dockHtml.includes('v2-live-stream-body'), 'live stream detail stays collapsed by default');

  const expanded = callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'toggle_fold', fold_key: 'live_stream:t-live' },
    include_shell_html: true,
  });
  const expandedHtml = expanded.payload.shellHtml;
  assert.ok(expandedHtml.includes('v2-live-stream-title is-shimmer'), 'executing command line must shimmer dynamically');
  assert.ok(expandedHtml.includes('v2-live-step-svg is-spinning'), 'running state must show a spinning icon');
  assert.ok(expandedHtml.includes('执行命令 · git push origin fix/bug0043'), 'headline must show the live command semantics');
  assert.ok(expandedHtml.includes('v2-live-stream-body'), 'explicitly expanded live turn shows details');
  assert.ok(expandedHtml.includes('v2-live-stream-steps'), 'live turn lists journal steps');
  assert.ok(expandedHtml.includes('v2-live-step-detail'), 'tool steps expose nested command/output details');
  assert.ok(expandedHtml.includes('执行命令 · gh pr checks 919'), 'live steps show the actual command');
  assert.ok(expandedHtml.includes('checks passed'), 'live step detail includes tool output');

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
