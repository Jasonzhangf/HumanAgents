fn main() {
    let cfg = mini_config::gate_scanner::GateConfig::standard("plugin-agy")
        .with_g15_ratchet(&[
            ("cli.rs::compose_agy_prompt", 1),
            ("main.rs::handle_method", 1),
            ("stream.rs::classify_agy_event", 1),
        ]);
    mini_config::gate_scanner::enforce_crate_gate(&cfg);
}
