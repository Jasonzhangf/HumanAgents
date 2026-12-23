use ha_operators::fsm::PromptOverrideMode;
use ha_operators::runtime_policy_tables::{
    hot_override_kind_artifact_format, hot_override_kind_builtin_diff_source,
    hot_override_kind_requires_content, hot_override_kind_requires_manifest,
    parse_prompt_override_mode, HotOverrideArtifactFormat, HotOverrideBuiltinDiffSource,
};
use ha_operators::fsm::HotOverrideKind;

#[test]
fn hot_override_kind_policy_rows_cover_every_kind() {
    assert!(hot_override_kind_requires_content(HotOverrideKind::Skill));
    assert!(hot_override_kind_requires_content(HotOverrideKind::Prompt));
    assert!(!hot_override_kind_requires_content(HotOverrideKind::Tool));

    assert!(!hot_override_kind_requires_manifest(HotOverrideKind::Skill));
    assert!(!hot_override_kind_requires_manifest(HotOverrideKind::Prompt));
    assert!(hot_override_kind_requires_manifest(HotOverrideKind::Tool));

    assert_eq!(hot_override_kind_artifact_format(HotOverrideKind::Skill), HotOverrideArtifactFormat::Text);
    assert_eq!(hot_override_kind_artifact_format(HotOverrideKind::Prompt), HotOverrideArtifactFormat::Text);
    assert_eq!(hot_override_kind_artifact_format(HotOverrideKind::Tool), HotOverrideArtifactFormat::JsonManifest);

    assert_eq!(hot_override_kind_builtin_diff_source(HotOverrideKind::Skill), HotOverrideBuiltinDiffSource::SkillFile);
    assert_eq!(hot_override_kind_builtin_diff_source(HotOverrideKind::Prompt), HotOverrideBuiltinDiffSource::RolePrompt);
    assert_eq!(hot_override_kind_builtin_diff_source(HotOverrideKind::Tool), HotOverrideBuiltinDiffSource::None);
}

#[test]
fn prompt_override_mode_parse_is_table_driven() {
    assert_eq!(parse_prompt_override_mode("overlay"), Some(PromptOverrideMode::Overlay));
    assert_eq!(parse_prompt_override_mode("replace"), Some(PromptOverrideMode::Replace));
    assert_eq!(parse_prompt_override_mode("unknown"), None);
    assert_eq!(PromptOverrideMode::parse("overlay"), Some(PromptOverrideMode::Overlay));
    assert_eq!(PromptOverrideMode::parse("replace"), Some(PromptOverrideMode::Replace));
}

#[test]
fn hot_override_runtime_uses_policy_tables_without_inline_kind_matches() {
    let runtime = include_str!("../../../crates/ha-runtime/src/hot_override.rs");
    assert!(runtime.contains("hot_override_kind_requires_content"));
    assert!(runtime.contains("hot_override_kind_requires_manifest"));
    assert!(runtime.contains("hot_override_kind_artifact_format"));
    assert!(runtime.contains("hot_override_kind_builtin_diff_source"));
    assert!(runtime.contains("PromptOverrideMode::parse"));
    assert!(!runtime.contains("match input.kind"));
    assert!(!runtime.contains("match kind {\n        HotOverrideKind::Skill => {\n            let p = data_root.join"));
    assert!(!runtime.contains("\"overlay\" => Some(PromptOverrideMode::Overlay)"));
}
