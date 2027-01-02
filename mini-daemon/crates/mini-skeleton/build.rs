fn main() {
    let cfg = mini_config::gate_scanner::GateConfig::standard("mini-skeleton");
    mini_config::gate_scanner::enforce_crate_gate(&cfg);
}
