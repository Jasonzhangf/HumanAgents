# Real ~/.humanagent read-only shadow compatibility

Verifies Dimension 6: `humanagent-mini` boots directly on a sanitized shadow copy of real `~/.humanagent` (`tasks/<id>/journal.jsonl` files without `snapshot.json`, sanitized `config.toml` structure, `bugs.jsonl`, `tickets.jsonl`, `swarm-boards/`, and `workspaces.json`), folds legacy journals cleanly, serves drop-in `/api/health`, `/api/state/snapshot` (`sinceVersion` unchanged short-circuit), `/api/system/ui-schema`, and `/api/projects/{id}/swarm-board` with zero `501 DEFERRED_DOMAIN` responses.

## Sub-features

- Sanitized read-only shadow copy of real `~/.humanagent/tasks/<id>/journal.jsonl` files (strictly without `snapshot.json`, zero secrets copied, live `~/.humanagent` untouched).
- Legacy `journal.jsonl`-only task folding via `mini_store::rebuild_snapshot_with_folder` + `mini_operators::fold_journal_event_to_status`.
- Drop-in `GET /api/health` (`engine: "rust"`, `bootReady: true`, `nodeId`, `role`), `GET /api/state/snapshot` (`tasksVersion`, `projection`, `sinceVersion` -> `unchanged: true`), and `GET /api/system/ui-schema` parity.
- Real shadow `swarm-board` and `tickets.jsonl` read/write parity (`GET /api/projects/{id}/swarm-board`, `POST /api/op/ticket/{id}`, `POST /api/op/bug/{id}` with `bug.dispatch_ticket`) returning HTTP `200` with zero `501 DEFERRED_DOMAIN`.

## How to get to it (user POV)

Launch `humanagent-mini serve --data-root <SHADOW_DIR> --port 0 --provider-mode fake`, query `/api/health`, `/api/state/snapshot`, `/api/state/snapshot?sinceVersion=<V>`, `/api/system/ui-schema`, `/api/tasks`, `/api/projects/{id}/swarm-board`, and `POST /api/op/ticket/{id}`.

## Driving it with verify-mini-daemon.sh

Run `bash .agents/skills/verify-mini-daemon/scripts/verify-mini-daemon.sh --mode dim6` from the `mini-daemon` root and inspect `.agents/skills/verify-mini-daemon/evidence/dim6_real_shadow_compat.json`.

## Gotchas

- Never write into live `~/.humanagent` and never copy API keys, tokens, or `config.toml` secrets into the shadow directory or saved evidence.
- Verify that copied shadow task directories contain only `journal.jsonl` (no `snapshot.json`) so journal-fold reconstruction is genuinely exercised.
