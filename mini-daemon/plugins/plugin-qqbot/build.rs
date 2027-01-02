fn main() {
    let cfg = mini_config::gate_scanner::GateConfig::standard("plugin-qqbot")
        .with_g15_ratchet(&[
            ("main.rs::handle_method", 1),
            ("main.rs::resolve_qqbot_method", 1),
        ]);
    mini_config::gate_scanner::enforce_crate_gate(&cfg);
}
