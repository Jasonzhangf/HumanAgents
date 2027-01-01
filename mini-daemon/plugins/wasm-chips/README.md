# Isolated `wasm32-unknown-unknown` Wasm Operator Chips

Each directory under `plugins/wasm-chips/` is a standalone `cdylib` crate compiled specifically for `--target wasm32-unknown-unknown` and executed by `mini-skeleton` inside `wasmi` fuel-metered sandboxes.

This directory is listed in `[workspace].exclude` in `mini-daemon/Cargo.toml` so host `cargo check --workspace` builds cleanly without mixing host and `wasm32-unknown-unknown` targets.
