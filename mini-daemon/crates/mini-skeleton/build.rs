fn main() {
    let cfg = mini_config::gate_scanner::GateConfig::standard("mini-skeleton")
        .with_g15_ratchet(&[
            ("board_ticket.rs", 1),
            ("cli.rs", 2),
            ("http/compat_routes.rs", 1),
            ("http/legacy_compat.rs", 1),
            ("http/op_kernel_handlers.rs", 1),
            ("http/op_query.rs", 5),
            ("http/op_query_helpers.rs", 2),
            ("pause_state.rs", 1),
            ("plugin_host/upgrade.rs", 1),
            ("plugin_host/wasm_host.rs", 1),
            ("projection.rs", 4),
            ("projection_ui.rs", 1),
            ("tool_hooks_runtime.rs", 2),
            ("tool_schemas.rs", 1),
            ("tools.rs", 5),
            ("tools_exec_fs.rs", 1),
            ("turn_loop.rs", 1),
            ("turn_settlement.rs", 1),
            ("turn_telemetry.rs", 1),
        ]);
    mini_config::gate_scanner::enforce_crate_gate(&cfg);
}
