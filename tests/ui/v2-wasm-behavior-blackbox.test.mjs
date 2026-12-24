import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const WASM_PATH = path.join(ROOT, 'docs', 'ui', 'v2', 'ha_ui.wasm');
const FORBIDDEN_BLUE_HEX_RE = /#(3b82f6|60a5fa|2563eb|1d4ed8|1e3a8a|1e40af|0f172a|1e293b|334155|0284c7|0ea5e9|6366f1|4f46e5)\b/i;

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

async function bootShippedWasm(viewportWidthPx = 1440) {
  const wasmBytes = fs.readFileSync(WASM_PATH);
  assert.equal(wasmBytes.subarray(0, 4).toString('latin1'), '\u0000asm');
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
  const ex = instance.exports;
  const boot = callWasm(ex, {
    cmd: 'boot',
    viewport_width_px: viewportWidthPx,
    live_sync: true,
  });
  assert.equal(boot.ok, true);
  return { ex, boot };
}

test('shipped V2 WASM synthesizes inline HITL decision cards, suppresses false red internal escalation alerts, and emits approval HTTP effects', async () => {
  const { ex } = await bootShippedWasm(1440);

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
          id: 'ws-1',
          name: '核心底座',
          cwd: '/Volumes/extension/code/humanagent',
          projects: [{
            id: 'proj-alpha',
            name: 'HumanAgent',
            cwd: '/Volumes/extension/code/humanagent',
            agents: [
              { key: 'proj-alpha:explicit', role: 'explicit', name: '交互 Agent' },
              { key: 'proj-alpha:reviewer', role: 'reviewer', name: '独立 Reviewer' },
            ],
          }],
        }],
      }),
    },
  });
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'select_project', project_id: 'proj-alpha' },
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
            taskId: 'task-hitl-ask',
            projectId: 'proj-alpha',
            agentKey: 'proj-alpha:explicit',
            title: '确认持久化恢复输出格式',
            status: 'waiting',
            stage: 'in_progress',
            waitingQuestion: '请确认输出格式，详见 `docs/architecture/terminology-and-prompt-architecture.md`',
            pendingAsk: {
              question: '请确认输出格式，详见 `docs/architecture/terminology-and-prompt-architecture.md`',
              multiSelect: false,
              askedBy: 'proj-alpha:explicit',
              options: ['JSON 归档格式', 'Markdown 报告格式'],
            },
          },
          {
            taskId: 'task-internal-relay',
            projectId: 'proj-alpha',
            agentKey: 'proj-alpha:reviewer',
            subagentRole: 'reviewer',
            title: '内部审查请示',
            status: 'waiting',
            stage: 'in_progress',
            pendingApproval: {
              approvalId: 'ap-internal',
              kind: 'feedback',
              reason: '向交互 Agent 核对上下文',
              requestedBy: 'proj-alpha:reviewer',
              originInitiator: 'proj-alpha:explicit',
              currentApprover: 'proj-alpha:explicit',
              escalationChain: ['proj-alpha:explicit'],
              requiresHuman: false,
              createdAt: '2026-12-24T00:00:00Z',
            },
          },
        ],
      }),
    },
  });

  const c3 = callWasm(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  assert.ok(c3.includes('id="ha-inline-scene-approvals"'), 'active HITL waiting task must render inline decision container');
  assert.ok(c3.includes('data-inline-approval-task="task-hitl-ask"'), 'inline decision card must bind to task-hitl-ask');
  assert.ok(c3.includes('JSON 归档格式') && c3.includes('Markdown 报告格式'), 'inline decision card must render structured options');
  assert.ok(c3.includes('docs/architecture/terminology-and-prompt-architecture.md'), 'inline decision card must extract clickable document preview chip');
  assert.ok(!c3.includes('异常 · 未处理'), 'internal non-human escalation must never show false red human alert');
  assert.equal(FORBIDDEN_BLUE_HEX_RE.test(c3), false);

  const approveOut = callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'backend_op',
      resource: 'task',
      target_id: 'task-hitl-ask',
      op: 'approve',
      arg1: 'JSON 归档格式',
      arg2: '',
      arg3: '',
    },
  });
  const approveEffect = (approveOut.payload.httpEffects || []).find((e) =>
    e.request.url.includes('/api/op/task/task-hitl-ask'),
  );
  assert.ok(approveEffect, 'approving inline card must emit POST /api/op/task/task-hitl-ask');
  const approveBody = JSON.parse(approveEffect.request.bodyJson);
  assert.equal(approveBody.op, 'approve');
  assert.equal(approveBody.decision, 'approve');
});

test('shipped V2 WASM renders GFM tables, monochrome Mermaid SVG, local media URLs, center-stage views, and staged OTA restart notice', async () => {
  const { ex, boot } = await bootShippedWasm(1440);
  assert.equal(boot.payload.projection.rightDrawerDocked, false);

  const md = [
    '## 持久化实证矩阵',
    '',
    '> 只验收公开入口真实副作用。',
    '',
    '| 模块 | 状态 |',
    '| --- | --- |',
    '| WAL Replay | **已验证** |',
    '| Cold Pack | *透明读回* |',
    '',
    '![证据截图](/Volumes/extension/tmp/humanagent/proof 01.png)',
    '',
    '[架构文档](/Volumes/extension/docs/runtime.md)',
    '',
    '```mermaid',
    'flowchart LR',
    '  A[SIGKILL Crash] --> B[WAL Replay]',
    '  B --> C[HITL Resume]',
    '```',
  ].join('\n');

  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'chat:global:ceo',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        sessionId: 'main',
        messages: [
          { seq: 1, ts: '2026-12-24T00:01:00Z', data: { role: 'user', content: '展示实证结果' } },
          { seq: 2, ts: '2026-12-24T00:01:02Z', data: { role: 'assistant', content: md, isTaskConclusion: true, taskOutcome: 'succeeded' } },
        ],
      }),
    },
  });

  const c3 = callWasm(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  assert.ok(c3.includes('<table class="hairline-table">') && c3.includes('WAL Replay'));
  assert.ok(c3.includes('<blockquote') && c3.includes('只验收公开入口真实副作用'));
  assert.ok(c3.includes('/api/query/fs/raw?path=/Volumes/extension/tmp/humanagent/proof%2001.png'));
  assert.ok(c3.includes('data-inline-md-toggle="/Volumes/extension/docs/runtime.md"'));
  assert.ok(c3.includes('ha-mermaid-svg') && c3.includes('SIGKILL Crash') && c3.includes('HITL Resume'));
  assert.ok(c3.includes('任务已完成 · 正式结案'));
  assert.equal(FORBIDDEN_BLUE_HEX_RE.test(c3), false);

  for (const tab of ['overview', 'graph', 'bugs', 'session']) {
    const res = callWasm(ex, {
      cmd: 'dispatch_action',
      include_shell_html: true,
      action: { act: 'open_panel', panel_tab: tab },
    });
    assert.equal(res.ok, true, `open_panel(${tab}) failed`);
    assert.equal(res.payload.projection.rightDrawerDocked, false, `${tab} must render in center stage without opening right drawer`);
  }

  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'ota_status',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        currentVersion: '0.1.43',
        pendingUpdateReady: true,
        pendingRelease: { version: '0.1.44-staged', releaseId: 'rel-0144' },
      }),
    },
  });
  const otaRendered = callWasm(ex, {
    cmd: 'dispatch_action',
    include_shell_html: true,
    action: { act: 'open_panel', panel_tab: 'session' },
  });
  assert.ok(
    otaRendered.payload.shellHtml.includes('id="ha-ota-restart-btn"') &&
      otaRendered.payload.shellHtml.includes('0.1.44-staged'),
    'staged OTA release must surface non-disruptive restart button in top bar',
  );
});
