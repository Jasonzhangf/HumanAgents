fn main() {
    let cfg = mini_config::gate_scanner::GateConfig::standard("mini-skeleton")
        .with_g15_ratchet(&[
            ("context_assembly.rs::format_journal_delta_lines", 1),
        ]);
    mini_config::gate_scanner::enforce_crate_gate(&cfg);
}
