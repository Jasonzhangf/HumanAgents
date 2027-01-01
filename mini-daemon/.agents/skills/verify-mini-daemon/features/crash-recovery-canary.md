# Crash recovery, shadow canary, UI swap, and LKG rollback

Verifies Dimension 5: `humanagent-mini` survives mid-flight `SIGKILL` with lease epoch reconciliation, poison-pill quarantine, and forward-schema unknown-field preservation, operates as a drop-in canary over a sanitized shadow `~/.humanagent` layout, swaps static UI live (`--ui-only`), and enforces Commit-Confirmed / 1-click LKG rollback.

## Sub-features

- Mid-flight `SIGKILL` followed by clean restart on the same data root with `boot_recovery` requeuing healthy `Running` tasks, bumping `ownerEpoch`, quarantining poison-pill tasks (`crashCount >= 3`), and skipping corrupt/truncated JSONL tails.
- Forward-schema unknown-field preservation (`futureFieldX`, nested unknown objects) across `TaskSnapshot` and `BugRecord` WAL roundtrips.
- Sanitized shadow `~/.humanagent` drop-in canary verifying HTTP (`/api/state/snapshot`, `/api/system/ui-schema`, `/api/op/{resource}/{id}`, `/api/query/{resource}/{view}`) and CLI (`status`, `projects`, `history`, `bugs`, `doctor`) parity.
- Live zero-restart `--ui-only` swap (`POST /api/ui/swap`) immediately serving updated `index.html` at `GET /`.
- Commit-Confirmed expired-deadline boot rollback + healthy probation confirmation + `POST /api/rollback/force` (`kernel`) 1-click LKG rollback.

## How to get to it (user POV)

Run `humanagent-mini serve --data-root <SHADOW> --ui-root <UI_DIR> --port 0 --provider-mode fake`, exercise HTTP/SSE/UI endpoints and CLI inspection commands (`humanagent-mini status|projects|history|bugs --data-root <SHADOW>`), swap UI via `POST /api/ui/swap`, and trigger rollback via `POST /api/rollback/force` or `mini-rollback`.

## Driving it with verify-mini-daemon.sh

Run `bash .agents/skills/verify-mini-daemon/scripts/verify-mini-daemon.sh --mode dim5` from the `mini-daemon` root and inspect `.agents/skills/verify-mini-daemon/evidence/dim5_crash_canary.json`.

## Gotchas

- Never copy secrets or credentials into the shadow fixture, and never touch live `~/.humanagent`.
- `SIGKILL` must target ONLY the exact recorded daemon PID from `<run-dir>/pids/`.
