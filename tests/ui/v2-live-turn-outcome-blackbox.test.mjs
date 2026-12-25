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

async function bootProject(ex) {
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
}

test('finished task always renders a visible completion marker with task title and summary even when chat content is empty', async () => {
  const { instance } = await WebAssembly.instantiate(fs.readFileSync(WASM_PATH), {});
  const ex = instance.exports;
  await bootProject(ex);
  const out = callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'chat:proj-fi:explicit',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        messages: [
          { seq: 1, kind: 'chat.message', data: { role: 'user', content: '修复构建并补齐回归' } },
          {
            seq: 2,
            kind: 'chat.message',
            data: {
              role: 'assistant',
              content: '',
              taskId: 'task-done',
              isTaskConclusion: true,
              taskOutcome: 'succeeded',
              taskTitle: '修复构建并补齐回归',
              conclusionSummary: '已修复 **HAP 构建**，补齐 3 项回归测试。',
            },
          },
          {
            seq: 3,
            kind: 'chat.message',
            data: {
              role: 'assistant',
              content: '',
              taskId: 'task-stop',
              isTaskConclusion: true,
              taskOutcome: 'stopped',
              taskTitle: '临时排查任务',
            },
          },
        ],
        hasMoreBefore: false,
      }),
    },
    include_shell_html: true,
  });
  const html = out.payload.shellHtml;
  assert.ok(html.includes('msg-task-conclusion is-succeeded'), 'empty-content succeeded conclusion still renders a task conclusion card');
  assert.ok(html.includes('✓ 任务已完成 · 正式结案'), 'succeeded task carries explicit completion stamp');
  assert.ok(html.includes('task-conclusion-task">修复构建并补齐回归</div>'), 'conclusion shows what task finished');
  assert.ok(html.includes('<strong>HAP 构建</strong>'), 'conclusion summary is markdown-rendered');
  assert.ok(html.includes('已修复'), 'completion summary is visible even when assistant content is empty');
  assert.ok(html.includes('msg-task-conclusion is-stopped'), 'empty-content stopped task still renders its outcome');
  assert.ok(html.includes('■ 任务已停止 · 已结束'), 'stopped task carries explicit stopped marker');
  assert.ok(html.includes('任务「临时排查任务」已结束。'), 'empty summary falls back to task title completion line');
});

test('live turn streams accumulated thinking and prose as markdown without rerendering on tool-only steps, then hands off to stable turn', async () => {
  const { instance } = await WebAssembly.instantiate(fs.readFileSync(WASM_PATH), {});
  const ex = instance.exports;
  await bootProject(ex);
  const task = {
    taskId: 't-stream',
    projectId: 'proj-fi',
    agentKey: 'proj-fi:explicit',
    currentOwner: 'proj-fi:explicit',
    title: '收口构建验证',
    status: 'running',
    stage: 'executing',
    createdAt: '2026-12-24T12:00:00Z',
    updatedAt: '2026-12-24T12:01:00Z',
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
  const ingestJournal = (journal) => {
    const r = callWasm(ex, {
      cmd: 'dispatch_action',
      action: {
        act: 'ingest_http_response',
        tag: 'live_journal:t-stream',
        status_code: 200,
        content_type: 'application/json',
        body: JSON.stringify({ task, journal }),
      },
      include_shell_html: true,
    });
    return r.payload.shellHtml;
  };
  const first = ingestJournal([
    { kind: 'model.reasoning', ts: '2026-12-24T12:00:01Z', data: { text: '先看 **构建日志**' } },
  ]);
  assert.ok(first.includes('v2-live-inline-turn'), 'live turn renders inline in the conversation feed');
  assert.ok(first.includes('<strong>构建日志</strong>'), 'thinking markdown is parsed while live');
  assert.ok(!first.includes('v2-live-stream-body'), 'tool trace block is not expanded in the default chat');

  const second = ingestJournal([
    { kind: 'model.reasoning', ts: '2026-12-24T12:00:01Z', data: { text: '先看 **构建日志**' } },
    { kind: 'model.text', ts: '2026-12-24T12:00:02Z', data: { text: '正在执行 `cargo test`。' } },
    { kind: 'model.text', ts: '2026-12-24T12:00:03Z', data: { text: '回归通过，准备汇报。' } },
  ]);
  assert.ok(second.includes('<code class="code-inline">cargo test</code>'), 'live prose markdown is parsed as it arrives');
  assert.ok(second.includes('回归通过，准备汇报。'), 'accumulated live text stays visible');
  assert.ok(second.includes('<strong>构建日志</strong>'), 'thinking stays visible alongside prose');

  const toolOnly = ingestJournal([
    { kind: 'model.reasoning', ts: '2026-12-24T12:00:01Z', data: { text: '先看 **构建日志**' } },
    { kind: 'model.text', ts: '2026-12-24T12:00:02Z', data: { text: '正在执行 `cargo test`。' } },
    { kind: 'model.text', ts: '2026-12-24T12:00:03Z', data: { text: '回归通过，准备汇报。' } },
    { kind: 'tool.call', ts: '2026-12-24T12:00:04Z', data: { name: 'shell_exec', arguments: { command: 'cargo test' } } },
  ]);
  assert.equal(second, toolOnly, 'tool-only journal activity does not refresh the default live conversation DOM');

  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'runtime_status',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({ tasks: [{ ...task, status: 'succeeded', stage: 'closed' }] }),
    },
  });
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'chat:proj-fi:explicit',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        messages: [
          { seq: 1, kind: 'chat.message', data: { role: 'user', content: '收口构建验证' } },
          {
            seq: 2,
            kind: 'chat.message',
            data: {
              role: 'assistant',
              content: '构建验证完成，回归全部通过。',
              taskId: 't-stream',
              isTaskConclusion: true,
              taskOutcome: 'succeeded',
              taskTitle: '收口构建验证',
            },
          },
        ],
        hasMoreBefore: false,
      }),
    },
  });
  const done = callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'refresh_live_state' },
    include_shell_html: true,
  }).payload.shellHtml;
  assert.ok(!done.includes('v2-live-inline-turn'), 'finished live turn disappears from the conversation feed');
  assert.ok(done.includes('构建验证完成，回归全部通过。'), 'stable assistant output renders after the live turn ends');
  assert.ok(done.includes('msg-task-conclusion is-succeeded'), 'stable completion marker renders after handoff');
});
