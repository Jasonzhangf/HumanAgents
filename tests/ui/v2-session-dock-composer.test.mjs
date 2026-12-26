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

test('V2 session dock gives executor icons full-size animation, popover details, inline live, compact composer and folded changed files', async () => {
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
        workspaces: [{
          id: 'ws-1',
          name: '核心底座',
          cwd: '/repo',
          projects: [{
            id: 'proj-alpha',
            name: 'HumanAgent',
            cwd: '/repo',
            agents: [{ key: 'proj-alpha:explicit', role: 'explicit', name: '交互 Agent' }],
          }],
        }],
      }),
    },
  });
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'select_project', project_id: 'proj-alpha' },
  });

  const task = {
    taskId: 't-dock',
    projectId: 'proj-alpha',
    agentKey: 'proj-alpha:explicit',
    title: '验证顶部执行者图标与底部 live 渲染',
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
  const changedFiles = Array.from({ length: 25 }, (_, i) => `crates/ha-ui/src/file_${i}.rs`);
  const detail = {
    task: { ...task, semanticStage: '执行中', changedFiles },
    journal: [
      {
        kind: 'tool.call',
        ts: '2026-12-24T08:00:00Z',
        data: { name: 'exec_command', arguments: { command: 'git status --short' } },
      },
      { kind: 'model.reasoning', ts: '2026-12-24T08:00:10Z', data: { text: '检查变更文件数量' } },
    ],
  };
  const base = callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'live_journal:t-dock',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify(detail),
    },
    include_shell_html: true,
  });
  const html = base.payload.shellHtml;

  // Default session keeps only interactive pane, with orchestration/workers behind a second layer.
  assert.ok(html.includes('class="session-view-tabs"'), 'session view tabs render');
  assert.ok(html.includes('data-session-subview="interactive"'), 'interactive pane tab renders');
  assert.ok(html.includes('data-session-subview="orchestrator"'), 'orchestrator tab renders');
  assert.ok(html.includes('data-session-subview="workers"'), 'workers tab renders');
  assert.ok(!html.includes('v2-task-dock'), 'old top executor dock is gone');

  // Top navigation exposes Session/Board inside the V3 scope menu; composer is one compact row.
  const scopeOpen = callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'toggle_scope_menu' },
    include_shell_html: true,
  }).payload.shellHtml;
  assert.ok(scopeOpen.includes('id="ha-scope-menu"'), 'scope menu opens from topbar');
  assert.ok(scopeOpen.includes('data-goto-panel="session"'), 'scope menu exposes Session');
  assert.ok(scopeOpen.includes('data-goto-panel="board"'), 'scope menu exposes Board');
  // Close scope menu so subsequent checks observe default closed shell state.
  callWasm(ex, { cmd: 'dispatch_action', action: { act: 'toggle_scope_menu' } });
  for (const old of ['Overview', 'Graph', 'Design', 'Bugs', 'History', 'Memory']) {
    assert.ok(!html.includes(`>${old}<`), `old top nav label ${old} is removed`);
  }
  assert.ok(html.includes('class="composer-context-ring"'), 'composer has a proportional context ring');
  assert.ok(html.includes('class="composer-context-ring-svg"'), 'context ring ships an SVG arc');
  assert.ok(html.includes('class="composer-context-ring-num"'), 'context ring shows only a number in the center');
  assert.ok(html.includes('composer-provider-picker-btn'), 'composer shows current model picker');
  assert.ok(!html.includes('Ctx '), 'no verbose Ctx text pill');
  assert.ok(!html.includes('项目覆盖') && !html.includes('全局路由'), 'no routing/override copy in composer');
  assert.ok(html.includes('composer-more-btn'), 'settings toggle is labeled');
  assert.ok(html.includes('设置'), 'settings label is text, not an icon-only button');
  assert.ok(!html.includes('composer-advanced'), 'advanced options stay hidden by default');
  const more = callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'toggle_fold', fold_key: 'composer_more' },
    include_shell_html: true,
  }).payload.shellHtml;
  assert.ok(more.includes('class="composer-advanced"'), 'settings expands an advanced panel');

  // Changed files: default 10, expand to all 25.
  const drilled = callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'drill_task', task_id: 't-dock' },
    include_shell_html: true,
  }).payload.shellHtml;
  assert.equal((drilled.match(/>已修改</g) || []).length, 10, 'changed files default to 10 rows');
  assert.ok(drilled.includes('class="v2-changed-files-toggle"'), 'overflow exposes an expand toggle');
  assert.ok(drilled.includes('展开全部 · 25 个'), 'toggle shows total changed file count');
  const expanded = callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'toggle_fold', fold_key: 'changed_files:t-dock' },
    include_shell_html: true,
  }).payload.shellHtml;
  assert.equal((expanded.match(/>已修改</g) || []).length, 25, 'expanding shows all changed files');
  assert.ok(expanded.includes('收起变更文件 · 25 个'), 'toggle switches to collapse label');

  // Shipped CSS contracts.
  const css = fs.readFileSync(CSS_PATH, 'utf8');
  assert.ok(css.includes('.tool-tab .tool-tab-label{display:inline}'), 'nav labels are never hidden on narrow widths');
  assert.ok(css.includes('.session-view-tab'), 'session second-layer tabs ship styles');
  assert.ok(css.includes('.composer-provider-picker-btn') && css.includes('text-overflow:ellipsis'), 'long model names truncate');
  assert.ok(css.includes('.ha-space-index .proj-busy-badge.ws-alert-badge') && css.includes('var(--status-danger)'), 'project alert badge is danger red');
});