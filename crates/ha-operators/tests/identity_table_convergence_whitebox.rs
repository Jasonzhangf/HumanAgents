//! Whitebox red/green tests for full table-driven agent identity convergence (BUG-proj-787818a8-0153).

use ha_operators::status_projection_op::export_ui_status_schema_json;
use ha_types::display_name_for_agent_key;
use ha_types::task_projection_core::actor_role_identity;

#[test]
fn actor_role_identity_fails_closed_for_unknown_and_non_control_actors() {
    for actor in ["", "user", "proj-a:reviewer", "proj-a:unknown"] {
        let id = actor_role_identity(actor, None, false);
        assert!(
            !id.is_control_plane,
            "actor `{actor}` must NOT be silently coerced to control-plane Explicit: {id:?}"
        );
    }

    let tm = actor_role_identity("proj-a:tech_master", None, false);
    assert!(
        tm.is_tech_master,
        "proj-a:tech_master must report is_tech_master == true even without subagent_role: {tm:?}"
    );
    assert!(tm.is_control_plane);
}

#[test]
fn display_name_covers_reviewer_from_authoritative_table() {
    assert_eq!(
        display_name_for_agent_key("proj-a:reviewer"),
        "独立 Reviewer"
    );
}

#[test]
fn ui_schema_exports_authoritative_identity_columns_and_global_aliases() {
    let schema = export_ui_status_schema_json();
    assert_eq!(
        schema["agentRoles"]["tech_master"]["sessionTaskScope"].as_str(),
        Some("isolated_direct_session"),
        "agentRoles.tech_master must export sessionTaskScope from AGENT_ROLE_IDENTITY_TABLE"
    );
    assert_eq!(
        schema["agentRoles"]["explicit"]["isProjectHub"].as_bool(),
        Some(true),
        "agentRoles.explicit must export isProjectHub from AGENT_ROLE_IDENTITY_TABLE"
    );
    let aliases: Vec<&str> = schema["globalProjectAliases"]
        .as_array()
        .expect("schema must export globalProjectAliases array")
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(aliases.contains(&"global"), "missing 'global' alias: {aliases:?}");
    assert!(aliases.contains(&"gp-mvp"), "missing 'gp-mvp' alias: {aliases:?}");
}
