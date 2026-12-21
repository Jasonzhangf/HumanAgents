//! Whitebox repro & verification for ReadyForReview human-wait scoping
//! and boot wakeup hydration preservation (BUG-proj-787818a8-0154).

use chrono::DateTime;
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

fn mk_task(id: &str, proj: &str, agent: &str, owner: &str, status: TaskStatus, updated_at: &str) -> TaskSnapshot {
    let stage = match status {
        TaskStatus::ReadyForReview => TaskStage::ReadyForReview,
        TaskStatus::Waiting => TaskStage::WaitingUser,
        _ => TaskStage::Executing,
    };
    serde_json::from_value(json!({
        "taskId": id,
        "title": format!("Task {id}"),
        "directive": "run",
        "projectId": proj,
        "creatorId": "user",
        "agentKey": agent,
        "currentOwner": owner,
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
    let exp = default_explicit_agent_for_project("proj-b");
    let imp = default_implicit_agent_for_project("proj-b");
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
fn unrelated_preexisting_human_wait_on_ceo_does_not_block_other_rfr_wakeup() {
    let imp = default_implicit_agent_for_project("proj-b");
    let exp = default_explicit_agent_for_project("proj-b");
    let now_ts = DateTime::parse_from_rfc3339("2026-12-21T14:00:00Z")
        .unwrap()
        .timestamp();

    let rfr = mk_task(
        "t-rfr-other",
        "proj-b",
        &imp,
        DEFAULT_CEO_AGENT_KEY,
        TaskStatus::ReadyForReview,
        "2026-12-21T13:50:00Z",
    );
    let mut unrelated_wait = mk_task(
        "t-ceo-old-wait",
        "global",
        DEFAULT_CEO_AGENT_KEY,
        "user",
        TaskStatus::Waiting,
        "2026-12-21T12:00:00Z",
    );
    unrelated_wait.pending_approval = Some(serde_json::from_value(json!({
        "approvalId": "apr-old-unrelated",
        "kind": "feedback",
        "reason": "unrelated prior approval",
        "requiresHuman": true,
        "originInitiator": DEFAULT_CEO_AGENT_KEY,
        "requestedBy": DEFAULT_CEO_AGENT_KEY,
        "currentApprover": "human",
        "escalationChain": [DEFAULT_CEO_AGENT_KEY, "human"],
        "createdAt": "2026-12-21T12:00:00Z"
    })).unwrap());

    let tasks = HashMap::from([
        (rfr.task_id.clone(), rfr),
        (unrelated_wait.task_id.clone(), unrelated_wait),
    ]);
    let out = run_plan(&tasks, &HashMap::new(), now_ts, &exp);
    assert_eq!(
        out.ready_for_review_wakes.len(),
        1,
        "unrelated pre-existing human wait on global:ceo must NOT suppress t-rfr-other wakeup"
    );
    assert_eq!(out.ready_for_review_wakes[0].task_id, "t-rfr-other");
}

#[test]
fn post_review_human_wait_on_shared_ceo_session_blocks_rfr_wakeup() {
    let imp = default_implicit_agent_for_project("proj-rc");
    let exp = default_explicit_agent_for_project("proj-rc");
    let now_ts = DateTime::parse_from_rfc3339("2026-12-21T14:00:00Z")
        .unwrap()
        .timestamp();

    let rfr = mk_task(
        "task-bb3f9f5c",
        "proj-rc",
        &imp,
        DEFAULT_CEO_AGENT_KEY,
        TaskStatus::ReadyForReview,
        "2026-12-21T13:17:04Z",
    );
    let mut ceo_wait = mk_task(
        "task-72be6c9d",
        "global",
        DEFAULT_CEO_AGENT_KEY,
        "user",
        TaskStatus::Waiting,
        "2026-12-21T13:37:37Z",
    );
    ceo_wait.pending_approval = Some(serde_json::from_value(json!({
        "approvalId": "apr-51d4b15a",
        "kind": "feedback",
        "reason": "Choose plan A/B/C",
        "requiresHuman": true,
        "originInitiator": DEFAULT_CEO_AGENT_KEY,
        "requestedBy": DEFAULT_CEO_AGENT_KEY,
        "currentApprover": "human",
        "escalationChain": [DEFAULT_CEO_AGENT_KEY, "human"],
        "createdAt": "2026-12-21T13:37:37Z"
    })).unwrap());

    let tasks = HashMap::from([
        (rfr.task_id.clone(), rfr),
        (ceo_wait.task_id.clone(), ceo_wait),
    ]);
    let out = run_plan(&tasks, &HashMap::new(), now_ts, &exp);
    assert!(
        out.ready_for_review_wakes.is_empty(),
        "post-review human wait on global:ceo main session must block duplicate RFR wakeup"
    );
}

#[test]
fn review_owner_human_wait_scope_table_covers_all_16_cells_disjointly() {
    use ha_operators::fsm::{
        evaluate_review_owner_human_wait_scope, ReviewOwnerHumanWaitRelation,
        ReviewOwnerHumanWaitScopeFacts, REVIEW_OWNER_HUMAN_WAIT_SCOPE_TABLE,
    };
    let mut cells = 0usize;
    for lineage in [false, true] {
        for ticket in [false, true] {
            for main_session in [false, true] {
                for after_review in [false, true] {
                    cells += 1;
                    let matches: Vec<_> = REVIEW_OWNER_HUMAN_WAIT_SCOPE_TABLE
                        .iter()
                        .filter(|r| {
                            r.is_same_task_or_lineage.is_none_or(|v| v == lineage)
                                && r.is_same_ticket.is_none_or(|v| v == ticket)
                                && r.is_owner_shared_main_session.is_none_or(|v| v == main_session)
                                && r.human_wait_created_at_or_after_review
                                    .is_none_or(|v| v == after_review)
                        })
                        .collect();
                    assert_eq!(
                        matches.len(),
                        1,
                        "expected exact 1 rule for lineage={lineage}, ticket={ticket}, main={main_session}, after={after_review}"
                    );
                    let actual = evaluate_review_owner_human_wait_scope(
                        ReviewOwnerHumanWaitScopeFacts {
                            is_same_task_or_lineage: lineage,
                            is_same_ticket: ticket,
                            is_owner_shared_main_session: main_session,
                            human_wait_created_at_or_after_review: after_review,
                        },
                    );
                    let expected = if lineage || ticket || (main_session && after_review) {
                        ReviewOwnerHumanWaitRelation::BlocksReviewWakeup
                    } else {
                        ReviewOwnerHumanWaitRelation::UnrelatedDoesNotBlock
                    };
                    assert_eq!(actual, expected);
                }
            }
        }
    }
    assert_eq!(cells, 16);
}

#[test]
fn boot_review_wakeup_hydration_table_covers_all_8_cells_and_merges_max_attempt() {
    use ha_operators::fsm::{
        evaluate_boot_review_wakeup_hydration, format_review_wakeup_marker,
        merge_review_wakeup_markers, BootReviewWakeupHydrationAction,
        BootReviewWakeupHydrationFacts, BOOT_REVIEW_WAKEUP_HYDRATION_TABLE,
    };
    let mut cells = 0usize;
    for unsettled in [false, true] {
        for persisted in [false, true] {
            for journal in [false, true] {
                cells += 1;
                let matches: Vec<_> = BOOT_REVIEW_WAKEUP_HYDRATION_TABLE
                    .iter()
                    .filter(|r| {
                        r.is_unsettled_review.is_none_or(|v| v == unsettled)
                            && r.has_persisted_marker.is_none_or(|v| v == persisted)
                            && r.has_journal_marker.is_none_or(|v| v == journal)
                    })
                    .collect();
                assert_eq!(
                    matches.len(),
                    1,
                    "expected exact 1 rule for unsettled={unsettled}, persisted={persisted}, journal={journal}"
                );
                let actual = evaluate_boot_review_wakeup_hydration(
                    BootReviewWakeupHydrationFacts {
                        is_unsettled_review: unsettled,
                        has_persisted_marker: persisted,
                        has_journal_marker: journal,
                    },
                );
                let expected = match (unsettled, persisted, journal) {
                    (true, true, true) => BootReviewWakeupHydrationAction::KeepMaxAttemptMarker,
                    (_, _, true) => BootReviewWakeupHydrationAction::SeedFromJournalMarker,
                    (_, true, false) => BootReviewWakeupHydrationAction::SeedFromPersistedMarker,
                    (_, false, false) => BootReviewWakeupHydrationAction::ClearOrNone,
                };
                assert_eq!(actual, expected);
            }
        }
    }
    assert_eq!(cells, 8);
    let m1 = format_review_wakeup_marker(1, 100);
    let m2 = format_review_wakeup_marker(2, 50);
    let m3 = format_review_wakeup_marker(2, 200);
    assert_eq!(merge_review_wakeup_markers(&m1, &m2), m2);
    assert_eq!(merge_review_wakeup_markers(&m2, &m3), m3);
}
