fn main() {
    let cfg = mini_config::gate_scanner::GateConfig::standard("mini-skeleton")
        .with_no_wild_status_write();
    mini_config::gate_scanner::enforce_crate_gate(&cfg);
}
