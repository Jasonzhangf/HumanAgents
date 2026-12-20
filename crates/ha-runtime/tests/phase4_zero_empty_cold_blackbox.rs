use std::process::Command;

#[test]
fn blackbox_phase4_chip_netlist_has_zero_empty_cold_circuits() {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let repo_root = std::path::Path::new(manifest_dir)
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root");
    let home = std::env::var("HOME").expect("HOME env");
    let bin = format!("{home}/.local/bin/chip-netlist");
    let out = Command::new(&bin)
        .args(["build", "--root", repo_root.to_str().unwrap(), "--strict", "--require-registry", "--enforce-reuse"])
        .output()
        .expect("run chip-netlist");
    assert!(
        out.status.success(),
        "chip-netlist strict check failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("valid chip-netlist json");
    let empty_cold = parsed["summary"]["empty_cold_circuits"]
        .as_u64()
        .expect("empty_cold_circuits count");
    assert_eq!(
        empty_cold, 0,
        "Phase 4 requires empty_cold_circuits == 0, found {empty_cold}"
    );
}
