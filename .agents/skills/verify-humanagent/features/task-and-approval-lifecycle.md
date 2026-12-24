# Task and approval lifecycle

Task and approval lifecycle lets a user inspect active and historical tasks, observe HITL interrupts in the Approval Inbox, resolve or reject human decisions through the unified command gateway and V2 inline cards, and block resurrection of closed terminal tasks.

## Sub-features

- `hitl-interrupt-and-inbox` transitions `[ask]` / `[block]` tasks into `waiting` / `blocked` with `pendingApproval` and surfaces them in `GET /api/approvals/inbox`.
- `approval-resolution-and-journal` resolves pending decisions via `POST /api/op/task/{id}` (`op: "approve"` or `op: "reject"`), drives the task to `succeeded` or `failed`, and records `task.waiting` + `task.approval_resolved` in `GET /api/tasks/{id}/journal`.
- `guarded-terminal-resume` refuses `POST /api/op/task/{id}` (`op: "resume"`) on terminal `closed` tasks with HTTP `400` and zero `task.resumed` journal side effects.
- `delegated-wait-deadline-parity` keeps waiting shared `:explicit` main sessions alive when waiting on live delegated `:implicit` Leads, cross-project outgoing Tickets, pending timers, or non-cancelled pending `ManagedExecJob` records via `UNRESOLVED_WAIT_ADMISSION_TABLE`, and settles cancelled `ManagedExecJob` records immediately via `MANAGED_EXEC_STATUS_POLICY_TABLE` without trapping leaf workers in `Waiting` (locked by compile-time gate `[G7]` in `crates/ha-runtime/build.rs`).
- `unified-pause-ssot-and-pruning` stores global, project, and agent pause state in the single authoritative `inference-pause.json` ledger governed by `PAUSE_SCOPE_RECONCILE_TABLE` and `PAUSE_ENTRY_DISPOSITION_TABLE`, migrating/removing legacy `paused-tasks.json` and pruning stale/closed/missing task IDs on boot recovery (locked by compile-time gate `[G8a]`).
- `task-bound-timer-anti-starvation` distinguishes task-bound one-shot timers (`is_task_bound = true`) from slot-scoped recurring timers (`is_task_bound = false`) inside `TIMER_FIRE_ADMISSION_TABLE` / `s4_timer_wake_settlement_chip` so busy sibling workers on multi-concurrency `:implicit` slots cannot starve a task-bound timer wakeup (locked by compile-time gate `[G8b]`).
- `telemetry-disabled-and-inbox-reconcile` removes `<turn-telemetry>` tail injection from outbound LLM requests (`[G9a]`), silences zero-subscriber SSE broadcast drop stderr logs (`[G9b]`), populates `ref_task_id` / `ref_ticket_id` from boot-recovery `dedupeKey` prefixes, settles claimed inbox items on `Waiting` / `Succeeded` / `ReadyForReview` / `Closed` turn finalization via `INBOX_FINALIZE_SETTLE_TABLE`, and reconciles stale/zombie `agent-inbox.json` entries via `INBOX_RECONCILE_TABLE` and `INBOX_CONSUMABLE_ROLE_TABLE`.

## How to get to it (user POV)

- Submit a task requiring human confirmation, inspect the inline decision card or Approval Inbox drawer in V2 WebUI, and submit an approval reply or rejection.
- Query `GET /api/approvals/inbox`, `GET /api/tasks/{id}`, and `GET /api/tasks/{id}/journal`, and dispatch `POST /api/op/task/{id}` over HTTP.

## Driving it with verify-humanagent.sh

Preconditions:

- Isolated server is running with `--provider fake` and `doctor` exits `0`.
- An isolated project `<proj_id>` has been onboarded during `drive`.

- **Trigger HITL interrupt.** `verify-humanagent.sh drive` creates an `[ask]` task on `<proj_id>:explicit`, waits for `status` in `waiting`/`blocked`, and captures `approvals_pre_crash.json` and `approvals_inbox.json` confirming `<hitl_tid>` is listed for human decision.
- **Resolve approval and verify audit trail.** `drive` posts `{"op":"approve","decision":"approve","actor":"human","note":"JSON 持久化归档格式"}` to `/api/op/task/<hitl_tid>` (`hitl_approve_response.json`, HTTP `200`), waits for `succeeded`, and verifies `task.created`, `task.waiting`, and `task.approval_resolved` in `hitl_task_journal.json`. `pnpm run e2e:ui:v2` additionally drives both inline custom approval and `[data-task-act="reject"]` rejection in a real browser.
- **Verify guarded resume refusal.** `drive` posts `{"op":"resume"}` against the closed `<hitl_tid>` (`reject_terminal_resume.json`) and asserts HTTP `400`.
- **Verify delegated wait deadline parity & exec cancel settlement.** Run `cargo test -p ha-operators --test wait_guard_and_managed_exec_policy_whitebox` (exhaustive truth-table verification of `UNRESOLVED_WAIT_ADMISSION_TABLE`, `MANAGED_EXEC_STATUS_POLICY_TABLE`, and `MANAGED_EXEC_PENDING_TABLE`) and `cargo test -p ha-runtime --test deadline_guard_wait_parity_blackbox --test compile_gate_contract` (verifies waiting `:explicit` -> `:implicit` Lead, outgoing Ticket, and pending timer survive `enforce_deterministic_deadlines_at(now + 2400s)`, genuine orphaned wait still closes with `delegatedPeers=0` diagnostic counts, `exec.cancel` frees `turn.end` immediately, and `[G7]` rejects handwritten wait/pending/delivered branches at compile time).
- **Verify unified pause SSOT & task-bound timer anti-starvation.** Run `cargo test -p ha-operators --test pause_ssot_and_timer_admission_whitebox` (exhaustive truth-table verification of `PAUSE_SCOPE_RECONCILE_TABLE`, `PAUSE_ENTRY_DISPOSITION_TABLE`, and `TIMER_FIRE_ADMISSION_TABLE` via `s4_timer_wake_settlement_chip`) and `cargo test -p ha-runtime --test pause_ssot_and_timer_starvation_blackbox` (verifies a 1s task-bound timer fires while a sibling `:implicit` worker stays running, global pause/resume writes only `inference-pause.json`, project resume prunes global frozen tasks, legacy `paused-tasks.json` migrates and prunes dead/closed IDs on boot, and `[G8]` blocks split pause ledgers and whole-slot busy checks on task-bound timers).

## Gotchas

- Never mutate task state via internal Rust store helpers during empirical verification; drive transitions exclusively through `/api/tasks`, `/api/chat`, and `/api/op/task/{id}`.
- Internal agent-to-agent escalations (`requiresHuman: false`) are routed to `<projectId>:explicit` and intentionally omitted from the human Approval Inbox.
- Resuming an already closed terminal task is rejected by design (`400 Bad Request`).
