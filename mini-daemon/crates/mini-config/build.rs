#[path = "src/gate_scanner.rs"]
mod gate_scanner;

fn main() {
    let cfg = gate_scanner::GateConfig::standard("mini-config");
    gate_scanner::enforce_crate_gate(&cfg);
}
