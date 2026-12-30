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

test('shipped V2 WASM top entry is Session/Board, Board is reachable, and sidebar is Sessions-only', async () => {
  const { instance } = await WebAssembly.instantiate(fs.readFileSync(WASM_PATH), {});
  const ex = instance.exports;
  const boot = callWasm(ex, { cmd: 'boot', viewport_width_px: 1440, live_sync: true });
  assert.equal(boot.ok, true);
  const shell = boot.payload.shellHtml;
  assert.ok(shell.includes('id="btn-scope-trigger"'), 'V3 single-row topbar exposes scope menu trigger');
  assert.ok(!shell.includes('id="toolbar-row-2"'), 'legacy second toolbar row is removed');
  const scopeOpen = callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'toggle_scope_menu' },
    include_shell_html: true,
  });
  assert.equal(scopeOpen.ok, true);
  const scopeHtml = scopeOpen.payload.shellHtml;
  const scopeMenu = scopeHtml.split('id="ha-scope-menu"')[1]?.split('</div></div>')[0] || '';
  assert.ok(scopeMenu.includes('data-goto-panel="session"'), 'scope menu exposes Session');
  assert.ok(scopeMenu.includes('data-goto-panel="board"'), 'scope menu exposes Board');
  assert.ok(!scopeMenu.includes('Overview'), 'old tabs do not return to the scope menu');
  for (const old of ['>Overview<', '>Graph<', '>Design<', '>Bugs<', '>History<']) {
    assert.ok(!shell.includes(old), `old top tab ${old} stays removed`);
  }
  assert.ok(shell.includes('ha-sessions-sidebar') && !shell.includes('ws-peek-name'), 'sidebar is Sessions-only');

  const opened = callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'open_panel', panel_tab: 'board' },
    include_shell_html: true,
  });
  assert.equal(opened.ok, true);
  const board = opened.payload.shellHtml;
  assert.ok(board.includes('data-center-stage-tab="board"'), 'Board mounts directly in center stage');
  assert.ok(board.includes('ha-board-page') && board.includes('ha-board-stats'), 'Board renders full-width header and stats bar');
  assert.ok(board.includes('ha-board-lanes') || board.includes('ha-board-empty'), 'Board renders vertical lanes or empty notice with zero-count groups auto-hidden');
  assert.ok(!board.includes('class="ha-board-grid"'), 'legacy 5-column horizontal grid is replaced');
});

test('shipped V2 WASM session keeps interactive pane default and exposes workers behind second layer', async () => {
  const { instance } = await WebAssembly.instantiate(fs.readFileSync(WASM_PATH), {});
  const ex = instance.exports;
  callWasm(ex, { cmd: 'boot', viewport_width_px: 1440, live_sync: true });
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'workspaces',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        workspaces: [{
          id: 'ws-ha',
          name: 'humanagent',
          cwd: '/srv/humanagent',
          projects: [{
            id: 'humanagent',
            name: 'humanagent',
            cwd: '/srv/humanagent',
            agents: [
              { key: 'humanagent:explicit', role: 'explicit', name: '交互 Agent' },
              { key: 'humanagent:implicit', role: 'implicit', name: '后台编排' },
            ],
          }],
        }],
      }),
    },
  });
  callWasm(ex, { cmd: 'dispatch_action', action: { act: 'select_project', project_id: 'humanagent' } });
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'runtime_status',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        tasks: [{
          taskId: 'ia-task-1',
          projectId: 'humanagent',
          agentKey: 'humanagent:implicit',
          title: 'IA second layer worker',
          status: 'running',
          stage: 'in_progress',
        }],
      }),
    },
  });
  const base = callWasm(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  assert.ok(base.includes('class="session-pane is-active" data-session-pane="interactive"'), 'interactive pane is active by default');
  assert.ok(!base.includes('class="session-pane is-active" data-session-pane="workers"'), 'workers pane is not active by default');
  assert.ok(base.includes('data-session-subview="workers"'), 'workers tab is reachable');

  const workers = callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'set_session_subview', subview: 'workers' },
    include_shell_html: true,
  });
  assert.ok(workers.payload.shellHtml.includes('class="session-pane is-active" data-session-pane="workers"'), 'workers tab activates second layer');
  assert.ok(workers.payload.shellHtml.includes('session-stat-grid') && workers.payload.shellHtml.includes('session-overview-list'), 'workers overview shows stats and worker rows');
});

test('shipped V2 WASM DEBUG strip stays out of DOM until enabled', async () => {
  const { instance } = await WebAssembly.instantiate(fs.readFileSync(WASM_PATH), {});
  const ex = instance.exports;
  callWasm(ex, { cmd: 'boot', viewport_width_px: 1440, live_sync: true });
  const base = callWasm(ex, { cmd: 'render_surface', surface: 'c1' }).payload.html;
  assert.ok(base.includes('ha-topbar-single'), 'V3 single-row topbar renders');
  const noDebug = callWasm(ex, { cmd: 'dispatch_action', action: { act: 'set_debug_mode', on: false }, include_shell_html: true }).payload.shellHtml;
  assert.ok(!noDebug.includes('ha-debug-strip'), 'DEBUG strip stays out of DOM when disabled');

  const debug = callWasm(ex, { cmd: 'dispatch_action', action: { act: 'set_debug_mode', on: true }, include_shell_html: true }).payload.shellHtml;
  assert.ok(debug.includes('ha-debug-strip'), 'DEBUG strip renders when enabled');
});

test('shipped V2 WASM danger modal renders only for a real alert and dismisses cleanly', async () => {
  const { instance } = await WebAssembly.instantiate(fs.readFileSync(WASM_PATH), {});
  const ex = instance.exports;
  const boot = callWasm(ex, { cmd: 'boot', viewport_width_px: 1440, live_sync: true });
  assert.ok(!boot.payload.shellHtml.includes('ha-danger-modal'), 'no blank danger modal on normal boot');

  const raised = callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'raise_system_danger', message: '磁盘空间不足' },
    include_shell_html: true,
  });
  assert.ok(raised.payload.shellHtml.includes('ha-danger-modal'), 'danger alert renders when raised');
  assert.ok(raised.payload.shellHtml.includes('系统告警') && raised.payload.shellHtml.includes('磁盘空间不足'), 'danger alert shows title and message');

  const dismissed = callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'dismiss_danger' },
    include_shell_html: true,
  });
  assert.ok(!dismissed.payload.shellHtml.includes('ha-danger-modal'), 'danger alert clears after dismiss');
});

test('session stream region wraps subview tabs and panes so incremental shell updates refresh live counts and panes', async () => {
  const { instance } = await WebAssembly.instantiate(fs.readFileSync(WASM_PATH), {});
  const ex = instance.exports;
  callWasm(ex, { cmd: 'boot', viewport_width_px: 1440, live_sync: true });
  const sessionHtml = callWasm(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  const regionAt = sessionHtml.indexOf('id="ha-stream-region"');
  const toolbarAt = sessionHtml.indexOf('class="session-view-toolbar');
  const scrollAt = sessionHtml.indexOf('id="ha-stream-scroll"');
  assert.ok(regionAt >= 0, 'session stream region wrapper exists');
  assert.ok(toolbarAt > regionAt, 'subview toolbar lives inside stream region');
  assert.ok(scrollAt > toolbarAt, 'chat scroll container stays inside subview toolbar/panes');

  const shellSource = fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'v2', 'index.html'), 'utf8');
  assert.ok(
    shellSource.includes("curStage.querySelector('#ha-stream-region, #ha-stream-scroll')"),
    'mountShellHtml morphs the whole session stream region instead of only chat-feed scroll',
  );
});
