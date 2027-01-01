use ha_operators::fsm::{
    evaluate_memory_approval_transition, is_memory_approval_op_enabled, MemoryApprovalOp,
};
use ha_operators::subjects::s5_turn_context_plan::{
    s5_turn_context_prefix_and_resume_plan, TurnContextPrefixContext, TurnContextPrefixRequest,
    DEFAULT_TURN_CONTEXT_POLICY_TABLE,
};
use ha_operators::subjects::s8_knowledge_design::{
    s8_memory_settlement, MemorySettlementRequest, DEFAULT_S8_MEMORY_SETTLEMENT_POLICY_TABLE,
};
use ha_operators::subjects::s8_memory_approval_plan::{
    build_daily_project_memory_audit_plan_pure, build_user_correction_memory_analysis_plan_pure,
    UserCorrectionMemoryAnalysisInput,
    compose_explicit_persona_and_user_prompt_pure, format_memory_index_catalog_pure,
    plan_complete_memory_independent_review_pure, DEFAULT_MEMORY_APPROVAL_POLICY_TABLE,
};
use ha_types::{
    ConsoleAgentRole, DispatchPurpose, DispatchPurposeKind, MemoryApprovalStatus, MemoryEntry,
    MemoryReviewTrigger, MemoryTargetScope, SubagentRole, TaskSnapshot,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;

fn sample_entry(status: MemoryApprovalStatus) -> MemoryEntry {
    MemoryEntry {
        id: "mem-test-1".into(),
        scope: MemoryTargetScope::ProjectMemory,
        project_id: Some("proj-demo".into()),
        task_id: Some("task-1".into()),
        checkpoint_id: None,
        title: "自动登录规则".into(),
        content: "凭据齐备且有固定脚本时直接执行自动登录。".into(),
        target_file: "/tmp/proj-demo.md".into(),
        status,
        approved: status == MemoryApprovalStatus::Approved,
        created_at: "2026-12-26T00:00:00Z".into(),
        review_advice: None,
        is_meta_reflection: false,
    }
}

#[test]
fn persona_and_approved_preferences_load_for_all_roles_with_frontstage_scoped_soul() {
    let soul = "# SOUL\nfrontstage-soul-marker";
    let user = "# USER\nuser-md-standing-rule";
    let proactive = "# Proactive\nproactive-frontstage-only";
    let mut approved_prefs = String::new();
    for i in 1..=25 {
        approved_prefs.push_str(&format!(
            "<!-- mem:mem-p{i} -->\n- [已审批] 偏好规则 {i:02}: 长期有效的用户纠偏说明文本，用于触发两级目录索引。\n\n"
        ));
    }

    for role in [ConsoleAgentRole::Ceo, ConsoleAgentRole::Explicit] {
        let rendered = compose_explicit_persona_and_user_prompt_pure(
            &DEFAULT_MEMORY_APPROVAL_POLICY_TABLE,
            role,
            Some(soul),
            Some(user),
            "/data/memory/USER.md",
            Some(proactive),
            Some(&approved_prefs),
            "/data/memory/user-preferences.md",
        )
        .expect("frontstage role must render persona and user preferences");
        assert!(rendered.contains("frontstage-soul-marker"));
        assert!(rendered.contains("proactive-frontstage-only"));
        assert!(rendered.contains("user-md-standing-rule"));
        assert!(rendered.contains("/data/memory/USER.md"));
        assert!(rendered.contains("偏好规则 01"));
        assert!(rendered.contains("偏好规则 25"));
        assert!(rendered.contains("user-preferences.md"));
        assert!(rendered.contains("read_file"));
        assert!(rendered.contains("- L"), "index-only catalog must include 1-based line numbers: {rendered}");
        assert!(
            !rendered.contains("长期有效的用户纠偏说明文本，用于触发两级目录索引"),
            "user-preferences.md body prose must not be dumped into prompt: {rendered}"
        );
    }

    for role in [
        ConsoleAgentRole::Implicit,
        ConsoleAgentRole::Memory,
        ConsoleAgentRole::Patrol,
    ] {
        let rendered = compose_explicit_persona_and_user_prompt_pure(
            &DEFAULT_MEMORY_APPROVAL_POLICY_TABLE,
            role,
            Some(soul),
            Some(user),
            "/data/memory/USER.md",
            Some(proactive),
            Some(&approved_prefs),
            "/data/memory/user-preferences.md",
        )
        .expect("internal role must still receive USER.md and approved user-preferences.md");
        assert!(
            !rendered.contains("frontstage-soul-marker"),
            "role {role:?} must not load SOUL.md"
        );
        assert!(
            !rendered.contains("proactive-frontstage-only"),
            "role {role:?} must not load proactive-preferences.md"
        );
        assert!(rendered.contains("user-md-standing-rule"));
        assert!(rendered.contains("/data/memory/USER.md"));
        assert!(rendered.contains("偏好规则 01"));
        assert!(rendered.contains("user-preferences.md"));
        assert!(
            !rendered.contains("长期有效的用户纠偏说明文本，用于触发两级目录索引"),
            "user-preferences.md body prose must not be dumped into prompt: {rendered}"
        );
    }
}

#[test]
fn skills_style_index_catalog_never_dumps_body_even_for_small_docs() {
    let small_approved = "<!-- mem:mem-1 -->\n- [已审批] 简洁全局铁律: BODY_MUST_NOT_BE_DUMPED_APPROVED。\n";
    let rendered = format_memory_index_catalog_pure(
        small_approved,
        "/data/memory/global-memory.md",
        "全局扩展记忆 (global-memory.md)",
        40,
    )
    .expect("small approved doc must still render an index");
    assert!(rendered.contains("简洁全局铁律"));
    assert!(rendered.contains("- L2:"));
    assert!(rendered.contains("/data/memory/global-memory.md"));
    assert!(rendered.contains("read_file"));
    assert!(!rendered.contains("BODY_MUST_NOT_BE_DUMPED_APPROVED"));

    let small_heading = "# 专题标题\n\nBODY_MUST_NOT_BE_DUMPED_HEADING\n";
    let rendered_h = format_memory_index_catalog_pure(
        small_heading,
        "/data/memory/projects/proj-x.md",
        "项目记忆 (proj-x)",
        40,
    )
    .expect("heading doc must render an index");
    assert!(rendered_h.contains("# 专题标题"));
    assert!(rendered_h.contains("- L1:"));
    assert!(!rendered_h.contains("BODY_MUST_NOT_BE_DUMPED_HEADING"));

    let small_plain = "<!-- meta -->\n纯文本第一行索引标题\nBODY_MUST_NOT_BE_DUMPED_PLAIN\n";
    let rendered_p = format_memory_index_catalog_pure(
        small_plain,
        "/data/memory/projects/proj-plain.md",
        "项目记忆 (proj-plain)",
        40,
    )
    .expect("plain doc must fall back to first non-comment line");
    assert!(rendered_p.contains("纯文本第一行索引标题"));
    assert!(rendered_p.contains("- L2:"));
    assert!(!rendered_p.contains("BODY_MUST_NOT_BE_DUMPED_PLAIN"));
}

#[test]
fn s5_prefix_preserves_memory_and_persona_for_worker_subagent() {
    let snap: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "task-worker-1",
        "title": "Worker task",
        "directive": "Check auto-login script",
        "projectId": "proj-demo",
        "subagentRole": "worker",
        "ownerEpoch": 1,
        "status": "running",
        "createdAt": "2026-12-26T00:00:00Z",
        "updatedAt": "2026-12-26T00:00:00Z"
    }))
    .unwrap();
    assert_eq!(snap.subagent_role, Some(SubagentRole::Worker));

    let ctx = TurnContextPrefixContext {
        policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
        snap: &snap,
        holder: "proj-demo:implicit",
        role: ConsoleAgentRole::Implicit,
        journal_entries: &[],
        static_system_prompt: "SYS".into(),
        memory_prompt: Some("GLOBAL-AND-PROJECT-MEMORY".into()),
        persona_prompt: Some("<persona-and-user-profile>\nUSER-PREFS\n</persona-and-user-profile>".into()),
        mail_history: &[],
        cached_live: None,
        recent_session_handoff: None,
    };
    let plan = s5_turn_context_prefix_and_resume_plan()
        .run(&ctx, TurnContextPrefixRequest { has_candidate_tail: false })
        .expect("prefix plan succeeds");
    let joined = plan
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined.contains("GLOBAL-AND-PROJECT-MEMORY"),
        "Worker prefix must include Layer::Memory: {joined}"
    );
    assert!(
        joined.contains("USER-PREFS"),
        "Worker prefix must include Layer::Persona: {joined}"
    );
}

#[test]
fn daily_audit_plan_includes_user_conversation_signals() {
    let signals = vec!["- 账号和密码都有固定脚本，不要再提示手动登录".to_string()];
    let plan = build_daily_project_memory_audit_plan_pure(
        "proj-93fbbb9c",
        "xingchi-auto",
        "2026-12-26",
        &[],
        Some("/tmp/xingchi-auto"),
        None,
        &signals,
    );
    assert!(
        plan.directive.contains("不要再提示手动登录"),
        "daily audit directive must include user correction signals: {}",
        plan.directive
    );
}

#[test]
fn ceo_delegated_auto_approve_fsm_settlement_and_review_verdict() {
    let pending = sample_entry(MemoryApprovalStatus::Pending);
    let approved = sample_entry(MemoryApprovalStatus::Approved);

    assert!(is_memory_approval_op_enabled(
        MemoryApprovalStatus::Pending,
        MemoryApprovalOp::CeoDelegatedApprove
    ));
    assert_eq!(
        evaluate_memory_approval_transition(&pending, MemoryApprovalOp::CeoDelegatedApprove, false)
            .expect("CEO delegated approve allowed for Pending -> Approved"),
        MemoryApprovalStatus::Approved
    );
    assert_eq!(
        evaluate_memory_approval_transition(&approved, MemoryApprovalOp::HumanReject, true)
            .expect("User may remove already-approved memory post-hoc"),
        MemoryApprovalStatus::Removed
    );

    // Authorized CEO delegated settlement
    let ceo_admitted = s8_memory_settlement()
        .run(
            &DEFAULT_S8_MEMORY_SETTLEMENT_POLICY_TABLE,
            MemorySettlementRequest {
                memory_id: pending.id.clone(),
                approved: true,
                is_human_actor: false,
                is_ceo_delegated: true,
                entry: Some(Box::new(pending.clone())),
            },
        )
        .expect("CEO delegated approval must be admitted");
    assert_eq!(ceo_admitted.next_status(), MemoryApprovalStatus::Approved);
    assert_eq!(ceo_admitted.ledger_event_kind(), "memory.approved");

    // Unauthorized non-human non-CEO approval MUST still fail closed
    assert!(
        s8_memory_settlement()
            .run(
                &DEFAULT_S8_MEMORY_SETTLEMENT_POLICY_TABLE,
                MemorySettlementRequest {
                    memory_id: pending.id.clone(),
                    approved: true,
                    is_human_actor: false,
                    is_ceo_delegated: false,
                    entry: Some(Box::new(pending.clone())),
                },
            )
            .is_err(),
        "unauthorized non-human non-CEO approval must fail closed"
    );

    // CEO auto-reject does NOT trigger human rejection reflection
    let ceo_reject = s8_memory_settlement()
        .run(
            &DEFAULT_S8_MEMORY_SETTLEMENT_POLICY_TABLE,
            MemorySettlementRequest {
                memory_id: pending.id.clone(),
                approved: false,
                is_human_actor: false,
                is_ceo_delegated: true,
                entry: Some(Box::new(pending.clone())),
            },
        )
        .expect("CEO delegated reject must be admitted");
    assert_eq!(ceo_reject.ledger_event_kind(), "memory.removed");
    assert!(!ceo_reject.track_reflection());

    // Auto trigger + APPROVE => should_auto_approve = true, advice_status = "auto_approved"
    let auto_snap: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "t-auto-rev",
        "title": "Auto review",
        "directive": "Review",
        "ownerEpoch": 1,
        "status": "running",
        "createdAt": "2026-12-26T00:00:00Z",
        "updatedAt": "2026-12-26T00:00:00Z",
        "dispatchPurpose": DispatchPurpose {
            kind: DispatchPurposeKind::MemoryReview,
            source_task_id: None,
            target_id: Some("mem-test-1".into()),
            scope_ids: vec![],
            memory_review_trigger: Some(MemoryReviewTrigger::Auto),
            reconcile_scope: None,
        }
    }))
    .unwrap();
    let auto_plan = plan_complete_memory_independent_review_pure(
        &auto_snap,
        "succeeded",
        "VERDICT: APPROVE\nReusable project invariant",
    )
    .unwrap();
    assert!(auto_plan.should_auto_approve);
    assert!(!auto_plan.should_auto_reject);
    assert_eq!(auto_plan.advice_status, "auto_approved");

    // Manual trigger + APPROVE => should_auto_approve = false
    let manual_snap: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "t-manual-rev",
        "title": "Manual review",
        "directive": "Review",
        "ownerEpoch": 1,
        "status": "running",
        "createdAt": "2026-12-26T00:00:00Z",
        "updatedAt": "2026-12-26T00:00:00Z",
        "dispatchPurpose": DispatchPurpose {
            kind: DispatchPurposeKind::MemoryReview,
            source_task_id: None,
            target_id: Some("mem-test-1".into()),
            scope_ids: vec![],
            memory_review_trigger: Some(MemoryReviewTrigger::Manual),
            reconcile_scope: None,
        }
    }))
    .unwrap();
    let manual_plan = plan_complete_memory_independent_review_pure(
        &manual_snap,
        "succeeded",
        "VERDICT: APPROVE\nNeeds human confirmation",
    )
    .unwrap();
    assert!(!manual_plan.should_auto_approve);
    assert_eq!(manual_plan.advice_status, "recommend_approve");
}

#[test]
fn user_correction_memory_analysis_plan_includes_signals_and_five_questions() {
    let signals = vec!["- 怎么又让我手动登录，明明有固定脚本！".to_string()];
    let plan = build_user_correction_memory_analysis_plan_pure(
        UserCorrectionMemoryAnalysisInput {
            source_task_id: "task-src-1234567890",
            project_id: "proj-93fbbb9c",
            project_name: "xingchi-auto",
            triggering_agent: "proj-93fbbb9c:explicit",
            trigger_tool: "user.reply",
            task_directive_excerpt: "检查账号签到状态",
            recent_user_signals: &signals,
            agent_reply_excerpt: Some("我马上按自动登录脚本修正。"),
            workspace_cwd: Some("/tmp/xingchi-auto"),
            trigger_nonce: "abc12345",
        },
    );
    assert_eq!(plan.memory_agent_key, "global:memory");
    assert_eq!(plan.project_id, "proj-93fbbb9c");
    assert_eq!(plan.dispatch_purpose.kind, DispatchPurposeKind::MemoryAudit);
    assert_eq!(
        plan.dispatch_purpose.source_task_id.as_deref(),
        Some("task-src-1234567890")
    );
    assert_eq!(
        plan.dispatch_purpose.target_id.as_deref(),
        Some("user_correction:task-src-1234567890:abc12345")
    );
    assert!(plan.task_title.contains("用户情绪与纠偏即时复盘"));
    assert!(plan.directive.contains("怎么又让我手动登录"));
    assert!(plan.directive.contains("我马上按自动登录脚本修正"));
    for q in [
        "为什么用户现在这次表达了这个情绪",
        "值得学习或巩固",
        "有什么需要修改的",
        "是否需要沉淀记下来",
        "应该记在哪里",
    ] {
        assert!(
            plan.directive.contains(q),
            "analysis directive missing question fragment `{q}`: {}",
            plan.directive
        );
    }
}

#[test]
fn unrecognized_or_failed_review_defaults_to_ceo_manual_audit() {
    use ha_operators::memory_lifecycle_op::{parse_memory_review_token, MemoryReviewParsedToken};

    assert_eq!(
        parse_memory_review_token("无结论\n只是给了一些背景"),
        MemoryReviewParsedToken::Unknown
    );
    assert_eq!(
        parse_memory_review_token("VERDICT: APPROVE\n高价值规则"),
        MemoryReviewParsedToken::Approve
    );
    assert_eq!(
        parse_memory_review_token("VERDICT: REVISE\n需要改写"),
        MemoryReviewParsedToken::Revise
    );
    assert_eq!(
        parse_memory_review_token("VERDICT: REJECT\n重复"),
        MemoryReviewParsedToken::Reject
    );

    let auto_snap: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "t-auto-manual-fallback",
        "title": "Auto review",
        "directive": "Review",
        "ownerEpoch": 1,
        "status": "running",
        "createdAt": "2026-12-26T00:00:00Z",
        "updatedAt": "2026-12-26T00:00:00Z",
        "dispatchPurpose": DispatchPurpose {
            kind: DispatchPurposeKind::MemoryReview,
            source_task_id: None,
            target_id: Some("mem-test-1".into()),
            scope_ids: vec![],
            memory_review_trigger: Some(MemoryReviewTrigger::Auto),
            reconcile_scope: None,
        }
    }))
    .unwrap();

    let unknown = plan_complete_memory_independent_review_pure(
        &auto_snap,
        "succeeded",
        "审核完成，但没有给出结构化结论",
    )
    .unwrap();
    assert_eq!(unknown.verdict_code, "manual_review");
    assert_eq!(unknown.advice_status, "manual_review_required");
    assert!(!unknown.should_auto_approve);
    assert!(!unknown.should_auto_reject);

    let failed = plan_complete_memory_independent_review_pure(
        &auto_snap,
        "failed",
        "VERDICT: APPROVE\n传输中断前的残留文本",
    )
    .unwrap();
    assert_eq!(failed.verdict_code, "manual_review");
    assert_eq!(failed.advice_status, "manual_review_required");
    assert!(!failed.should_auto_approve);
    assert!(!failed.should_auto_reject);
}
