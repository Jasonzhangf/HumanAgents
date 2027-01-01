# Drop-in API/CLI surface and governance gates

Verifies Day-1 zero-debt architectural governance gates (`appsdk verify`, `table_tool.py`, `dagpipe`, `chip-netlist`, `nn-code`, LOC budgets, zero legacy `ha-*` dependencies, zero `let _ =` swallowing) alongside workspace unit/integration tests.

## Sub-features

- Zero `.appsdk/reuse-baseline.json` and `.appsdk/reuse-waivers.json`; `appsdk verify .` passes with `reuse_status: "clean"` and 0 findings.
- Single-file `.rs` LOC <= 1,000 across `crates/` and `plugins/`; `crates/mini-rollback/src` production LOC <= 300; zero duplicated RPC loops outside `plugins/common/`.
- All 4 SESE `dagpipe` graphs valid, `table_tool.py` strict check & extract passing, `chip-netlist --strict --require-registry --enforce-reuse --enforce-zero-branch` passing, `nn-code check --compact` passing (0 violations), and `cargo test --workspace --lib --bins --tests` passing.

## How to get to it (user POV)

Run `bash scripts/check-governance.sh` and `cargo test --workspace --lib --bins --tests` from the `mini-daemon` workspace root.

## Driving it with verify-mini-daemon.sh

Run `bash .agents/skills/verify-mini-daemon/scripts/verify-mini-daemon.sh --mode gov` from the `mini-daemon` root and inspect `.agents/skills/verify-mini-daemon/evidence/governance.json`.

## Gotchas

- Use `cargo test --workspace --lib --bins --tests` (skipping doctests when the host `rustdoc` wrapper differs from `cargo`).
- Keep `Cargo.lock` locked and offline-compatible (`~/.cargo/bin/cargo` enforces `--locked --offline`).
