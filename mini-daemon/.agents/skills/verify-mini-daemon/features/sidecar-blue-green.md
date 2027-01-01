# Sidecar blue/green drain and SemVer gate

Verifies Dimension 2: `humanagent-mini` runs multiple real Sidecar plugins concurrently, performs blue/green v1->v2 drain on `plugin-http-llm` while keeping in-flight slow RPCs and sibling `plugin-patrol` uninterrupted, and rejects incompatible `protocol_major` Sidecars fail-closed before activation.

## Sub-features

- Concurrent real Sidecar UDS processes (`plugin-http-llm` + `plugin-patrol`) managed by `PluginHost`.
- Blue/green upgrade from `HA_PLUGIN_VERSION=1.0.0` to `2.0.0` while an in-flight slow RPC (`delayMs`) completes cleanly on v1.
- Zero interruption on sibling Sidecar (`GET /api/patrol/status` and `patrol.tick` succeed continuously).
- Fail-closed SemVer handshake rejection (`HTTP 409 INCOMPATIBLE_PLUGIN`) when staging `HA_PLUGIN_PROTOCOL_MAJOR=99`, preserving active `v2.0.0`.

## How to get to it (user POV)

Stage real Sidecar plugins with `POST /api/plugins/{id}/stage`, invoke RPCs via `POST /api/plugins/{id}/rpc` and plugin routes (`/api/patrol/status`), record rehearsal receipts via `POST /api/plugins/{id}/rehearse`, promote via `POST /api/plugins/{id}/promote`, and verify state via `GET /api/plugins`.

## Driving it with verify-mini-daemon.sh

Run `bash .agents/skills/verify-mini-daemon/scripts/verify-mini-daemon.sh --mode dim2` from the `mini-daemon` root and inspect `.agents/skills/verify-mini-daemon/evidence/dim2_sidecar_blue_green.json`.

## Gotchas

- `plugin-http-llm` supports offline deterministic echo responses when staged with `"env": {"HA_ECHO_MODE": "1"}` and real slow-RPC draining via `"delayMs"` / `HA_PLUGIN_SLOW_RPC_MS`.
- Keep UDS socket paths short under `/Volumes/extension/tmp/humanagent/` to avoid macOS `sun_path` 104-byte limits.
