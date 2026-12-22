import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";
import "../ui/hydrate-ui-schema.mjs";

import {
  resolveSessionRoleUiPolicy,
  resolveSlashCommandsForAgent,
  SESSION_CREATE_ACTION_TABLE,
  SLASH_COMMAND_SETS_TABLE,
} from "../../docs/ui/operators/session-role-policy-chips.js";
import {
  resolveDelegatedStepOutcome,
  UI_DELEGATED_STEP_OUTCOME_TABLE,
} from "../../docs/ui/operators/session-stream-chips.js";
import {
  resolveLiveToolPhaseMeta,
  resolveLiveMilestoneKindMeta,
  LIVE_TOOL_PHASE_TABLE,
  LIVE_MILESTONE_KIND_TABLE,
} from "../../docs/ui/components/live-delegated-feed.js";
import {
  BOARD_TERMINAL_KEY_SOURCE_TABLE,
  resolveBoardTaskTerminalKey,
} from "../../docs/ui/operators/board-projection-chips.js";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("batch 12: session role policy is consumed from hydrated backend session policy table", () => {
  const ceo = resolveSessionRoleUiPolicy("global:ceo");
  assert.equal(ceo.showSessionStrip, true);
  assert.equal(ceo.isSingleMain, true);
  assert.equal(ceo.createKind, "sub");
  assert.equal(ceo.createLabel, "+ 子会话");
  assert.equal(ceo.allowArchiveMain, false);

  for (const role of ["explicit", "tech_master"]) {
    const policy = resolveSessionRoleUiPolicy(`proj:${role}`);
    assert.equal(policy.showSessionStrip, true, role);
    assert.equal(policy.isMultiSession, true, role);
    assert.equal(policy.createKind, "new", role);
    assert.equal(policy.createLabel, "+ 新会话", role);
    assert.equal(policy.allowArchiveMain, true, role);
  }

  for (const role of ["implicit", "auditor", "memory", "patrol"]) {
    const policy = resolveSessionRoleUiPolicy(`proj:${role}`);
    assert.equal(policy.showSessionStrip, false, role);
    assert.equal(policy.createKind, "", role);
    assert.equal(policy.allowArchiveMain, false, role);
  }
  assert.ok(SESSION_CREATE_ACTION_TABLE.length >= 3);

  const ceoSlash = resolveSlashCommandsForAgent("global:ceo").map((c) => c.cmd);
  assert.deepEqual(ceoSlash, ["/side", "/new", "/compact", "/clear"]);
  const explicitSlash = resolveSlashCommandsForAgent("proj:explicit").map((c) => c.cmd);
  assert.deepEqual(explicitSlash, ["/new", "/compact", "/clear"]);
  const implicitSlash = resolveSlashCommandsForAgent("proj:implicit").map((c) => c.cmd);
  assert.deepEqual(implicitSlash, ["/compact", "/clear", "/new"]);
  assert.ok(SLASH_COMMAND_SETS_TABLE.length >= 3);

  for (const rel of [
    "docs/ui/events/session/composer-events.js",
    "docs/ui/views/sidebar-view.js",
    "docs/ui/views/session/task-header.js",
  ]) {
    const src = readFileSync(path.join(repoRoot, rel), "utf8");
    assert.doesNotMatch(src, /roleSeg\s*===\s*['"](?:ceo|explicit|tech_master)['"]/, rel);
    assert.doesNotMatch(src, /role\s*===\s*['"](?:ceo|explicit|tech_master)['"]/, rel);
    assert.match(src, /session-role-policy-chips\.js/, `${rel} must consume shared session-role policy helper`);
  }
});

test("batch 12: delegated step outcome and live tool phase use presentation tables", () => {
  assert.equal(resolveDelegatedStepOutcome("succeeded").icon, "✓");
  assert.equal(resolveDelegatedStepOutcome("verified_delivered").icon, "✓");
  assert.equal(resolveDelegatedStepOutcome("failed").icon, "✕");
  assert.equal(resolveDelegatedStepOutcome("rejected").stCls, "is-fail");
  assert.equal(resolveDelegatedStepOutcome("stopped").icon, "■");
  assert.equal(resolveDelegatedStepOutcome("unknown_phase").icon, "●");
  assert.equal(resolveDelegatedStepOutcome("unknown_phase").stCls, "is-other");
  assert.ok(UI_DELEGATED_STEP_OUTCOME_TABLE.length >= 4);

  assert.equal(resolveLiveToolPhaseMeta("running").rowCls, "is-running");
  assert.equal(resolveLiveToolPhaseMeta("failed").icon, "✗");
  assert.equal(resolveLiveToolPhaseMeta("weird").rowCls, "is-ok");
  assert.ok(LIVE_TOOL_PHASE_TABLE.length >= 3);

  assert.equal(resolveLiveMilestoneKindMeta("problem").priority, 0);
  assert.equal(resolveLiveMilestoneKindMeta("active").priority, 1);
  assert.equal(resolveLiveMilestoneKindMeta("handoff").handoffTo, "已交接等待验收");
  assert.equal(resolveLiveMilestoneKindMeta("completed").handoffTo, "结果已交回上级");
  assert.equal(resolveLiveMilestoneKindMeta("completed").headlineFallback, "已完成");
  assert.ok(LIVE_MILESTONE_KIND_TABLE.length >= 4);
});

test("batch 12: board terminal key source priority is table-driven", () => {
  assert.deepEqual(
    BOARD_TERMINAL_KEY_SOURCE_TABLE.map((row) => row.field),
    ["terminalOutcome", "status", "businessStatus"],
  );
  assert.equal(resolveBoardTaskTerminalKey({ terminalOutcome: "stopped", status: "failed" }), "stopped");
  assert.equal(resolveBoardTaskTerminalKey({ terminalOutcome: "succeeded", status: "failed" }), "failed");
  assert.equal(resolveBoardTaskTerminalKey({ businessStatus: "stopped" }), "stopped");
  assert.equal(resolveBoardTaskTerminalKey({ status: "succeeded" }), "");
});

test("batch 12: table audit stays at zero errors/warnings", () => {
  const tableTool =
    process.env.TABLE_TOOL ||
    path.join(process.env.HOME || "", ".agents/skills/table-driven-architecture/scripts/table_tool.py");
  const res = spawnSync(
    "python3",
    [tableTool, "audit", "--root", ".", "--live", "--check-code", "--strict"],
    { cwd: repoRoot, encoding: "utf8", timeout: 120_000, maxBuffer: 64 * 1024 * 1024 },
  );
  const output = `${res.stdout}\n${res.stderr}`;
  assert.equal(res.status, 0, output);
  assert.match(output, /Audit result: 0 errors, 0 warnings/, output);
});