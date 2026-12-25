# `web/src/contract/generated` (read-only)

TypeScript contracts generated from Rust `ha-types` definitions that opt into `ts-rs`
behind the optional `ts-export` feature.

- Regenerate: `pnpm run contract:export` (runs `cargo test -p ha-types --features ts-export export_bindings` with `TS_RS_EXPORT_DIR` pointed here).
- Drift gate: `pnpm run verify:contract` re-exports and fails when `git diff --exit-code -- web/src/contract/generated` is non-empty.
- Never edit files in this directory by hand: change the Rust type and regenerate.