fn main() {
    let cfg = mini_config::gate_scanner::GateConfig::standard("plugin-zterm")
        .with_g15_ratchet(&[
            ("main.rs::handle_method", 2),
        ]);
    mini_config::gate_scanner::enforce_crate_gate(&cfg);
}
