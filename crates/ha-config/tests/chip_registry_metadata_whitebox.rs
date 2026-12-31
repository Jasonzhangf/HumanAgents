use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use ha_config::CHIP_REGISTRY;
use serde_json::Value;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn load_live_circuits(root: &Path) -> BTreeMap<String, (String, String, String, String)> {
    let tool = root.join("scripts/tools/chip-netlist.py");
    let output = Command::new("python3")
        .arg(&tool)
        .arg("build")
        .arg("--root")
        .arg(root)
        .output()
        .expect("run chip-netlist.py build");
    assert!(
        output.status.success(),
        "chip-netlist.py build failed ({:?}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let doc: Value = serde_json::from_slice(&output.stdout).expect("parse netlist JSON");
    let circuits = doc["circuits"]
        .as_array()
        .expect("netlist JSON circuits array");
    let mut map = BTreeMap::new();
    for c in circuits {
        let id = c["id"].as_str().expect("circuit id").to_string();
        let file = c["file"].as_str().expect("circuit file").to_string();
        let cold_input = c["cold_input"].as_str().unwrap_or("").trim().to_string();
        let entry_port = c["entry_port"].as_str().unwrap_or("").trim().to_string();
        let exit_port = c["exit_port"].as_str().unwrap_or("").trim().to_string();
        map.insert(id, (file, cold_input, entry_port, exit_port));
    }
    map
}

#[test]
fn chip_registry_metadata_matches_live_compiled_circuits() {
    let root = repo_root();
    let circuits = load_live_circuits(&root);

    assert!(
        CHIP_REGISTRY.len() >= 126,
        "expected at least 126 CHIP_REGISTRY rows, got {}",
        CHIP_REGISTRY.len()
    );

    let mut owner_mismatches = Vec::new();
    let mut cold_policy_mismatches = Vec::new();
    let mut port_mismatches = Vec::new();

    for row in CHIP_REGISTRY {
        let owner_path = root.join(row.owner);
        if !owner_path.is_file() {
            owner_mismatches.push(format!(
                "{}: owner path does not exist: {}",
                row.chip_id, row.owner
            ));
        }
        if let Some((live_file, live_cold, live_in, live_out)) = circuits.get(row.chip_id) {
            if row.owner != live_file {
                owner_mismatches.push(format!(
                    "{}: registry owner `{}` != live circuit file `{}`",
                    row.chip_id, row.owner, live_file
                ));
            }
            let live_is_stateless = live_cold.is_empty() || live_cold == "()";
            if !live_is_stateless && row.cold_policy == "Stateless" {
                cold_policy_mismatches.push(format!(
                    "{}: non-stateless circuit `{}` must not declare ColdPolicy `Stateless`",
                    row.chip_id, live_cold
                ));
            } else if !live_is_stateless && row.cold_policy != live_cold {
                cold_policy_mismatches.push(format!(
                    "{}: registry cold_policy `{}` != live circuit cold_input `{}`",
                    row.chip_id, row.cold_policy, live_cold
                ));
            }
            if row.in_port != live_in || row.out_port != live_out {
                port_mismatches.push(format!(
                    "{}: registry ports ({}, {}) != live circuit ports ({}, {})",
                    row.chip_id, row.in_port, row.out_port, live_in, live_out
                ));
            }
        }
    }

    assert!(
        owner_mismatches.is_empty()
            && cold_policy_mismatches.is_empty()
            && port_mismatches.is_empty(),
        "CHIP_REGISTRY metadata drift detected:\nowner_mismatches ({}): {:#?}\ncold_policy_mismatches ({}): {:#?}\nport_mismatches ({}): {:#?}",
        owner_mismatches.len(),
        owner_mismatches,
        cold_policy_mismatches.len(),
        cold_policy_mismatches,
        port_mismatches.len(),
        port_mismatches,
    );
}
