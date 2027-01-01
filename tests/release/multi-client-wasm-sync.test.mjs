import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { computeWasmUiBundleReport, syncBundleToDirectory } from '../../scripts/sync-client-wasm-ui.mjs';
import { loadTable, tokenKeys, validateTable, renderStyles, checkStyles, BASE_PATH, OUTPUT_PATH } from '../../scripts/generate-ui-semantic-css.mjs';

const ROOT = path.resolve(import.meta.dirname, '..', '..');

const FORBIDDEN_BLUE_HEX_RE = /#(3b82f6|60a5fa|2563eb|1d4ed8|1e3a8a|1e40af|0f172a|1e293b|334155|0284c7|0ea5e9)\b/i;

function walkSourceFiles(dir, exts, out = []) {
  if (!fs.existsSync(dir)) return out;
  for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
    if (ent.name === 'build' || ent.name === '.gradle' || ent.name === '.build' || ent.name === 'node_modules') {
      continue;
    }
    const full = path.join(dir, ent.name);
    if (ent.isDirectory()) {
      walkSourceFiles(full, exts, out);
    } else if (exts.some((ext) => ent.name.endsWith(ext))) {
      out.push(full);
    }
  }
  return out;
}

function callWasmJson(exportsObj, cmdObj) {
  const enc = new TextEncoder();
  const dec = new TextDecoder();
  const inputBytes = enc.encode(JSON.stringify(cmdObj));
  const ptr = exportsObj.ha_ui_alloc(inputBytes.length);
  try {
    const mem = new Uint8Array(exportsObj.memory.buffer, ptr, inputBytes.length);
    mem.set(inputBytes);
    const outLen = exportsObj.ha_ui_dispatch(ptr, inputBytes.length);
    const outPtr = exportsObj.ha_ui_output_ptr();
    const outSlice = new Uint8Array(exportsObj.memory.buffer, outPtr, outLen);
    return JSON.parse(dec.decode(outSlice));
  } finally {
    exportsObj.ha_ui_dealloc(ptr, inputBytes.length);
  }
}

test('UI semantic token table is the single color owner across docs/ui/v2 and crates/ha-ui', () => {
  const table = loadTable();
  validateTable(table);
  assert.equal(checkStyles(table), true, 'docs/ui/v2/styles.css must match generator output from ui-semantic-table.json');

  const expectedRole = ['bg', 'surface', 'surface-raised', 'edge', 'edge-strong', 'text', 'text-muted', 'accent', 'overlay', 'focus', 'status-success', 'status-warning', 'status-danger', 'status-info', 'status-waiting', 'status-neutral', 'status-done'];
  const expectedCode = ['code-keyword', 'code-string', 'code-comment', 'code-number', 'code-type', 'code-punctuation'];
  assert.deepEqual(table.roleTokens, expectedRole);
  assert.deepEqual(table.codeSyntaxTokens, expectedCode);
  assert.deepEqual(Object.keys(table.themes).sort(), ['dark', 'light']);
  for (const theme of ['dark', 'light']) {
    assert.deepEqual(Object.keys(table.themes[theme]).sort(), [...expectedRole, ...expectedCode].sort(), theme + ' must define exactly the role + code-syntax tokens');
  }
  assert.ok(Object.keys(table.stateColors).length >= 8, 'state -> color owner table must cover core states');
  for (const [state, token] of Object.entries(table.stateColors)) {
    assert.ok(expectedRole.includes(token), `state ${state} must map to a role token`);
  }

  const baseCss = fs.readFileSync(BASE_PATH, 'utf8');
  const rawColorRe = /#[0-9a-fA-F]{3,8}\b|rgba?\(/g;
  assert.equal((baseCss.match(rawColorRe) || []).length, 0, 'non-generated base CSS must have zero literal colors');
  const rustViolations = [];
  for (const file of walkSourceFiles(path.join(ROOT, 'crates', 'ha-ui', 'src'), ['.rs'])) {
    const text = fs.readFileSync(file, 'utf8');
    const m = text.match(rawColorRe);
    if (m) rustViolations.push(`${path.relative(ROOT, file)} -> ${m.slice(0, 3).join(',')}`);
  }
  assert.deepEqual(rustViolations, [], 'ha-ui Rust sources must not hardcode literal colors');
  const generated = fs.readFileSync(OUTPUT_PATH, 'utf8');
  const tokenBlock = generated.slice(0, generated.indexOf('/* @generated:ui-semantic-tokens:end */'));
  const outside = generated.replace(/\/\* @generated:ui-semantic-tokens[\s\S]*?\/\* @generated:ui-semantic-tokens:end \*\//, '');
  assert.equal((outside.match(rawColorRe) || []).length, 0, 'styles.css outside generated token block must have zero literal colors');
  assert.ok(tokenBlock.includes(':root,html[data-theme="dark"]'), 'dark theme tokens must be generated');
  assert.ok(tokenBlock.includes('html[data-theme="light"]'), 'light theme tokens must be generated');
  for (const [state, token] of Object.entries(table.stateColors)) {
    assert.ok(tokenBlock.includes(`[data-state="${state}"]{--state-color:var(--${token})`), `generated CSS must bind ${state} -> ${token}`);
  }
  for (const state of ['hover', 'focus-visible', 'active', 'selected', '[aria-selected="true"]', 'disabled', 'is-loading', 'is-error']) {
    assert.ok(generated.includes(state), `interaction 8-state contract missing ${state}`);
  }
  assert.ok(baseCss.includes('@media (prefers-reduced-motion: reduce)'), 'reduced motion contract must exist');
  assert.ok(generated.includes('.tok-keyword') && generated.includes('var(--code-keyword)'), 'code syntax tokens must be generated');

  // WCAG AA contrast for role + code-syntax text tokens on all three surfaces.
  const lum = (hex) => {
    let h = hex.replace('#', '');
    if (h.length === 3) h = h.split('').map((c) => c + c).join('');
    const n = parseInt(h, 16);
    const c = [n >> 16 & 255, n >> 8 & 255, n & 255].map((v) => { v /= 255; return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; });
    return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
  };
  const contrast = (a, b) => { const x = lum(a), y = lum(b); return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05); };
  const crossSurface = ['text', 'text-muted', 'accent', 'status-success', 'status-warning', 'status-danger', 'status-info', 'status-waiting', 'status-neutral', 'code-keyword', 'code-string', 'code-comment', 'code-number', 'code-type', 'code-punctuation'];
  for (const theme of ['dark', 'light']) {
    const p = table.themes[theme];
    for (const key of crossSurface) {
      for (const surface of ['bg', 'surface', 'surface-raised']) {
        const ratio = contrast(p[key], p[surface]);
        assert.ok(ratio >= 4.5, `${theme} ${key} on ${surface} contrast ${ratio.toFixed(2)} < 4.5`);
      }
    }
  }
});

test('V1 handwritten UI is ablated and only the V2 WASM bundle remains under docs/ui', () => {
  assert.equal(fs.existsSync(path.join(ROOT, 'docs', 'ui', 'index.html')), false);
  assert.equal(fs.existsSync(path.join(ROOT, 'docs', 'ui', 'app.js')), false);
  assert.equal(fs.existsSync(path.join(ROOT, 'docs', 'ui', 'v2', 'index.html')), true);
  assert.equal(fs.existsSync(path.join(ROOT, 'docs', 'ui', 'v2', 'ha_ui.wasm')), true);
});

// UI V2 @table:chips & chip-netlist strict audit is owned by tests/release/chip-netlist-strict.test.mjs.

test('thin iOS Swift shell and offline WASM sync script adhere to PROTOCOL_V1', () => {
  const vectors = JSON.parse(
    fs.readFileSync(path.join(ROOT, 'clients', 'shared-bridge', 'contract-vectors.v1.json'), 'utf8'),
  );
  assert.deepEqual(vectors.bootstrapV1.platforms, ['web', 'macos', 'ios', 'android', 'harmony']);

  const iosShellPath = path.join(ROOT, 'clients', 'ios', 'Sources', 'HumanAgentIOSApp', 'IOSWebShellViewController.swift');
  const iosCorePath = path.join(ROOT, 'clients', 'ios', 'Sources', 'HumanAgentIOSCore', 'IOSEndpointBridgeCore.swift');
  assert.equal(fs.existsSync(iosShellPath), true);
  assert.equal(fs.existsSync(iosCorePath), true);

  const iosShellLines = fs.readFileSync(iosShellPath, 'utf8').trim().split('\n');
  assert.ok(iosShellLines.length <= 135, `iOS thin WKWebView shell must stay <= 135 LOC (got ${iosShellLines.length})`);
  assert.match(iosShellLines.join('\n'), /OfflineUI/);

  const iosPkg = fs.readFileSync(path.join(ROOT, 'clients', 'ios', 'Package.swift'), 'utf8');
  assert.match(iosPkg, /resources:\s*\[[\s\S]*OfflineUI/, 'iOS app target must bundle OfflineUI resources');
  for (const rel of ['index.html', 'styles.css', 'ha_ui.wasm', 'ui-version.json']) {
    const shipped = fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'v2', rel));
    const iosAsset = path.join(ROOT, 'clients', 'ios', 'Sources', 'HumanAgentIOSApp', 'Resources', 'OfflineUI', rel);
    assert.equal(fs.existsSync(iosAsset), true, `missing iOS OfflineUI asset ${rel}`);
    assert.ok(shipped.equals(fs.readFileSync(iosAsset)), `iOS OfflineUI/${rel} drifted from docs/ui/v2/${rel}`);
    const harmonyAsset = path.join(ROOT, 'clients', 'harmony', 'entry', 'src', 'main', 'resources', 'rawfile', 'web', rel);
    assert.equal(fs.existsSync(harmonyAsset), true, `missing HarmonyOS OfflineUI asset ${rel}`);
    assert.ok(shipped.equals(fs.readFileSync(harmonyAsset)), `HarmonyOS rawfile/web/${rel} drifted from docs/ui/v2/${rel}`);
  }

  const report = computeWasmUiBundleReport(ROOT);
  assert.equal(report.uiVersion, '2.0.0-wasm');
  assert.ok(report.assets['ha_ui.wasm'].bytes >= 50_000);
  assert.match(report.buildId, /^[0-9a-f]{16}$/);
  const shippedManifest = JSON.parse(fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'v2', 'ui-version.json'), 'utf8'));
  assert.equal(shippedManifest.buildId, report.buildId, 'ui-version.json buildId must match current UI bundle');

  const tmpRoot =
    process.env.HA_TMP_ROOT ||
    (fs.existsSync('/Volumes/extension') ? '/Volumes/extension/tmp/humanagent' : os.tmpdir());
  fs.mkdirSync(tmpRoot, { recursive: true });
  const tmpDest = fs.mkdtempSync(path.join(tmpRoot, 'ha-offline-ui-v2-'));
  try {
    syncBundleToDirectory(tmpDest, ROOT);
    for (const rel of ['index.html', 'styles.css', 'ha_ui.wasm', 'ui-version.json']) {
      assert.equal(fs.existsSync(path.join(tmpDest, rel)), true, `missing synced asset ${rel}`);
    }
  } finally {
    fs.rmSync(tmpDest, { recursive: true, force: true });
  }
});

test('shipped docs/ui/v2/ha_ui.wasm executes zero-mock live_sync hydration, session/task navigation, /api/chat mutation, 401 self-healing, and SSE merge', async () => {
  const wasmBytes = fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'v2', 'ha_ui.wasm'));
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
  const ex = instance.exports;

  const boot = callWasmJson(ex, {
    cmd: 'boot',
    viewport_width_px: 960,
    live_sync: true,
    bootstrap: {
      protocolVersion: 1,
      platform: 'ios',
      mode: 'remote-ui-only',
      activeEndpoint: '100.88.14.22:10086',
      capabilities: {
        remoteUiOnly: true,
        canHostLocalDaemon: false,
        supportsNativeNotifications: true,
        supportsClipboardImages: true,
        supportsEndpointSwitcher: true,
        supportsExternalLinks: true,
      },
    },
  });
  assert.equal(boot.ok, true);
  assert.equal(boot.payload.projection.leftSpaceDocked, true);
  assert.equal(boot.payload.projection.rightDrawerDocked, false);
  assert.ok(!boot.payload.shellHtml.includes('RouteCodex V3'), 'live_sync must clear mock projects');
  assert.ok(!boot.payload.shellHtml.includes('TKT-204'), 'live_sync must clear mock tickets');
  assert.ok(boot.payload.httpEffects.length >= 10);
  assert.match(boot.payload.sseUrl, /100\.88\.14\.22:10086\/api\/events$/);

  callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'runtime_status',
      status_code: 401,
      content_type: 'application/json',
      body: '{"error":"unauthorized"}',
    },
  });
  const c7After401 = callWasmJson(ex, { cmd: 'render_surface', surface: 'c7' });
  assert.match(c7After401.payload.html, /401/);
  assert.match(c7After401.payload.html, /status-dot is-prob/);

  callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'workspaces',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        globalProjects: [
          {
            id: 'global',
            name: '全局总控处理中心',
            agents: [
              { key: 'global:ceo', role: 'ceo', name: 'CEO' },
              { key: 'global:auditor', role: 'auditor', name: 'Auditor' },
            ],
          },
        ],
        workspaces: [
          {
            id: 'ws-prod',
            name: 'ProdCluster',
            machineId: 'mac-studio',
            cwd: '/srv/ha',
            projects: [
              {
                id: 'ha-core',
                name: 'HA Core Engine',
                cwd: '/srv/ha',
                agents: [
                  { key: 'ha-core:explicit', role: 'explicit', name: '交互 Agent' },
                  { key: 'ha-core:implicit', role: 'implicit', name: '隐式 Agent' },
                ],
              },
            ],
          },
        ],
      }),
    },
  });

  const streamAfterChat = callWasmJson(ex, {
    cmd: 'dispatch_action',
    include_shell_html: true,
    action: {
      act: 'ingest_http_response',
      tag: 'chat:global:ceo',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        messages: [
          { seq: 11, kind: 'chat.message', data: { role: 'user', content: '同步四端状态' } },
          { seq: 12, kind: 'chat.message', data: { role: 'assistant', content: '四端离线首屏与实时 SSE 已对齐' } },
        ],
        contextBudget: { usedTokens: 21500, windowTokens: 262144 },
      }),
    },
  });
  assert.match(streamAfterChat.payload.shellHtml, /四端离线首屏与实时 SSE 已对齐/);
  assert.match(streamAfterChat.payload.shellHtml, /data-select-project="ha-core"/);

  const projJump = callWasmJson(ex, {
    cmd: 'dispatch_action',
    include_shell_html: true,
    action: { act: 'select_project', project_id: 'ha-core' },
  });
  assert.equal(projJump.ok, true);
  assert.equal(projJump.payload.activeAgentKey, 'ha-core:explicit');
  assert.ok(projJump.payload.httpEffects.some((e) => e.tag === 'chat:ha-core:explicit'));

  const subJump = callWasmJson(ex, {
    cmd: 'dispatch_action',
    include_shell_html: true,
    action: { act: 'select_session', agent_key: 'ha-core:implicit' },
  });
  assert.equal(subJump.ok, true);
  assert.equal(subJump.payload.activeAgentKey, 'ha-core:implicit');
  assert.ok(subJump.payload.httpEffects.some((e) => e.tag === 'chat:ha-core:implicit'));

  const promptRes = callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'submit_prompt', text: '检查隐式编排队列' },
  });
  const chatEffect = promptRes.payload.httpEffects.find((e) => e.tag === 'chat_send');
  assert.ok(chatEffect);
  assert.deepEqual(JSON.parse(chatEffect.request.bodyJson), {
    agentKey: 'ha-core:implicit',
    sessionId: 'main',
    mode: 'auto',
    input: '检查隐式编排队列',
  });

  const drillReq = callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'drill_task', task_id: 'task-sse-live-88' },
  });
  assert.equal(drillReq.scene, 'implicit_readonly_drill');
  assert.ok(drillReq.payload.httpEffects.some((e) => e.tag === 'task_detail:task-sse-live-88'));

  const drillHydrated = callWasmJson(ex, {
    cmd: 'dispatch_action',
    include_shell_html: true,
    action: {
      act: 'ingest_http_response',
      tag: 'task_detail:task-sse-live-88',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        task: {
          taskId: 'task-sse-live-88',
          title: 'SSE 实时增量合并任务',
          directive: '验证 /v2/ 任务详情与会话跳转',
          projectId: 'ha-core',
          agentKey: 'ha-core:explicit',
          subagentRole: 'worker',
          status: 'succeeded',
          output: '任务详情与执行轨迹已全量接通真实后端',
        },
        journal: [
          { seq: 1, ts: '2026-12-19T19:00:00Z', kind: 'tool.call', data: { name: 'exec_command', summary: 'cargo test' } },
          { seq: 2, ts: '2026-12-19T19:00:03Z', kind: 'tool.result', data: { ok: true } },
        ],
      }),
    },
  });
  assert.match(drillHydrated.payload.shellHtml, /任务详情与执行轨迹已全量接通真实后端/);
  assert.match(drillHydrated.payload.shellHtml, /data-select-session="ha-core:explicit"/);
});

test('P0 cutover-blocker parity: multi-image dataUrl, defaultProvider, ticket kind without fake NEW, focus-safe debounced SSE, and real permissions/safety-guard/diff', async () => {
  const indexHtml = fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'v2', 'index.html'), 'utf8');
  assert.ok(
    !indexHtml.includes('function dispatchAction(action, includeShell = true) {\n      if (document.activeElement'),
    'dispatchAction must never unconditionally blur active drawer inputs on background HTTP/SSE responses',
  );
  assert.match(indexHtml, /input-ticket-kind/, 'index.html must wire input-ticket-kind for structured ticket creation');

  const wasmBytes = fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'v2', 'ha_ui.wasm'));
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
  const ex = instance.exports;

  callWasmJson(ex, { cmd: 'boot', viewport_width_px: 1280, live_sync: true });

  // P0-1: ImageAttachment { mimeType, dataUrl }
  callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'attach_image', media_type: 'image/png', data_base64: 'data:image/png;base64,QUJD' },
  });
  const imgSend = callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'submit_prompt', text: '带图提问' },
  });
  const chatEf = imgSend.payload.httpEffects.find((e) => e.tag === 'chat_send');
  const chatBody = JSON.parse(chatEf.request.bodyJson);
  assert.deepEqual(chatBody.images, [{ mimeType: 'image/png', dataUrl: 'data:image/png;base64,QUJD' }]);

  // P0-2: defaultProvider (not defaultProviderId)
  const provSend = callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'backend_op', resource: 'provider', target_id: 'agy', op: 'set_defaults', arg1: 'claude-opus-4-6', arg2: '', arg3: '' },
  });
  const provEf = provSend.payload.httpEffects.find((e) => e.tag === 'op:provider.set_defaults');
  const provBody = JSON.parse(provEf.request.bodyJson);
  assert.equal(provBody.defaultProvider, 'agy');
  assert.equal(provBody.defaultProviderId, undefined);

  // P0-3: agent.add_ticket includes mandatory kind & zero fake NEW row
  const tktSend = callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'backend_op', resource: 'agent', target_id: 'local', op: 'add_ticket', arg1: '对齐工单协议', arg2: 'feature', arg3: '' },
  });
  const tktEf = tktSend.payload.httpEffects.find((e) => e.tag === 'op:agent.add_ticket');
  const tktBody = JSON.parse(tktEf.request.bodyJson);
  assert.equal(tktBody.kind, 'feature');
  assert.equal(tktBody.title, '对齐工单协议');

  // P0-4: SSE event domain routing without 3-GET storm
  const sseInlineTask = callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_sse_event',
      event_name: 'update',
      seq: 77,
      data_json: JSON.stringify({ kind: 'task.updated', task: { taskId: 't-77', title: 'direct', status: 'running' } }),
    },
  });
  // Inline task.updated must NOT trigger a 3-GET storm (runtime_status/state_snapshot/approvals);
  // it may refresh chat:global:ceo only when a user submission is pending confirmation.
  const sseInlineTags = (sseInlineTask.payload.httpEffects || []).map((e) => e.tag);
  assert.ok(
    sseInlineTags.every((t) => t === 'chat:global:ceo'),
    `inline task.updated must not trigger 3-GET storm, got ${JSON.stringify(sseInlineTags)}`,
  );

  // P0-5: daemon/permissions, PUT /api/safety-guard, zero fake rollback_lkg, zero mock diff
  const openSafety = callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'set_server_settings_tab', tab: 'safety' },
  });
  assert.ok(openSafety.payload.httpEffects.some((e) => e.tag === 'daemon_permissions'));
  const safetyHtml = callWasmJson(ex, { cmd: 'render_surface', surface: 'c7' }).payload.html;
  assert.ok(!safetyHtml.includes('已授权'), 'must not hardcode 已授权 before probing daemon.permissions');

  const toggleFence = callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'toggle_remote_flag', flag: 'sandbox_fence' },
  });
  const sgEf = toggleFence.payload.httpEffects.find((e) => e.tag === 'put:safety_guard');
  assert.equal(sgEf.request.method, 'PUT');
  assert.equal(sgEf.request.url, '/api/safety-guard');

  callWasmJson(ex, { cmd: 'dispatch_action', action: { act: 'open_preview', kind: 'changes_diff', target: 'latest' } });
  const diffHtml = callWasmJson(ex, { cmd: 'render_surface', surface: 'c6' }).payload.html;
  assert.ok(!diffHtml.includes('mock_only_demo_projection'));
});

test('Wave 6A parity in V2 WASM: MCP opt-in picker, Provider 32k/role routing, Swarm concurrency/berserk, chat_queue ops, session_remove, and Web Speech', async () => {
  const v2IndexHtml = fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'v2', 'index.html'), 'utf8');
  assert.match(v2IndexHtml, /resolveBootDaemonBase/, 'V2 must resolve native bootstrap endpoint and drop stale cross-origin daemonBaseUrl on boot');
  assert.match(v2IndexHtml, /params\.get\(['"]project['"]\)/, 'V2 index.html must honor ?project= / ?agent= handoff query params');
  assert.match(v2IndexHtml, /SpeechRecognition|webkitSpeechRecognition/, 'V2 index.html must integrate Web Speech API for voice input');

  const wasmBytes = fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'v2', 'ha_ui.wasm'));
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
  const ex = instance.exports;

  const boot = callWasmJson(ex, { cmd: 'boot', viewport_width_px: 1280, live_sync: true });
  assert.ok(!boot.payload.httpEffects.some((e) => e.tag === 'mcp_servers'));
  assert.ok(!boot.payload.httpEffects.some((e) => e.tag === 'providers_config'));
  const openProviders = callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'set_server_settings_tab', tab: 'providers' },
  });
  assert.ok(openProviders.payload.httpEffects.some((e) => e.tag === 'providers_config'));
  const openMcp = callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'set_server_settings_tab', tab: 'mcp' },
  });
  assert.ok(openMcp.payload.httpEffects.some((e) => e.tag === 'mcp_servers'));

  const sel = callWasmJson(ex, {
    cmd: 'dispatch_action',
    include_shell_html: true,
    action: { act: 'select_session', agent_key: 'ha-core:implicit' },
  });
  assert.ok(!sel.payload.shellHtml.includes('data-switch-ui-v1'), 'V1 switch must stay removed from V2 shell');

  callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'backend_op', resource: 'mcp', target_id: 'playwright', op: 'toggle_select', arg1: '', arg2: '', arg3: '' },
  });
  const mcpSend = callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'submit_prompt', text: '使用 MCP 调试' },
  });
  const mcpChatBody = JSON.parse(mcpSend.payload.httpEffects.find((e) => e.tag === 'chat_send').request.bodyJson);
  assert.deepEqual(mcpChatBody.selectedMcpServers, ['playwright']);

  const mcpDel = callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'backend_op', resource: 'mcp', target_id: 'playwright', op: 'delete', arg1: '', arg2: '', arg3: '' },
  });
  assert.equal(mcpDel.payload.httpEffects[0].request.method, 'DELETE');

  const provUp = callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'backend_op',
      resource: 'provider',
      target_id: 'omlx',
      op: 'upsert',
      arg1: JSON.stringify({ id: 'omlx', kind: 'http', protocol: 'responses', model: 'qwen3', maxTokens: 32768 }),
      arg2: '',
      arg3: '',
    },
  });
  const upBody = JSON.parse(provUp.payload.httpEffects.find((e) => e.tag === 'op:provider.upsert').request.bodyJson);
  assert.equal(upBody.maxTokens, 32768);

  const roleRes = callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'backend_op', resource: 'provider', target_id: 'worker', op: 'set_role_route', arg1: 'omlx', arg2: 'qwen3', arg3: 'disabled' },
  });
  const rrBody = JSON.parse(roleRes.payload.httpEffects.find((e) => e.tag === 'op:provider.set_defaults').request.bodyJson);
  assert.equal(rrBody.subagentDefaults.worker.failoverStrategy, 'disabled');

  const projUpd = callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'backend_op', resource: 'project', target_id: 'ha-core', op: 'update', arg1: 'true', arg2: '8', arg3: 'true' },
  });
  const puBody = JSON.parse(projUpd.payload.httpEffects.find((e) => e.tag === 'op:project.update').request.bodyJson);
  assert.equal(puBody.berserkMode, true);
  assert.equal(puBody.maxConcurrency, 8);

  callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'chat_queue:ha-core:implicit',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({ items: [{ id: 'q1', text: 'A' }, { id: 'q2', text: 'B' }] }),
    },
  });
  const qMerge = callWasmJson(ex, { cmd: 'dispatch_action', action: { act: 'merge_steer_queue' } });
  assert.ok(qMerge.payload.httpEffects.some((e) => e.tag === 'op:chat_queue.merge'));

  const sRem = callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'backend_op', resource: 'agent', target_id: 'ha-core:implicit', op: 'session_remove', arg1: '9', arg2: '', arg3: '' },
  });
  assert.equal(JSON.parse(sRem.payload.httpEffects[0].request.bodyJson).seq, 9);
});

test('UI V2 monochrome hierarchy & runtime-line redesign contracts across all 5 surfaces (BUG-UI-V2-HIERARCHY-01)', async () => {
  const stylesCss = fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'v2', 'styles.css'), 'utf8');
  for (const cls of ['.tree-branch', '.edge-live', '.edge-wait', '.edge-alert', '.edge-done', '.hist-item', '.role-strip', '.live-strip']) {
    assert.ok(stylesCss.includes(cls), `styles.css must define ${cls}`);
  }
  assert.equal(FORBIDDEN_BLUE_HEX_RE.test(stylesCss), false, 'styles.css must contain zero forbidden blue hex tokens');

  const wasmBytes = fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'v2', 'ha_ui.wasm'));
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
  const ex = instance.exports;

  const boot = callWasmJson(ex, { cmd: 'boot', viewport_width_px: 1280, live_sync: true });
  assert.equal(boot.ok, true);

  callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'workspaces',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        globalProjects: [
          { id: 'global', name: '全局总控', agents: [{ key: 'global:ceo', role: 'ceo', name: 'CEO' }] },
        ],
        workspaces: [
          {
            id: 'ws-ha',
            name: 'HumanAgent WS',
            machineId: 'local',
            cwd: '/srv/secret/humanagent',
            projects: [
              {
                id: 'humanagent',
                name: 'HumanAgent',
                cwd: '/srv/secret/humanagent',
                agents: [
                  { key: 'humanagent:explicit', role: 'explicit', name: '交互 Agent' },
                  { key: 'humanagent:tech_master', role: 'tech_master', name: '技术大师' },
                ],
              },
            ],
          },
          {
            id: 'ws-rn',
            name: 'router-network WS',
            machineId: 'local',
            cwd: '/srv/secret/router-network',
            projects: [
              {
                id: 'proj-43ed7fd5',
                name: 'router-network',
                cwd: '/srv/secret/router-network',
                agents: [
                  { key: 'proj-43ed7fd5:explicit', role: 'explicit', name: '交互 Agent' },
                  { key: 'proj-43ed7fd5:tech_master', role: 'tech_master', name: '技术大师' },
                  { key: 'proj-43ed7fd5:implicit', role: 'implicit', name: '隐式编排' },
                ],
              },
            ],
          },
          {
            id: 'ws-zterm',
            name: 'ZTerm WS',
            machineId: 'local',
            cwd: '/srv/secret/zterm',
            projects: [
              {
                id: 'zterm',
                name: 'ZTerm',
                cwd: '/srv/secret/zterm',
                agents: [{ key: 'zterm:explicit', role: 'explicit', name: '交互 Agent' }],
              },
            ],
          },
        ],
      }),
    },
  });

  const hydrated = callWasmJson(ex, {
    cmd: 'dispatch_action',
    include_shell_html: true,
    action: {
      act: 'ingest_http_response',
      tag: 'runtime_status',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        tasksVersion: 42,
        tasks: [
          {
            taskId: 'ha-ask-alert',
            title: '确认 UI V2 黑白灰层级方案',
            status: 'waiting',
            waitingQuestion: '是否确认方案？',
            projectId: 'humanagent',
            agentKey: 'humanagent:explicit',
            turnCount: 4,
          },
          {
            taskId: 'rn-root-live',
            title: '修复 omniai 路由 403 抖动',
            status: 'running',
            projectId: 'proj-43ed7fd5',
            agentKey: 'proj-43ed7fd5:implicit',
            turnCount: 7,
          },
          {
            taskId: 'rn-worker-live',
            parentTaskId: 'rn-root-live',
            subagentRole: 'worker',
            title: '更新香港节点映射',
            status: 'running',
            projectId: 'proj-43ed7fd5',
            agentKey: 'proj-43ed7fd5:implicit',
            turnCount: 3,
          },
          {
            taskId: 'rn-rev-wait',
            parentTaskId: 'rn-root-live',
            subagentRole: 'reviewer',
            title: '等待独立审查签发',
            status: 'queued',
            projectId: 'proj-43ed7fd5',
            agentKey: 'proj-43ed7fd5:implicit',
            turnCount: 0,
          },
          {
            taskId: 'rn-hist-root',
            title: '安装 sculta-3d 并落地配套 Skill',
            status: 'succeeded',
            projectId: 'proj-43ed7fd5',
            agentKey: 'proj-43ed7fd5:implicit',
            turnCount: 3,
          },
          {
            taskId: 'rn-hist-child',
            parentTaskId: 'rn-hist-root',
            subagentRole: 'worker',
            title: '执行安装自检',
            status: 'succeeded',
            projectId: 'proj-43ed7fd5',
            agentKey: 'proj-43ed7fd5:implicit',
            turnCount: 2,
          },
        ],
      }),
    },
  });

  const stripHtmlTags = (html) => html.replace(/<[^>]*>/g, '');
  const extractAttrValues = (html, attr) =>
    [...html.matchAll(new RegExp(`${attr}="([^"]*)"`, 'g'))].map((m) => m[1]);

  // 1. CEO Session (strictly isolated) & CEO Overview (project pulse tiles)
  const ceoC3 = callWasmJson(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  assert.ok(ceoC3.includes('CEO 全局总控') && ceoC3.includes('CEO 独立会话'), 'CEO Session must show isolated header');
  assert.ok(!ceoC3.includes('项目实时态势') && !ceoC3.includes('ceo-tile-grid'), 'CEO Session must not mix in Overview pulse tiles');
  assert.ok(!ceoC3.includes('HumanAgent') && !ceoC3.includes('router-network'), 'CEO Session must not mix in project tasks');
  callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'open_panel', panel_tab: 'overview' },
  });
  const ceoOv = callWasmJson(ex, { cmd: 'render_surface', surface: 'c6' }).payload.html;
  assert.ok(ceoOv.includes('HumanAgent') && ceoOv.includes('router-network') && ceoOv.includes('项目实时态势'), 'CEO Overview must show HumanAgent, router-network, and 项目实时态势');
  assert.ok(ceoOv.indexOf('HumanAgent') < ceoOv.indexOf('router-network'), 'Attention project must appear before live project on CEO Overview');
  assert.ok(ceoOv.includes('空闲项目') && ceoOv.includes('data-toggle-fold="ceo_idle_projects"'), 'Idle projects must fold under ceo_idle_projects');
  assert.ok(ceoOv.includes('ceo-tile-grid') && ceoOv.includes('ceo-proj-tile'), 'CEO Overview Level 1 must render compact square project tiles');
  assert.ok(!ceoOv.includes('tree-branch'), 'CEO Overview Level 1 must not flatly expand running task trees');
  callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'toggle_fold', fold_key: 'ceo_proj_tile:proj-43ed7fd5' },
  });
  const ceoExpandedRn = callWasmJson(ex, { cmd: 'render_surface', surface: 'c6' }).payload.html;
  for (const cls of ['ceo-tile-drawer', 'tree-branch', 'edge-live', 'edge-wait']) {
    assert.ok(ceoExpandedRn.includes(cls), `CEO Overview Level 2 expanded router-network tile must render ${cls}`);
  }
  callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'toggle_fold', fold_key: 'ceo_proj_tile:humanagent' },
  });
  const ceoExpandedHa = callWasmJson(ex, { cmd: 'render_surface', surface: 'c6' }).payload.html;
  assert.ok(ceoExpandedHa.includes('edge-alert'), 'CEO Overview Level 2 expanded HumanAgent tile must render edge-alert');
  assert.ok(!stripHtmlTags(ceoC3).includes('proj-43ed7fd5'), 'CEO Home visible text must not leak proj-43ed7fd5');
  assert.ok(!stripHtmlTags(ceoOv).includes('proj-43ed7fd5'), 'CEO Overview visible text must not leak proj-43ed7fd5');
  assert.ok(!stripHtmlTags(hydrated.payload.shellHtml).includes('proj-43ed7fd5'), 'CEO Home shellHtml visible text must not leak proj-43ed7fd5');
  for (const leaked of ['(global:ceo)', '[Agent]', 'Turn #', '/srv/secret/', '安装 sculta-3d 并落地配套 Skill']) {
    assert.ok(!ceoC3.includes(leaked), `CEO Home must not leak ${leaked}`);
    assert.ok(!ceoOv.includes(leaked), `CEO Overview must not leak ${leaked}`);
    assert.ok(!hydrated.payload.shellHtml.includes(leaked), `CEO Home shellHtml must not leak ${leaked}`);
  }

  // 2. Space Index
  const c2 = callWasmJson(ex, { cmd: 'render_surface', surface: 'c2' }).payload.html;
  assert.ok(c2.includes('data-toggle-fold="space_proj:proj-43ed7fd5"'), 'Space Index must provide collapsible project toggle');
  assert.ok(c2.includes('ha-sessions-sidebar'), 'Space Index must render the Sessions-only sidebar');
  assert.ok(c2.includes('data-select-chat-session='), 'Space Index must list sessions directly');
  assert.ok(c2.includes('data-sidebar-project-menu="proj-43ed7fd5"'), 'Space Index must keep the project menu');
  assert.ok(!c2.includes('tree-branch') && !c2.includes('ws-peek-name'), 'Space Index must not render the old role/task tree');
  assert.ok(!c2.includes('当前项目角色会话直达') && !c2.includes('(global:ceo)'), 'Space Index must remove old direct-session heading and raw CEO key');

  // 3. Project Session
  const projSel = callWasmJson(ex, {
    cmd: 'dispatch_action',
    include_shell_html: true,
    action: { act: 'select_project', project_id: 'proj-43ed7fd5' },
  });
  const projC3 = callWasmJson(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  const projC4 = callWasmJson(ex, { cmd: 'render_surface', surface: 'c4' }).payload.html;
  assert.ok(projC3.includes('router-network'), 'Project Session must show router-network');
  assert.ok(projC3.includes('data-session-subview="interactive"') && projC3.includes('data-session-subview="board"'), 'Project Session must expose the 2-tab interactive/Board header');
  assert.ok(!projC3.includes('data-session-subview="orchestrator"') && !projC3.includes('data-session-subview="workers"'), 'Retired orchestrator/workers tabs must be collapsed into Board');
  assert.ok(!stripHtmlTags(projC3).includes('proj-43ed7fd5:explicit') && !stripHtmlTags(projSel.payload.shellHtml).includes('proj-43ed7fd5:explicit'), 'Project Session visible text must not leak proj-43ed7fd5:explicit');
  for (const leaked of ['(explicit)', '(implicit)', '[Agent]', 'Turn #']) {
    assert.ok(!projC3.includes(leaked) && !projSel.payload.shellHtml.includes(leaked), `Project Session must not leak ${leaked}`);
  }
  assert.ok(!projC3.includes('v2-task-dock'), 'Project Session must not render the retired executor dock');
  assert.ok(!projC3.includes('stream_live_strip'), 'Project Session must NOT inline the bulky expanded stream_live_strip tree');
  const interactiveC3 = projC3.split('data-session-pane="board"')[0];
  assert.ok(!interactiveC3.includes('安装 sculta-3d 并落地配套 Skill'), 'Default interactive stream excludes completed history tasks');
  callWasmJson(ex, { cmd: 'dispatch_action', action: { act: 'set_session_subview', subview: 'board' } });
  callWasmJson(ex, { cmd: 'dispatch_action', action: { act: 'toggle_fold', fold_key: 'board_done_open' } });
  const projBoardC3 = callWasmJson(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  assert.ok(projBoardC3.includes('安装 sculta-3d 并落地配套 Skill'), 'Completed tasks stay reachable under Board completed fold');
  callWasmJson(ex, { cmd: 'dispatch_action', action: { act: 'toggle_fold', fold_key: 'board_done_open' } });
  callWasmJson(ex, { cmd: 'dispatch_action', action: { act: 'set_session_subview', subview: 'interactive' } });
  assert.equal((projC3.match(/data-goto-panel="history"/g) || []).length, 1, 'Project Session must have a single history footer link');
  assert.ok(projC3.includes('查看任务历史'), 'Project Session must show 查看任务历史');
  assert.ok(projC4.includes('router-network'), 'Composer c4 must show router-network');
  assert.ok(!stripHtmlTags(projC4).includes('proj-43ed7fd5'), 'Composer c4 visible text must hide proj-43ed7fd5');
  for (const ph of extractAttrValues(projC4, 'placeholder')) {
    assert.ok(!ph.includes('proj-43ed7fd5'), `Composer c4 placeholder must hide proj-43ed7fd5: ${ph}`);
  }

  // 4. History & Overview (Board merged into Overview)
  callWasmJson(ex, { cmd: 'dispatch_action', action: { act: 'open_panel', panel_tab: 'history' } });
  const histC6 = callWasmJson(ex, { cmd: 'render_surface', surface: 'c6' }).payload.html;
  assert.ok(histC6.includes('hist-item') && histC6.includes('安装 sculta-3d 并落地配套 Skill'), 'History tab must render hist-item completed task');
  assert.ok(histC6.includes('data-toggle-fold="hist_tree:rn-hist-root"'), 'History tab must render expandable child toggle');
  assert.ok(!histC6.includes('拓扑图') && !histC6.includes('查看 Review 留痕'), 'History rows must omit repeated 拓扑图 and 查看 Review 留痕 buttons');

  callWasmJson(ex, { cmd: 'dispatch_action', action: { act: 'open_panel', panel_tab: 'board' } });
  const boardC6 = callWasmJson(ex, { cmd: 'render_surface', surface: 'c6' }).payload.html;
  assert.ok(boardC6.includes('修复 omniai 路由 403 抖动'), 'Merged Overview must show active tasks');
  assert.ok(!boardC6.includes('data-toggle-fold="board_lane:completed"'), 'Board-only completed lane must not reappear after merging Board into Overview');

  // 5. Task Detail
  callWasmJson(ex, { cmd: 'dispatch_action', action: { act: 'drill_task', task_id: 'rn-root-live' } });
  const detailC3 = callWasmJson(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  assert.ok(detailC3.includes('<svg') && detailC3.includes('aria-label="任务执行链路图"'), 'Task Detail must render inline monochrome SVG execution chain diagram');
  assert.ok(detailC3.includes('router-network') && !stripHtmlTags(detailC3).includes('proj-43ed7fd5'), 'Task Detail must show router-network and hide proj-43ed7fd5 in visible text');
});

test('shipped docs/ui/v2/ha_ui.wasm sidebar shows single project status and working worker count', async () => {
  const wasmBytes = fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'v2', 'ha_ui.wasm'));
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
  const ex = instance.exports;

  callWasmJson(ex, { cmd: 'boot', viewport_width_px: 1280, live_sync: true });
  callWasmJson(ex, {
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
          machineId: 'local',
          cwd: '/srv/FIClash',
          projects: [{
            id: 'proj-48522357',
            name: 'FIClash',
            cwd: '/srv/FIClash',
            agents: [
              { key: 'proj-48522357:explicit', role: 'explicit', name: '交互 Agent' },
              { key: 'proj-48522357:tech_master', role: 'tech_master', name: '技术大师' },
              { key: 'proj-48522357:implicit', role: 'implicit', name: '隐式编排' },
            ],
          }],
        }],
      }),
    },
  });
  callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'state_snapshot',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        tasksVersion: 100,
        projection: {
          agents: {
            'proj-48522357:explicit': { runtimeStatus: 'idle', liveCount: 0, reasoningCount: 0, waitingCount: 0 },
            'proj-48522357:tech_master': { runtimeStatus: 'idle', liveCount: 0, reasoningCount: 0, waitingCount: 0 },
            'proj-48522357:implicit': { runtimeStatus: 'busy', liveCount: 1, reasoningCount: 1, waitingCount: 0 },
          },
        },
        activeTasks: [
          {
            taskId: 'fi-exp-wait',
            title: '鸿蒙双机安装验证后提交',
            status: 'waiting',
            runtimeStatus: 'idle',
            projectId: 'proj-48522357',
            agentKey: 'proj-48522357:explicit',
          },
          {
            taskId: 'fi-lead-wait',
            title: '定位并修复 86 真机新版启动闪退',
            status: 'waiting',
            runtimeStatus: 'idle',
            projectId: 'proj-48522357',
            agentKey: 'proj-48522357:implicit',
          },
          {
            taskId: 'fi-worker-run',
            parentTaskId: 'fi-lead-wait',
            subagentRole: 'worker',
            title: '重建 debug HAP',
            status: 'running',
            runtimeStatus: 'busy',
            projectId: 'proj-48522357',
            agentKey: 'proj-48522357:implicit',
          },
        ],
      }),
    },
  });

  const c2 = callWasmJson(ex, { cmd: 'render_surface', surface: 'c2' }).payload.html;
  assert.ok(c2.includes('ha-sessions-sidebar'), 'sidebar renders in Sessions-only mode');
  assert.ok(c2.includes('1 worker') && !c2.includes('3 workers'), `project row counts only the 1 genuinely running worker (excluding waiting/idle): ${c2}`);
  assert.ok(c2.includes('data-select-chat-session=') || c2.includes('session-empty'), 'sessions list or its empty state is present');
  assert.ok(!c2.includes('role-label-text') && !c2.includes('ws-peek-name'), 'old role headers and peeks are gone');
});

test('docs/ui/v2 host shell enforces non-starving throttle, programmatic scroll guard, auto-follow, lazy load, and compact card CSS without blue tokens', () => {
  const indexHtml = fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'v2', 'index.html'), 'utf8');
  for (const token of [
    'sseGetLastDispatchedAt',
    'sseGetPendingEffects',
    'programmaticScrollUntil',
    'streamStickyBottom',
    'load_older_chat',
    'visibilitychange',
    'submit-prompt-queue',
    'submit-prompt-steer',
  ]) {
    assert.ok(indexHtml.includes(token), `docs/ui/v2/index.html must include ${token}`);
  }

  const css = fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'v2', 'styles.css'), 'utf8');
  for (const token of [
    '.v2-task-mini-grid',
    '.v2-task-mini-card',
    '.v2-task-ticker',
    '@keyframes v2-ticker-scroll',
    '.composer-alt-mode-btn',
    'prefers-reduced-motion: reduce',
  ]) {
    assert.ok(css.includes(token), `docs/ui/v2/styles.css must define ${token}`);
  }
  const lower = css.toLowerCase();
  for (const forbidden of ['#3b82f6', '#60a5fa', '#2563eb', '#1d4ed8', '#1e3a8a', '#1e40af', '#0f172a', '#1e293b', '#334155', '#0284c7', '#0ea5e9']) {
    assert.ok(!lower.includes(forbidden), `docs/ui/v2/styles.css must not contain blue token ${forbidden}`);
  }
});

test('shipped docs/ui/v2/ha_ui.wasm routes closed failed tasks to History instead of active Session dock or Left Rail', async () => {
  const wasmBytes = fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'v2', 'ha_ui.wasm'));
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
  const ex = instance.exports;

  callWasmJson(ex, { cmd: 'boot', viewport_width_px: 392, live_sync: true });
  callWasmJson(ex, {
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
          machineId: 'local',
          cwd: '/srv/routecodex',
          projects: [{
            id: 'proj-rc',
            name: 'routecodex',
            cwd: '/srv/routecodex',
            agents: [
              { key: 'proj-rc:explicit', role: 'explicit', name: '交互 Agent' },
              { key: 'proj-rc:implicit', role: 'implicit', name: '后台编排' },
            ],
          }],
        }],
      }),
    },
  });
  callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'runtime_status',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        tasksVersion: 201,
        tasks: [
          {
            taskId: 'rc-old-fail-1',
            title: '历史失败任务 PR883',
            status: 'failed',
            stage: 'closed',
            runtimeStatus: 'offline',
            projectId: 'proj-rc',
            agentKey: 'proj-rc:implicit',
            updatedAt: '2026-12-21T08:04:43Z',
          },
          {
            taskId: 'rc-live-1',
            title: '当前活跃运行任务',
            status: 'running',
            stage: 'executing',
            runtimeStatus: 'busy',
            projectId: 'proj-rc',
            agentKey: 'proj-rc:implicit',
            updatedAt: '2026-12-23T09:44:35Z',
          },
        ],
      }),
    },
  });
  callWasmJson(ex, { cmd: 'dispatch_action', action: { act: 'select_project', project_id: 'proj-rc' } });

  const c3 = callWasmJson(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  const interactiveC3 = c3.split('data-session-pane="board"')[0];
  assert.ok(interactiveC3.includes('v2-bg-tasks-bar') && interactiveC3.includes('1 个后台执行中'), 'Normal-mode c3 must collapse active background task behind counter bar');
  assert.ok(!interactiveC3.includes('rc-old-fail-1'), 'c3 default interactive pane must NOT display closed failed task rc-old-fail-1');
  assert.ok(!c3.includes('data-session-pane="workers"') && !c3.includes('data-session-pane="orchestrator"'), 'retired workers/orchestrator panes are removed in favor of Board + History');

  callWasmJson(ex, { cmd: 'dispatch_action', action: { act: 'toggle_fold', fold_key: 'bg_tasks_strip' } });
  const c3Expanded = callWasmJson(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  const interactiveC3Expanded = c3Expanded.split('data-session-pane="board"')[0];
  assert.ok(interactiveC3Expanded.includes('rc-live-1') || c3Expanded.includes('rc-live-1'), 'Expanded c3 background strip must display active task rc-live-1');
  assert.ok(!interactiveC3Expanded.includes('rc-old-fail-1'), 'Expanded c3 background strip must NOT display closed failed task rc-old-fail-1');

  const c2 = callWasmJson(ex, { cmd: 'render_surface', surface: 'c2' }).payload.html;
  assert.ok(c2.includes('routecodex') && c2.includes('1 worker') && !c2.includes('1 workers'), `c2 Sessions sidebar shows 1 worker once on its session row without duplicating on expanded header: ${c2}`);
  assert.ok(!c2.includes('rc-live-1'), 'c2 Sessions sidebar no longer lists individual task titles');
  assert.ok(!c2.includes('rc-old-fail-1'), 'c2 left rail must NOT display closed failed task rc-old-fail-1');

  callWasmJson(ex, { cmd: 'dispatch_action', action: { act: 'open_panel', panel_tab: 'history' } });
  const c6 = callWasmJson(ex, { cmd: 'render_surface', surface: 'c6' }).payload.html;
  assert.ok(c6.includes('历史失败任务 PR883'), 'History panel c6 must retain closed failed task');
});

test('shipped docs/ui/v2/ha_ui.wasm left-rail CEO and project online counts conserve global Workers total including patrol and memory while excluding offline', async () => {
  const wasmBytes = fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'v2', 'ha_ui.wasm'));
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
  const ex = instance.exports;

  callWasmJson(ex, { cmd: 'boot', viewport_width_px: 1280, live_sync: true });
  callWasmJson(ex, {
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
          machineId: 'local',
          cwd: '/srv/FIClash',
          projects: [{
            id: 'proj-48522357',
            name: 'FIClash',
            cwd: '/srv/FIClash',
            agents: [{ key: 'proj-48522357:explicit', role: 'explicit', name: '交互' }],
          }],
        }],
      }),
    },
  });
  const hydrated = callWasmJson(ex, {
    cmd: 'dispatch_action',
    include_shell_html: true,
    action: {
      act: 'ingest_http_response',
      tag: 'state_snapshot',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        tasksVersion: 200,
        projection: {
          agents: {
            'global:ceo': { runtimeStatus: 'idle', liveCount: 1, reasoningCount: 0, waitingCount: 1 },
            'global:implicit': { runtimeStatus: 'busy', liveCount: 1, reasoningCount: 1, waitingCount: 0 },
            'proj-48522357:explicit': { runtimeStatus: 'idle', liveCount: 1, reasoningCount: 0, waitingCount: 1 },
            'proj-48522357:implicit': { runtimeStatus: 'busy', liveCount: 1, reasoningCount: 1, waitingCount: 0 },
          },
        },
        activeTasks: [
          { taskId: 'fi-exp-wait', title: 'Explicit wait', status: 'waiting', runtimeStatus: 'idle', projectId: 'proj-48522357', agentKey: 'proj-48522357:explicit' },
          { taskId: 'fi-worker-run', title: 'Worker run', subagentRole: 'worker', status: 'running', runtimeStatus: 'busy', projectId: 'proj-48522357', agentKey: 'proj-48522357:implicit' },
          { taskId: 'fi-patrol-q', title: 'Patrol queued', status: 'queued', runtimeStatus: 'idle', projectId: 'proj-48522357', agentKey: 'global:patrol' },
          { taskId: 'fi-memory-q', title: 'Memory queued', status: 'queued', runtimeStatus: 'idle', projectId: 'proj-48522357', agentKey: 'global:memory' },
          { taskId: 'fi-offline', title: 'Stale offline', subagentRole: 'worker', status: 'running', runtimeStatus: 'offline', projectId: 'proj-48522357', agentKey: 'proj-48522357:implicit' },
          { taskId: 'gl-ceo-wait', title: 'CEO wait', status: 'waiting', runtimeStatus: 'idle', projectId: 'global', agentKey: 'global:ceo' },
          { taskId: 'gl-imp-run', title: 'Global worker run', subagentRole: 'worker', status: 'running', runtimeStatus: 'busy', projectId: 'global', agentKey: 'global:implicit' },
          { taskId: 'gl-offline', title: 'Global offline', subagentRole: 'worker', status: 'running', runtimeStatus: 'offline', projectId: 'global', agentKey: 'global:implicit' },
        ],
      }),
    },
  });

  const c2 = callWasmJson(ex, { cmd: 'render_surface', surface: 'c2' }).payload.html;
  const shellHtml = hydrated.payload.shellHtml || '';
  assert.ok(c2.includes('1 workers'), `CEO pin row must count only the 1 running global task (excluding waiting/offline): ${c2}`);
  assert.ok(c2.includes('1 worker') && !c2.includes('后台 +1'), `Expanded project row must display 1 worker once on its session row without duplicating on the header: ${c2}`);
  assert.ok(shellHtml.includes('2 Workers'), `Global topbar must conserve CEO (1) + project (1) = 2 running Workers: ${shellHtml}`);
  assert.ok(shellHtml.includes('data-open-drawer="global_workers"'), `Topbar pill must open global_workers drawer: ${shellHtml}`);

  const opened = callWasmJson(ex, {
    cmd: 'dispatch_action',
    include_shell_html: true,
    action: { act: 'open_preview', kind: 'global_workers', target: '' },
  });
  const drawerHtml = opened.payload.shellHtml || '';
  assert.ok(drawerHtml.includes('全局 Workers 分布'), `Drawer title missing: ${drawerHtml}`);
  assert.ok(drawerHtml.includes('data-global-workers-drawer="1"'), `Drawer body missing: ${drawerHtml}`);
  assert.ok(drawerHtml.includes('各项目运行中分布'), `Running section missing: ${drawerHtml}`);
  assert.ok(drawerHtml.includes('等待与排队中（不计入运行中 Workers）'), `Pending section missing: ${drawerHtml}`);
  assert.ok(drawerHtml.includes('data-select-project="proj-48522357"'), `Project jump button missing: ${drawerHtml}`);
});
