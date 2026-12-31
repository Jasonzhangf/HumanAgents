use std::path::Path;

fn read_src(rel: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(rel))
        .unwrap_or_else(|err| panic!("read src/{rel}: {err}"))
}

#[test]
fn shared_alias_lookup_is_the_single_protocol_lookup_entry() {
    let table_match = read_src("table_match.rs");
    for needle in [
        "pub fn find_alias_ci<T: Copy>",
        "pub fn find_alias_exact<T: Copy>",
    ] {
        assert!(
            table_match.contains(needle),
            "table_match.rs must expose shared protocol lookup helper: {needle}"
        );
    }
}

#[test]
fn protocol_parsers_use_shared_lookup_and_unique_protocol_namespaces() {
    for (rel, needle) in [
        ("identity.rs", "table_match::find_alias_ci"),
        ("mcp.rs", "table_match::find_alias_ci"),
        ("ontology/mod.rs", "table_match::find_alias_ci"),
        ("op_args.rs", "table_match::find_alias_ci"),
        ("plugin.rs", "table_match::find_alias_exact"),
        ("task.rs", "table_match::find_alias_ci"),
        ("task_journal_status.rs", "table_match::find_alias_exact"),
        ("ticket_bug.rs", "table_match::find_alias_ci"),
    ] {
        let source = read_src(rel);
        assert!(
            source.contains(needle),
            "src/{rel} must route wire lookup through {needle}"
        );
    }

    let ticket_bug = read_src("ticket_bug.rs");
    for attr in [
        "protocol=bug-kind-alias",
        "protocol=bug-status-alias",
        "protocol=bug-severity-alias",
    ] {
        assert!(
            ticket_bug.contains(attr),
            "ticket_bug protocol tables must declare a unique namespace: {attr}"
        );
    }
}
