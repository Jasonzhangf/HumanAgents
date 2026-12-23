use std::sync::Arc;
use ha_operators::shared_chips::{
    actor_project_attribution_chip, eval_shared_time_window, s4_timer_wake_settlement_chip,
    s5_tool_batch_budget_and_file_change_chip,
    shared_actor_role_chip, shared_bound_file_changes_for_persistence,
    shared_evaluate_review_receipt_with_policy, shared_fsm_transition_chip,
    shared_main_session_classifier_chip, shared_project_scope_chip, shared_review_receipt_chip,
    shared_task_card_projection_chip, shared_task_lifecycle_chip, shared_time_window_chip,
    task_ancestry_walker_chip, ActorProjectAttributionRequest, AncestryCloseMode,
    S4_WAKE_POLICY_TABLE, S4TimerWakeRequest, S5ToolBatchBudgetRequest,
    S5ToolBatchPolicyTable, SharedActorRoleRequest, SharedChipPolicyTable,
    SharedFsmTransitionPolicy, SharedFsmTransitionRequest, SharedProjectScopeRequest,
    SharedReviewReceiptPolicyTable, SharedReviewReceiptRequest, SharedReviewVersionPolicy,
    SharedTaskCardProjectionRequest, SharedTaskLifecycleRequest, SharedTimeWindowPolicyTable,
    SharedTimeWindowRequest, TaskAncestryWalkerRequest, TASK_LIFECYCLE_PREDICATE_POLICY,
};
use ha_operators::dag_sched_op::dependency_readiness::is_ready_dependency_dependent_candidate;
use ha_types::{
    ByteChangeEvidence, DependencyRequirement, FileChangeRecord, ReviewReceipt, SubagentRole,
    TaskSnapshot, TaskStage, TaskStatus,
};
use pipeline_runtime::ontology::{CompositeChip, TransitionRule, Transitions};
use pipeline_runtime::operators::{arith, cmp, fold, logic, lut, mux, parse_gate, BASE_OPERATORS};
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

fn sample_task(task_id: &str, status: TaskStatus, subagent_role: Option<SubagentRole>) -> TaskSnapshot {
    let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
        "taskId": task_id,
        "title": "  [worker] Z1 zero-branch verification  ",
        "directive": "verify zero branch",
        "ownerEpoch": 1,
        "status": "queued",
        "turnCount": 0,
        "createdAt": "2026-12-21T00:00:00Z",
        "updatedAt": "2026-12-21T00:00:00Z",
    }))
    .expect("valid sample TaskSnapshot");
    snap.agent_key = Some("proj-a:implicit".into());
    snap.project_id = Some("proj-a".into());
    snap.status = status;
    snap.subagent_role = subagent_role;
    snap.delivery_version = 3;
    snap
}

fn sample_receipt(reviewed_task_id: Option<&str>, verdict: &str, version: Option<u64>) -> ReviewReceipt {
    ReviewReceipt {
        receipt_id: "rcpt-z1".into(),
        review_ticket_id: None,
        reviewer_task_id: "task-rev".into(),
        reviewed_task_id: reviewed_task_id.map(str::to_string),
        reviewed_delivery_version: version,
        reviewer_agent_key: "proj-a:implicit".into(),
        reviewer_provider: None,
        reviewer_model: None,
        verdict: verdict.into(),
        summary: "verified".into(),
        report_path: Some("reports/z1-review.md".into()),
        issued_at: "2026-12-21T00:00:00Z".into(),
    }
}

#[test]
fn whitebox_z0_appsdk_105_operators_upstream_contracts() {
    // 1. Verify upstream AppSDK (c98f2c95+) base operators catalog (>= 105 base operators across 11 groups).
    assert!(BASE_OPERATORS.len() >= 105);
    assert!(logic::and3(true, logic::not(false), cmp::ge(5u32, 5)));
    assert_eq!(mux::mux2(true, "yes", "no"), "yes");
    assert_eq!(arith::clamp_u64(150, 0, 100), 100);

    #[derive(Clone, Copy)]
    struct Row {
        a: Option<bool>,
        out: u8,
    }
    const ROWS: &[Row] = &[
        Row { a: Some(true), out: 1 },
        Row { a: Some(false), out: 2 },
    ];
    let hit = lut::pla_unique(ROWS, |r| lut::cell_eq(r.a, true), |r| Ok(r.out))
        .expect("unique PLA hit");
    assert_eq!(hit, 1);
    assert!(lut::cell_eq::<u8>(None, 99));
    assert!(!lut::cell_eq(Some(10u8), 99));

    // 2. Verify upstream parse_gate
    assert_eq!(
        parse_gate::first_non_empty(&[None, Some("   "), Some("  alpha  "), Some("beta")]),
        Some("alpha")
    );
    assert_eq!(
        parse_gate::first_non_empty(&[None, Some(""), Some(" \t\n ")]),
        None
    );
    assert_eq!(
        parse_gate::first_non_empty_or(&[None, Some("  ")], "fallback"),
        "fallback"
    );

    assert_eq!(
        parse_gate::truncate_chars("你好世界", 4, "..."),
        ("你好世界".to_string(), false)
    );
    assert_eq!(
        parse_gate::truncate_chars("你好世界", 2, "..."),
        ("你好...".to_string(), true)
    );
    assert_eq!(
        parse_gate::truncate_chars("", 0, "..."),
        ("".to_string(), false)
    );
    assert_eq!(
        parse_gate::truncate_chars("a", 0, "..."),
        ("...".to_string(), true)
    );

    assert!(parse_gate::contains_any("error: connection reset", &["", "timeout", "reset"]));
    assert!(!parse_gate::contains_any("healthy", &["", "timeout", "reset"]));

    // 3. Verify upstream arith
    assert_eq!(arith::safe_ratio_u64(50, 0, 100), 0);
    assert_eq!(arith::safe_ratio_u64(1, 4, 10_000), 2_500);
    assert_eq!(arith::safe_ratio_u64(u64::MAX, 1, 1_000), u64::MAX);
    assert_eq!(arith::safe_percent_u64(75, 100), 75);
    assert_eq!(arith::safe_percent_u64(250, 100), 100);
    assert_eq!(arith::safe_percent_u64(10, 0), 0);
    assert_eq!(arith::safe_bps_u64(1, 2), 5_000);

    // 4. Verify upstream fold
    let coalesced = fold::coalesce_by_key(
        vec![("b", 1), ("a", 2), ("b", 5), ("c", 3), ("a", 10)],
        |(k, _)| *k,
        |(k, old_v), (_, new_v)| (*k, old_v + new_v),
    );
    assert_eq!(coalesced, vec![("b", 6), ("a", 12), ("c", 3)]);

    let prioritized = fold::prioritize_and_take(
        vec![1, 2, 3, 4, 5, 6],
        |x| *x % 2 == 0,
        4,
    );
    assert_eq!(prioritized, vec![2, 4, 6, 1]);
}

#[test]
fn whitebox_z1_all_13_shared_chips_circuits_preserve_exact_semantics() {
    // Circuit 1: SharedMainSessionClassifierChip
    let mut main_snap = sample_task("t-main", TaskStatus::Running, None);
    main_snap.agent_key = Some("proj-a:explicit".into());
    main_snap.parent_task_id = None;
    let is_main = shared_main_session_classifier_chip()
        .run(&SharedChipPolicyTable, ha_operators::shared_chips::SharedMainSessionClassifierRequest { snapshot: &main_snap })
        .expect("main session classifier");
    assert!(is_main);

    // Circuit 2: TaskAncestryWalkerChip (Terminal vs ClosedOnly + missing task)
    let mut root_snap = sample_task("root", TaskStatus::Succeeded, None);
    root_snap.stage = None;
    let mut child_snap = sample_task("child", TaskStatus::Succeeded, Some(SubagentRole::Worker));
    child_snap.parent_task_id = Some("root".into());
    child_snap.stage = Some(TaskStage::Closed);
    let mut tasks = HashMap::new();
    tasks.insert("root".into(), Arc::new(root_snap));
    tasks.insert("child".into(), Arc::new(child_snap));

    let term_walk = task_ancestry_walker_chip()
        .run(
            &SharedChipPolicyTable,
            TaskAncestryWalkerRequest {
                tasks: &tasks,
                task_id: "child",
                snapshot: None,
                max_hops: 8,
                close_mode: AncestryCloseMode::Terminal,
            },
        )
        .expect("terminal walk");
    assert_eq!(term_walk.root_id, "root");
    assert!(term_walk.all_closed);
    assert_eq!(term_walk.depth, 1);

    let closed_only_walk = task_ancestry_walker_chip()
        .run(
            &SharedChipPolicyTable,
            TaskAncestryWalkerRequest {
                tasks: &tasks,
                task_id: "child",
                snapshot: None,
                max_hops: 8,
                close_mode: AncestryCloseMode::ClosedOnly,
            },
        )
        .expect("closed-only walk");
    assert!(!closed_only_walk.all_closed);

    let missing_walk = task_ancestry_walker_chip()
        .run(
            &SharedChipPolicyTable,
            TaskAncestryWalkerRequest {
                tasks: &tasks,
                task_id: "non-existent",
                snapshot: None,
                max_hops: 8,
                close_mode: AncestryCloseMode::Terminal,
            },
        )
        .expect("missing walk");
    assert!(!missing_walk.all_closed);
    assert_eq!(missing_walk.depth, 0);

    // Circuit 3: ActorProjectAttributionChip
    let attr = actor_project_attribution_chip()
        .run(
            &SharedChipPolicyTable,
            ActorProjectAttributionRequest {
                keys: vec![Some("global:ceo"), None, Some("proj-z1:explicit")],
            },
        )
        .expect("actor attribution");
    assert_eq!(attr.as_deref(), Some("proj-z1"));

    // Circuit 4: S5ToolBatchBudgetAndFileChangeChip + shared_bound_file_changes_for_persistence
    let soft_policy = S5ToolBatchPolicyTable {
        enforcement_hard: false,
        max_tool_calls: 1,
        max_changed_files: 1,
        max_changes: 4,
        with_diff: 1,
        max_diff_chars: 10,
    };
    let soft_out = s5_tool_batch_budget_and_file_change_chip()
        .run(
            &soft_policy,
            S5ToolBatchBudgetRequest {
                used_calls: 5,
                existing_paths: vec!["a.rs".into()],
                call_write_paths: vec![Some("b.rs".into()), Some("c.rs".into())],
            },
        )
        .expect("soft budget");
    assert_eq!(soft_out.consumed_calls, 2);
    assert!(soft_out.denials.is_empty());

    let hard_policy = S5ToolBatchPolicyTable {
        enforcement_hard: true,
        max_tool_calls: 4,
        max_changed_files: 2,
        max_changes: 4,
        with_diff: 1,
        max_diff_chars: 10,
    };
    let hard_out = s5_tool_batch_budget_and_file_change_chip()
        .run(
            &hard_policy,
            S5ToolBatchBudgetRequest {
                used_calls: 1,
                existing_paths: vec!["src/a.rs".into()],
                call_write_paths: vec![
                    Some("src/b.rs".into()), // allowed (changed becomes {a, b}, len=2)
                    Some("src/c.rs".into()), // denied: max_changed_files=2
                    Some("src/a.rs".into()), // allowed: already in changed
                    Some("src/a.rs".into()), // denied: idx=3 >= remaining=3
                ],
            },
        )
        .expect("hard budget");
    assert_eq!(hard_out.consumed_calls, 3);
    assert_eq!(hard_out.denials.len(), 2);
    assert_eq!(hard_out.denials[0].0, 1);
    assert!(hard_out.denials[0].1.contains("max_changed_files=2"));
    assert_eq!(hard_out.denials[1].0, 3);
    assert!(hard_out.denials[1].1.contains("max_tool_calls=4"));

    let bounded = shared_bound_file_changes_for_persistence(
        &[
            FileChangeRecord {
                path: "/tmp/non-delivery.log".into(),
                added: 1,
                removed: 0,
                diff: Some("noop".into()),
                byte_evidence: Some(ByteChangeEvidence { changed: false }),
            },
            FileChangeRecord {
                path: "crates/ha-core/src/lib.rs".into(),
                added: 5,
                removed: 1,
                diff: Some("first diff".into()),
                byte_evidence: Some(ByteChangeEvidence { changed: true }),
            },
            FileChangeRecord {
                path: "crates/ha-core/src/lib.rs".into(),
                added: 7,
                removed: 2,
                diff: Some("0123456789ABCDEF".into()),
                byte_evidence: None,
            },
        ],
        2,
        1,
        10,
    );
    assert_eq!(bounded.len(), 2);
    assert_eq!(bounded[0].path, "crates/ha-core/src/lib.rs");
    assert_eq!(bounded[0].added, 7);
    assert_eq!(
        bounded[0].byte_evidence,
        Some(ByteChangeEvidence { changed: true }),
        "prior proving byte_evidence must survive duplicate path overwrite"
    );
    assert_eq!(
        bounded[0].diff.as_deref(),
        Some("0123456789\n... (diff truncated)")
    );
    assert_eq!(bounded[1].diff, None);

    // Circuit 5 & 6: S4TimerWakeSettlementChip & S4DependencyDependentsSelectorChip
    assert!(s4_timer_wake_settlement_chip()
        .run(
            &S4_WAKE_POLICY_TABLE,
            S4TimerWakeRequest {
                timer_present: true,
                target_inactive_or_delivered: true,
                agent_paused: false,
                agent_busy: false,
                idle_debounce_satisfied: true,
            },
        )
        .is_ok());
    let upstream = sample_task("task-up", TaskStatus::Succeeded, None);
    let mut ready_downstream = sample_task("task-dw-ready", TaskStatus::Created, None);
    ready_downstream.depends_on = vec!["task-up".into()];
    ready_downstream.dependency_requirements = BTreeMap::from([(
        "task-up".into(),
        DependencyRequirement::LegacySuccess,
    )]);
    let mut waiting_downstream = sample_task("task-dw-running", TaskStatus::Running, None);
    waiting_downstream.depends_on = vec!["task-up".into()];
    waiting_downstream.dependency_requirements = BTreeMap::from([(
        "task-up".into(),
        DependencyRequirement::LegacySuccess,
    )]);
    let tasks: HashMap<String, Arc<TaskSnapshot>> = HashMap::from([
        ("task-up".into(), Arc::new(upstream)),
        ("task-dw-ready".into(), Arc::new(ready_downstream)),
        ("task-dw-running".into(), Arc::new(waiting_downstream)),
    ]);
    assert!(is_ready_dependency_dependent_candidate(
        &tasks,
        "task-up",
        &tasks["task-dw-ready"],
        false,
        false,
        false,
    ));
    assert!(!is_ready_dependency_dependent_candidate(
        &tasks,
        "task-up",
        &tasks["task-dw-running"],
        false,
        false,
        false,
    ));

    // Circuit 7: SharedFsmTransitionChip
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    enum MiniState {
        Idle,
        Active,
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    enum MiniOp {
        Start,
        Stop,
    }
    fn allow_guard(allow: &bool) -> Result<(), &'static str> {
        mux::require(*allow, "GUARD_BLOCKED")
    }
    fn deny_msg(_s: MiniState, _o: MiniOp) -> &'static str {
        "CUSTOM_DENY_MISSING_TRANSITION"
    }
    static MINI_ROWS: [TransitionRule<MiniState, MiniOp, bool>; 1] = [TransitionRule {
        from: MiniState::Idle,
        op: MiniOp::Start,
        to: MiniState::Active,
        guard: allow_guard,
    }];
    static MINI_TABLE: OnceLock<Transitions<'static, MiniState, MiniOp, bool>> = OnceLock::new();
    let table_ref = MINI_TABLE.get_or_init(|| {
        ha_config::ha_ontology()
            .transitions("Task", &MINI_ROWS)
            .expect("Task transition table binds cleanly")
    });
    let fsm_policy = SharedFsmTransitionPolicy {
        table: table_ref,
        deny_reason: deny_msg,
    };
    let ok_next = shared_fsm_transition_chip()
        .run(
            &fsm_policy,
            SharedFsmTransitionRequest {
                state: MiniState::Idle,
                op: MiniOp::Start,
                ctx: &true,
            },
        )
        .expect("valid transition");
    assert_eq!(ok_next, MiniState::Active);

    let guard_err = shared_fsm_transition_chip()
        .run(
            &fsm_policy,
            SharedFsmTransitionRequest {
                state: MiniState::Idle,
                op: MiniOp::Start,
                ctx: &false,
            },
        )
        .expect_err("guard blocked");
    assert_eq!(guard_err, "GUARD_BLOCKED");

    let missing_err = shared_fsm_transition_chip()
        .run(
            &fsm_policy,
            SharedFsmTransitionRequest {
                state: MiniState::Idle,
                op: MiniOp::Stop,
                ctx: &true,
            },
        )
        .expect_err("missing transition");
    assert_eq!(missing_err, "CUSTOM_DENY_MISSING_TRANSITION");

    // Circuit 8: SharedTimeWindowChip
    let zero_exp = eval_shared_time_window(200, 150, 0);
    assert_eq!(zero_exp.elapsed_ms, 50);
    assert_eq!(zero_exp.remaining_ms, 0);
    assert!(zero_exp.expired);

    let zero_no_exp = shared_time_window_chip()
        .run(
            &SharedTimeWindowPolicyTable {
                zero_window_expires_immediately: false,
            },
            SharedTimeWindowRequest {
                now_ms: 200,
                anchor_ms: 150,
                window_ms: 0,
            },
        )
        .expect("zero window non-expiring");
    assert!(!zero_no_exp.expired);

    let active_win = eval_shared_time_window(180, 100, 100);
    assert_eq!(active_win.elapsed_ms, 80);
    assert_eq!(active_win.remaining_ms, 20);
    assert!(!active_win.expired);

    // Circuit 9, 10, 11: SharedActorRoleChip, SharedTaskLifecycleChip, SharedProjectScopeChip
    let role_id = shared_actor_role_chip()
        .run(
            &SharedChipPolicyTable,
            SharedActorRoleRequest {
                actor_key: "proj-a:auditor",
                subagent_role: Some(SubagentRole::Auditor),
                is_design_member: false,
            },
        )
        .expect("actor role");
    assert!(role_id.is_auditor && !role_id.is_control_plane);

    let tm_role_id = shared_actor_role_chip()
        .run(
            &SharedChipPolicyTable,
            SharedActorRoleRequest {
                actor_key: "proj-a:tech_master",
                subagent_role: None,
                is_design_member: false,
            },
        )
        .expect("tech_master actor role");
    assert!(tm_role_id.is_control_plane);

    let lc = shared_task_lifecycle_chip()
        .run(
            &TASK_LIFECYCLE_PREDICATE_POLICY,
            SharedTaskLifecycleRequest {
                status: TaskStatus::ReadyForReview,
            },
        )
        .expect("lifecycle");
    assert!(lc.is_live);

    let scope = shared_project_scope_chip()
        .run(
            &SharedChipPolicyTable,
            SharedProjectScopeRequest {
                target_project_id: "proj-a",
                task_project_id: None,
                actor_keys: vec![Some("proj-a:implicit")],
            },
        )
        .expect("project scope");
    assert!(scope.matches_target);

    // Circuit 12: SharedReviewReceiptChip (full freshness matrix)
    let strict_ok = shared_evaluate_review_receipt_with_policy(
        &sample_receipt(Some("t-1"), "ok", Some(3)),
        "t-1",
        3,
        SharedReviewVersionPolicy::StrictCurrent,
    );
    assert!(strict_ok.is_valid_approval);

    let closeout_reject_prior = shared_evaluate_review_receipt_with_policy(
        &sample_receipt(Some("t-1"), "changes_requested", Some(2)),
        "t-1",
        3,
        SharedReviewVersionPolicy::CloseoutAllowPriorOk,
    );
    assert!(closeout_reject_prior.is_stale_version);

    let closeout_reject_current = shared_evaluate_review_receipt_with_policy(
        &sample_receipt(Some("t-1"), "changes_requested", Some(3)),
        "t-1",
        3,
        SharedReviewVersionPolicy::CloseoutAllowPriorOk,
    );
    assert!(!closeout_reject_current.is_stale_version);
    assert!(!closeout_reject_current.is_valid_approval);

    let closeout_none = shared_evaluate_review_receipt_with_policy(
        &sample_receipt(Some("t-1"), "ok", None),
        "t-1",
        3,
        SharedReviewVersionPolicy::CloseoutAllowPriorOk,
    );
    assert!(closeout_none.is_stale_version);

    let relaxed_rcpt = sample_receipt(Some("t-1"), "ok", None);
    let relaxed_ver = shared_review_receipt_chip()
        .run(
            &SharedReviewReceiptPolicyTable {
                require_independent_reviewer: true,
                require_matching_delivery_version: false,
                require_report_path: true,
            },
            SharedReviewReceiptRequest {
                receipt: &relaxed_rcpt,
                expected_task_id: "t-1",
                current_delivery_version: 9,
                version_policy: SharedReviewVersionPolicy::StrictCurrent,
            },
        )
        .expect("relaxed version policy");
    assert!(!relaxed_ver.is_stale_version);
    assert!(relaxed_ver.is_valid_approval);

    // Circuit 13: SharedTaskCardProjectionChip across all role labels
    let role_cases: &[(Option<&str>, Option<SubagentRole>, &str)] = &[
        (Some("proj-a:implicit"), Some(SubagentRole::Worker), "worker"),
        (Some("proj-a:reviewer"), Some(SubagentRole::Reviewer), "reviewer"),
        (Some("proj-a:auditor"), Some(SubagentRole::Auditor), "auditor"),
        (Some("proj-a:tech_master"), Some(SubagentRole::TechMaster), "tech_master"),
        (Some("global:ceo"), None, "ceo"),
        (Some("proj-a:explicit"), None, "explicit"),
        (Some("proj-a:implicit"), None, "implicit"),
        (Some("global:patrol"), None, "patrol"),
        (Some("global:memory"), None, "memory"),
    ];
    for (agent_key, sub_role, expected_label) in role_cases {
        let mut t = sample_task("t-role", TaskStatus::ReadyForReview, *sub_role);
        t.agent_key = agent_key.map(str::to_string);
        t.current_owner = None;
        let card = shared_task_card_projection_chip()
            .run(&SharedChipPolicyTable, SharedTaskCardProjectionRequest { snapshot: &t })
            .expect("card projection");
        assert_eq!(
            card.role_label, *expected_label,
            "unexpected role_label for agent_key={agent_key:?}, subagent_role={sub_role:?}"
        );
    }
}
