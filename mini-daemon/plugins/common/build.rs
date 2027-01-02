fn main() {
    let cfg = mini_config::gate_scanner::GateConfig::standard("plugin-common")
        .with_g15_ratchet(&[
            ("helpers.rs::handle_cli_backend_method", 1),
            ("helpers.rs::is_hermetic_mode", 1),
            ("lib.rs::dispatch_rpc_line_with_flag", 1),
            ("transport.rs::from_args_iter", 1),
        ]);
    mini_config::gate_scanner::enforce_crate_gate(&cfg);
}
