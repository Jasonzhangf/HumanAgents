# WASM dual-ABI hot swap and mini-rollback

Verifies Dimension 3: `humanagent-mini` loads zero-import `wasm32` chips under both `appsdk-chip-wasm/v1` and legacy `ha_alloc`/`ha_eval` ABIs, automatically rolls back faulty v2 chips to LKG via `mini-rollback`, and supports out-of-band `mini-rollback` CLI recovery for module and kernel slots.

## Sub-features

- Zero-import `wasmi` execution of `wasm_chip_v1.wasm` (`appsdk-chip-wasm/v1`) and `wasm_chip_legacy.wasm` (`legacy_ha_v0`).
- Hot swap of a live WASM slot to `wasm_chip_v2_faulty.wasm` and automatic consecutive-fault LKG rollback (`active.ptr -> lkg.ptr`) with zero impact on core reasoning Turns.
- Standalone logic-free CLI recovery via `mini-rollback status`, `mini-rollback force module:<id> --data-root <DIR>`, and `mini-rollback force kernel --data-root <DIR>`.

## How to get to it (user POV)

Stage `.wasm` artifacts via `POST /api/plugins/{id}/stage` (`wasmPath`, `version`, `activate`, `markLkg`), evaluate via `POST /api/plugins/{id}/wasm/eval`, or run `mini-rollback` directly against an isolated `--data-root`.

## Driving it with verify-mini-daemon.sh

Run `bash .agents/skills/verify-mini-daemon/scripts/verify-mini-daemon.sh --mode dim3` from the `mini-daemon` root and inspect `.agents/skills/verify-mini-daemon/evidence/dim3_wasm_rollback.json`.

## Gotchas

- `plugins/wasm-chips/dist/*.wasm` must be compiled with zero WASI/host imports; `WasmHost` rejects any module declaring imports fail-closed.
- Ensure `markLkg: true` when staging the initial healthy v1 chip so `lkg.ptr` is anchored before testing v2 fault rollback.
