use std::sync::Arc;
use ha_operators::context_op::layers::Layer;
use ha_operators::intake_op::{parse_intake_result, parse_route_task_action, ExplicitIntakeDecision, RouteTaskActionMode};
use ha_operators::subjects::s5_turn_context_plan::{
    s5_turn_context_prefix_and_resume_plan, s5_turn_context_tail_projection_plan,
    TurnContextPrefixContext, TurnContextPrefixRequest, TurnContextTailContext,
    TurnContextTailRequest, DEFAULT_TURN_CONTEXT_POLICY_TABLE,
};
use ha_operators::subjects::s6_escalation_intake::s6_chat_intake_route;
use ha_operators::subjects::s6_intake_settlement::{
    s6_intake_settlement, IntakeSettlementAction, IntakeSettlementContext,
    IntakeSettlementRequest, IntakeSettlementRequestBody,
};
use ha_types::{
    default_explicit_agent_for_project, CachedLiveTurnContext, ChatIntakeContext,
    ChatIntakeDispatchKind, ChatIntakeRouteRequest, ConsoleAgentRole, GoalPatchEntry,
    InboxNotices, JournalEntry, MessageRole, ModelMessage, TaskSnapshot, TaskStage, TaskStatus,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;
use std::collections::{BTreeMap, HashMap, HashSet};

fn sample_task(id: &str, project_id: &str, agent_key: &str, status: TaskStatus) -> TaskSnapshot {
    serde_json::from_value(json!({
        "taskId": id,
        "title": "重构设置页",
        "directive": "先做桌面端设置页布局",
        "projectId": project_id,
        "creatorId": "user",
        "agentKey": agent_key,
        "currentOwner": agent_key,
        "ownerEpoch": 1,
        "taskCategory": "standard",
        "taskKind": "dev",
        "status": status,
        "stage": TaskStage::Executing,
        "turnCount": 1,
        "createdAt": "2026-12-20T00:00:00Z",
        "updatedAt": "2026-12-20T00:00:00Z"
    }))
    .expect("valid sample TaskSnapshot")
}

#[test]
fn intake_classifies_supplement_vs_new_when_one_own_slot_task_is_active() {
    let exp = default_explicit_agent_for_project("proj-a");
    let active = sample_task("task-1", "proj-a", &exp, TaskStatus::Waiting);

    // 1. With 0 active steerable own-slot tasks, keep 0ms DirectLocalDispatch fast-path.
    let idle_res = s6_chat_intake_route()
        .run(
            &ChatIntakeContext::default(),
            ChatIntakeRouteRequest {
                text: "帮我查一下登录日志",
                raw_agent_key: Some(&exp),
                provider_id: None,
                delivery_event_id: None,
            },
        )
        .expect("idle route succeeds");
    assert!(matches!(
        idle_res.dispatch,
        ChatIntakeDispatchKind::DirectLocalDispatch { .. }
    ));

    // 2. Real-provider deterministic routing dispatches directly instead of calling auxiliary LLM;
    //    fake-provider still exercises ClassifyNewOrSteer for intake settlement tests.
    let one_live_res = s6_chat_intake_route()
        .run(
            &ChatIntakeContext {
                active_tasks: vec![active.clone()],
                agent_live_tasks: vec![active.clone()],
                ..Default::default()
            },
            ChatIntakeRouteRequest {
                text: "补充：还要兼容移动窄屏",
                raw_agent_key: Some(&exp),
                provider_id: None,
                delivery_event_id: None,
            },
        )
        .expect("one-live route succeeds");
    assert!(matches!(
        one_live_res.dispatch,
        ChatIntakeDispatchKind::DirectLocalDispatch { .. }
    ));
    let fake_live_res = s6_chat_intake_route()
        .run(
            &ChatIntakeContext {
                active_tasks: vec![active.clone()],
                agent_live_tasks: vec![active],
                is_fake_provider: true,
                ..Default::default()
            },
            ChatIntakeRouteRequest {
                text: "补充：还要兼容移动窄屏",
                raw_agent_key: Some(&exp),
                provider_id: None,
                delivery_event_id: None,
            },
        )
        .expect("fake one-live route succeeds");
    assert_eq!(fake_live_res.dispatch, ChatIntakeDispatchKind::ClassifyNewOrSteer);
}

#[test]
fn intake_parses_and_settles_amend_separately_from_steer() {
    assert_eq!(parse_route_task_action("amend"), Some(RouteTaskActionMode::Amend));
    assert_eq!(parse_route_task_action("steer"), Some(RouteTaskActionMode::Steer));
    assert_eq!(parse_route_task_action("delete"), None);

    let raw = r#"{"kind":"route_task","taskId":"task-1","action":"amend","directive":"补充：还要兼容移动窄屏","sessionTitle":"设置页改造"}"#;
    let parsed = parse_intake_result(raw, "补充：还要兼容移动窄屏");
    assert!(matches!(
        parsed.decision,
        ExplicitIntakeDecision::RouteTask { ref task_id, ref action, .. }
            if task_id == "task-1" && action == "amend"
    ));

    let exp = default_explicit_agent_for_project("proj-a");
    let task = sample_task("task-1", "proj-a", &exp, TaskStatus::Running);
    let mut tasks = HashMap::new();
    tasks.insert("task-1".to_string(), Arc::new(task));
    let mut project_cwds = HashMap::new();
    project_cwds.insert("proj-a".to_string(), "/Volumes/extension/code/proj-a".to_string());

    let ctx = IntakeSettlementContext {
        tasks: &tasks,
        project_cwds: &project_cwds,
        is_active_ceo_node: false,
        is_fake_provider: false,
    };
    let agent = ha_types::parse_canonical_agent_key(&exp).expect("valid agent key");
    let settled = s6_intake_settlement()
        .run(
            &ctx,
            IntakeSettlementRequest(Box::new(IntakeSettlementRequestBody {
                session_id: None,
                agent,
                user_text: "补充：还要兼容移动窄屏".to_string(),
                images: vec![],
                chosen_provider: None,
                chosen_model: None,
                delivery_event_id: Some("del-amend-1".to_string()),
                parsed,
            })),
        )
        .expect("amend settlement succeeds");

    assert!(matches!(
        settled.0.action,
        IntakeSettlementAction::AmendExistingTask { ref task_id, ref directive }
            if task_id == "task-1" && directive == "补充：还要兼容移动窄屏"
    ));
}

#[test]
fn goal_patch_pointer_preserves_warm_kv_prefix_and_folds_on_cold_rebuild() {
    let exp = default_explicit_agent_for_project("proj-a");
    let mut snap = sample_task("task-1", "proj-a", &exp, TaskStatus::Running);
    let entries = vec![
        JournalEntry {
            seq: 1,
            ts: "2026-12-20T00:00:00Z".into(),
            kind: "task.created".into(),
            data: BTreeMap::from([("directive".into(), json!("先做桌面端设置页布局"))]),
        },
        JournalEntry {
            seq: 2,
            ts: "2026-12-20T00:01:00Z".into(),
            kind: "task.goal_amended".into(),
            data: BTreeMap::from([
                ("patchSeq".into(), json!(1)),
                ("patchText".into(), json!("补充：同时兼容移动窄屏")),
            ]),
        },
        JournalEntry {
            seq: 3,
            ts: "2026-12-20T00:01:00Z".into(),
            kind: "task.input".into(),
            data: BTreeMap::from([
                ("text".into(), json!("补充：同时兼容移动窄屏")),
                ("rawUserText".into(), json!("补充：同时兼容移动窄屏")),
                ("source".into(), json!("amend")),
                ("isHumanOrigin".into(), json!(true)),
            ]),
        },
    ];
    snap.goal_patches = vec![GoalPatchEntry {
        patch_seq: 1,
        text: "补充：同时兼容移动窄屏".into(),
        ts: "2026-12-20T00:01:00Z".into(),
        delivery_event_id: Some("del-p1".into()),
    }];
    snap.active_goal_patch_seq = 1;

    let cached_prefix = vec![
        ModelMessage {
            role: MessageRole::System,
            content: "STATIC-SYS".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        },
        ModelMessage {
            role: MessageRole::User,
            content: "先做桌面端设置页布局".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        },
    ];
    let mut cached_msgs = cached_prefix.clone();
    cached_msgs.push(ModelMessage {
        role: MessageRole::Assistant,
        content: "已开始检查桌面端布局。".into(),
        images: vec![],
        tool_calls: vec![],
        tool_call_id: None,
    });
    let cached = CachedLiveTurnContext {
        inbox: Some(InboxNotices::default()),
        holder: exp.clone(),
        role: ConsoleAgentRole::Explicit,
        workspace_cwd: None,
        checkpoint_count: 0,
        seen_journal_len: 1,
        seen_goal_patch_seq: 0,
        folded_goal_patch_seq: 0,
        messages: cached_msgs.clone(),
    };

    // 1. Warm resume: frozen prefix MUST stay byte-identical; emit `<goal-patch-pointer>` in tail.
    let prefix_ctx = TurnContextPrefixContext {
        policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
        snap: &snap,
        holder: &exp,
        role: ConsoleAgentRole::Explicit,
        journal_entries: &entries,
        static_system_prompt: "STATIC-SYS".into(),
        memory_prompt: None,
        persona_prompt: None,
        mail_history: &[],
        cached_live: Some(cached),
    };
    let prefix_plan = s5_turn_context_prefix_and_resume_plan()
        .run(&prefix_ctx, TurnContextPrefixRequest { has_candidate_tail: false })
        .expect("warm prefix plan");
    assert!(prefix_plan.resumed_live);
    assert_eq!(prefix_plan.messages, cached_prefix);
    assert_eq!(prefix_plan.layout.folded_goal_patch_seq, 0);
    assert_eq!(prefix_plan.layout.seen_goal_patch_seq, 0);

    let failed_children = HashSet::new();
    let tail_ctx = TurnContextTailContext {
        policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
        snap: &snap,
        holder: &exp,
        journal_entries: &entries,
        mail_history: &[],
        active_failed_provider_children: &failed_children,
        manager_diagnosis: None,
        project_swarm_policy: None,
        prefix_plan,
        saved_tail: None,
    };
    let warm_assembled = s5_turn_context_tail_projection_plan()
        .run(&tail_ctx, TurnContextTailRequest { include_manager_diagnosis: false })
        .expect("warm tail assembly");
    assert_eq!(warm_assembled.layout.seen_goal_patch_seq, 1);
    assert_eq!(warm_assembled.layout.folded_goal_patch_seq, 0);
    assert_eq!(&warm_assembled.messages[..cached_prefix.len()], &cached_prefix[..]);
    let patch_msgs: Vec<_> = warm_assembled
        .messages
        .iter()
        .filter(|m| m.content.starts_with("<goal-patch-pointer"))
        .collect();
    assert_eq!(patch_msgs.len(), 1);
    assert!(patch_msgs[0].content.contains("cache-mode=\"warm_tail_patch\""));
    assert!(patch_msgs[0].content.contains("base-folded-seq=\"0\""));
    assert!(patch_msgs[0].content.contains("active-patch-seq=\"1\""));
    assert!(patch_msgs[0].content.contains("补充：同时兼容移动窄屏"));

    // 2. Subsequent warm step with seen_goal_patch_seq == 1: do NOT duplicate `<goal-patch-pointer>`.
    let cached_step2 = CachedLiveTurnContext {
        inbox: Some(warm_assembled.layout.inbox.clone()),
        holder: exp.clone(),
        role: ConsoleAgentRole::Explicit,
        workspace_cwd: None,
        checkpoint_count: 0,
        seen_journal_len: entries.len(),
        seen_goal_patch_seq: 1,
        folded_goal_patch_seq: 0,
        messages: warm_assembled.messages.clone(),
    };
    let prefix_ctx_2 = TurnContextPrefixContext {
        policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
        snap: &snap,
        holder: &exp,
        role: ConsoleAgentRole::Explicit,
        journal_entries: &entries,
        static_system_prompt: "STATIC-SYS".into(),
        memory_prompt: None,
        persona_prompt: None,
        mail_history: &[],
        cached_live: Some(cached_step2),
    };
    let prefix_plan_2 = s5_turn_context_prefix_and_resume_plan()
        .run(&prefix_ctx_2, TurnContextPrefixRequest { has_candidate_tail: false })
        .expect("second warm prefix plan");
    assert!(prefix_plan_2.resumed_live);
    let tail_ctx_2 = TurnContextTailContext {
        policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
        snap: &snap,
        holder: &exp,
        journal_entries: &entries,
        mail_history: &[],
        active_failed_provider_children: &failed_children,
        manager_diagnosis: None,
        project_swarm_policy: None,
        prefix_plan: prefix_plan_2,
        saved_tail: None,
    };
    let warm_step2 = s5_turn_context_tail_projection_plan()
        .run(&tail_ctx_2, TurnContextTailRequest { include_manager_diagnosis: false })
        .expect("second warm tail assembly");
    assert_eq!(
        warm_step2
            .messages
            .iter()
            .filter(|m| m.content.starts_with("<goal-patch-pointer"))
            .count(),
        1,
        "must not duplicate already-synced goal patch pointer"
    );

    // 3. Cold rebuild: fold patch #1 directly into Directive base (zero redundant tail pointer).
    let cold_prefix_ctx = TurnContextPrefixContext {
        policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
        snap: &snap,
        holder: &exp,
        role: ConsoleAgentRole::Explicit,
        journal_entries: &entries,
        static_system_prompt: "STATIC-SYS".into(),
        memory_prompt: None,
        persona_prompt: None,
        mail_history: &[],
        cached_live: None,
    };
    let cold_prefix = s5_turn_context_prefix_and_resume_plan()
        .run(&cold_prefix_ctx, TurnContextPrefixRequest { has_candidate_tail: false })
        .expect("cold prefix plan");
    assert!(!cold_prefix.resumed_live);
    assert_eq!(cold_prefix.layout.folded_goal_patch_seq, 1);
    assert_eq!(cold_prefix.layout.seen_goal_patch_seq, 1);
    assert!(cold_prefix.messages[1].content.contains("先做桌面端设置页布局"));
    assert!(cold_prefix.messages[1].content.contains("补充：同时兼容移动窄屏"));

    let cold_tail_ctx = TurnContextTailContext {
        policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
        snap: &snap,
        holder: &exp,
        journal_entries: &entries,
        mail_history: &[],
        active_failed_provider_children: &failed_children,
        manager_diagnosis: None,
        project_swarm_policy: None,
        prefix_plan: cold_prefix,
        saved_tail: None,
    };
    let cold_assembled = s5_turn_context_tail_projection_plan()
        .run(&cold_tail_ctx, TurnContextTailRequest { include_manager_diagnosis: false })
        .expect("cold tail assembly");
    assert_eq!(
        cold_assembled
            .messages
            .iter()
            .filter(|m| m.content.starts_with("<goal-patch-pointer"))
            .count(),
        0,
        "cold rebuild folds patch #1 into base directive without redundant tail pointer"
    );

    // 4. Warm patch #2 on top of folded base #1: keep base #1 frozen and emit ONLY patch #2.
    let mut snap2 = snap.clone();
    snap2.goal_patches.push(GoalPatchEntry {
        patch_seq: 2,
        text: "补充：支持深色主题对比度".into(),
        ts: "2026-12-20T00:02:00Z".into(),
        delivery_event_id: Some("del-p2".into()),
    });
    snap2.active_goal_patch_seq = 2;
    let cached_after_cold = CachedLiveTurnContext {
        inbox: Some(cold_assembled.layout.inbox.clone()),
        holder: exp.clone(),
        role: ConsoleAgentRole::Explicit,
        workspace_cwd: None,
        checkpoint_count: 0,
        seen_journal_len: entries.len(),
        seen_goal_patch_seq: 1,
        folded_goal_patch_seq: 1,
        messages: cold_assembled.messages.clone(),
    };
    let p2_prefix_ctx = TurnContextPrefixContext {
        policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
        snap: &snap2,
        holder: &exp,
        role: ConsoleAgentRole::Explicit,
        journal_entries: &entries,
        static_system_prompt: "STATIC-SYS".into(),
        memory_prompt: None,
        persona_prompt: None,
        mail_history: &[],
        cached_live: Some(cached_after_cold),
    };
    let p2_prefix = s5_turn_context_prefix_and_resume_plan()
        .run(&p2_prefix_ctx, TurnContextPrefixRequest { has_candidate_tail: false })
        .expect("patch #2 warm prefix plan");
    assert!(p2_prefix.resumed_live);
    assert_eq!(p2_prefix.messages[1].content, cold_assembled.messages[1].content);

    let p2_tail_ctx = TurnContextTailContext {
        policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
        snap: &snap2,
        holder: &exp,
        journal_entries: &entries,
        mail_history: &[],
        active_failed_provider_children: &failed_children,
        manager_diagnosis: None,
        project_swarm_policy: None,
        prefix_plan: p2_prefix,
        saved_tail: None,
    };
    let p2_assembled = s5_turn_context_tail_projection_plan()
        .run(&p2_tail_ctx, TurnContextTailRequest { include_manager_diagnosis: false })
        .expect("patch #2 warm tail assembly");
    assert_eq!(p2_assembled.layout.folded_goal_patch_seq, 1);
    assert_eq!(p2_assembled.layout.seen_goal_patch_seq, 2);
    let ptr = p2_assembled
        .messages
        .iter()
        .find(|m| m.content.starts_with("<goal-patch-pointer"))
        .expect("warm patch #2 pointer present");
    assert!(ptr.content.contains("base-folded-seq=\"1\""));
    assert!(ptr.content.contains("active-patch-seq=\"2\""));
    assert!(ptr.content.contains("补充：支持深色主题对比度"));
    assert!(!ptr.content.contains("补充：同时兼容移动窄屏"));

    // Verify Layer::GoalPatchPointer is declared in context_op layers enum.
    assert!(matches!(Layer::GoalPatchPointer, Layer::GoalPatchPointer));
}

#[test]
fn cold_fallback_with_memory_and_persona_folds_directive_without_overwriting_memory() {
    let exp = default_explicit_agent_for_project("proj-a");
    let mut snap = sample_task("task-mem-1", "proj-a", &exp, TaskStatus::Running);
    snap.goal_patches = vec![GoalPatchEntry {
        patch_seq: 1,
        text: "补充：冷回退不得覆盖 Memory 层".into(),
        ts: "2026-12-20T00:01:00Z".into(),
        delivery_event_id: Some("del-mem-p1".into()),
    }];
    snap.active_goal_patch_seq = 1;

    let entries = vec![
        JournalEntry {
            seq: 1,
            ts: "2026-12-20T00:00:00Z".into(),
            kind: "task.created".into(),
            data: BTreeMap::from([("directive".into(), json!("先做桌面端设置页布局"))]),
        },
        JournalEntry {
            seq: 2,
            ts: "2026-12-20T00:01:00Z".into(),
            kind: "task.goal_amended".into(),
            data: BTreeMap::from([
                ("patchSeq".into(), json!(1)),
                ("patchText".into(), json!("补充：冷回退不得覆盖 Memory 层")),
            ]),
        },
    ];

    // Force cold fallback (`Resume::Rebuild`) via mismatched holder/checkpoint count and empty live tail.
    let stale_cached = CachedLiveTurnContext {
        inbox: Some(InboxNotices::default()),
        holder: "proj-other:explicit".into(),
        role: ConsoleAgentRole::Explicit,
        workspace_cwd: None,
        checkpoint_count: 99,
        seen_journal_len: 1,
        seen_goal_patch_seq: 0,
        folded_goal_patch_seq: 0,
        messages: vec![],
    };
    let prefix_ctx = TurnContextPrefixContext {
        policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
        snap: &snap,
        holder: &exp,
        role: ConsoleAgentRole::Explicit,
        journal_entries: &entries,
        static_system_prompt: "STATIC-SYS".into(),
        memory_prompt: Some("MEMORY-CONTENT-MUST-SURVIVE".into()),
        persona_prompt: Some("PERSONA-CONTENT".into()),
        mail_history: &[],
        cached_live: Some(stale_cached),
    };
    let plan = s5_turn_context_prefix_and_resume_plan()
        .run(&prefix_ctx, TurnContextPrefixRequest { has_candidate_tail: false })
        .expect("cold fallback prefix plan with memory and persona");

    assert!(!plan.resumed_live);
    assert_eq!(plan.layout.folded_goal_patch_seq, 1);
    assert_eq!(plan.layout.seen_goal_patch_seq, 1);
    assert_eq!(plan.messages.len(), 4);
    assert_eq!(plan.messages[0].role, MessageRole::System);
    assert!(plan.messages[0].content.contains("STATIC-SYS"));
    assert!(plan.messages[1].content.contains("PERSONA-CONTENT"));
    assert!(
        plan.messages[2].content.contains("先做桌面端设置页布局")
            && plan.messages[2].content.contains("补充：冷回退不得覆盖 Memory 层"),
        "Directive layer (index 2) must receive folded goal patch, got: {}",
        plan.messages[2].content
    );
    assert!(
        plan.messages[3].content.contains("MEMORY-CONTENT-MUST-SURVIVE"),
        "Memory layer (index 3) must remain untouched, got: {}",
        plan.messages[3].content
    );
    assert!(
        !plan.messages[3].content.contains("补充：冷回退不得覆盖 Memory 层"),
        "Memory layer must not be overwritten with folded directive"
    );
}
