use ha_operators::fsm::HotOverrideKind;
use ha_operators::runtime_policy_tables::{
    hot_override_builtin_source_hint, hot_override_kind_active_filename,
};

#[test]
fn batch25_hot_override_active_artifact_table_is_authoritative() {
    assert_eq!(
        hot_override_kind_active_filename(HotOverrideKind::Skill),
        "SKILL.md"
    );
    assert_eq!(
        hot_override_kind_active_filename(HotOverrideKind::Prompt),
        "prompt.md"
    );
    assert_eq!(
        hot_override_kind_active_filename(HotOverrideKind::Tool),
        "manifest.json"
    );
}

#[test]
fn batch25_hot_override_builtin_source_hint_is_table_driven() {
    assert_eq!(
        hot_override_builtin_source_hint(HotOverrideKind::Skill, "my-skill"),
        "crates/ha-config/skills/my-skill/SKILL.md"
    );
    assert_eq!(
        hot_override_builtin_source_hint(HotOverrideKind::Prompt, "ceo"),
        "crates/ha-config/prompts/items/role_ceo.md"
    );
    assert_eq!(
        hot_override_builtin_source_hint(HotOverrideKind::Tool, "shell"),
        "crates/ha-runtime/src/dispatch/ (handler for `shell`)"
    );
}