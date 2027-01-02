fn main() {
    let cfg = mini_config::gate_scanner::GateConfig::standard("plugin-agy")
        .with_g15_ratchet(&[("cli.rs", 1), ("stream.rs", 1)]);
    mini_config::gate_scanner::enforce_crate_gate(&cfg);
}
