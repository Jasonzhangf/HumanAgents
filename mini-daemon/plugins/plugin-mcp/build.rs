fn main() {
    let cfg = mini_config::gate_scanner::GateConfig::standard("plugin-mcp");
    mini_config::gate_scanner::enforce_crate_gate(&cfg);
}
