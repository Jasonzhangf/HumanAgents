use std::collections::HashSet;

use ha_operators::fsm::{ProjectSwarmConcurrencyPolicy, ProjectSwarmMode};
use ha_operators::subjects::s5_turn_context_plan::{
    s5_turn_context_prefix_and_resume_plan, s5_turn_context_tail_projection_plan,
    TurnContextPrefixContext, TurnContextPrefixRequest, TurnContextTailContext,
    TurnContextTailRequest, DEFAULT_TURN_CONTEXT_POLICY_TABLE,
};
use ha_types::{ConsoleAgentRole, TaskSnapshot};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;

#[test]
fn parallel_single_lead_concurrency_notice_encourages_rational_worker_fanout() {
    let policy = DEFAULT_TURN_CONTEXT_POLICY_TABLE;
    let snap: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "task-concurrency-notice-wb",
        "title": "Concurrency Notice Whitebox",
        "directive": "check parallel notice",
        "agentKey": "proj-x:implicit",
        "ownerEpoch": 1,
        "status": "running",
        "createdAt": "2026-12-27T00:00:00Z",
        "updatedAt": "2026-12-27T00:00:00Z"
    }))
    .expect("construct TaskSnapshot");

    let prefix_ctx = TurnContextPrefixContext {
        policy: &policy,
        snap: &snap,
        holder: "proj-x:implicit",
        role: ConsoleAgentRole::Implicit,
        journal_entries: &[],
        static_system_prompt: "SYS".into(),
        memory_prompt: None,
        persona_prompt: None,
        mail_history: &[],
        cached_live: None,
    };
    let prefix_plan = s5_turn_context_prefix_and_resume_plan()
        .run(&prefix_ctx, TurnContextPrefixRequest { has_candidate_tail: false })
        .expect("prefix plan succeeds");

    let failed_children = HashSet::new();
    let tail_ctx = TurnContextTailContext {
        policy: &policy,
        snap: &snap,
        holder: "proj-x:implicit",
        journal_entries: &[],
        mail_history: &[],
        active_failed_provider_children: &failed_children,
        manager_diagnosis: None,
        project_swarm_policy: Some(ProjectSwarmConcurrencyPolicy {
            high_concurrency: true,
            max_concurrency: 8,
            mode: ProjectSwarmMode::Parallel,
            effective_worker_queue_cap: 7,
            max_parallel_fanout: 7,
            allow_multi_worker_fanout: true,
            berserk_mode: false,
        }),
        prefix_plan,
        saved_tail: None,
    };
    let assembled = s5_turn_context_tail_projection_plan()
        .run(&tail_ctx, TurnContextTailRequest { include_manager_diagnosis: false })
        .expect("tail plan succeeds");

    let notice = assembled
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .find(|s| s.starts_with("<project-swarm-concurrency mode=\"parallel\" maxConcurrency=\"8\" maxParallelFanout=\"7\" berserkMode=\"false\">"))
        .expect("parallel single-lead concurrency notice emitted");

    for required in [
        "不要把同一",
        "swarm.spawn(role=\"worker\", shards=[...])",
        "writeScope",
        "不碰兄弟改动",
        "简单单路任务则保持 1 个 Worker",
    ] {
        assert!(
            notice.contains(required),
            "concurrency notice missing `{required}`: {notice}"
        );
    }
}
