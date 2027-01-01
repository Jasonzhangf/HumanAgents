# Declarative zero-restart hot reload

Verifies Dimension 1: `humanagent-mini` hot-reloads declarative DAGs, policies, and prompts via lock-free `ArcSwap` without restarting, keeps in-flight Turns pinned to `v1`, rejects invalid bundles fail-closed, and rolls back cleanly to `v1`.

## Sub-features

- Lock-free `ArcSwap<DeclarativeSnapshot>` reload via `POST /api/declarative/reload`.
- In-flight Turn epoch pinning (`delayMs`) completing under `v1` while concurrent reload promotes `v2`.
- Fail-closed rejection (HTTP `422 DECLARATIVE_RELOAD_REJECTED`) on cyclic DAG graphs or conflicting policy table overrides without mutating active state.
- Atomic declarative rollback (`POST /api/declarative/rollback`) restoring `v1` with intact task WAL.

## How to get to it (user POV)

Edit declarative overlay files under `<data-root>/declarative/` (`overlay.json`, `policies.json`, `graphs/reasoning_turn.graph.json`), call `POST /api/declarative/reload` (or `humanagent-mini reload`), inspect `GET /api/declarative/status`, execute `POST /api/chat`, and revert with `POST /api/declarative/rollback`.

## Driving it with verify-mini-daemon.sh

Run `bash .agents/skills/verify-mini-daemon/scripts/verify-mini-daemon.sh --mode dim1` from the `mini-daemon` root and inspect `.agents/skills/verify-mini-daemon/evidence/dim1_declarative_hot_reload.json`.

## Gotchas

- `POST /api/declarative/reload` reads the overlay directory `<data-root>/declarative/`; remove invalid test files before writing the valid `v2` overlay.
- Always launch with `--provider-mode fake` or an active ExecutionBackend Sidecar so `POST /api/chat` exercises the full reasoning DAG.
