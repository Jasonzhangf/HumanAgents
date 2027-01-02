fn main() {
    let cfg = mini_config::gate_scanner::GateConfig::rollback("mini-rollback")
        .with_g15_ratchet(&[
            ("main.rs::run", 1),
        ]);
    mini_config::gate_scanner::enforce_crate_gate(&cfg);
}
