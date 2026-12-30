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
            lastExecutionAt: '2026-12-28T07:59:10Z',
            liveStats: {
              model: 'omlx.DeepSeek-V4.1-Flash',
              lastRequestInputTokens: 100000,
              lastRequestOutputTokens: 2000,
              lastRequestCachedInputTokens: 95000,
              lastExecutionAt: '2026-12-28T07:59:10Z',
            },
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
  assert.ok(steady.includes('data-live-tile-task="task-bg-leader"'), 'background leader must render as compact capsule');
  assert.ok(steady.includes('v2-live-capsule-main'), 'Tier 1 must wrap pill/activity/role in .v2-live-capsule-main');
  assert.ok(steady.includes('v2-live-capsule-pill'), 'Tier 1 must render capsule pill');
  assert.ok(steady.includes('v2-live-capsule-fill'), 'Tier 1 must render capsule progress fill');
  assert.ok(steady.includes('v2-live-capsule-activity'), 'Tier 1 must render capsule live activity');
  assert.ok(steady.includes('v2-live-capsule-telemetry'), 'Tier 1 must render always-visible telemetry row below capsule');
  assert.ok(steady.includes('data-live-activity-at="2026-12-28T07:59:10Z"'), 'telemetry row must show last execution timestamp');
  assert.ok(steady.includes('缓存命中'), 'telemetry row must show cache hit rate');
  assert.ok(steady.includes('单次请求 102.0K tok'), 'telemetry row must show latest single request size');
  assert.ok(steady.includes('模型 omlx.DeepSeek-V4.1-Flash'), 'telemetry row must show model name');
  assert.ok(steady.includes('50%'), 'Tier 1 must show exact 50% progress (1*100/2)');
  assert.ok(!steady.includes('v2-live-plan-list'), 'collapsed capsule must hide full plan checklist');

  callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'toggle_fold', fold_key: 'live_tile:task-bg-leader' },
  });
  const expanded = callWasm(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  assert.ok(expanded.includes('data-live-turn-task="task-bg-leader"'), 'Tier 2 click expands full card');
  assert.ok(expanded.includes('v2-live-plan-list'), 'Tier 2 card shows plan list');
  assert.ok(expanded.includes('v2-live-inline-collapse'), 'Tier 2 card provides collapse button');
  assert.ok(!expanded.includes('v2-live-stream-steps'), 'Tier 2 keeps detailed step breakdown collapsed');

  callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'toggle_fold', fold_key: 'live_stream:task-bg-leader' },
  });
  const tier3 = callWasm(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  assert.ok(tier3.includes('data-toggle-fold="live_stream:task-bg-leader" aria-expanded="true"'), 'Tier 3 click expands stream breakdown');

  callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'toggle_fold', fold_key: 'live_tile:task-bg-leader' },
  });
  const collapsedAgain = callWasm(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  assert.ok(collapsedAgain.includes('data-live-tile-task="task-bg-leader"'), 'second click collapses back to Tier 1 capsule');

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
  const tileCssSlice = css.slice(tileRuleStart, tileRuleStart + 3600);
  assert.ok(tileCssSlice.includes('.v2-live-tile'), 'styles.css must define .v2-live-tile');
  assert.ok(tileCssSlice.includes('.v2-live-capsule-main'), 'styles.css must define .v2-live-capsule-main');
  assert.ok(tileCssSlice.includes('.v2-live-capsule-telemetry'), 'styles.css must define .v2-live-capsule-telemetry');
  assert.ok(tileCssSlice.includes('.v2-live-capsule-pill'), 'styles.css must define .v2-live-capsule-pill');
  assert.ok(tileCssSlice.includes('.v2-live-capsule-fill'), 'styles.css must define .v2-live-capsule-fill');
  assert.ok(tileCssSlice.includes('.v2-live-tile.is-memory .v2-live-capsule-pill'), 'styles.css must define .v2-live-tile.is-memory .v2-live-capsule-pill');
  assert.ok(tileCssSlice.includes('var(--status-warning)'), 'memory capsule CSS must use var(--status-warning)');
  assert.ok(tileCssSlice.includes('border-radius:999px'), 'capsule pills must use 999px radius');
  assert.ok(!tileCssSlice.includes('box-shadow'), 'capsule CSS must stay strictly flat (no box-shadow)');
  assert.ok(!tileCssSlice.includes('linear-gradient'), 'capsule CSS must stay strictly flat (no linear-gradient)');
  assert.ok(!tileCssSlice.includes('#3b82f6'), 'capsule CSS must not use banned blue tokens');
  assert.ok(!tileCssSlice.includes('.v2-live-tile:hover .v2-live-capsule-telemetry'), 'telemetry row must always be visible without hover');
});

test('WASM UI renders blocked handed-off global:memory task as orange capsule rather than expanded inline', async () => {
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
          id: 'ws-bb',
          name: 'blackbox',
          cwd: '/srv/blackbox',
          projects: [{
            id: 'proj-bb',
            name: 'blackbox',
            cwd: '/srv/blackbox',
            agents: [
              { key: 'proj-bb:explicit', role: 'explicit', name: '交互' },
              { key: 'proj-bb:implicit', role: 'implicit', name: '后台编排' },
            ],
          }],
        }],
      }),
    },
  });
  callWasm(ex, { cmd: 'dispatch_action', action: { act: 'select_project', project_id: 'proj-bb' } });
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'chat:proj-bb:explicit',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        messages: [
          { seq: 1, kind: 'chat.message', data: { role: 'user', content: '检查记忆任务' } },
          { seq: 2, kind: 'chat.message', data: { role: 'assistant', content: '正在核对。' } },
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
        tasks: [{
          taskId: 'task-bb-mem',
          projectId: 'proj-bb',
          agentKey: 'global:memory',
          currentOwner: 'proj-bb:explicit',
          creatorId: 'global:memory',
          title: '[用户情绪与纠偏即时复盘] 黑盒样本',
          status: 'blocked',
          stage: 'blocked_escalated',
          createdAt: '2026-12-30T01:00:00Z',
          updatedAt: '2026-12-30T01:05:00Z',
        }],
      }),
    },
  });

  const html = callWasm(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  assert.ok(!html.includes('data-live-turn-task="task-bb-mem"'), 'blocked memory task must NOT expand inline');
  assert.ok(html.includes('v2-live-capsule-row is-memory'), 'blocked memory task must render with .v2-live-capsule-row.is-memory');
  assert.ok(html.includes('data-live-tile-task="task-bb-mem"'), 'blocked memory task must render as clickable capsule tile');
  assert.ok(html.includes('v2-live-breathe-dot is-memory'), 'blocked memory task must render orange memory dot');
});

test('WASM UI ignores stale live_tile folds on hydration, collapses waiting interactive tasks to amber capsules, and expands on click', async () => {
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
        workspaces: [{
          id: 'ws-wait',
          name: 'wait',
          cwd: '/srv/wait',
          projects: [{
            id: 'proj-wait',
            name: 'wait',
            cwd: '/srv/wait',
            agents: [
              { key: 'proj-wait:explicit', role: 'explicit', name: '交互' },
              { key: 'proj-wait:implicit', role: 'implicit', name: '后台编排' },
            ],
          }],
        }],
      }),
    },
  });
  callWasm(ex, { cmd: 'dispatch_action', action: { act: 'select_project', project_id: 'proj-wait' } });
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'ui_state',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        ok: true,
        state: {
          activeProjectId: 'proj-wait',
          activeAgentKey: 'proj-wait:explicit',
          expandedFolds: ['live_tile:t-bg-wait'],
        },
      }),
    },
  });
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'state_snapshot',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        tasksVersion: 1,
        activeTasks: [
          {
            taskId: 't-exp-wait',
            projectId: 'proj-wait',
            agentKey: 'proj-wait:explicit',
            sessionId: 'main',
            title: '等待中的交互任务',
            status: 'waiting',
            runtimeStatus: 'idle',
            semanticStage: '等待后台编排',
            waitDetail: '等待后台编排：恢复采集',
            ownerEpoch: 1,
          },
          {
            taskId: 't-bg-wait',
            projectId: 'proj-wait',
            agentKey: 'proj-wait:implicit',
            sessionId: 'main',
            title: '等待中的后台任务',
            status: 'waiting',
            runtimeStatus: 'idle',
            waitingOnTimer: true,
            semanticStage: '等待定时唤醒',
            waitDetail: '定时唤醒：晚报备稿',
            ownerEpoch: 1,
          },
        ],
      }),
    },
  });

  const html = callWasm(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  assert.ok(html.includes('data-live-tile-task="t-exp-wait"'), 'waiting :explicit task must default to Tier 1 capsule');
  assert.ok(html.includes('data-live-tile-task="t-bg-wait"'), 'stale live_tile fold in ui_state must not force-expand capsule');
  assert.ok(html.includes('v2-live-tile v2-live-capsule-row is-wait'), 'waiting capsules must include is-wait class');
  assert.ok(html.includes('v2-live-capsule-pill'), 'waiting capsules must render .v2-live-capsule-pill');
  assert.ok(html.includes('后台待命（1）· 定时（1）'), 'waiting capsule-only view must separate 后台待命（1）· 定时（1） in section head');

  callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'toggle_fold', fold_key: 'live_tile:t-exp-wait' },
  });
  const expanded = callWasm(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  assert.ok(expanded.includes('data-live-turn-task="t-exp-wait"'), 'clicking waiting capsule expands Tier 2 card');
  assert.ok(expanded.includes('v2-live-wait-banner'), 'expanded Tier 2 waiting card shows wait banner');
  assert.ok(expanded.includes('收起 ▴'), 'expanded Tier 2 waiting card shows collapse button');

  const css = fs.readFileSync(CSS_PATH, 'utf8');
  assert.ok(css.includes('.v2-live-tile.is-wait .v2-live-capsule-pill'), 'styles.css must define .v2-live-tile.is-wait .v2-live-capsule-pill');
});
