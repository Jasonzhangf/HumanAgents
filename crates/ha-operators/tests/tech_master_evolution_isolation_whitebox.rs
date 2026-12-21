//! Whitebox tests for TechMaster evolution route upgrade (BUG-proj-787818a8-0149):
//! 1. Static everyday TechMaster system prompt centers tool-capability enhancement,
//!    workspace `<projectId>:explicit` escalation via `comm.send`, cautious priority
//!    (`Tool/Script > Skill > System Prompt`), and moves the 02:00 periodic workflow out.
//! 2. `hot-override-evolution` skill enforces cautious priority, per-round quantitative
//!    comparison (`基线` / `上一轮` / `本轮`), and `tech_master`-only prompt scope.

use ha_config::{builtin_skill_entries, prompt_profile, PROMPT_TECH_MASTER_PERIODIC_RETROSPECTIVE};
use ha_operators::fsm::{
    evaluate_tech_master_override_target_scope, lookup_dispatch_purpose_policy, HotOverrideKind,
};
use ha_operators::provider_routing_op::role_routing_key_for_task;
use ha_types::{ConsoleAgentRole, DispatchPurpose, DispatchPurposeKind, TaskSnapshot};
use serde_json::json;

#[test]
fn tech_master_everyday_prompt_centers_tools_escalation_and_excludes_periodic_0200_procedure() {
    let prompt = prompt_profile(ConsoleAgentRole::TechMaster, None).prompt;
    for required in [
        "Tool Capability Enhancement First",
        "Tool/Script > Skill > System Prompt",
        "session.list",
        "comm.send",
        "<projectId>:explicit",
        "baseline vs previous vs current",
        "TechMasterRetrospective",
        "tech_master`-only",
    ] {
        assert!(
            prompt.contains(required),
            "TechMaster everyday prompt missing `{required}`"
        );
    }
    assert!(
        !prompt.contains("On daily 02:00 `Asia/Shanghai` retrospective wakeups"),
        "daily 02:00 retrospective procedure must be separated from static everyday Layer::System prompt"
    );
}

#[test]
fn hot_override_skill_enforces_cautious_priority_round_comparison_and_prompt_isolation() {
    let skill = builtin_skill_entries()
        .iter()
        .find(|(name, _)| *name == "hot-override-evolution")
        .map(|(_, body)| *body)
        .expect("hot-override-evolution skill exists");
    for required in [
        "工具脚本 > Skill > 系统提示词",
        "基线",
        "上一轮",
        "本轮",
        "仅限 `tech_master`",
        "session.list",
        "comm.send",
        "<projectId>:explicit",
    ] {
        assert!(
            skill.contains(required),
            "hot-override-evolution skill missing `{required}`"
        );
    }
}

#[test]
fn periodic_retrospective_template_and_isolation_tables_are_authoritative() {
    for required in [
        "TechMasterRetrospective",
        "dry_run",
        "基线",
        "上一轮",
        "本轮",
        "工具脚本",
        "仅限 `id=\"tech_master\"`",
        "<projectId>:explicit",
        "comm.send",
    ] {
        assert!(
            PROMPT_TECH_MASTER_PERIODIC_RETROSPECTIVE.contains(required),
            "PROMPT_TECH_MASTER_PERIODIC_RETROSPECTIVE missing `{required}`"
        );
    }

    assert!(
        evaluate_tech_master_override_target_scope(HotOverrideKind::Prompt, "tech_master").is_ok()
    );
    assert!(
        evaluate_tech_master_override_target_scope(HotOverrideKind::Prompt, "explicit").is_err()
    );
    assert!(
        evaluate_tech_master_override_target_scope(HotOverrideKind::Skill, "web-search").is_ok()
    );

    let policy = lookup_dispatch_purpose_policy(DispatchPurposeKind::TechMasterRetrospective);
    assert!(policy.skip_error_ceo_report);
    assert!(!policy.is_memory_background);

    let mut snap: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "t-retro",
        "title": "retro",
        "directive": "audit",
        "agentKey": "global:tech_master",
        "ownerEpoch": 1,
        "status": "queued",
        "createdAt": "2026-12-21T00:00:00Z",
        "updatedAt": "2026-12-21T00:00:00Z",
    }))
    .expect("snapshot");
    snap.dispatch_purpose = Some(DispatchPurpose {
        kind: DispatchPurposeKind::TechMasterRetrospective,
        source_task_id: None,
        target_id: Some("daily".into()),
        scope_ids: Vec::new(),
    });
    assert_eq!(role_routing_key_for_task(&snap), "tech_master");
}
