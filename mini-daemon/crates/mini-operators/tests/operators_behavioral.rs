use mini_config::{
    default_embedded_bundle, BootTaskDisposition, BugEvent, BugStatus, CompatManifest,
    CompatNegotiationStatus, ContextPressureBand, CordisFiberStatus, DesignSessionStatus,
    EntityKind, PermissionRow, PluginAction, PluginEvent, PluginLifecycleStatus, PluginRiskTier,
    PolicyTableOverride, PromotionDecision, RetryDecisionAction, SemVer, TaskAction, TaskEvent,
    TaskStatus, TicketEvent, TicketStatus, UpgradeEvent, UpgradeStatus,
};
use mini_operators::*;
use pipeline_runtime::ontology::CompositeChip;
use pipeline_runtime::operators::fsm::TransitionRow;
use pipeline_runtime::operators::lut::RangeBucketRow;
use serde_json::json;

#[test]
fn table_driven_policy_change_alters_outputs() {
    static CUSTOM_TASK_ROWS: &[TransitionRow<TaskStatus, TaskEvent, TaskAction>] = &[
        TransitionRow {
            from: TaskStatus::Created,
            on: TaskEvent::Enqueue,
            to: TaskStatus::Running,
            action: TaskAction::AcquireLease,
        },
    ];
    let custom_policy = MiniFsmPolicy {
        transitions: CUSTOM_TASK_ROWS,
        require_non_empty_actor: true,
    };
    let out = mini_fsm_transition_chip()
        .run(
            &custom_policy,
            MiniFsmRequest {
                actor: "human",
                from: TaskStatus::Created,
                on: TaskEvent::Enqueue,
            },
        )
        .expect("custom FSM row");
    assert_eq!(out.to, TaskStatus::Running);
    assert_eq!(out.action, TaskAction::AcquireLease);

    static CUSTOM_BUCKETS: &[RangeBucketRow<u8, ContextPressureBand>] = &[
        RangeBucketRow {
            min_incl: Some(0),
            max_excl: Some(30),
            out: ContextPressureBand::Normal,
        },
        RangeBucketRow {
            min_incl: Some(30),
            max_excl: None,
            out: ContextPressureBand::RotateCheckpoint,
        },
    ];
    let mut budget_policy = DEFAULT_BUDGET_POLICY;
    budget_policy.pressure_buckets = CUSTOM_BUCKETS;
    budget_policy.compact_threshold_percent = 30;
    let res = eval_context_budget(
        &budget_policy,
        BudgetWire::new(100_000, 35_000, 4_096, 1_000, 1_000, true),
    )
    .expect("custom budget bucket");
    assert_eq!(res.pressure_band, ContextPressureBand::RotateCheckpoint);
    assert!(res.rotate_checkpoint);
}

#[test]
fn compat_gate_fails_closed_on_major_range_caps_and_malformed() {
    let policy = DEFAULT_COMPAT_POLICY;

    let ok_manifest = CompatManifest {
        protocol_major: 1,
        protocol_minor: 0,
        min_kernel_compat: "0.1.0".to_string(),
        max_kernel_compat: Some("0.9.0".to_string()),
        capability_set: vec!["stream".to_string(), "echo".to_string()],
        extra: Default::default(),
    };
    let ok = negotiate_compat_manifest(&policy, &ok_manifest, &["stream"]);
    assert!(ok.compatible);
    assert_eq!(ok.status, CompatNegotiationStatus::Compatible);

    let bad_major = CompatManifest {
        protocol_major: 2,
        ..ok_manifest.clone()
    };
    let res_major = negotiate_compat_manifest(&policy, &bad_major, &[]);
    assert!(!res_major.compatible);
    assert_eq!(
        res_major.status,
        CompatNegotiationStatus::IncompatibleProtocolMajor
    );

    let bad_range = CompatManifest {
        min_kernel_compat: "0.2.0".to_string(),
        max_kernel_compat: Some("0.9.0".to_string()),
        ..ok_manifest.clone()
    };
    let res_range = negotiate_compat_manifest(&policy, &bad_range, &[]);
    assert!(!res_range.compatible);
    assert_eq!(
        res_range.status,
        CompatNegotiationStatus::IncompatibleKernelVersion
    );

    let missing_cap = negotiate_compat_manifest(&policy, &ok_manifest, &["gpu_sandbox"]);
    assert!(!missing_cap.compatible);
    assert_eq!(
        missing_cap.status,
        CompatNegotiationStatus::DegradedCapabilities
    );
    assert_eq!(missing_cap.missing_capabilities, vec!["gpu_sandbox"]);

    let malformed = CompatManifest {
        min_kernel_compat: "not-semver".to_string(),
        ..ok_manifest
    };
    let res_bad = negotiate_compat_manifest(&policy, &malformed, &[]);
    assert!(!res_bad.compatible);
    assert_eq!(res_bad.status, CompatNegotiationStatus::MalformedVersion);

    let wire_err = negotiate_compat(
        &policy,
        CompatWire::new(1, 0, SemVer::new(0, 1, 0), Some(SemVer::new(0, 2, 0)), 0b01, 0b11),
    );
    assert_eq!(wire_err.unwrap_err(), "COMPAT_MISSING_REQUIRED_CAPABILITY");
}

#[test]
fn permission_gate_enforces_tech_master_human_ui_redlines_and_ambiguity() {
    let policy = DEFAULT_PERMISSION_POLICY;

    let worker_plugin = eval_permission(
        &policy,
        PermissionWire::new("worker", "tool", "plugin.stage", true, false),
        "safe",
    );
    assert_eq!(worker_plugin.unwrap_err(), "PLUGIN_WRITE_TECH_MASTER_ONLY");

    let tm_plugin = eval_permission(
        &policy,
        PermissionWire::new("tech_master", "tool", "plugin.stage", true, false),
        "safe",
    );
    assert!(tm_plugin.expect("tech_master allowed").allowed);

    let agent_gate = eval_permission(
        &policy,
        PermissionWire::new("tech_master", "tool", "plugin.promote", false, true),
        "safe",
    );
    assert_eq!(agent_gate.unwrap_err(), "GATE_REQUIRES_HUMAN_UI");

    let human_gate = eval_permission(
        &policy,
        PermissionWire::new("human", "http", "plugin.promote", false, true),
        "safe",
    );
    assert!(human_gate.expect("human http allowed").allowed);

    let redline_cmd = eval_permission(
        &policy,
        PermissionWire::new("worker", "tool", "exec_command", false, false),
        "rm -rf /",
    );
    assert_eq!(redline_cmd.unwrap_err(), "HOST_SAFETY_REDLINE_BLOCKED");

    let redline_path = eval_permission(
        &policy,
        PermissionWire::new("worker", "tool", "write_file", false, false),
        "cat ~/.ssh/id_rsa",
    );
    assert_eq!(redline_path.unwrap_err(), "HOST_SAFETY_REDLINE_BLOCKED");

    static AMBIGUOUS_RULES: &[PermissionRow] = &[
        PermissionRow {
            actor: "worker",
            channel: "tool",
            target: "dup",
            effect: "allow",
            guard: "a",
        },
        PermissionRow {
            actor: "worker",
            channel: "tool",
            target: "dup",
            effect: "deny",
            guard: "b",
        },
    ];
    let amb_policy = PermissionPolicy {
        rules: AMBIGUOUS_RULES,
        ..policy
    };
    let amb_res = perm_authorize_matrix(
        &amb_policy,
        PermissionWire::new("worker", "tool", "dup", false, false),
    );
    assert_eq!(amb_res.unwrap_err(), "TABLE_RULE_AMBIGUOUS");
}

#[test]
fn plugin_lifecycle_triggers_observation_rollback_lkg_seal_and_cordis_cascade() {
    let chip = plugin_lifecycle_chip();
    let compat = CompatWire::new(1, 0, SemVer::new(0, 1, 0), Some(SemVer::new(1, 0, 0)), 1, 1);

    let rollback_out = chip
        .run(
            &DEFAULT_PLUGIN_LIFECYCLE_POLICY,
            PluginLifecycleRequest {
                actor: "human",
                channel: "http",
                target: "plugin.rollback",
                risk_tier: PluginRiskTier::High,
                status: PluginLifecycleStatus::Observing,
                event: PluginEvent::MarkLkg,
                is_plugin_write: false,
                has_receipt: true,
                checks_passed: true,
                has_human_approval: true,
                has_dependent_fibers: true,
                observation_elapsed_ms: 10_000,
                consecutive_failures: 3,
                compat,
            },
        )
        .expect("observation rollback");
    assert!(rollback_out.should_rollback);
    assert_eq!(rollback_out.next_status, PluginLifecycleStatus::RolledBack);
    assert_eq!(rollback_out.action, PluginAction::RestoreLkg);
    assert_eq!(
        rollback_out.cascade_mode,
        CordisCascadeMode::CascadeSuspendDependents
    );

    let seal_out = chip
        .run(
            &DEFAULT_PLUGIN_LIFECYCLE_POLICY,
            PluginLifecycleRequest {
                actor: "human",
                channel: "http",
                target: "plugin.promote",
                risk_tier: PluginRiskTier::Low,
                status: PluginLifecycleStatus::Observing,
                event: PluginEvent::MarkLkg,
                is_plugin_write: false,
                has_receipt: true,
                checks_passed: true,
                has_human_approval: false,
                has_dependent_fibers: true,
                observation_elapsed_ms: 300_001,
                consecutive_failures: 0,
                compat,
            },
        )
        .expect("seal LKG");
    assert!(!seal_out.should_rollback);
    assert!(seal_out.can_seal_lkg);
    assert_eq!(seal_out.next_status, PluginLifecycleStatus::Lkg);
    assert_eq!(
        seal_out.cascade_mode,
        CordisCascadeMode::ShadowDrainInPlace
    );
}

#[test]
fn upgrade_gate_sub_chip_checks_risk_tier_and_cascade() {
    let chip = upgrade_gate_sub_chip();
    let compat = CompatWire::new(1, 0, SemVer::new(0, 1, 0), None, 1, 1);

    let need_human = chip
        .run(
            &DEFAULT_UPGRADE_GATE_POLICY,
            UpgradeGateRequest {
                actor: "human",
                channel: "http",
                target: "plugin.promote",
                risk_tier: PluginRiskTier::High,
                has_receipt: true,
                checks_passed: true,
                has_human_approval: false,
                has_dependent_fibers: true,
                is_plugin_write: false,
                compat,
                promotion_decision: PromotionDecision::AutoPromote,
            },
        )
        .expect("risk gate eval");
    assert_eq!(
        need_human.promotion_decision,
        PromotionDecision::RequireHumanApproval
    );
    assert!(need_human.requires_human_ui);
    assert_eq!(
        need_human.cascade_mode,
        CordisCascadeMode::CascadeSuspendDependents
    );
}

#[test]
fn declarative_validator_rejects_cycles_bad_thresholds_and_invalid_tables() {
    let bundle = default_embedded_bundle();
    let nodes = vec!["a".to_string(), "b".to_string(), "c".to_string()];
    let valid_edges = vec![
        ("a".to_string(), "b".to_string()),
        ("b".to_string(), "c".to_string()),
    ];
    let ok = validate_declarative_bundle(&bundle, &nodes, &valid_edges).expect("valid bundle");
    assert!(ok.valid);
    assert_eq!(ok.topo_nodes, 3);

    let cyclic_edges = vec![
        ("a".to_string(), "b".to_string()),
        ("b".to_string(), "a".to_string()),
    ];
    assert_eq!(
        validate_declarative_bundle(&bundle, &nodes, &cyclic_edges).unwrap_err(),
        "DECLARATIVE_DAG_CYCLE_DETECTED"
    );

    let mut bad_pct = bundle.clone();
    bad_pct.reasoning_dag.compact_threshold_percent = 120;
    assert_eq!(
        validate_declarative_bundle(&bad_pct, &nodes, &valid_edges).unwrap_err(),
        "DECLARATIVE_INVALID_COMPACT_THRESHOLD"
    );

    let mut bad_table = bundle;
    bad_table.policy_overrides.insert(
        "tbl.a".to_string(),
        PolicyTableOverride {
            table_id: "tbl.a".to_string(),
            enabled: true,
            rules: vec![json!("not-an-object")],
            extra: Default::default(),
        },
    );
    assert_eq!(
        validate_declarative_bundle(&bad_table, &nodes, &valid_edges).unwrap_err(),
        "DECLARATIVE_INVALID_OR_CONFLICTING_POLICY_TABLE"
    );
}

#[test]
fn bp1_bp4_budget_rotation_and_output_cap() {
    let pinned = eval_context_budget(
        &DEFAULT_BUDGET_POLICY,
        BudgetWire::new(100_000, 82_000, 8_192, 4_096, 4_096, true),
    )
    .expect("bp pinned high pressure");
    assert!(pinned.bp_prefix_pinned);
    assert_eq!(pinned.pressure_band, ContextPressureBand::RotateCheckpoint);
    assert!(pinned.rotate_checkpoint);
    assert_eq!(pinned.fitted_output_tokens, 8_192);

    let drifted = eval_context_budget(
        &DEFAULT_BUDGET_POLICY,
        BudgetWire::new(100_000, 20_000, 8_192, 4_096, 4_500, true),
    )
    .expect("prefix drift");
    assert!(!drifted.bp_prefix_pinned);
    assert!(!drifted.rotate_checkpoint);

    let tight = eval_context_budget(
        &DEFAULT_BUDGET_POLICY,
        BudgetWire::new(10_000, 7_500, 8_192, 0, 0, true),
    )
    .expect("tight window");
    assert_eq!(tight.fitted_output_tokens, 1_476);
    assert_eq!(tight.pressure_band, ContextPressureBand::UrgentCompact);
    assert!(!tight.rotate_checkpoint);

    let exhausted = eval_context_budget(
        &DEFAULT_BUDGET_POLICY,
        BudgetWire::new(10_000, 7_980, 8_192, 0, 0, true),
    )
    .expect("exhausted usable output window");
    assert_eq!(exhausted.fitted_output_tokens, 996);
    assert!(exhausted.rotate_checkpoint);
}

#[test]
fn boot_reconcile_and_recovery_quarantine_poison_pills_and_enforce_cas() {
    let boot_out = boot_reconcile_chip()
        .run(
            &DEFAULT_BOOT_RECONCILE_POLICY,
            BootReconcileRequest {
                is_terminal: false,
                waiting_human: false,
                crash_count: 3,
                retry_count: 0,
                recent_startup_crashes: 0,
                task_age_days: 1,
                hours_since_compaction: 25,
                current_epoch: 5,
                last_applied_epoch: 6,
            },
        )
        .expect("poison pill quarantined");
    assert!(boot_out.quarantine_poison_pill);
    assert_eq!(boot_out.disposition, BootTaskDisposition::QuarantinePoisonPill);
    assert_eq!(boot_out.next_epoch, 5);
    assert!(boot_out.should_compact);
    assert!(boot_out.stale_replay_ignored);

    let cas_err = recovery_sub_chip().run(
        &DEFAULT_RECOVERY_POLICY,
        RecoveryRequest {
            expected_epoch: 2,
            actual_epoch: 3,
            crash_count: 0,
            retry_count: 0,
            is_terminal: false,
            startup_storm: false,
            waiting_human: false,
            is_poison_pill: false,
        },
    );
    assert_eq!(cas_err.unwrap_err(), "LEASE_EPOCH_CAS_CONFLICT");

    let storm_out = boot_reconcile_chip()
        .run(
            &DEFAULT_BOOT_RECONCILE_POLICY,
            BootReconcileRequest {
                is_terminal: false,
                waiting_human: false,
                crash_count: 0,
                retry_count: 0,
                recent_startup_crashes: 4,
                task_age_days: 0,
                hours_since_compaction: 48,
                current_epoch: 1,
                last_applied_epoch: 0,
            },
        )
        .expect("startup storm pause");
    assert!(storm_out.startup_storm);
    assert_eq!(
        storm_out.disposition,
        BootTaskDisposition::PauseForStartupStorm
    );
    assert!(!storm_out.should_compact);
}

#[test]
fn reasoning_turn_and_entity_engine_and_all_7_fsms_work() {
    let mut bundle = default_embedded_bundle();
    bundle.reasoning_dag.compact_threshold_percent = 60;
    bundle.tunables.turn_loop.transient_retries_before_failover = 2;
    let rt_policy = ReasoningTurnPolicy::from_bundle(&bundle);

    let rt_out = reasoning_turn_chip()
        .run(
            &rt_policy,
            ReasoningTurnRequest {
                actor: "worker",
                project_id: "proj-a",
                channel: "tool",
                requested_tool: "write_file",
                tool_payload: "crates/a.rs",
                context_window_tokens: 100_000,
                used_tokens: 65_000,
                now_ms: 10_000,
                last_fired_ms: 1_000,
                prev_prefix_bytes: 2_048,
                curr_prefix_bytes: 2_048,
                requested_output_tokens: 4_096,
                attempt: 3,
                dynamic_tail_only: true,
                has_tool_call: true,
                task_status: TaskStatus::Running,
                task_event: TaskEvent::YieldWait,
            },
        )
        .expect("reasoning turn step");
    assert!(rt_out.rotate_checkpoint);
    assert!(rt_out.bp_prefix_pinned);
    assert_eq!(rt_out.route_target, ModelRouteTarget::FallbackBackend);
    assert!(rt_out.tool_allowed);
    assert_eq!(rt_out.next_task_status, TaskStatus::Waiting);
    assert_eq!(rt_out.retry_action, RetryDecisionAction::RetrySameBackend);

    let adm_out = admission_sub_chip()
        .run(
            &DEFAULT_ADMISSION_POLICY,
            AdmissionRequest {
                actor: "human",
                project_id: "proj-a",
                channel: "http",
                target: "api.op",
                payload: "enqueue",
                is_external: true,
                is_plugin_write: false,
                requires_human_ui: false,
                from: TaskStatus::Created,
                on: TaskEvent::Enqueue,
            },
        )
        .expect("admission ok");
    assert_eq!(adm_out.transition.to, TaskStatus::Queued);

    let implicit_err = entity_command_chip().run(
        &DEFAULT_ENTITY_ENGINE_POLICY,
        EntityCommandRequest {
            raw_entity: "tasks",
            entity_kind: EntityKind::Task,
            actor: "proj-a:implicit",
            project_id: "proj-a",
            channel: "http",
            target: "api.op",
            is_external: true,
            op_name: "enqueue",
        },
    );
    assert_eq!(implicit_err.unwrap_err(), "SCOPE_EXTERNAL_IMPLICIT_FORBIDDEN");

    let ent_out = entity_command_chip()
        .run(
            &DEFAULT_ENTITY_ENGINE_POLICY,
            EntityCommandRequest {
                raw_entity: "bugs",
                entity_kind: EntityKind::Bug,
                actor: "human",
                project_id: "proj-a",
                channel: "http",
                target: "api.op",
                is_external: true,
                op_name: "start_fix",
            },
        )
        .expect("entity command canonicalized");
    assert_eq!(ent_out.canonical_entity, "bug");

    assert_eq!(
        eval_bug_transition(BugStatus::Open, BugEvent::StartFix).unwrap().to,
        BugStatus::InProgress
    );
    assert_eq!(
        eval_ticket_transition(TicketStatus::Open, TicketEvent::Triage)
            .unwrap()
            .to,
        TicketStatus::Triaged
    );
    assert_eq!(
        eval_design_transition(DesignSessionStatus::Ready, DesignEvent::Start)
            .unwrap()
            .to,
        DesignSessionStatus::Running
    );
    assert_eq!(
        eval_cordis_fiber_transition(CordisFiberStatus::Pending, CordisFiberEvent::Activate)
            .unwrap()
            .to,
        CordisFiberStatus::Active
    );
    assert_eq!(
        eval_upgrade_transition(UpgradeStatus::PendingApproval, UpgradeEvent::Approve)
            .unwrap()
            .to,
        UpgradeStatus::Approved
    );

    let turn_step = turn_step_sub_chip()
        .run(
            &DEFAULT_TURN_STEP_POLICY,
            TurnStepRequest {
                actor_role: "reviewer",
                channel: "tool",
                requested_tool: "write_file",
                context_window_tokens: 100_000,
                used_tokens: 40_000,
                requested_output_tokens: 2_048,
                prev_prefix_bytes: 512,
                curr_prefix_bytes: 512,
                dynamic_tail_only: true,
                now_ms: 10_000,
                last_fired_ms: 1_000,
                attempt: 1,
                consecutive_failures: 0,
                in_observation: false,
            },
        )
        .expect("turn step reviewer denied write");
    assert!(!turn_step.tool_allowed);

    let page = query_entities_page(&DEFAULT_ENTITY_ENGINE_POLICY, &[1, 2, 3, 4, 5], 1, 2);
    assert_eq!(page.items, &[2, 3]);
    assert!(page.has_more);
}
