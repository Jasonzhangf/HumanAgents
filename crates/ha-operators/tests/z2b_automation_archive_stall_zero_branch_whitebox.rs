//! Whitebox behavioral regression tests for Z2 Batch 2 `@chip:circuit-pure` decision circuits:
//! - `S2BugAutoDispatchPlan` & `S2AuditTaskPlan` (`s2_bug_automation.rs`)
//! - `S4TaskCloseSettlementPlan` & `S2StorageRetentionSweepPlan` (`s4_archive_dag_settlement.rs`)
//! - `S7ActiveStallSweepPlan` & `S7ZombieAndSwarmDeadlockPlan` (`s7_stall_deadlock_plan.rs`)
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ha_operators::provider_health_op::ProviderPoolHealthTier;
use ha_operators::subjects::s2_bug_automation::{
    group_batch_review_targets, pool_health_tier_label, resolve_bug_ids_for_task_ancestry,
    resolve_effective_dispatch_pool_tier, s2_audit_task_plan, s2_bug_auto_dispatch_plan,
    AuditPlanKind, AuditTaskPlanContext, AuditTaskPlanRequest, AutoDispatchProjectSpec,
    BugAutoDispatchContext, BugAutoDispatchPlanRequest,
};
use ha_operators::subjects::s4_archive_dag_settlement::{
    build_evicted_task_summary_record, classify_heavy_task_blob_priority,
    matches_archived_task_query, merge_task_plan_steps_chronological, parse_close_outcome_code,
    plan_session_ttl_purge_candidates, s2_storage_retention_sweep_plan,
    s4_task_close_settlement_plan, should_emit_storage_ceo_alert, trim_archived_snapshot_in_memory,
    CloseOutcomeCode, StorageRetentionContext, StorageRetentionSweepRequest,
    StorageTier2QuotaMode, TaskCloseSettlementContext, TaskCloseSettlementOutput,
    TaskCloseSettlementRequest, DEFAULT_STORAGE_RETENTION_POLICY_TABLE,
};
use ha_operators::subjects::s7_stall_deadlock_plan::{
    finalize_stall_progress_fold, fold_stall_progress_entry, format_coalesced_hub_notices,
    plan_stall_inspection_report, s7_active_stall_sweep_plan, s7_zombie_and_swarm_deadlock_plan,
    select_running_stall_pre_candidates, ActiveStallSweepContext, ActiveStallSweepRequest,
    StallInspectionReportInput, StallJournalProgressFold, StallProbeSample, ZombieDeadlockContext,
    ZombieDeadlockPlanRequest, DEFAULT_ZOMBIE_DEADLOCK_POLICY_TABLE,
};
use ha_types::{
    BugRecord, BugStatus, DeliveryOutcome, JournalEntry, PlanStep, PlanStepStatus, SubagentRole,
    TaskSnapshot, TaskStatus, TicketRecord,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;
use std::collections::{BTreeMap, HashMap, HashSet};

fn make_task(id: &str, agent: &str, status: TaskStatus, ts: &str) -> TaskSnapshot {
    serde_json::from_value(json!({
        "taskId": id,
        "title": format!("Task {id}"),
        "directive": "run z2b verification",
        "projectId": "proj-z2b",
        "creatorId": agent,
        "agentKey": agent,
        "currentOwner": agent,
        "ownerEpoch": 1,
        "status": status,
        "stage": "executing",
        "createdAt": ts,
        "updatedAt": ts,
        "output": format!("Output for {id}")
    }))
    .expect("valid TaskSnapshot")
}

#[test]
fn z2b_target_files_declare_circuit_pure_header() {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    for rel in [
        "src/subjects/s2_bug_automation.rs",
        "src/subjects/s4_execution/s4_archive_dag_settlement.rs",
        "src/subjects/s7_stall_deadlock_plan.rs",
    ] {
        let src = std::fs::read_to_string(manifest_dir.join(rel)).expect(rel);
        assert!(
            src.lines()
                .take(5)
                .any(|line| line.trim() == "// @chip:circuit-pure"),
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2b_s2_bug_automation_preserves_ancestry_grouping_dispatch_and_all_five_audit_kinds() {
    assert_eq!(
        resolve_effective_dispatch_pool_tier(
            ProviderPoolHealthTier::Outage,
            ProviderPoolHealthTier::Healthy
        ),
        ProviderPoolHealthTier::Outage
    );
    assert_eq!(pool_health_tier_label(ProviderPoolHealthTier::Degraded), "degraded");

    let mut t_anc = make_task("t-anc", "proj-z2b:implicit", TaskStatus::Succeeded, "2026-12-21T00:00:00Z");
    t_anc.bug_ids = vec![" BUG_01 ".into()];
    t_anc.ticket_id = Some("tkt_1".into());
    let ticket: TicketRecord = serde_json::from_value(json!({
        "ticketId": "tkt_1",
        "projectId": "proj-z2b",
        "kind": "bug",
        "title": "Ticket 1",
        "description": "desc",
        "status": "in_progress",
        "fromAgentKey": "global:ceo",
        "assigneeAgentKey": "proj-z2b:explicit",
        "bugIds": ["bug_01", "bug_02"],
        "createdAt": "2026-12-21T00:00:00Z",
        "updatedAt": "2026-12-21T00:00:00Z"
    }))
    .unwrap();
    let bug3: BugRecord = serde_json::from_value(json!({
        "bugId": "bug_03",
        "projectId": "proj-z2b",
        "kind": "bug",
        "title": "Bug 3",
        "description": "desc",
        "status": "open",
        "linkedTicketIds": ["tkt_1"],
        "source": "user",
        "createdBy": "user",
        "createdAt": "2026-12-21T00:00:00Z",
        "updatedAt": "2026-12-21T00:00:00Z"
    }))
    .unwrap();
    let resolved_bugs = resolve_bug_ids_for_task_ancestry(&[t_anc.clone()], std::slice::from_ref(&ticket), std::slice::from_ref(&bug3));
    assert_eq!(resolved_bugs, vec!["BUG_01", "bug_02", "bug_03"]);

    assert!(group_batch_review_targets(&["  ".into()], |_| vec![]).is_err());
    let (groups, unlinked) = group_batch_review_targets(
        &["t1".into(), "t1".into(), "t2".into()],
        |tid| if tid == "t1" { vec!["b1".into()] } else { vec![] },
    )
    .unwrap();
    assert_eq!(groups.get("b1"), Some(&vec!["t1".to_string()]));
    assert_eq!(unlinked, vec!["t2".to_string()]);

    let proj = AutoDispatchProjectSpec {
        id: "proj-z2b".into(),
        name: "Proj Z2B".into(),
        cwd: "/tmp/proj-z2b".into(),
        resolved_cwd: None,
        is_paused: false,
        auto_audit_enabled: true,
        auto_audit_bug_threshold: 3,
        has_live_audit: false,
        audit_within_cooldown: false,
        auto_dispatch_bugs_enabled: true,
        auto_dispatch_idle_threshold: 2,
        auto_dispatch_cooldown_secs: 60,
    };
    let in_flight = HashSet::new();
    let persisted = BTreeMap::new();
    let dispatch_out = s2_bug_auto_dispatch_plan()
        .run(
            &BugAutoDispatchContext {
                projects: std::slice::from_ref(&proj),
                active_bugs: std::slice::from_ref(&bug3),
                tickets: std::slice::from_ref(&ticket),
                in_flight_ticket_ids: &in_flight,
                persisted_states: &persisted,
            },
            BugAutoDispatchPlanRequest {
                now_ms: 100_000,
                pool_tier: ProviderPoolHealthTier::Healthy,
                dispatch_cooldown_env: None,
                evaluate_automations: true,
            },
        )
        .unwrap();
    assert_eq!(dispatch_out.0.auto_dispatch_plans.len(), 1);
    assert_eq!(dispatch_out.0.auto_dispatch_plans[0].candidate_bug_ids, vec!["bug_03"]);

    let mut closed_bug = bug3.clone();
    closed_bug.status = BugStatus::Closed;
    let audit_ctx = AuditTaskPlanContext {
        bug: Some(&closed_bug),
        task: Some(&t_anc),
        ticket: Some(&ticket),
        project_id: Some("proj-z2b"),
        workspace_cwd: Some("/tmp/proj-z2b"),
        focus_or_note: Some("check zero branch"),
        linked_bugs: &["bug_03".to_string()],
        linked_bug_records: std::slice::from_ref(&closed_bug),
        active_ticket_id: Some("tkt_1"),
    };
    for kind in [
        AuditPlanKind::BugReview,
        AuditPlanKind::ProjectCodeReview,
        AuditPlanKind::StandaloneTaskAudit,
        AuditPlanKind::TicketAudit,
        AuditPlanKind::AuditRework,
    ] {
        let plan = s2_audit_task_plan()
            .run(&audit_ctx, AuditTaskPlanRequest { kind })
            .expect("audit plan kind");
        if kind == AuditPlanKind::ProjectCodeReview {
            assert_eq!(plan.task_input.subagent_role, Some(SubagentRole::Reviewer));
        } else if kind == AuditPlanKind::AuditRework {
            assert_eq!(plan.bug_ids_to_reopen, vec!["bug_03"]);
        } else {
            assert_eq!(plan.task_input.subagent_role, Some(SubagentRole::Auditor));
        }
    }
}

#[test]
fn z2b_s4_archive_dag_settlement_preserves_plan_merge_blob_priority_and_quota_modes() {
    assert_eq!(parse_close_outcome_code(" SUCCEEDED "), Ok(CloseOutcomeCode::Succeeded));
    assert_eq!(parse_close_outcome_code("failed"), Ok(CloseOutcomeCode::Failed));
    assert!(parse_close_outcome_code("invalid").is_err());

    let prev = vec![
        PlanStep {
            id: "step-1".into(),
            title: "Old title".into(),
            status: PlanStepStatus::InProgress,
            previous_title: None,
        },
        PlanStep {
            id: "step-removed".into(),
            title: "Obsolete".into(),
            status: PlanStepStatus::Pending,
            previous_title: None,
        },
    ];
    let incoming = vec![PlanStep {
        id: "".into(),
        title: "New title".into(),
        status: PlanStepStatus::Done,
        previous_title: None,
    }];
    let (merged, any_done) = merge_task_plan_steps_chronological(prev, incoming);
    assert!(any_done);
    assert_eq!(merged.len(), 2);
    assert_eq!(merged[0].id, "step-removed");
    assert_eq!(merged[0].status, PlanStepStatus::Removed);
    assert_eq!(merged[1].id, "step-1");
    assert_eq!(merged[1].previous_title.as_deref(), Some("Old title"));

    assert_eq!(classify_heavy_task_blob_priority("journal.jsonl"), None);
    assert_eq!(classify_heavy_task_blob_priority("snapshot.json"), None);
    assert_eq!(classify_heavy_task_blob_priority("tool-abc.txt"), Some(0));
    assert_eq!(classify_heavy_task_blob_priority("live-turn-context.json"), Some(1));
    assert_eq!(classify_heavy_task_blob_priority("run.log"), Some(2));

    let mut snap = make_task("t-arch", "proj-z2b:explicit", TaskStatus::Succeeded, "2026-12-01T00:00:00Z");
    snap.output = "x".repeat(600);
    snap.archived = true;
    trim_archived_snapshot_in_memory(&mut snap, &DEFAULT_STORAGE_RETENTION_POLICY_TABLE);
    assert_eq!(snap.output.len(), 512);
    assert!(matches_archived_task_query(&snap, "t-arch"));

    let evicted = build_evicted_task_summary_record(
        &snap,
        1024,
        "2026-12-21T00:00:00Z",
        Some("/backup/day"),
        &DEFAULT_STORAGE_RETENTION_POLICY_TABLE,
    );
    assert_eq!(evicted["action"], "heavy_logs_moved_to_backup");
    assert!(should_emit_storage_ceo_alert(1000, 0, &DEFAULT_STORAGE_RETENTION_POLICY_TABLE));

    let live_task = make_task(
        "t-live",
        "proj-z2b:explicit",
        TaskStatus::ReadyForReview,
        "2026-12-21T00:00:00Z",
    );
    let close_out = s4_task_close_settlement_plan()
        .run(
            &TaskCloseSettlementContext {
                task: &live_task,
                actor: "proj-z2b:explicit",
                live_descendant_ids: &[],
            },
            TaskCloseSettlementRequest {
                outcome_code: CloseOutcomeCode::Succeeded,
                requested_delivery: None,
                has_verified_receipt: true,
            },
        )
        .unwrap();
    assert!(matches!(
        close_out,
        TaskCloseSettlementOutput::Admitted {
            effective_delivery: Some(DeliveryOutcome::VerifiedDelivered),
            ..
        }
    ));

    let tasks = HashMap::from([("t-arch".into(), Arc::new(snap))]);
    let ret_out = s2_storage_retention_sweep_plan()
        .run(
            &StorageRetentionContext {
                tasks: &tasks,
                max_sessions_mb: 10,
                has_backup_dir: false,
                headless: true,
                low_power: false,
                policy: &DEFAULT_STORAGE_RETENTION_POLICY_TABLE,
            },
            StorageRetentionSweepRequest {
                now_epoch_secs: 1_797_858_000,
                current_managed_bytes: 20 * 1024 * 1024,
                max_sessions_bytes: 10 * 1024 * 1024,
                auto_archive_after_days: 7,
            },
        )
        .unwrap();
    assert_eq!(ret_out.quota_mode, StorageTier2QuotaMode::ConstrainedPruneWithWarning);
    assert!(ret_out.can_reclaim_heavy_blobs);

    let ttl_plan = plan_session_ttl_purge_candidates(&tasks, 1_797_858_000, 1, 7, true);
    assert_eq!(ttl_plan.shared_main_tail_prune_task_ids, vec!["t-arch"]);
}

#[test]
fn z2b_s7_stall_deadlock_plan_preserves_fold_report_and_both_watchdog_circuits() {
    let now = DateTime::parse_from_rfc3339("2026-12-21T12:10:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let mut fold_state = StallJournalProgressFold::default();
    let e1 = JournalEntry {
        seq: 1,
        ts: "2026-12-21T12:00:00Z".into(),
        kind: "model.text".into(),
        data: serde_json::from_value(json!({ "text": "thinking" })).unwrap(),
    };
    fold_stall_progress_entry(&mut fold_state, &e1, now);
    let ev = finalize_stall_progress_fold(fold_state, "2026-12-21T11:50:00Z").expect("evidence");
    assert_eq!(ev.evidence_key, "1:2026-12-21T12:00:00Z");
    assert!(!ev.retry_backoff_pending);

    let rep = plan_stall_inspection_report(
        &StallInspectionReportInput {
            task_id: "t-caller",
            task_title: "Caller",
            target_mode: "EXPLICIT",
            stalled_task_id: "t-stalled",
            stalled_title: "Stalled Leaf",
            stalled_agent_key: "proj-z2b:implicit",
            stalled_status: "running",
            stalled_since: "2026-12-21T12:00:00Z",
            stalled_idle_secs: 125,
            stuck_step: "cargo test",
            call_chain_path: &["t-caller".into(), "t-stalled".into()],
            explicit_target: "proj-z2b:explicit",
            superior_target: "proj-z2b:implicit",
            tail_entries: &[e1],
        },
        &DEFAULT_ZOMBIE_DEADLOCK_POLICY_TABLE,
    );
    assert_eq!(rep.mode, "explicit");
    assert_eq!(rep.target_agent, "proj-z2b:explicit");
    assert!(rep.subject.contains("2m05s"));

    assert_eq!(format_coalesced_hub_notices(vec![]), None);
    assert_eq!(
        format_coalesced_hub_notices(vec!["one".into()]),
        Some("one".into())
    );
    assert!(format_coalesced_hub_notices(vec!["a".into(), "b".into()])
        .unwrap()
        .contains("共合并 2 项"));

    let running_task = make_task("t-run", "proj-z2b:implicit", TaskStatus::Running, "2026-12-21T12:00:00Z");
    let tasks = HashMap::from([("t-run".into(), Arc::new(running_task))]);
    let active = HashSet::from(["t-run".to_string()]);
    let timers = HashSet::new();
    let pre = select_running_stall_pre_candidates(&tasks, &active, &timers);
    assert_eq!(pre.len(), 1);

    let samples = [StallProbeSample {
        task_id: "t-run".into(),
        in_active: true,
        has_inflight_delegations: false,
        callchain_stalled_leaf_is_self: true,
        progress: Some(ev),
    }];
    let sweep = s7_active_stall_sweep_plan()
        .run(
            &ActiveStallSweepContext { samples: &samples },
            ActiveStallSweepRequest {
                now_epoch_secs: now.timestamp(),
                stall_threshold_secs: 300,
            },
        )
        .unwrap();
    assert_eq!(sweep.len(), 1);
    assert_eq!(sweep[0].task_id, "t-run");

    let empty_set = HashSet::new();
    let empty_map = HashMap::new();
    let resolve_hub = |_: &TaskSnapshot| "proj-z2b:explicit".to_string();
    let z_out = s7_zombie_and_swarm_deadlock_plan()
        .run(
            &ZombieDeadlockContext {
                tasks: &tasks,
                active: &active,
                queue: &[],
                patrol_woken_parents: &empty_map,
                startup_gate_paused: false,
                paused_projects: &empty_set,
                paused_agents: &empty_set,
                paused_task_ids: &empty_set,
                resolve_explicit_hub: &resolve_hub,
                policy: &DEFAULT_ZOMBIE_DEADLOCK_POLICY_TABLE,
            },
            ZombieDeadlockPlanRequest {
                now_epoch_secs: now.timestamp(),
                zombie_threshold_secs: 60,
                swarm_leader_min_idle_secs: 60,
                human_wait_ceo_timeout_secs: 300,
                human_wait_ceo_second_timeout_secs: 300,
            },
        )
        .unwrap();
    assert!(z_out.converge_failed.is_empty());
}
