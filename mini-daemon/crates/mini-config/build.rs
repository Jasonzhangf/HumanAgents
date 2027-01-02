#[path = "src/gate_scanner.rs"]
mod gate_scanner;

fn main() {
    let cfg = gate_scanner::GateConfig::standard("mini-config").with_g15_ratchet(&[]);
    if std::env::var_os("MINI_GATE_PROFILE_PROBE").is_some() {
        let _p1 = gate_scanner::GateConfig::operators("probe");
        let _p2 = gate_scanner::GateConfig::rollback("probe").with_no_wild_status_write();
    }
    gate_scanner::enforce_crate_gate(&cfg);
}
