fn main() {
    let cfg = mini_config::gate_scanner::GateConfig::rollback("mini-rollback");
    mini_config::gate_scanner::enforce_crate_gate(&cfg);
}
