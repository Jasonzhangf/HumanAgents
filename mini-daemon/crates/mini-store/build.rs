fn main() {
    let cfg = mini_config::gate_scanner::GateConfig::standard("mini-store")
        .with_g15_ratchet(&[
            ("atomic.rs::validate_safe_segment", 1),
            ("config_loader.rs::kernel_config_from_toml_map", 1),
        ]);
    mini_config::gate_scanner::enforce_crate_gate(&cfg);
}
