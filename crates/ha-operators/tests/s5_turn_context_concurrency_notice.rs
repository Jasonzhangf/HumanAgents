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
        recent_session_handoff: None,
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
        swarm_roster: None,
        sandbox_mode: ha_types::SandboxMode::Turbo,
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

#[test]
fn persisted_write_scope_is_injected_into_tail_context() {
    let policy = DEFAULT_TURN_CONTEXT_POLICY_TABLE;
    let snap: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "task-write-scope-wb",
        "title": "WriteScope Notice Whitebox",
        "directive": "edit src/a.rs",
        "agentKey": "proj-x:implicit",
        "subagentRole": "worker",
        "writeScope": ["src/a.rs", "src/b.rs"],
        "ownerEpoch": 1,
        "status": "running",
        "createdAt": "2026-12-29T00:00:00Z",
        "updatedAt": "2026-12-29T00:00:00Z"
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
        recent_session_handoff: None,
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
        project_swarm_policy: None,
        swarm_roster: None,
        sandbox_mode: ha_types::SandboxMode::Turbo,
        prefix_plan,
        saved_tail: None,
    };
    let assembled = s5_turn_context_tail_projection_plan()
        .run(&tail_ctx, TurnContextTailRequest { include_manager_diagnosis: false })
        .expect("tail plan succeeds");

    let scope_notice = assembled
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .find(|s| s.starts_with("<task-execution-scope "))
        .expect("persisted writeScope must be injected as <task-execution-scope>");

    assert!(scope_notice.contains("sandboxMode=\"turbo\""), "missing turbo mode: {scope_notice}");
    assert!(scope_notice.contains("src/a.rs"), "missing src/a.rs: {scope_notice}");
    assert!(scope_notice.contains("src/b.rs"), "missing src/b.rs: {scope_notice}");
}

#[test]
fn execution_scope_notice_covers_turbo_nonturbo_and_dedup_on_warm_resume() {
    let policy = DEFAULT_TURN_CONTEXT_POLICY_TABLE;
    let run_case = |mode: ha_types::SandboxMode, write_scope: Vec<&str>, cached_notice: Option<&str>| {
        let mut snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-scope-matrix",
            "title": "Scope Matrix",
            "directive": "run",
            "agentKey": "proj-x:implicit",
            "subagentRole": "worker",
            "writeScope": write_scope,
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026-12-29T00:00:00Z",
            "updatedAt": "2026-12-29T00:00:00Z"
        }))
        .expect("construct TaskSnapshot");
        if cached_notice.is_some() {
            snap.turn_count = 1;
        }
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
            recent_session_handoff: None,
        };
        let mut prefix_plan = s5_turn_context_prefix_and_resume_plan()
            .run(&prefix_ctx, TurnContextPrefixRequest { has_candidate_tail: false })
            .expect("prefix plan succeeds");
        if let Some(prev) = cached_notice {
            prefix_plan.resumed_live = true;
            prefix_plan.messages.push(ha_types::ModelMessage {
                role: ha_types::MessageRole::User,
                content: prev.to_string(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            });
        }
        let failed_children = HashSet::new();
        let tail_ctx = TurnContextTailContext {
            policy: &policy,
            snap: &snap,
            holder: "proj-x:implicit",
            journal_entries: &[],
            mail_history: &[],
            active_failed_provider_children: &failed_children,
            manager_diagnosis: None,
            project_swarm_policy: None,
            swarm_roster: None,
            sandbox_mode: mode,
            prefix_plan,
            saved_tail: None,
        };
        let assembled = s5_turn_context_tail_projection_plan()
            .run(&tail_ctx, TurnContextTailRequest { include_manager_diagnosis: false })
            .expect("tail plan succeeds");
        assembled
            .messages
            .iter()
            .filter(|m| m.content.starts_with("<task-execution-scope "))
            .map(|m| m.content.clone())
            .collect::<Vec<_>>()
    };

    // 1. Turbo + empty write_scope -> unrestricted notice
    let turbo_empty = run_case(ha_types::SandboxMode::Turbo, vec![], None);
    assert_eq!(turbo_empty.len(), 1);
    assert!(turbo_empty[0].contains("sandboxMode=\"turbo\""));
    assert!(turbo_empty[0].contains("writeScope=\"unrestricted\""));
    assert!(turbo_empty[0].contains("严禁因写域、路径或权限确认调用 ask.agent"));

    // 2. Turbo + non-empty write_scope -> advisory sibling coordination notice
    let turbo_scoped = run_case(ha_types::SandboxMode::Turbo, vec!["src/a.rs"], None);
    assert_eq!(turbo_scoped.len(), 1);
    assert!(turbo_scoped[0].contains("建议分工路径（仅告知不硬拦截"));
    assert!(turbo_scoped[0].contains("src/a.rs"));

    // 3. Warm resume with identical notice -> deduplicated (no duplicate message)
    let dedup = run_case(ha_types::SandboxMode::Turbo, vec!["src/a.rs"], Some(&turbo_scoped[0]));
    assert_eq!(dedup.len(), 1, "identical scope notice must deduplicate on warm resume");

    // 4. Warm resume after grantWriteScope change -> re-emitted with new path
    let changed = run_case(
        ha_types::SandboxMode::Turbo,
        vec!["src/a.rs", "src/b.rs"],
        Some(&turbo_scoped[0]),
    );
    assert_eq!(changed.len(), 2, "changed writeScope must re-emit on warm resume");
    assert!(changed[1].contains("src/b.rs"));

    // 5. Non-Turbo + non-empty write_scope -> advisory write scope notice
    let non_turbo_scoped = run_case(ha_types::SandboxMode::WorkspaceWrite, vec!["src/c.rs"], None);
    assert_eq!(non_turbo_scoped.len(), 1);
    assert!(non_turbo_scoped[0].contains("sandboxMode=\"workspace-write\""));
    assert!(non_turbo_scoped[0].contains("建议分工路径（仅告知不硬拦截"));
    assert!(non_turbo_scoped[0].contains("src/c.rs"));

    // 6. Non-Turbo + empty write_scope -> no scope notice
    let non_turbo_empty = run_case(ha_types::SandboxMode::WorkspaceWrite, vec![], None);
    assert!(non_turbo_empty.is_empty(), "non-turbo empty writeScope must emit none");
}

#[test]
fn swarm_roster_notice_lists_members_scopes_tags_and_board_mention_protocol() {
    use ha_operators::subjects::s5_turn_context_plan::{SwarmRosterContext, SwarmRosterMemberInfo};

    let policy = DEFAULT_TURN_CONTEXT_POLICY_TABLE;
    let snap: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "task-worker-a",
        "title": "Edit UI",
        "directive": "run",
        "agentKey": "proj-x:implicit",
        "subagentRole": "worker",
        "writeScope": ["crates/ha-ui/src/a.rs"],
        "ownerEpoch": 1,
        "status": "running",
        "createdAt": "2026-12-29T00:00:00Z",
        "updatedAt": "2026-12-29T00:00:00Z"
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
        recent_session_handoff: None,
    };
    let prefix_plan = s5_turn_context_prefix_and_resume_plan()
        .run(&prefix_ctx, TurnContextPrefixRequest { has_candidate_tail: false })
        .expect("prefix plan succeeds");

    let roster = SwarmRosterContext {
        root_task_id: "task-lead".into(),
        leader_task_id: "task-lead".into(),
        members: vec![
            SwarmRosterMemberInfo {
                task_id: "task-lead".into(),
                role_label: "leader".into(),
                title: "Coordinate DAG".into(),
                write_scope: vec![],
                is_self: false,
                is_leader: true,
            },
            SwarmRosterMemberInfo {
                task_id: "task-worker-a".into(),
                role_label: "worker".into(),
                title: "Edit UI".into(),
                write_scope: vec!["crates/ha-ui/src/a.rs".into()],
                is_self: true,
                is_leader: false,
            },
            SwarmRosterMemberInfo {
                task_id: "task-worker-b".into(),
                role_label: "worker".into(),
                title: "Edit API".into(),
                write_scope: vec!["crates/ha-server/src/b.rs".into()],
                is_self: false,
                is_leader: false,
            },
        ],
    };

    let failed_children = HashSet::new();
    let tail_ctx = TurnContextTailContext {
        policy: &policy,
        snap: &snap,
        holder: "proj-x:implicit",
        journal_entries: &[],
        mail_history: &[],
        active_failed_provider_children: &failed_children,
        manager_diagnosis: None,
        project_swarm_policy: None,
        swarm_roster: Some(&roster),
        sandbox_mode: ha_types::SandboxMode::Turbo,
        prefix_plan,
        saved_tail: None,
    };
    let assembled = s5_turn_context_tail_projection_plan()
        .run(&tail_ctx, TurnContextTailRequest { include_manager_diagnosis: false })
        .expect("tail plan succeeds");

    let joined = assembled
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    for expected in [
        "<swarm-roster rootTaskId=\"task-lead\" leaderTaskId=\"task-lead\">",
        "task-worker-a",
        "task-worker-b",
        "crates/ha-ui/src/a.rs",
        "crates/ha-server/src/b.rs",
        "(你)",
        "(Leader)",
        "swarm.post",
        "swarm.board",
        "@<taskId>",
        "@leader",
        "仅告知不硬拦截",
    ] {
        assert!(joined.contains(expected), "missing `{expected}` in context:\n{joined}");
    }
    assert!(
        !joined.contains("status="),
        "<swarm-roster> must stay static and omit dynamic status= to prevent duplicate context emission:\n{joined}"
    );
}
