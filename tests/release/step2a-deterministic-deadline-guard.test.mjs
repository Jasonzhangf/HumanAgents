import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

test("step 2A: watchdog loop is deadline-only with no background rescue sweeps", () => {
  const source = readFileSync(
    path.join(repoRoot, "crates/ha-runtime/src/patrol_timer_runtime/watchdog/mod.rs"),
    "utf8",
  );
  assert.match(source, /enforce_deterministic_deadlines_at\(chrono::Utc::now\(\)\)/);
  const loopBody = source.slice(source.indexOf("pub(crate) fn spawn_subagent_stall_watchdog"));
  assert.doesNotMatch(loopBody, /inspect_task_anomalies\(/);
  assert.doesNotMatch(loopBody, /detect_stalled_active_tasks\(/);
  assert.doesNotMatch(loopBody, /detect_zombie_lifecycle_tasks_at_with_human_timeouts\(/);
  assert.doesNotMatch(loopBody, /wake_idle_ticket_holder|requeue|send_agent_comm/);
});

test("step 2A: deadline policy is finite table-driven with no rescue action", () => {
  const source = readFileSync(
    path.join(repoRoot, "crates/ha-operators/src/fsm/deadline_guard_op.rs"),
    "utf8",
  );
  assert.match(source, /@table:decisions object=DeadlineGuard module=lifecycle-deadline/);
  assert.match(source, /pub const DEADLINE_GUARD_TABLE/);
  assert.match(source, /FailActiveTurnHardTimeout/);
  assert.match(source, /EscalateHumanWaitFirst/);
  assert.match(source, /EscalateHumanWaitSecond/);
  assert.match(source, /FailReadyForReviewTimeout/);
  assert.doesNotMatch(source, /DeadlineGuardAction::(Requeue|Rescue|RetryStalled|FakeSuccess)/);
});

test("step 2A: ReadyForReview continuation is event-driven at settle and handoff", () => {
  const finalize = readFileSync(
    path.join(repoRoot, "crates/ha-runtime/src/turn_loop/finalize.rs"),
    "utf8",
  );
  assert.match(finalize, /ensure_ready_for_review_continuation\(&snap\)/);
  const mutate = readFileSync(
    path.join(repoRoot, "crates/ha-runtime/src/dispatch/task/mutate.rs"),
    "utf8",
  );
  assert.match(mutate, /ensure_ready_for_review_continuation\(&s\)/);
  assert.doesNotMatch(mutate, /inspect_task_anomalies\(/);
});
