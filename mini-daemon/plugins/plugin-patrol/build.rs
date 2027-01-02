fn main() {
    let cfg = mini_config::gate_scanner::GateConfig::standard("plugin-patrol")
        .with_g15_ratchet(&[
            ("main.rs::handle_method", 1),
            ("runner.rs::tick_loop_disabled", 1),
            ("schedule.rs::compute_next_fire", 1),
        ]);
    mini_config::gate_scanner::enforce_crate_gate(&cfg);
}
