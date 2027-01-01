fn main() {
    let cfg = mini_config::gate_scanner::GateConfig::operators("mini-operators");
    mini_config::gate_scanner::enforce_crate_gate(&cfg);
}
