fn main() {
    let cfg = mini_config::gate_scanner::GateConfig::standard("plugin-http-llm")
        .with_g15_ratchet(&[("anthropic_cache.rs", 1), ("sse_parser.rs", 1)]);
    mini_config::gate_scanner::enforce_crate_gate(&cfg);
}
