use ha_operators::fsm::PromptOverrideMode;
use ha_operators::runtime_policy_tables::render_prompt_override_prompt;

const HEADER: &str = "HEADER";

#[test]
fn prompt_override_overlay_templates_render_live_and_dry_run() {
    let body = "body with {braces}";
    assert_eq!(
        render_prompt_override_prompt(
            PromptOverrideMode::Overlay,
            true,
            "base",
            "tech_master",
            "v1",
            body,
            HEADER,
        ),
        "base\n\n<!-- ha:dry-run-prompt-override:tech_master@v1 -->\n## Dry-Run Prompt Override (`tech_master@v1`)\nbody with {braces}"
    );
    assert_eq!(
        render_prompt_override_prompt(
            PromptOverrideMode::Overlay,
            false,
            "base",
            "tech_master",
            "v2",
            body,
            HEADER,
        ),
        "base\n\n<!-- ha:hot-prompt-override:tech_master@v2 -->\n## Hot-Loaded Prompt Override (`tech_master@v2`)\nbody with {braces}"
    );
}

#[test]
fn prompt_override_replace_templates_render_live_and_dry_run() {
    assert_eq!(
        render_prompt_override_prompt(
            PromptOverrideMode::Replace,
            true,
            "base",
            "tech_master",
            "v1",
            "replacement",
            HEADER,
        ),
        "HEADER\n<!-- ha:dry-run-prompt-override-replace:tech_master@v1 -->\nreplacement"
    );
    assert_eq!(
        render_prompt_override_prompt(
            PromptOverrideMode::Replace,
            false,
            "base",
            "tech_master",
            "v2",
            "replacement",
            HEADER,
        ),
        "HEADER\n<!-- ha:hot-prompt-override-replace:tech_master@v2 -->\nreplacement"
    );
}

#[test]
fn hot_override_runtime_uses_prompt_render_table() {
    let runtime = include_str!("../../../crates/ha-runtime/src/hot_override.rs");
    assert!(runtime.contains("render_prompt_override_prompt"));
    assert!(!runtime.contains("match binding.mode"));
    assert!(!runtime.contains("let rendered = match mode"));
}
