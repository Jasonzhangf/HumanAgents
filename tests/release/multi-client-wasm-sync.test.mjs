import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { computeWasmUiBundleReport, syncBundleToDirectory } from '../../scripts/sync-client-wasm-ui.mjs';

const ROOT = path.resolve(import.meta.dirname, '..', '..');

const FORBIDDEN_BLUE_HEX_RE = /#(3b82f6|60a5fa|2563eb|1d4ed8|1e3a8a|1e40af|0f172a|1e293b|334155|0284c7|0ea5e9)\b/i;

const EXPECTED_UI_V2_REGISTERED_CHIPS = [
  // L0 shared UI atomic primitives (fan-in >= 2 across L1/L2 UI circuits)
  'ui_l0_view_guard',
  'ui_l0_dom_projection',
  // L1 registered shared micro-chips (MC01..MC11)
  'UiV2StatusSemanticChip',
  'UiV2PlanarGroupListChip',
  'UiV2PillTabStripChip',
  'UiV2BentoGridPickerChip',
  'UiV2ToolTraceFoldChip',
  'UiV2PresentDeliverableChip',
  'UiV2TaskActionStripChip',
  'UiV2BatchTriageListChip',
  'UiV2ProviderModelPickerChip',
  'UiV2EndpointAccountChip',
  'UiV2McpPickerChip',
  // L2 registered composite surface circuits (C1..C7)
  'UiV2AppShellCircuit',
  'UiV2SpaceIndexCircuit',
  'UiV2BorderlessStreamCircuit',
  'UiV2ComposerInjectCircuit',
  'UiV2CeoPulseCkptCircuit',
  'UiV2ProjectGlobalPanelsCircuit',
  'UiV2DualLayerSettingsCircuit',
];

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

test('zero blue hex tokens across docs/ui/v2, crates/ha-ui, and all 4 native client shells (macOS, iOS, Android, HarmonyOS)', () => {
  const scanRoots = [
    path.join(ROOT, 'docs', 'ui', 'v2'),
    path.join(ROOT, 'crates', 'ha-ui', 'src'),
    path.join(ROOT, 'clients', 'macos', 'Sources'),
    path.join(ROOT, 'clients', 'ios', 'Sources'),
    path.join(ROOT, 'clients', 'android', 'app', 'src', 'main'),
    path.join(ROOT, 'clients', 'harmony', 'entry', 'src', 'main'),
  ];
  const exts = ['.html', '.css', '.rs', '.swift', '.kt', '.xml', '.ets', '.ts', '.json'];
  const violations = [];

  for (const dir of scanRoots) {
    for (const file of walkSourceFiles(dir, exts)) {
      const text = fs.readFileSync(file, 'utf8');
      const m = text.match(FORBIDDEN_BLUE_HEX_RE);
      if (m) {
        violations.push(`${path.relative(ROOT, file)} -> ${m[0]}`);
      }
    }
  }
  assert.deepEqual(violations, [], `Monochrome UI V2 forbids blue tokens across /v2/ & 4 native clients: ${violations.join(', ')}`);
});

test('V1 production UI remains intact at docs/ui while V2 coexists under docs/ui/v2', () => {
  assert.equal(fs.existsSync(path.join(ROOT, 'docs', 'ui', 'index.html')), true);
  assert.equal(fs.existsSync(path.join(ROOT, 'docs', 'ui', 'app.js')), true);
  assert.equal(fs.existsSync(path.join(ROOT, 'docs', 'ui', 'v2', 'index.html')), true);
  assert.equal(fs.existsSync(path.join(ROOT, 'docs', 'ui', 'v2', 'ha_ui.wasm')), true);
});

test('all UI V2 L0/L1 micro-chips and L2 surface circuits are registered in @table:chips and pass chip-netlist strict reuse audit with zero dead chips', () => {
  const defaultBin = path.join(os.homedir(), '.local', 'bin', 'chip-netlist');
  const netlistBin = process.env.CHIP_NETLIST_BIN || (fs.existsSync(defaultBin) ? defaultBin : 'chip-netlist');
  const res = spawnSync(
    netlistBin,
    ['build', '--root', ROOT, '--strict', '--require-registry', '--enforce-reuse'],
    { encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 },
  );
  assert.equal(res.status, 0, `chip-netlist strict registry & reuse check failed: ${res.stderr || res.stdout}`);
  const netlist = JSON.parse(res.stdout);
  assert.deepEqual(netlist.topology_errors, []);
  assert.deepEqual(netlist.registry_errors, []);
  assert.deepEqual(netlist.reuse_errors, []);

  const registeredIds = new Set(netlist.chip_registry.map((r) => r.chip_id));
  for (const id of EXPECTED_UI_V2_REGISTERED_CHIPS) {
    assert.equal(registeredIds.has(id), true, `missing registered UI V2 chip in @table:chips: ${id}`);
  }

  const haUiCircuits = netlist.circuits.filter((c) => c.file.startsWith('crates/ha-ui/'));
  assert.equal(haUiCircuits.length, 18, `expected 18 compiled L1+L2 circuits in crates/ha-ui, got ${haUiCircuits.length}`);
});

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
  }

  const report = computeWasmUiBundleReport(ROOT);
  assert.equal(report.uiVersion, '2.0.0-wasm');
  assert.ok(report.assets['ha_ui.wasm'].bytes >= 50_000);

  const tmpDest = fs.mkdtempSync(path.join(os.tmpdir(), 'ha-offline-ui-v2-'));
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
  assert.deepEqual(sseInlineTask.payload.httpEffects || [], []);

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

test('Wave 6A parity & mutual V1<->V2 context switch: MCP opt-in picker, Provider 32k/role routing, Swarm concurrency/berserk, chat_queue ops, session_remove, and Web Speech', async () => {
  const v1IndexHtml = fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'index.html'), 'utf8');
  const v1SettingsEvents = fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'events', 'settings-events.js'), 'utf8');
  const v1RuntimeSync = fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'operators', 'runtime-sync.js'), 'utf8');
  const v2IndexHtml = fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'v2', 'index.html'), 'utf8');

  assert.match(v1IndexHtml, /data-switch-ui-v2/, 'V1 toolbar must provide V2 preview switch button');
  assert.match(v1SettingsEvents, /data-switch-ui-v2/, 'V1 settings-events must navigate to /v2/?project=...&agent=...');
  assert.match(v1RuntimeSync, /params\.get\(['"]project['"]\)/, 'V1 runtime-sync must honor ?project= / ?agent= handoff query params');
  assert.match(v2IndexHtml, /params\.get\(['"]project['"]\)/, 'V2 index.html must honor ?project= / ?agent= handoff query params');
  assert.match(v2IndexHtml, /SpeechRecognition|webkitSpeechRecognition/, 'V2 index.html must integrate Web Speech API for voice input');

  const wasmBytes = fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'v2', 'ha_ui.wasm'));
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
  const ex = instance.exports;

  const boot = callWasmJson(ex, { cmd: 'boot', viewport_width_px: 1280, live_sync: true });
  assert.ok(boot.payload.httpEffects.some((e) => e.tag === 'mcp_servers'));
  assert.ok(boot.payload.httpEffects.some((e) => e.tag === 'providers_config'));

  const sel = callWasmJson(ex, {
    cmd: 'dispatch_action',
    include_shell_html: true,
    action: { act: 'select_session', agent_key: 'ha-core:implicit' },
  });
  assert.match(sel.payload.shellHtml, /href="\/\?project=ha-core&amp;agent=ha-core%3Aimplicit"/);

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
