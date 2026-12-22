//! Whitebox repro & verification for ReadyForReview dead-state convergence (BUG-proj-787818a8-0151).

use chrono::DateTime;
use ha_operators::fsm::{
    evaluate_review_wakeup_retry_policy, format_review_wakeup_marker, ReviewWakeupRetryAction,
    ReviewWakeupRetryFacts, MAX_REVIEW_WAKEUP_ATTEMPTS,
};
use ha_operators::subjects::s7_watchdog_repair_plan::{
    s7_watchdog_anomaly_repair_plan, WatchdogRepairContext, WatchdogRepairPlanRequest,
};
use ha_types::{
    default_explicit_agent_for_project, default_implicit_agent_for_project, TaskSnapshot,
    TaskStage, TaskStatus, DEFAULT_CEO_AGENT_KEY,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;
use std::collections::{HashMap, HashSet};

fn mk_task(id: &str, proj: &str, agent: &str, status: TaskStatus, updated_at: &str) -> TaskSnapshot {
    let stage = if status == TaskStatus::ReadyForReview {
        TaskStage::ReadyForReview
    } else {
        TaskStage::Executing
    };
    serde_json::from_value(json!({
        "taskId": id,
        "title": format!("Task {id}"),
        "directive": "run",
        "projectId": proj,
        "creatorId": "user",
        "agentKey": agent,
        "currentOwner": agent,
        "ownerEpoch": 2,
        "status": status,
        "stage": stage,
        "createdAt": updated_at,
        "updatedAt": updated_at
    }))
    .expect("valid TaskSnapshot fixture")
}

fn run_plan(
    tasks: &HashMap<String, TaskSnapshot>,
    woken: &HashMap<String, String>,
    now_ts: i64,
    fallback_owner: &str,
) -> ha_operators::subjects::s7_watchdog_repair_plan::AdmittedWatchdogRepairBody {
    let exp = default_explicit_agent_for_project("proj-a");
    let imp = default_implicit_agent_for_project("proj-a");
    let reg: HashSet<String> = [exp, imp, DEFAULT_CEO_AGENT_KEY.into()]
        .into_iter()
        .collect();
    let empty_set = HashSet::new();
    let queue = Vec::new();
    let tickets = Vec::new();
    let is_shared = |_: &TaskSnapshot| false;
    let fallback_owned = fallback_owner.to_string();
    let fallback_hub = move |_: &TaskSnapshot| fallback_owned.clone();
    let ctx = WatchdogRepairContext {
        tasks,
        active: &empty_set,
        queue: &queue,
        patrol_woken_parents: woken,
        registered_agents: &reg,
        auto_dispatch_enabled_projects: &empty_set,
        startup_gate_paused: false,
        paused_agents: &empty_set,
        paused_projects: &empty_set,
        default_provider_id: None,
        default_provider_circuit_open: false,
        all_tickets: &tickets,
        is_shared_main_session: &is_shared,
        resolve_fallback_explicit_hub: &fallback_hub,
    };
    let out = *s7_watchdog_anomaly_repair_plan()
        .run(
            &ctx,
            WatchdogRepairPlanRequest {
                now_epoch_secs: now_ts,
                include_ticket_holders: false,
            },
        )
        .expect("watchdog repair plan runs")
        .0;
    out
}

#[test]
fn retry_policy_never_skips_exhausted_ready_for_review_after_cooldown() {
    let action = evaluate_review_wakeup_retry_policy(ReviewWakeupRetryFacts {
        target_owner_is_busy: false,
        target_owner_waits_for_human: false,
        target_owner_is_ceo: false,
        attempt_count: MAX_REVIEW_WAKEUP_ATTEMPTS,
        cooldown_elapsed: true,
    });
    assert_eq!(
        action,
        ReviewWakeupRetryAction::ConvergeFailed,
        "exhausted ReadyForReview wakeup budget after cooldown must converge to ConvergeFailed"
    );
}

#[test]
fn retry_policy_table_covers_all_64_cells_disjointly_and_exhaustively() {
    use ha_operators::fsm::{ReviewWakeupAttemptBucket, REVIEW_WAKEUP_RETRY_POLICY_TABLE};
    let mut cells = 0usize;
    for busy in [false, true] {
        for human in [false, true] {
            for is_ceo in [false, true] {
                for (attempt, bucket) in [
                    (0u32, ReviewWakeupAttemptBucket::Zero),
                    (1u32, ReviewWakeupAttemptBucket::MidRetry),
                    (2u32, ReviewWakeupAttemptBucket::FinalRetry),
                    (3u32, ReviewWakeupAttemptBucket::Exhausted),
                ] {
                    for cooldown in [false, true] {
                        cells += 1;
                        let matches: Vec<_> = REVIEW_WAKEUP_RETRY_POLICY_TABLE
                            .iter()
                            .filter(|r| {
                                r.target_owner_is_busy.is_none_or(|v| v == busy)
                                    && r.target_owner_waits_for_human.is_none_or(|v| v == human)
                                    && r.target_owner_is_ceo.is_none_or(|v| v == is_ceo)
                                    && r.attempt_bucket.is_none_or(|v| v == bucket)
                                    && r.cooldown_elapsed.is_none_or(|v| v == cooldown)
                            })
                            .collect();
                        assert_eq!(
                            matches.len(),
                            1,
                            "expected exact 1 rule for busy={busy}, human={human}, is_ceo={is_ceo}, attempt={attempt}, cooldown={cooldown}"
                        );
                        let actual = evaluate_review_wakeup_retry_policy(ReviewWakeupRetryFacts {
                            target_owner_is_busy: busy,
                            target_owner_waits_for_human: human,
                            target_owner_is_ceo: is_ceo,
                            attempt_count: attempt,
                            cooldown_elapsed: cooldown,
                        });
                        let expected = if busy || human {
                            ReviewWakeupRetryAction::Skip
                        } else {
                            match (bucket, cooldown, is_ceo) {
                                (ReviewWakeupAttemptBucket::Zero, _, _) => {
                                    ReviewWakeupRetryAction::DeliverToOwner
                                }
                                (ReviewWakeupAttemptBucket::MidRetry, true, _) => {
                                    ReviewWakeupRetryAction::DeliverToOwner
                                }
                                (ReviewWakeupAttemptBucket::MidRetry, false, _) => {
                                    ReviewWakeupRetryAction::Skip
                                }
                                (ReviewWakeupAttemptBucket::FinalRetry, true, false) => {
                                    ReviewWakeupRetryAction::DeliverToOwner
                                }
                                (ReviewWakeupAttemptBucket::FinalRetry, true, true) => {
                                    ReviewWakeupRetryAction::DeliverToOwner
                                }
                                (ReviewWakeupAttemptBucket::FinalRetry, false, _) => {
                                    ReviewWakeupRetryAction::Skip
                                }
                                (ReviewWakeupAttemptBucket::Exhausted, true, _) => {
                                    ReviewWakeupRetryAction::ConvergeFailed
                                }
                                (ReviewWakeupAttemptBucket::Exhausted, false, _) => {
                                    ReviewWakeupRetryAction::Skip
                                }
                            }
                        };
                        assert_eq!(actual, expected);
                    }
                }
            }
        }
    }
    assert_eq!(cells, 64);
}

#[test]
fn watchdog_plan_converges_consumed_owner_ceo_exhausted_stale_ownerless_and_skips_live_children() {
    let exp = default_explicit_agent_for_project("proj-a");
    let imp = default_implicit_agent_for_project("proj-a");
    let fresh_ts = "2026-12-21T12:00:00Z";
    let stale_ts = "2026-12-19T00:00:00Z";
    let now_ts = DateTime::parse_from_rfc3339("2026-12-21T13:00:00Z")
        .unwrap()
        .timestamp();
    let old_wake_ts = now_ts - 600;

    // 1. Owner closed after consuming child's checkpoint (task-3ff2726b repro)
    let mut rfr_consumed = mk_task("t-consumed", "proj-a", &imp, TaskStatus::ReadyForReview, fresh_ts);
    rfr_consumed.current_owner = Some(exp.clone());
    rfr_consumed.checkpoint = Some(serde_json::from_value(json!({
        "checkpointId": "ckpt-consumed-1",
        "outcome": "succeeded",
        "summary": "handed off to explicit",
        "turnCount": 1,
        "createdAt": fresh_ts
    })).unwrap());
    let mut closed_owner = mk_task("t-owner-closed", "proj-a", &exp, TaskStatus::Succeeded, fresh_ts);
    closed_owner.stage = Some(TaskStage::Closed);
    closed_owner.consumed_delivery_ids = vec!["ckpt-consumed-1".into()];

    let tasks_consumed = HashMap::from([
        (rfr_consumed.task_id.clone(), rfr_consumed),
        (closed_owner.task_id.clone(), closed_owner),
    ]);
    let out_consumed = run_plan(&tasks_consumed, &HashMap::new(), now_ts, &exp);
    assert_eq!(
        out_consumed.ready_for_review_wakes.len(),
        1,
        "closed owner that consumed checkpoint without closing child must still be woken"
    );
    assert_eq!(out_consumed.ready_for_review_wakes[0].task_id, "t-consumed");

    // 2. Non-CEO owner at attempt 2 + cooldown stays on project explicit (never escalates to CEO)
    let mut rfr_esc = mk_task("t-esc", "proj-a", &imp, TaskStatus::ReadyForReview, fresh_ts);
    rfr_esc.current_owner = Some(exp.clone());
    let tasks_esc = HashMap::from([(rfr_esc.task_id.clone(), rfr_esc)]);
    let woken_esc = HashMap::from([("review:t-esc:2".into(), format_review_wakeup_marker(2, old_wake_ts))]);
    let out_esc = run_plan(&tasks_esc, &woken_esc, now_ts, &exp);
    assert_eq!(out_esc.ready_for_review_wakes.len(), 1);
    assert_eq!(out_esc.ready_for_review_wakes[0].target_owner, exp);
    assert_eq!(out_esc.ready_for_review_wakes[0].next_attempt, 3);

    // 3. CEO owner exhausted attempts (task-bb3f9f5c repro) -> converges to Failed
    let mut rfr_ceo_done = mk_task("t-ceo-exhausted", "proj-a", &imp, TaskStatus::ReadyForReview, fresh_ts);
    rfr_ceo_done.current_owner = Some(DEFAULT_CEO_AGENT_KEY.into());
    let tasks_ceo = HashMap::from([(rfr_ceo_done.task_id.clone(), rfr_ceo_done)]);
    let woken_ceo = HashMap::from([(
        "review:t-ceo-exhausted:2".into(),
        format_review_wakeup_marker(MAX_REVIEW_WAKEUP_ATTEMPTS, old_wake_ts),
    )]);
    let out_ceo = run_plan(&tasks_ceo, &woken_ceo, now_ts, &exp);
    assert_eq!(
        out_ceo.planned_closed_outcomes.get("t-ceo-exhausted").copied(),
        Some(TaskStatus::Failed),
        "exhausted CEO ReadyForReview task must converge to Failed"
    );

    // 4. Stale (>24h) ReadyForReview -> converges to Failed instead of permanent Skip
    let mut rfr_stale = mk_task("t-stale", "proj-a", &imp, TaskStatus::ReadyForReview, stale_ts);
    rfr_stale.current_owner = Some(exp.clone());
    let tasks_stale = HashMap::from([(rfr_stale.task_id.clone(), rfr_stale)]);
    let out_stale = run_plan(&tasks_stale, &HashMap::new(), now_ts, &exp);
    assert_eq!(
        out_stale.planned_closed_outcomes.get("t-stale").copied(),
        Some(TaskStatus::Failed),
        "stale >24h ReadyForReview task must converge to Failed"
    );

    // 5. Top-level ownerless ReadyForReview -> fallback hub wake
    let mut rfr_ownerless = mk_task("t-ownerless", "proj-a", &imp, TaskStatus::ReadyForReview, fresh_ts);
    rfr_ownerless.current_owner = None;
    let tasks_ownerless = HashMap::from([(rfr_ownerless.task_id.clone(), rfr_ownerless)]);
    let out_ownerless = run_plan(&tasks_ownerless, &HashMap::new(), now_ts, &exp);
    assert_eq!(out_ownerless.ready_for_review_wakes.len(), 1);
    assert!(out_ownerless.ready_for_review_wakes[0].is_orphan_fallback);
    assert_eq!(out_ownerless.ready_for_review_wakes[0].target_owner, exp);

    // 6. ReadyForReview with live child -> Skip
    let mut rfr_parent = mk_task("t-rfr-parent", "proj-a", &imp, TaskStatus::ReadyForReview, fresh_ts);
    rfr_parent.current_owner = Some(exp.clone());
    let mut live_child = mk_task("t-live-child", "proj-a", &imp, TaskStatus::Running, fresh_ts);
    live_child.parent_task_id = Some("t-rfr-parent".into());
    let tasks_live = HashMap::from([
        (rfr_parent.task_id.clone(), rfr_parent),
        (live_child.task_id.clone(), live_child),
    ]);
    let out_live = run_plan(&tasks_live, &HashMap::new(), now_ts, &exp);
    assert!(out_live.ready_for_review_wakes.is_empty());
    assert!(!out_live.planned_closed_outcomes.contains_key("t-rfr-parent"));
}
