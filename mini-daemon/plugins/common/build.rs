fn main() {
    let cfg = mini_config::gate_scanner::GateConfig::standard("plugin-common")
        .with_g15_ratchet(&[("transport.rs", 1)]);
    mini_config::gate_scanner::enforce_crate_gate(&cfg);
}
