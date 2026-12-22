import test from "node:test";
import assert from "node:assert/strict";
import "./hydrate-ui-schema.mjs";
import {
  resolveSessionRoleUiPolicy,
  resolveSlashCommandsForAgent,
} from "../../docs/ui/operators/session-role-policy-chips.js";
import { resolveDelegatedStepOutcome } from "../../docs/ui/operators/session-stream-chips.js";
import {
  resolveLiveToolPhaseMeta,
  resolveLiveMilestoneKindMeta,
} from "../../docs/ui/components/live-delegated-feed.js";
import { resolveBoardTaskTerminalKey } from "../../docs/ui/operators/board-projection-chips.js";

test("batch 12 whitebox: session policy derives strip/create/archive from backend fields", () => {
  assert.deepEqual(
    {
      show: resolveSessionRoleUiPolicy("global:ceo").showSessionStrip,
      kind: resolveSessionRoleUiPolicy("global:ceo").createKind,
      label: resolveSessionRoleUiPolicy("global:ceo").createLabel,
      archive: resolveSessionRoleUiPolicy("global:ceo").allowArchiveMain,
    },
    { show: true, kind: "sub", label: "+ 子会话", archive: false },
  );
  for (const role of ["explicit", "tech_master"]) {
    const policy = resolveSessionRoleUiPolicy(`proj:${role}`);
    assert.equal(policy.showSessionStrip, true);
    assert.equal(policy.createKind, "new");
    assert.equal(policy.allowArchiveMain, true);
  }
  assert.equal(resolveSessionRoleUiPolicy("proj:implicit").showSessionStrip, false);
  assert.deepEqual(
    resolveSlashCommandsForAgent("global:ceo").map((c) => c.cmd),
    ["/side", "/new", "/compact", "/clear"],
  );
  assert.deepEqual(
    resolveSlashCommandsForAgent("proj:explicit").map((c) => c.cmd),
    ["/new", "/compact", "/clear"],
  );
  assert.deepEqual(
    resolveSlashCommandsForAgent("proj:implicit").map((c) => c.cmd),
    ["/compact", "/clear", "/new"],
  );
});

test("batch 12 whitebox: delegated outcome, tool phase and milestone labels are table-keyed", () => {
  assert.equal(resolveDelegatedStepOutcome("succeeded").icon, "✓");
  assert.equal(resolveDelegatedStepOutcome("rejected").stCls, "is-fail");
  assert.equal(resolveDelegatedStepOutcome("stopped").icon, "■");
  assert.equal(resolveDelegatedStepOutcome("other").icon, "●");
  assert.equal(resolveLiveToolPhaseMeta("running").rowCls, "is-running");
  assert.equal(resolveLiveToolPhaseMeta("failed").icon, "✗");
  assert.equal(resolveLiveToolPhaseMeta("ok").rowCls, "is-ok");
  assert.equal(resolveLiveMilestoneKindMeta("problem").priority, 0);
  assert.equal(resolveLiveMilestoneKindMeta("handoff").handoffTo, "已交接等待验收");
  assert.equal(resolveLiveMilestoneKindMeta("completed").headlineFallback, "已完成");
  assert.equal(resolveBoardTaskTerminalKey({ status: "failed" }), "failed");
  assert.equal(resolveBoardTaskTerminalKey({ businessStatus: "stopped" }), "stopped");
});