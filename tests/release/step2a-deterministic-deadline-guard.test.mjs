import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync, existsSync } from "node:fs";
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

test("step 2A: background rescue engines are physically removed and only explicit diagnostics remain", () => {
  assert.equal(
    existsSync(path.join(repoRoot, "crates/ha-operators/src/subjects/s7_watchdog_repair_plan")),
    false,
    "s7_watchdog_repair_plan module must be deleted",
  );
  assert.equal(
    existsSync(path.join(repoRoot, "crates/ha-runtime/src/patrol_timer_runtime/watchdog/anomaly_repair.rs")),
    false,
    "anomaly_repair background sweep must be deleted",
  );
  const watchdog = readFileSync(
    path.join(repoRoot, "crates/ha-runtime/src/patrol_timer_runtime/watchdog/mod.rs"),
    "utf8",
  );
  assert.doesNotMatch(watchdog, /mod anomaly_repair/);
  const bootstrap = readFileSync(
    path.join(repoRoot, "crates/ha-runtime/src/boot_recovery.rs"),
    "utf8",
  );
  assert.match(bootstrap, /reconcile_global_ticket_and_bug_states\(\)/);
  const tickets = readFileSync(path.join(repoRoot, "crates/ha-runtime/src/tickets.rs"), "utf8");
  assert.doesNotMatch(tickets, /apply_ticket_holder_watchdog_plans/);
  const resourceOp = readFileSync(path.join(repoRoot, "crates/ha-server/src/routes/resource_op.rs"), "utf8");
  assert.match(resourceOp, /dispatch_stall_inspection/);
});

test("step 2A: five forward liveness edges are welded without watchdog", () => {
  const read = (p) => readFileSync(path.join(repoRoot, p), "utf8");
  // (1) terminal exits wake DAG dependents
  for (const [file, needle] of [
    ["crates/ha-runtime/src/dispatch/task/close_turn.rs", "wake_dependency_dependents"],
    ["crates/ha-runtime/src/task_archive.rs", "wake_dependency_dependents"],
    ["crates/ha-runtime/src/escalation/approval.rs", "wake_dependency_dependents"],
    ["crates/ha-runtime/src/task_lifecycle/transitions.rs", "wake_dependency_dependents(stopped_id)"],
    ["crates/ha-runtime/src/turn_loop/finalize.rs", "wake_dependency_dependents(&snap.task_id)"],
  ]) {
    assert.match(read(file), new RegExp(needle.replace(/[()]/g, "\\$&")), `${file} must call ${needle}`);
  }
  // (2) handoff RFR directly wakes target owner with park_on_approval_wait
  const mutate = read("crates/ha-runtime/src/dispatch/task/mutate.rs");
  assert.match(mutate, /wake_idle_ticket_holder_for_delivery\(\s*to,/);
  assert.match(mutate, /handoff_ready_for_review/);
  // (3) parent cannot wake fallback
  const coupling = read("crates/ha-operators/src/fsm/object_coupling_table.rs");
  assert.match(coupling, /parent_cannot_wake/);
  const finalize = read("crates/ha-runtime/src/turn_loop/finalize.rs");
  assert.match(finalize, /parent_cannot_wake/);
  assert.match(finalize, /closedAfterParentConsumedDelivery/);
  // (4) coalesce tail flush + boot waiting-without-approval unfinished turn
  const lifecycle = read("crates/ha-runtime/src/task_lifecycle/mod.rs");
  assert.match(lifecycle, /flush_parent_coalesced_wake_if_last_child/);
  const boot = read("crates/ha-runtime/src/boot_recovery.rs");
  assert.match(boot, /snap\.status == TaskStatus::Waiting && snap\.pending_approval\.is_none\(\)/);
  // (5) ticket immediate wake + boot-only reconcile
  const tickets = read("crates/ha-runtime/src/tickets.rs");
  assert.match(tickets, /ticket_has_active_linked_task/);
  assert.match(tickets, /rec\.from_agent_key != rec\.assignee_agent_key/);
});
