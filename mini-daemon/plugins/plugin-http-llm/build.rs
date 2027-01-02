fn main() {
    let cfg = mini_config::gate_scanner::GateConfig::standard("plugin-http-llm");
    mini_config::gate_scanner::enforce_crate_gate(&cfg);
}
