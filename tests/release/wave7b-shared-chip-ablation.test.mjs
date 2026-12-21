import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');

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

test('Wave 7B blackbox: UI V2 WASM shares ha-types project-scope attribution, inline MC10 401 self-healing, and MC05 patrol trace fold', async () => {
  const wasmBytes = fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'v2', 'ha_ui.wasm'));
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
  const ex = instance.exports;

  callWasmJson(ex, {
    cmd: 'boot',
    viewport_width_px: 1280,
    live_sync: true,
    bootstrap: {
      protocolVersion: 1,
      platform: 'macos',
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

  // 1. 401 unauthorized response must surface MC10 EndpointAccountChip inline on C3 main stream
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
  const c3On401 = callWasmJson(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  assert.match(c3On401, /input-daemon-token/, 'C3 main stream must render MC10 EndpointAccountChip inline on 401 auth issue');

  // Clear 401 by hydrating workspaces & runtime_status with an owner-attributed task (no projectId/agentKey)
  callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'workspaces',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        globalProjects: [{ id: 'global', name: '全局总控', agents: [{ key: 'global:ceo', role: 'ceo', name: 'CEO' }] }],
        workspaces: [
          {
            id: 'ws-1',
            name: 'CoreWS',
            machineId: 'local',
            cwd: '/srv/ha',
            projects: [
              {
                id: 'ha-core',
                name: 'HA Core',
                cwd: '/srv/ha',
                agents: [
                  { key: 'ha-core:explicit', role: 'explicit', name: '交互 Agent' },
                  { key: 'ha-core:implicit', role: 'implicit', name: '隐式编排' },
                ],
              },
            ],
          },
        ],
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
        tasksVersion: 10,
        tasks: [
          {
            taskId: 'owner-only-live-task',
            title: '仅通过 currentOwner 归属项目的委派任务',
            status: 'running',
            currentOwner: 'ha-core:implicit',
            turnCount: 2,
          },
        ],
      }),
    },
  });

  callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'select_project', project_id: 'ha-core' },
  });
  const c3Proj = callWasmJson(ex, { cmd: 'render_surface', surface: 'c3' }).payload.html;
  assert.match(c3Proj, /仅通过 currentOwner 归属项目的委派任务/, 'C3 must attribute currentOwner task via shared_task_in_project_scope');

  callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'open_panel', panel_tab: 'board' },
  });
  const c6Board = callWasmJson(ex, { cmd: 'render_surface', surface: 'c6' }).payload.html;
  assert.match(c6Board, /仅通过 currentOwner 归属项目的委派任务/, 'C6 Board must attribute currentOwner task via shared_task_in_project_scope');

  // 2. Patrol events in C6 must wire MC05 ToolTraceFoldChip (`patrol_trace`)
  callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'patrol_jobs',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        jobs: [{ id: 'job-2h', name: '2h 自愈巡检', intervalSecs: 7200, enabled: true }],
        events: [{ kind: 'patrol.check', summary: '扫描僵尸租约 0 异常' }],
      }),
    },
  });
  callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'open_panel', panel_tab: 'patrol' },
  });
  const c6Patrol = callWasmJson(ex, { cmd: 'render_surface', surface: 'c6' }).payload.html;
  assert.match(c6Patrol, /data-toggle-fold="patrol_trace"/, 'C6 Patrol panel must reuse MC05 ToolTraceFoldChip for patrol event traces');
});

test('Wave 7B netlist reuse audit: zero isolated L1 shared chips (every L1 chip has >= 2 distinct caller modules)', () => {
  const defaultBin = path.join(os.homedir(), '.local', 'bin', 'chip-netlist');
  const netlistBin = process.env.CHIP_NETLIST_BIN || (fs.existsSync(defaultBin) ? defaultBin : 'chip-netlist');
  const res = spawnSync(
    netlistBin,
    ['build', '--root', ROOT, '--strict', '--require-registry', '--enforce-reuse'],
    { encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 },
  );
  assert.equal(res.status, 0, res.stderr || res.stdout);
  const netlist = JSON.parse(res.stdout);
  assert.deepEqual(netlist.topology_errors, []);
  assert.deepEqual(netlist.registry_errors, []);
  assert.deepEqual(netlist.reuse_errors, []);

  function walkRs(dir, out = []) {
    for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
      if (ent.name === 'target') continue;
      const p = path.join(dir, ent.name);
      if (ent.isDirectory()) walkRs(p, out);
      else if (ent.name.endsWith('.rs')) out.push(p);
    }
    return out;
  }

  const rsFiles = walkRs(path.join(ROOT, 'crates')).filter(
    (f) =>
      !f.includes('/tests/') &&
      !f.endsWith('tests.rs') &&
      !f.endsWith('crates/ha-operators/src/shared_chips.rs') &&
      !f.endsWith('crates/ha-operators/src/subjects/mod.rs') &&
      !f.includes('crates/ha-ui/src/micro_chips/') &&
      !f.endsWith('crates/ha-config/src/chip_registry.rs'),
  );
  const contents = rsFiles.map((f) => ({ rel: path.relative(ROOT, f), text: fs.readFileSync(f, 'utf8') }));

  const requiredMultiCallerTokens = [
    ['SharedMainSessionClassifierChip', /shared_main_session_classifier/],
    ['ActorProjectAttributionChip', /actor_project_attribution/],
    ['TaskAncestryWalkerChip', /task_ancestry_walker_chip|task_ancestry_root|task_ancestry_all_closed_with_depth/],
    ['S4TimerWakeSettlementChip', /s4_timer_wake_settlement_chip/],
    ['S4DependencyDependentsSelectorChip', /s4_dependency_dependents_selector_chip/],
    ['SharedFsmTransitionChip', /shared_fsm_transition_chip|ontology_evaluate_transition/],
    ['UiV2ToolTraceFoldChip', /render_tool_trace_fold|ui_v2_tool_trace_fold_chip/],
    ['UiV2EndpointAccountChip', /render_endpoint_account_chip|ui_v2_endpoint_account_chip/],
    ['UiV2BatchTriageListChip', /render_batch_triage_list|ui_v2_batch_triage_list_chip/],
  ];

  for (const [chipId, regex] of requiredMultiCallerTokens) {
    const callers = contents.filter((c) => regex.test(c.text)).map((c) => c.rel);
    assert.ok(
      callers.length >= 2,
      `L1 shared chip ${chipId} must be wired into >= 2 distinct production modules, got ${callers.length}: ${callers.join(', ')}`,
    );
  }
});
