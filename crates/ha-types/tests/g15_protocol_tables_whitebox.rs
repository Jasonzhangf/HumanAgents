use std::fs;
use std::path::Path;

fn read_crate_file(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("failed to read {rel}: {e}"))
}

#[test]
fn build_rs_g15_allowlist_has_no_non_ontology_entries() {
    let build_rs = read_crate_file("build.rs");
    for prefix in [
        "identity.rs::",
        "mcp.rs::",
        "plugin.rs::",
        "task.rs::",
        "ticket_bug.rs::",
    ] {
        assert!(
            !build_rs.contains(prefix),
            "ALLOWED_G15_LEGACY_STRING_MATCH_FNS still contains legacy prefix `{prefix}`"
        );
    }
}

#[test]
fn all_wave4a_files_declare_protocol_tables_for_wire_parsers() {
    let checks: &[(&str, &[&str])] = &[
        (
            "src/identity.rs",
            &[
                "id=ha_types.inbox_priority_alias",
                "INBOX_PRIORITY_ALIAS_TABLE",
                "id=ha_types.inbox_category_alias",
                "INBOX_CATEGORY_ALIAS_TABLE",
            ],
        ),
        (
            "src/mcp.rs",
            &[
                "id=ha_types.mcp_event_delivery_mode_wire",
                "MCP_EVENT_DELIVERY_MODE_WIRE_TABLE",
            ],
        ),
        (
            "src/plugin.rs",
            &[
                "id=ha_types.upgrade_inbox_status_wire",
                "UPGRADE_INBOX_STATUS_WIRE_TABLE",
            ],
        ),
        (
            "src/task.rs",
            &[
                "id=ha_types.task_category_alias",
                "TASK_CATEGORY_ALIAS_TABLE",
                "id=ha_types.interactive_mode_wire",
                "INTERACTIVE_MODE_WIRE_TABLE",
                "id=ha_types.task_kind_alias",
                "TASK_KIND_ALIAS_TABLE",
                "id=ha_types.delivery_outcome_alias",
                "DELIVERY_OUTCOME_ALIAS_TABLE",
                "id=ha_types.goal_patch_mode_alias",
                "GOAL_PATCH_MODE_ALIAS_TABLE",
            ],
        ),
        (
            "src/ticket_bug.rs",
            &[
                "id=ha_types.bug_kind_alias",
                "BUG_KIND_ALIAS_TABLE",
                "id=ha_types.bug_status_alias",
                "BUG_STATUS_ALIAS_TABLE",
                "id=ha_types.bug_severity_alias",
                "BUG_SEVERITY_ALIAS_TABLE",
            ],
        ),
    ];

    for (rel, needles) in checks {
        let content = read_crate_file(rel);
        let uses_table_lookup = content.contains("appsdk_table_engine::find_rule")
            || content.contains("table_match::find_alias_ci(")
            || content.contains("table_match::find_alias_exact(");
        assert!(
            uses_table_lookup,
            "{rel} must evaluate protocol tables via appsdk_table_engine or shared table_match alias lookup"
        );
        for needle in *needles {
            assert!(
                content.contains(needle),
                "{rel} missing expected declarative protocol table marker `{needle}`"
            );
        }
    }
}
