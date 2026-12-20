use std::path::PathBuf;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("crates/ha-config lives two levels below repo root")
        .to_path_buf()
}

#[test]
fn every_ontology_subject_owner_module_exists_and_s10_is_operators_owned() {
    let root = repo_root();
    for row in ha_config::ONTOLOGY_SUBJECTS_TABLE {
        assert!(
            root.join(row.owner_module).is_file(),
            "ontology subject {} points at missing owner module {}",
            row.id,
            row.owner_module
        );
    }
    let s10 = ha_config::ONTOLOGY_SUBJECTS_TABLE
        .iter()
        .find(|row| row.id == "S10_PROVIDER_ROUTING")
        .expect("S10_PROVIDER_ROUTING row");
    assert_eq!(
        s10.owner_module,
        "crates/ha-operators/src/subjects/s10_provider_routing/mod.rs"
    );
}
