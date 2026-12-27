//! Blackbox regression test verifying `ContextTunables` live effect through `KernelRuntime`
//! (named `prompt_section_overrides` without wiping AGENTS.md/skills, and live budget/context tunables).
//! Linked to `BUG-proj-787818a8-0189`.

use ha_operators::context_op::budget::Budget;
use ha_operators::subjects::s5_turn_context_plan::turn_context_policy_from_tunables;
use ha_runtime::KernelRuntime;
use ha_types::{
    BedrockTunables, ContextTunables, ModelEndpointConfig, ProviderProtocol,
};
use std::path::PathBuf;
use std::sync::Arc;

fn make_temp_runtime() -> (Arc<KernelRuntime>, PathBuf, PathBuf) {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from("/Volumes/extension/tmp/humanagent")
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = temp_root.join(format!("ha-bc-ctx-bb-{}", uuid::Uuid::new_v4().simple()));
    let ws_dir = dir.join("workspace");
    std::fs::create_dir_all(&ws_dir).expect("create temp workspace");
    std::fs::write(
        ws_dir.join("AGENTS.md"),
        "Project Sentinel Rule: MUST NEVER BE WIPED.\n",
    )
    .expect("write project AGENTS.md");
    let mut cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    cfg.agent_cwd = ws_dir.clone();
    (KernelRuntime::new(cfg, false), dir, ws_dir)
}

#[tokio::test]
async fn runtime_bedrock_tunables_drive_prompt_overrides_and_budget_bounds_without_wiping_agents_md() {
    let (rt, dir, _ws_dir) = make_temp_runtime();

    let mut next = BedrockTunables::default();
    next.context = ContextTunables {
        history_recent: 3,
        recent_inputs_cap: 2,
        inbox_limit: 3,
        abandoned_branches_cap: 2,
        output_reserve_tokens: 8_192,
        thinking_budget_high: 24_576,
        ..ContextTunables::default()
    };
    next.context.prompt_section_overrides.insert(
        "Custom Context Policy".into(),
        "Follow custom tunable policy sentinel alpha.".into(),
    );
    // Attempt to overwrite protected AGENTS.md section: runtime MUST ignore this override!
    next.context.prompt_section_overrides.insert(
        "Project AGENTS.md".into(),
        "WIPED_BY_OVERRIDE".into(),
    );
    rt.set_bedrock_tunables(next)
        .expect("set_bedrock_tunables should accept valid ContextTunables");

    // Verify debug_context_projection applies named section override while preserving Project AGENTS.md.
    let proj = rt.debug_context_projection("proj-bb:explicit", None);
    assert!(
        proj.system_prompt.contains("## Custom Context Policy\nFollow custom tunable policy sentinel alpha."),
        "expected custom prompt section override in system prompt: {}",
        proj.system_prompt
    );
    assert!(
        proj.system_prompt.contains("Project Sentinel Rule: MUST NEVER BE WIPED."),
        "Project AGENTS.md must never be wiped by prompt_section_overrides: {}",
        proj.system_prompt
    );
    assert!(
        !proj.system_prompt.contains("WIPED_BY_OVERRIDE"),
        "protected Project AGENTS.md must ignore override body: {}",
        proj.system_prompt
    );

    // Verify persisted tunables read back from KernelRuntime drive policy table and Budget bounds.
    let live_ctx = rt.bedrock_tunables().context;
    let policy = turn_context_policy_from_tunables(&live_ctx);
    assert_eq!(policy.history_recent, 3);
    assert_eq!(policy.recent_inputs_cap, 2);
    assert_eq!(policy.inbox_limit, 3);
    assert_eq!(policy.abandoned_branches_cap, 2);

    let endpoint = ModelEndpointConfig {
        protocol: ProviderProtocol::Anthropic,
        base_url: "https://example.invalid".into(),
        api_key: Some("dummy".into()),
        model: "claude-sonnet-4".into(),
        timeout_ms: None,
        first_response_timeout_ms: 0,
        max_tokens: 4096,
        extra_headers: std::collections::BTreeMap::new(),
        reasoning_effort: Some("high".into()),
        send_prompt_cache_key: None,
        prompt_cache_retention: None,
        anthropic_cache_ttl: None,
    };
    let budget = Budget::new_with_tunables(200_000, 90, &endpoint, &[], &live_ctx);
    assert_eq!(budget.limit, 167_232);
    assert_eq!(budget.trigger, 167_232);

    std::fs::remove_dir_all(&dir).expect("cleanup temp root");
}
