use ha_operators::tool_action_tables::extract_skill_telemetry_slugs;
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn args(value: Value) -> BTreeMap<String, Value> {
    value.as_object().unwrap().clone().into_iter().collect()
}

#[test]
fn skill_telemetry_tool_table_routes_read_and_command_extractors() {
    assert_eq!(
        extract_skill_telemetry_slugs(
            "read_file",
            &args(json!({ "path": "/repo/.agents/skills/demo-skill/SKILL.md" }))
        ),
        vec!["demo-skill".to_string()]
    );
    assert_eq!(
        extract_skill_telemetry_slugs(
            "exec_command",
            &args(json!({ "cmd": "cat ~/.humanagent/overrides/skills/cmd-skill/SKILL.md" }))
        ),
        vec!["cmd-skill".to_string()]
    );
    assert_eq!(
        extract_skill_telemetry_slugs(
            "exec_command",
            &args(json!({ "command": "nn-browser open https://example.com" }))
        ),
        vec!["web-search".to_string()]
    );
    assert!(extract_skill_telemetry_slugs(
        "other_tool",
        &args(json!({ "path": "skills/x/SKILL.md" }))
    )
    .is_empty());
    assert!(extract_skill_telemetry_slugs(
        "read_file",
        &args(json!({ "path": "/tmp/SKILL.md" }))
    )
    .is_empty());
}
