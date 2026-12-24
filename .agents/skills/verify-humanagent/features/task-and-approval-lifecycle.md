# Task and approval lifecycle

Task and approval lifecycle lets a user inspect active and historical tasks, view Organ Journal entries, and verify single-owner execution and HITL interrupt rules.

## Sub-features

- `task-list` lists tasks with status and owner projection via `GET /api/tasks`.
- `task-journal` exposes append-only task journal entries via `GET /api/tasks/{id}/journal`.
- `task-op` dispatches allowed lifecycle operations through `POST /api/op/{resource}/{id}`.

## How to get to it (user POV)

- Open the Task List or Approval Inbox in the WebUI.
- Query `GET /api/tasks` or `GET /api/tasks/{id}/journal` over HTTP.
- Run `humanagent-rs status --project <id> --url <base_url>` in the terminal.

## Driving it with verify-humanagent.sh

Preconditions:

- Isolated server is running with `--provider fake` and `doctor` exits `0`.
- A task has been created through `POST /api/chat` during `drive`.

- **Read tasks after action.** Run `verify-humanagent.sh drive --run-dir <run_dir> --evidence-dir <ev_dir>`. `tasks_after.json` returns HTTP `200` and includes the created task record.
- **Read task detail, journal and approvals inbox.** The same `drive` captures `task_detail.json` (`GET /api/tasks/{id}`, terminal status), `task_journal.json` (`GET /api/tasks/{id}/journal`, at least one entry) and `approvals_inbox.json` (`GET /api/approvals/inbox`, HTTP `200`).
- **Verify ontology gates (contract tests, not empirical drive).** Run `cargo test -p ha-runtime --test ontology_gates` to exercise execution-authority conservation, anti-ping-pong circuit breakers, and approval FIFO rules. The drive manifest marks these as `contractTestsOnly` so they are not mistaken for empirically driven paths.
- **Verify proof survival.** Run `verify-humanagent.sh cleanup --run-dir <run_dir> --evidence-dir <ev_dir>`. Exit code is `0` and `tasks_after.json` plus `manifest.json` remain readable.

## Gotchas

- `task.close(succeeded)` is rejected while child tasks or outgoing Tickets are still in flight.
- Fake provider runs are for isolated empirical verification only and never prove live remote provider availability.
- Do not call internal store setters; inspect state through `/api/tasks` and `/api/tasks/{id}/journal`.
