# Pure Chip Domains vs Effector Domains

`ha-operators` contains two distinct trust domains. The compile gate in
`crates/ha-operators/build.rs` (rule `G7`) enforces the boundary mechanically.

## Pure chip domains (zero host IO)

- `crates/ha-operators/src/subjects/`
- `crates/ha-operators/src/fsm/`

Rules:

- No `std::fs::`, `tokio::fs::`, `std::process::`, or `Command::new(` in production code.
- Callers collect filesystem/process facts in `ha-runtime` or an effector module and pass
  them in as explicit typed facts (for example `ToolSandboxContext::from_runtime_with_canonical_repo`
  receives a canonical workspace path instead of calling `std::fs::canonicalize`).
- Tests may use host IO, but `#[cfg(test)]` blocks are stripped before the gate runs.

## Effector domains (explicit host IO owners)

- `crates/ha-operators/src/tool_ops/` — tool execution, sandbox canonicalization, shell/process actuation
- `crates/ha-operators/src/wasm_chips/` — wasm chip runtime loading/execution
- `crates/ha-operators/src/code_intel/` — code index filesystem scanning
- Explicit IO modules such as `vault_op.rs`, `error_sample_op.rs`, `model_sample_op.rs`,
  `dispatch_log_op.rs`, `zterm_bridge_op.rs`, `context_op.rs` (browser/skill probing),
  `ota_op.rs`, and `chrome_cdp_op.rs`

Runtime-side IO owners:

- `crates/ha-runtime/src/review_gate.rs` — probes standalone Markdown review report files
  (`probe_review_report_file` / `validate_review_report_file`) before invoking pure
  `ha_operators::review_op::adjudicate_engineering_delivery_acceptance`.
- `crates/ha-runtime/src/zterm_bridge.rs` — remote envelope transport (ZTerm device tunnel).