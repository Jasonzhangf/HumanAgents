// @chip:circuit-pure
//! S5 Terminal Review Gate, Ticket Acceptance & Cascade Close Planner
//! (`S5_TERMINAL_REVIEW_PLAN`):
//! pure, zero-IO, zero-branch `#[appsdk_chip_compiler::compile_chips(typed)]` `CompositeChip`
//! circuits and deterministic DAG/review helpers separating terminal session conclusion purity,
//! ticket delivery acceptance adjudication, and bottom-up cascade child closure from
//! `crates/ha-runtime/src/review_gate.rs`.
//!
//! Compiled `Effect::Pure` circuits (`@chip:circuit-pure`):
//! 1. `S5ExplicitSessionConclusionPlan`:
//!    `AdjudicateExplicitSessionChatPurity -> SynthesizeExplicitConclusionPayload`
//! 2. `S5TicketDeliveryAcceptancePlan`:
//!    `ResolveTicketReviewPolicyAndOutcome -> VerifyTicketAuthoritativeReceipts -> AdjudicateTicketEngineeringAcceptance`
//! 3. `S5CascadeCloseChildrenPlan`:
//!    `L0DagCascade -> SimulateBottomUpCascadeSettlement`

use std::sync::Arc;
use crate::dag_sched_op::{
    evaluate_parent_close_child_settlement, ParentCloseChildSettlementAction,
    ParentCloseChildSettlementFacts,
};
use crate::dispatch_log_op::DispatchLogEvent;
use crate::fsm::{
    classify_task_conclusion_chat_source, effective_runtime_slot, evaluate_session_chat_visibility,
    CrossObjectVerdict, DispatchReviewPolicy,
};
use crate::review_op::{
    classify_non_exempt_engineering_child, evaluate_review_gate_requirement,
    evaluate_review_receipt_gate_scope, resolve_dispatch_review_policy,
    summarize_valid_review_round, AcceptanceConsumer, DelegatedChildrenAcceptanceFact,
    EngineeringAcceptanceFailureKind, EngineeringDeliveryAcceptanceVerdict,
    ReceiptVerificationFact, ReviewGateFacts, ReviewGateRequirement, ReviewReceiptGateScope,
    ReviewReceiptGateScopeFacts, ReviewReportFileFact, ReviewTier,
};
use crate::status_projection_op::{
    classify_task_status, classify_ticket_status, resolve_project_scoped_explicit_hub,
};
use crate::subjects::s5_turn_settlement::{
    evaluate_ticket_delivery_outcome_pure, filter_valid_remote_ticket_receipts,
    fold_delegated_conclusion_steps, resolve_ticket_wire_review_policy,
    verify_remote_ticket_report_fact,
};
use crate::subjects::s5_turn_verification::{
    admitted_review_to_verdict, s5_review_acceptance, ReviewAcceptanceRequest,
    DEFAULT_S5_REVIEW_ACCEPTANCE_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    canonical_project_id, ConsoleAgentRole, DeliveryOutcome, ReviewReceipt, SubagentRole,
    TaskKind, TaskSnapshot, TaskStage, TaskStatus, TicketRecord,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{cmp, logic, lut, mux, parse_gate};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

/// Cold tunable policy parameters for terminal review & dispatch lineage helpers (replaceable in tests).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalReviewPolicyTable {
    pub root_chain_max_hops: usize,
    pub dispatch_summary_max_chars: usize,
}

// Policy defaults for TerminalReviewPolicy (single constant struct; not a row table).
pub const DEFAULT_TERMINAL_REVIEW_POLICY_TABLE: TerminalReviewPolicyTable =
    TerminalReviewPolicyTable {
        root_chain_max_hops: 16,
        dispatch_summary_max_chars: 240,
    };

const SUBAGENT_ROLE_WIRE_MAP: &[(SubagentRole, &str)] = &[
    (SubagentRole::Worker, "worker"),
    (SubagentRole::Reviewer, "reviewer"),
    (SubagentRole::Auditor, "auditor"),
    (SubagentRole::TechMaster, "tech_master"),
];

const TASK_KIND_WIRE_MAP: &[(TaskKind, &str)] = &[
    (TaskKind::Simple, "simple"),
    (TaskKind::Fast, "fast"),
    (TaskKind::Search, "search"),
    (TaskKind::Coding, "coding"),
    (TaskKind::Debug, "debug"),
    (TaskKind::Work, "work"),
];

const DEFAULT_CONCLUSION_OUTCOME_MAP: &[(TaskStatus, &str)] = &[
    (TaskStatus::Failed, "failed"),
    (TaskStatus::Blocked, "blocked"),
    (TaskStatus::Stopped, "stopped"),
];

// ---------------------------------------------------------------------------
// 1. Pure Task / Lineage / Review Gate Helpers
// ---------------------------------------------------------------------------

/// Pure check whether `agent_key` is a registered agent (or permissive when no agents exist yet).
pub fn is_registered_agent_in_keys_pure(
    agent_key: &str,
    registered_agents: &HashSet<String>,
) -> bool {
    let key = agent_key.trim();
    logic::and(
        logic::not(key.is_empty()),
        logic::or(registered_agents.is_empty(), registered_agents.contains(key)),
    )
}

/// Walks `parent_task_id` chain up to `policy.root_chain_max_hops` hops (cycle-safe) to locate root task ID.
pub fn resolve_root_task_id_pure(
    tasks: &HashMap<String, Arc<TaskSnapshot>>,
    task_id: &str,
    policy: &TerminalReviewPolicyTable,
) -> String {
    crate::shared_chips::task_ancestry_walker_chip()
        .run(
            &crate::shared_chips::SharedChipPolicyTable,
            crate::shared_chips::TaskAncestryWalkerRequest {
                tasks,
                task_id,
                snapshot: None,
                max_hops: policy.root_chain_max_hops,
                close_mode: crate::shared_chips::AncestryCloseMode::Terminal,
            },
        )
        .map(|out| out.root_id)
        .unwrap_or_else(|_| task_id.to_string())
}

/// Pure `DispatchLogEvent` constructor truncating `summary` according to `policy.dispatch_summary_max_chars`.
#[allow(clippy::too_many_arguments)]
pub fn build_dispatch_log_event_pure(
    policy: &TerminalReviewPolicyTable,
    ts_rfc3339: String,
    root_task_id: String,
    task_id: &str,
    parent_task_id: Option<&str>,
    ticket_id: Option<&str>,
    actor_agent_key: &str,
    target_agent_key: Option<&str>,
    subagent_role: Option<SubagentRole>,
    task_kind: Option<TaskKind>,
    action: &str,
    status: &str,
    review_receipt_id: Option<&str>,
    summary: Option<&str>,
) -> DispatchLogEvent {
    let role_str = subagent_role.map(|r| {
        lut::map_key_or(SUBAGENT_ROLE_WIRE_MAP, &r, "worker")
            .expect("SUBAGENT_ROLE_WIRE_MAP has unique keys")
            .to_string()
    });
    let kind_str = task_kind.map(|k| {
        lut::map_key_or(TASK_KIND_WIRE_MAP, &k, "work")
            .expect("TASK_KIND_WIRE_MAP has unique keys")
            .to_string()
    });
    DispatchLogEvent {
        ts: ts_rfc3339,
        root_task_id,
        task_id: task_id.to_string(),
        parent_task_id: parent_task_id.map(ToString::to_string),
        ticket_id: ticket_id.map(ToString::to_string),
        actor_agent_key: actor_agent_key.to_string(),
        target_agent_key: target_agent_key.map(ToString::to_string),
        subagent_role: role_str,
        task_kind: kind_str,
        action: action.to_string(),
        status: status.to_string(),
        review_receipt_id: review_receipt_id.map(ToString::to_string),
        summary: summary.map(|s| {
            parse_gate::truncate_chars(s, policy.dispatch_summary_max_chars, "").0
        }),
    }
}

/// Returns `true` when `task` recorded any compressed checkpoint file changes.
pub fn has_own_edits_pure(task: &TaskSnapshot) -> bool {
    task.checkpoints.iter().any(|c| {
        c.compressed
            .as_ref()
            .is_some_and(|cm| logic::not(cm.file_changes.is_empty()))
    })
}

/// Returns `true` when `snap` has delivery version > 0, non-empty write scope, or recorded edits.
pub fn snapshot_has_file_changes_pure(snap: &TaskSnapshot) -> bool {
    logic::or3(
        cmp::gt(snap.delivery_version, 0),
        logic::not(snap.write_scope.is_empty()),
        has_own_edits_pure(snap),
    )
}

/// Pure `REVIEW_GATE_POLICY_TABLE` evaluation for `task` given its direct children.
pub fn requires_review_for_children_pure<'a, I>(
    task: &TaskSnapshot,
    pending_edits: bool,
    direct_children: I,
) -> Result<bool, String>
where
    I: IntoIterator<Item = &'a TaskSnapshot>,
{
    let role = task
        .agent_key
        .as_deref()
        .map(ConsoleAgentRole::from_agent_key)
        .unwrap_or(ConsoleAgentRole::Implicit);
    let is_explicit_or_ceo_root = logic::and(
        cmp::is_none(&task.parent_task_id),
        crate::stats_op::is_user_facing_role(role),
    );
    let skips_gate_by_kind = task
        .task_kind
        .map(|k| k.skips_plan_and_review_gate())
        .unwrap_or(false);
    let requires_gate_by_kind = task
        .task_kind
        .map(|k| k.requires_plan_and_review())
        .unwrap_or(false);
    let has_own_write_scope_or_file_changes =
        logic::or(pending_edits, snapshot_has_file_changes_pure(task));
    let mut has_non_exempt_engineering_child = false;
    for child in direct_children {
        let classified = classify_non_exempt_engineering_child(
            child,
            &task.task_id,
            snapshot_has_file_changes_pure(child),
        )?;
        has_non_exempt_engineering_child =
            logic::or(has_non_exempt_engineering_child, classified);
    }

    evaluate_review_gate_requirement(ReviewGateFacts {
        skips_gate_by_kind,
        requires_gate_by_kind,
        is_explicit_or_ceo_root,
        has_own_write_scope_or_file_changes,
        has_non_exempt_engineering_child,
    })
    .map(|req| cmp::eq(req, ReviewGateRequirement::RequireStandaloneMdReview))
}

/// Pure assembly of `ReviewAcceptanceRequest` for a `TaskSnapshot` once delegated child facts
/// and latest report file probe are collected.
#[allow(clippy::too_many_arguments)]
pub fn assemble_task_review_acceptance_request_pure(
    task: &TaskSnapshot,
    consumer: AcceptanceConsumer,
    delivery_outcome: Option<DeliveryOutcome>,
    pending_edits: bool,
    requires_plan_and_review: bool,
    parent_is_implicit: bool,
    has_live_children_or_delegations: bool,
    any_child_file_changes: bool,
    delegated_children: DelegatedChildrenAcceptanceFact,
    task_ticket_kind: Option<&str>,
    latest_receipt: Option<ReceiptVerificationFact>,
    review_tier: ReviewTier,
) -> Result<ReviewAcceptanceRequest, EngineeringDeliveryAcceptanceVerdict> {
    let scope = evaluate_review_receipt_gate_scope(ReviewReceiptGateScopeFacts {
        requires_plan_and_review,
        is_leaf_subagent: cmp::is_some(&task.subagent_role),
        parent_is_implicit_orchestrator: parent_is_implicit,
    })
    .map_err(|reason| EngineeringDeliveryAcceptanceVerdict::Deny {
        kind: EngineeringAcceptanceFailureKind::DecisionTableMismatch,
        reason,
    })?;
    let dispatch_review_policy = resolve_dispatch_review_policy(
        task.canonical_dispatch_kind.as_deref(),
        task.task_kind,
        task_ticket_kind,
    )
    .map_err(|reason| EngineeringDeliveryAcceptanceVerdict::Deny {
        kind: EngineeringAcceptanceFailureKind::DecisionTableMismatch,
        reason,
    })?;
    let has_code_or_file_changes = logic::or3(
        pending_edits,
        snapshot_has_file_changes_pure(task),
        any_child_file_changes,
    );
    let round_summary =
        summarize_valid_review_round(&task.review_receipts, Some(task.task_id.as_str()));
    Ok(ReviewAcceptanceRequest {
        consumer,
        subject_label: format!("任务 `{}`", task.task_id),
        target_task_id: Some(task.task_id.clone()),
        requires_engineering_review: cmp::ne(scope, ReviewReceiptGateScope::Exempt),
        review_tier,
        dispatch_review_policy,
        delivery_outcome,
        has_code_or_file_changes,
        has_live_children_or_delegations,
        current_delivery_version: task.delivery_version,
        rejected_rounds: round_summary.valid_rejection_count,
        latest_receipt: latest_receipt.map(Box::new),
        delegated_children: Box::new(delegated_children),
    })
}

fn is_stage_settled_for_live_scan(stage: Option<TaskStage>) -> bool {
    logic::or(
        cmp::eq(stage, Some(TaskStage::Closed)),
        cmp::eq(stage, Some(TaskStage::ReadyForReview)),
    )
}

fn is_task_running_or_queued_or_live(
    task: &TaskSnapshot,
    active: &HashSet<String>,
    queue: &VecDeque<String>,
) -> bool {
    logic::and(
        logic::not(is_stage_settled_for_live_scan(task.stage)),
        logic::or3(
            active.contains(&task.task_id),
            queue.iter().any(|q| cmp::eq(q, &task.task_id)),
            classify_task_status(task.status).is_non_terminal_live_child,
        ),
    )
}

/// Transitive cycle-safe live non-closed descendant collector (`parentTaskId` BFS), optionally
/// treating tasks in `simulated_closed` as already closed and dequeued.
pub fn collect_live_descendant_ids_with_closed_pure(
    tasks: &HashMap<String, Arc<TaskSnapshot>>,
    active: &HashSet<String>,
    queue: &VecDeque<String>,
    simulated_closed: &HashSet<String>,
    parent_task_id: &str,
) -> Vec<String> {
    let mut visited: HashSet<String> = HashSet::from([parent_task_id.to_string()]);
    let mut bfs: VecDeque<String> = VecDeque::from([parent_task_id.to_string()]);
    let mut ids: Vec<String> = Vec::new();
    while let Some(pid) = bfs.pop_front() {
        let matching_children: Vec<&TaskSnapshot> = tasks
            .values()
            .filter(|t| {
                logic::and(
                    logic::not(t.archived),
                    cmp::eq(t.parent_task_id.as_deref(), Some(pid.as_str())),
                )
            })
            .map(|t| t.as_ref())
            .collect();
        for t in matching_children {
            let newly_visited = visited.insert(t.task_id.clone());
            mux::mux2_lazy(
                newly_visited,
                (&mut bfs, &mut ids, t),
                |(q_bfs, out_ids, child)| {
                    q_bfs.push_back(child.task_id.clone());
                    let is_live = logic::and(
                        logic::not(simulated_closed.contains(&child.task_id)),
                        is_task_running_or_queued_or_live(child, active, queue),
                    );
                    mux::mux2_lazy(
                        is_live,
                        (out_ids, &child.task_id),
                        |(vec_ids, tid)| vec_ids.push(tid.clone()),
                        |_| {},
                    );
                },
                |_| {},
            );
        }
    }
    ids.sort();
    ids
}

/// Transitive cycle-safe live non-closed descendant collector.
pub fn collect_live_descendant_ids_pure(
    tasks: &HashMap<String, Arc<TaskSnapshot>>,
    active: &HashSet<String>,
    queue: &VecDeque<String>,
    parent_task_id: &str,
) -> Vec<String> {
    let empty = HashSet::new();
    collect_live_descendant_ids_with_closed_pure(tasks, active, queue, &empty, parent_task_id)
}

/// Pure check whether an outgoing `TicketRecord` is still live given runtime task/queue state.
pub fn is_outgoing_ticket_still_live_pure(
    tasks: &HashMap<String, Arc<TaskSnapshot>>,
    active: &HashSet<String>,
    queue: &VecDeque<String>,
    t: &TicketRecord,
) -> bool {
    let ticket_live = classify_ticket_status(t.status).is_live_outgoing;
    let linked_child = t
        .linked_task_id
        .as_ref()
        .and_then(|ltid| tasks.get(ltid));
    let linked_still_live = linked_child.is_none_or(|child| {
        logic::and(
            logic::not(child.archived),
            is_task_running_or_queued_or_live(child, active, queue),
        )
    });
    logic::and(ticket_live, linked_still_live)
}

/// Pure collector for live top-level peer tasks delegated by a shared main session task.
pub fn collect_live_delegated_peer_ids_pure(
    tasks: &HashMap<String, Arc<TaskSnapshot>>,
    active: &HashSet<String>,
    queue: &VecDeque<String>,
    session: &TaskSnapshot,
    is_shared_main_session: bool,
) -> Vec<String> {
    mux::mux2_lazy(
        is_shared_main_session,
        (tasks, active, queue, session),
        |(all_tasks, act, q, sess)| {
            let session_task_id = sess.task_id.as_str();
            let session_owner = effective_runtime_slot(sess);
            let session_proj = sess.project_id.as_deref().map(canonical_project_id);
            let mut ids: Vec<String> = all_tasks
                .values()
                .filter(|t| {
                    logic::all(&[
                        logic::not(t.archived),
                        cmp::ne(t.task_id.as_str(), session_task_id),
                        cmp::is_none(&t.parent_task_id),
                        t.task_category.is_standard(),
                        cmp::eq(t.creator_id.as_deref(), Some(session_owner)),
                        cmp::eq(
                            t.project_id.as_deref().map(canonical_project_id),
                            session_proj,
                        ),
                        is_task_running_or_queued_or_live(t, act, q),
                    ])
                })
                .map(|t| t.task_id.clone())
                .collect();
            ids.sort();
            ids
        },
        |_| Vec::new(),
    )
}

// ---------------------------------------------------------------------------
// 2. Circuit 1: S5ExplicitSessionConclusionPlan
//    AdjudicateExplicitSessionChatPurity -> SynthesizeExplicitConclusionPayload
// ---------------------------------------------------------------------------

/// Compact hot-port request for `S5ExplicitSessionConclusionPlan` (`2B <= 64B`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExplicitConclusionPlanRequest {
    pub has_live_parent: bool,
    pub has_inflight_delegations: bool,
}

/// Read-only context for `S5ExplicitSessionConclusionPlan`.
pub struct ExplicitConclusionPlanContext<'a> {
    pub snap: &'a TaskSnapshot,
    pub all_tasks: &'a HashMap<String, Arc<TaskSnapshot>>,
    pub registered_agents: &'a HashSet<String>,
    pub origin_initiator_key: &'a str,
    pub explicit_outcome: Option<&'a str>,
    pub summary: &'a str,
    pub user_delivery: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdjudicatedConclusionPurity(pub Option<String>);

#[derive(Debug, Clone, PartialEq)]
pub struct ExplicitConclusionPayload {
    pub target_hub: String,
    pub trimmed_user_delivery: String,
    pub task_title: String,
    pub task_outcome: String,
    pub delivery_outcome: Option<String>,
    pub conclusion_summary: Option<String>,
    pub delegated_steps: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExplicitConclusionPlan {
    Skip,
    Emit(ExplicitConclusionPayload),
}

/// Maps `TaskStatus` to canonical terminal conclusion outcome string.
pub fn resolve_default_conclusion_outcome(status: TaskStatus) -> &'static str {
    lut::map_key_or(DEFAULT_CONCLUSION_OUTCOME_MAP, &status, "succeeded")
        .expect("DEFAULT_CONCLUSION_OUTCOME_MAP has unique keys")
}

/// Checks whether `snap`'s parent task is currently live (blocking top-level session conclusion).
pub fn is_parent_live_for_conclusion(
    snap: &TaskSnapshot,
    all_tasks: &HashMap<String, Arc<TaskSnapshot>>,
) -> bool {
    snap.parent_task_id
        .as_deref()
        .and_then(|pid| all_tasks.get(pid))
        .is_some_and(|p| {
            logic::and3(
                logic::not(p.archived),
                cmp::ne(p.stage, Some(TaskStage::Closed)),
                logic::not(classify_task_status(p.status).is_parent_terminal_for_review),
            )
        })
}

/// Pure synthesis of `TaskConclusionMeta` constituent fields.
pub fn build_task_conclusion_fields<'a, I>(
    snap: &TaskSnapshot,
    all_tasks: I,
    outcome: &str,
    summary: Option<&str>,
) -> (
    String,
    String,
    Option<String>,
    Option<String>,
    Vec<Value>,
)
where
    I: IntoIterator<Item = &'a TaskSnapshot>,
{
    let delegated_steps = fold_delegated_conclusion_steps(&snap.task_id, all_tasks);
    let ck_summary = snap.checkpoint.as_ref().map(|ck| ck.summary.as_str());
    let conclusion_summary =
        parse_gate::first_non_empty(&[summary, ck_summary]).map(ToString::to_string);
    let delivery_outcome = snap.delivery_outcome.and_then(|d| {
        serde_json::to_value(d)
            .ok()
            .and_then(|v| v.as_str().map(ToString::to_string))
    });
    (
        snap.title.clone(),
        outcome.trim().to_string(),
        delivery_outcome,
        conclusion_summary,
        delegated_steps,
    )
}

fn adjudicate_explicit_session_chat_purity(
    ctx: &ExplicitConclusionPlanContext<'_>,
    req: ExplicitConclusionPlanRequest,
) -> Result<AdjudicatedConclusionPurity, String> {
    let trimmed = ctx.user_delivery.trim();
    let effective_outcome = ctx
        .explicit_outcome
        .unwrap_or_else(|| resolve_default_conclusion_outcome(ctx.snap.status));
    let premature_inflight_succeeded = logic::and3(
        req.has_inflight_delegations,
        cmp::ne(ctx.snap.stage, Some(TaskStage::Closed)),
        effective_outcome.eq_ignore_ascii_case("succeeded"),
    );
    let task_owner_key = ctx
        .snap
        .agent_key
        .as_deref()
        .or(ctx.snap.current_owner.as_deref())
        .unwrap_or("");
    let task_role = ConsoleAgentRole::from_agent_key(task_owner_key);
    let chat_source = classify_task_conclusion_chat_source(
        task_role,
        cmp::is_some(&ctx.snap.subagent_role),
        req.has_live_parent,
        ctx.snap.is_internal_ticket_task(),
    );
    let allowed = logic::and3(
        logic::not(trimmed.is_empty()),
        logic::not(premature_inflight_succeeded),
        cmp::eq(
            evaluate_session_chat_visibility(chat_source),
            CrossObjectVerdict::Allow,
        ),
    );
    Ok(AdjudicatedConclusionPurity(
        allowed.then(|| trimmed.to_string()),
    ))
}

fn synthesize_explicit_conclusion_payload(
    ctx: &ExplicitConclusionPlanContext<'_>,
    purity: AdjudicatedConclusionPurity,
) -> Result<ExplicitConclusionPlan, String> {
    Ok(purity
        .0
        .map_or(ExplicitConclusionPlan::Skip, |trimmed_user_delivery| {
            let task_owner_key = ctx
                .snap
                .agent_key
                .as_deref()
                .or(ctx.snap.current_owner.as_deref())
                .unwrap_or("");
            let use_owner_hub = logic::and3(
                cmp::is_none(&ctx.snap.parent_task_id),
                cmp::is_none(&ctx.snap.subagent_role),
                crate::stats_op::is_user_facing_role(ConsoleAgentRole::from_agent_key(
                    task_owner_key,
                )),
            );
            let hub_origin = mux::mux2(use_owner_hub, task_owner_key, ctx.origin_initiator_key);
            let target_hub = resolve_project_scoped_explicit_hub(
                ctx.snap.project_id.as_deref(),
                hub_origin,
                ctx.registered_agents,
            );
            let outcome = ctx
                .explicit_outcome
                .unwrap_or_else(|| resolve_default_conclusion_outcome(ctx.snap.status));
            let (task_title, task_outcome, delivery_outcome, conclusion_summary, delegated_steps) =
                build_task_conclusion_fields(
                    ctx.snap,
                    ctx.all_tasks.values().map(|v| v.as_ref()),
                    outcome,
                    Some(ctx.summary),
                );
            ExplicitConclusionPlan::Emit(ExplicitConclusionPayload {
                target_hub,
                trimmed_user_delivery,
                task_title,
                task_outcome,
                delivery_outcome,
                conclusion_summary,
                delegated_steps,
            })
        }))
}

/// Compile-time wired S5 explicit/CEO session terminal conclusion purity & payload planner.
#[compile_chips(typed)]
pub fn s5_explicit_session_conclusion_plan<'a>(
) -> impl CompositeChip<ExplicitConclusionPlanContext<'a>, ExplicitConclusionPlanRequest, ExplicitConclusionPlan>
{
    StaticChain::bind_chips(
        "S5ExplicitSessionConclusionPlan",
        "explicit_conclusion_plan_request",
        "explicit_conclusion_plan",
        [
            Chip::new(
                "AdjudicateExplicitSessionChatPurity",
                "explicit_conclusion_plan_request",
                "adjudicated_conclusion_purity",
                Effect::Pure,
                adjudicate_explicit_session_chat_purity,
            ),
            Chip::new(
                "SynthesizeExplicitConclusionPayload",
                "adjudicated_conclusion_purity",
                "explicit_conclusion_plan",
                Effect::Pure,
                synthesize_explicit_conclusion_payload,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 3. Circuit 2: S5TicketDeliveryAcceptancePlan
//    ResolveTicketReviewPolicyAndOutcome
//      -> VerifyTicketAuthoritativeReceipts
//      -> AdjudicateTicketEngineeringAcceptance
// ---------------------------------------------------------------------------

/// Compact hot-port request for `S5TicketDeliveryAcceptancePlan` (`<= 16B <= 64B`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketAcceptancePlanRequest {
    pub consumer: AcceptanceConsumer,
    pub explicit_outcome: Option<DeliveryOutcome>,
}

/// Pre-collected zero-IO context for `S5TicketDeliveryAcceptancePlan`.
pub struct TicketAcceptancePlanContext<'a> {
    pub rec: &'a TicketRecord,
    pub remote_receipt_project_id: Option<&'a str>,
    pub local_linked_snap: Option<&'a TaskSnapshot>,
    pub local_linked_has_live_kids: bool,
    pub parent_confirmed_ticket_receipts: &'a [ReviewReceipt],
    pub preprobed_report_facts: &'a BTreeMap<String, ReviewReportFileFact>,
    pub review_tier: ReviewTier,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedTicketProceedFacts {
    pub consumer: AcceptanceConsumer,
    pub dispatch_review_policy: DispatchReviewPolicy,
    pub requires_engineering_review: bool,
    pub remote_receipt: bool,
    pub use_local_linked_snap: bool,
    pub has_live_children_or_delegations: bool,
    pub effective_outcome: Option<DeliveryOutcome>,
    pub has_code_or_file_changes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTicketPolicyAndOutcome(
    pub Result<ResolvedTicketProceedFacts, (EngineeringAcceptanceFailureKind, String)>,
);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedTicketAcceptanceInput(
    pub Result<ReviewAcceptanceRequest, (EngineeringAcceptanceFailureKind, String)>,
);

/// Returns `true` when `rec` represents a cross-machine remote ticket return receipt.
pub fn is_remote_ticket_receipt(rec: &TicketRecord) -> bool {
    logic::and(
        cmp::is_some(&rec.remote_report_idempotency_key),
        rec.assignee_agent_key.starts_with("remote:"),
    )
}

fn resolve_ticket_review_policy_and_outcome(
    ctx: &TicketAcceptancePlanContext<'_>,
    req: TicketAcceptancePlanRequest,
) -> Result<ResolvedTicketPolicyAndOutcome, String> {
    let dispatch_review_policy = resolve_ticket_wire_review_policy(&ctx.rec.kind);
    let requires_engineering_review =
        cmp::ne(dispatch_review_policy, DispatchReviewPolicy::Exempt);
    let remote_receipt = is_remote_ticket_receipt(ctx.rec);

    let bypass_local_linked = logic::or(
        logic::and3(
            logic::not(requires_engineering_review),
            cmp::is_none(&req.explicit_outcome),
            cmp::eq(req.consumer, AcceptanceConsumer::SystemReconcile),
        ),
        remote_receipt,
    );
    let (use_local_linked_snap, has_live_children_or_delegations) = mux::mux2(
        bypass_local_linked,
        (false, false),
        (
            cmp::is_some(&ctx.local_linked_snap),
            ctx.local_linked_has_live_kids,
        ),
    );

    let effective_linked = use_local_linked_snap
        .then_some(ctx.local_linked_snap)
        .flatten();
    let raw_linked_outcome = ctx.local_linked_snap.and_then(|t| t.delivery_outcome);
    let outcome_eval =
        evaluate_ticket_delivery_outcome_pure(ctx.rec, raw_linked_outcome, req.explicit_outcome);

    let resolved = outcome_eval
        .map(Some)
        .or_else(|reason| {
            let recorded = ctx
                .rec
                .remote_delivery_outcome
                .or_else(|| effective_linked.and_then(|t| t.delivery_outcome));
            let explicit_reject_conflict = req
                .explicit_outcome
                .zip(recorded)
                .is_some_and(|(r, c)| {
                    logic::and(
                        logic::or(
                            cmp::eq(r, DeliveryOutcome::Rejected),
                            cmp::eq(c, DeliveryOutcome::Rejected),
                        ),
                        cmp::ne(r, c),
                    )
                });
            let deny_now = logic::or(
                explicit_reject_conflict,
                cmp::eq(req.consumer, AcceptanceConsumer::SystemReconcile),
            );
            mux::mux2_lazy(
                deny_now,
                reason,
                |r| {
                    Err((
                        EngineeringAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve,
                        r,
                    ))
                },
                |_| Ok(req.explicit_outcome.or(recorded)),
            )
        })
        .map(|effective_outcome| {
            let has_code_or_file_changes =
                effective_linked.is_some_and(snapshot_has_file_changes_pure);
            ResolvedTicketProceedFacts {
                consumer: req.consumer,
                dispatch_review_policy,
                requires_engineering_review,
                remote_receipt,
                use_local_linked_snap,
                has_live_children_or_delegations,
                effective_outcome,
                has_code_or_file_changes,
            }
        });

    Ok(ResolvedTicketPolicyAndOutcome(resolved))
}

fn verify_ticket_authoritative_receipts(
    ctx: &TicketAcceptancePlanContext<'_>,
    resolved: ResolvedTicketPolicyAndOutcome,
) -> Result<VerifiedTicketAcceptanceInput, String> {
    let verified = resolved.0.map(|proceed| {
        let effective_linked = proceed
            .use_local_linked_snap
            .then_some(ctx.local_linked_snap)
            .flatten();

        let linked_non_empty_receipts = effective_linked
            .map(|s| s.review_receipts.as_slice())
            .filter(|slice| logic::not(slice.is_empty()));
        let owned_confirmed: Vec<ReviewReceipt> = mux::mux2_lazy(
            logic::and(
                cmp::is_none(&linked_non_empty_receipts),
                proceed.remote_receipt,
            ),
            ctx,
            |c| filter_valid_remote_ticket_receipts(c.rec, c.remote_receipt_project_id),
            |_| Vec::new(),
        );
        let fallback_receipts: &[ReviewReceipt] = mux::mux2(
            proceed.remote_receipt,
            owned_confirmed.as_slice(),
            ctx.parent_confirmed_ticket_receipts,
        );
        let receipts_source: &[ReviewReceipt] =
            linked_non_empty_receipts.unwrap_or(fallback_receipts);

        let remote_task_id = proceed
            .remote_receipt
            .then(|| {
                ctx.rec
                    .remote_delivery_proof
                    .as_ref()
                    .map(|proof| proof.task_id.as_str())
            })
            .flatten();
        let target_tid = effective_linked
            .map(|s| s.task_id.as_str())
            .or(remote_task_id);
        let rejected_rounds =
            summarize_valid_review_round(receipts_source, target_tid).valid_rejection_count;

        let latest_receipt = receipts_source.last().cloned().map(|r| {
            let report_fact = mux::mux2_lazy(
                proceed.remote_receipt,
                (ctx, &r),
                |(c, rcpt)| verify_remote_ticket_report_fact(c.rec, rcpt),
                |(c, rcpt)| {
                    parse_gate::first_non_empty(&[rcpt.report_path.as_deref()])
                        .and_then(|p| c.preprobed_report_facts.get(p).cloned())
                        .unwrap_or(ReviewReportFileFact::MissingPath)
                },
            );
            ReceiptVerificationFact {
                receipt: r,
                report_fact,
            }
        });

        let current_delivery_version = effective_linked
            .map(|s| s.delivery_version)
            .or_else(|| {
                proceed
                    .remote_receipt
                    .then(|| {
                        ctx.rec
                            .remote_delivery_proof
                            .as_ref()
                            .map(|proof| proof.delivery_version)
                    })
                    .flatten()
            })
            .unwrap_or(0);

        let label = format!("Ticket `{}`（类型 `{}`）", ctx.rec.ticket_id, ctx.rec.kind);
        ReviewAcceptanceRequest {
            consumer: proceed.consumer,
            subject_label: label,
            target_task_id: target_tid.map(str::to_string),
            requires_engineering_review: proceed.requires_engineering_review,
            review_tier: ctx.review_tier,
            dispatch_review_policy: proceed.dispatch_review_policy,
            delivery_outcome: proceed.effective_outcome,
            has_code_or_file_changes: logic::or(
                proceed.has_code_or_file_changes,
                proceed.remote_receipt,
            ),
            has_live_children_or_delegations: proceed.has_live_children_or_delegations,
            current_delivery_version,
            rejected_rounds,
            latest_receipt: latest_receipt.map(Box::new),
            delegated_children: Box::new(DelegatedChildrenAcceptanceFact::NotApplicable),
        }
    });
    Ok(VerifiedTicketAcceptanceInput(verified))
}

fn adjudicate_ticket_engineering_acceptance(
    _: &TicketAcceptancePlanContext<'_>,
    verified: VerifiedTicketAcceptanceInput,
) -> Result<EngineeringDeliveryAcceptanceVerdict, String> {
    Ok(verified.0.map_or_else(
        |(kind, reason)| EngineeringDeliveryAcceptanceVerdict::Deny { kind, reason },
        |req| {
            s5_review_acceptance()
                .run(&DEFAULT_S5_REVIEW_ACCEPTANCE_POLICY_TABLE, req)
                .map_or_else(
                    |reason| EngineeringDeliveryAcceptanceVerdict::Deny {
                        kind: EngineeringAcceptanceFailureKind::MissingReviewGateFacts,
                        reason,
                    },
                    |admitted| admitted_review_to_verdict(&admitted),
                )
        },
    ))
}

/// Compile-time wired S5 ticket delivery acceptance circuit (`S5TicketDeliveryAcceptancePlan`).
#[compile_chips(typed)]
pub fn s5_ticket_delivery_acceptance_plan<'a>(
) -> impl CompositeChip<TicketAcceptancePlanContext<'a>, TicketAcceptancePlanRequest, EngineeringDeliveryAcceptanceVerdict>
{
    StaticChain::bind_chips(
        "S5TicketDeliveryAcceptancePlan",
        "ticket_acceptance_plan_request",
        "engineering_delivery_acceptance_verdict",
        [
            Chip::new(
                "ResolveTicketReviewPolicyAndOutcome",
                "ticket_acceptance_plan_request",
                "resolved_ticket_policy_and_outcome",
                Effect::Pure,
                resolve_ticket_review_policy_and_outcome,
            ),
            Chip::new(
                "VerifyTicketAuthoritativeReceipts",
                "resolved_ticket_policy_and_outcome",
                "verified_ticket_acceptance_input",
                Effect::Pure,
                verify_ticket_authoritative_receipts,
            ),
            Chip::new(
                "AdjudicateTicketEngineeringAcceptance",
                "verified_ticket_acceptance_input",
                "engineering_delivery_acceptance_verdict",
                Effect::Pure,
                adjudicate_ticket_engineering_acceptance,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 4. Circuit 3: S5CascadeCloseChildrenPlan
//    L0DagCascade -> SimulateBottomUpCascadeSettlement
// ---------------------------------------------------------------------------

/// Compact hot-port request for `S5CascadeCloseChildrenPlan` (`1B <= 64B`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CascadeCloseRequest {
    pub parent_outcome_succeeded: bool,
}

/// Read-only task graph context for `S5CascadeCloseChildrenPlan`.
pub struct CascadeCloseContext<'a> {
    pub parent_task_id: &'a str,
    pub parent_outcome: &'a str,
    pub tasks: &'a HashMap<String, Arc<TaskSnapshot>>,
    pub active: &'a HashSet<String>,
    pub queue: &'a VecDeque<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct DetachedCascadeOutcomeRule {
    pub outcome: Option<DeliveryOutcome>,
    pub match_none: bool,
    pub eligible: bool,
}

/// @table:decisions module=s5_terminal_review_plan object=DetachedCascadeOutcome
pub const DETACHED_CASCADE_OUTCOME_TABLE: &[DetachedCascadeOutcomeRule] = &[
    DetachedCascadeOutcomeRule {
        outcome: None,
        match_none: true,
        eligible: true,
    },
    DetachedCascadeOutcomeRule {
        outcome: Some(DeliveryOutcome::VerifiedDelivered),
        match_none: false,
        eligible: true,
    },
    DetachedCascadeOutcomeRule {
        outcome: Some(DeliveryOutcome::InvestigatedOnly),
        match_none: false,
        eligible: true,
    },
    DetachedCascadeOutcomeRule {
        outcome: Some(DeliveryOutcome::PlanProposed),
        match_none: false,
        eligible: true,
    },
    DetachedCascadeOutcomeRule {
        outcome: Some(DeliveryOutcome::ExecutedPendingReview),
        match_none: false,
        eligible: false,
    },
    DetachedCascadeOutcomeRule {
        outcome: Some(DeliveryOutcome::Rejected),
        match_none: false,
        eligible: false,
    },
    DetachedCascadeOutcomeRule {
        outcome: Some(DeliveryOutcome::HandedOff),
        match_none: false,
        eligible: false,
    },
];

pub fn evaluate_detached_cascade_outcome(outcome: Option<DeliveryOutcome>) -> bool {
    lut::lookup_unique(DETACHED_CASCADE_OUTCOME_TABLE, |r| {
        logic::and(
            cmp::eq(r.match_none, cmp::is_none(&outcome)),
            cmp::eq(r.outcome, outcome),
        )
    })
    .expect("DETACHED_CASCADE_OUTCOME_TABLE covers every Option<DeliveryOutcome>")
    .eligible
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeepestFirstDescendants {
    pub parent_outcome_succeeded: bool,
    pub ordered_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CascadeChildCloseDirective {
    pub child_task_id: String,
    pub outcome: String,
    pub summary: &'static str,
    pub delivery_outcome: Option<DeliveryOutcome>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CascadeClosePlan {
    pub directives: Vec<CascadeChildCloseDirective>,
}

fn order_cascade_close_descendants(
    ctx: &CascadeCloseContext<'_>,
    req: CascadeCloseRequest,
) -> Result<DeepestFirstDescendants, String> {
        let mut visited: HashSet<String> = HashSet::from([ctx.parent_task_id.to_string()]);
        let mut bfs: VecDeque<(usize, String)> =
            VecDeque::from([(0usize, ctx.parent_task_id.to_string())]);
        let mut found: Vec<(usize, String)> = Vec::new();
        let parent_top_level_orchestrator = ctx.tasks.get(ctx.parent_task_id).filter(|p| {
            logic::and(
                cmp::is_none(&p.parent_task_id),
                p.agent_key.as_deref().is_some_and(|k| {
                    crate::stats_op::is_user_facing_role(ConsoleAgentRole::from_agent_key(k))
                }),
            )
        });
        parent_top_level_orchestrator.into_iter().for_each(|parent| {
            let parent_proj = parent.project_id.as_deref().map(canonical_project_id);
            for t in ctx.tasks.values() {
                let outcome_eligible_on_success = logic::or(
                    logic::not(req.parent_outcome_succeeded),
                    evaluate_detached_cascade_outcome(t.delivery_outcome),
                );
                let owned_by_parent = logic::or(
                    cmp::eq(t.creator_id.as_deref(), parent.agent_key.as_deref()),
                    cmp::eq(t.manager_id.as_deref(), parent.agent_key.as_deref()),
                );
                let settle_state_ready = logic::or4(
                    cmp::eq(t.status, TaskStatus::ReadyForReview),
                    cmp::eq(t.stage, Some(TaskStage::ReadyForReview)),
                    t.status.is_terminal(),
                    logic::and(
                        logic::not(req.parent_outcome_succeeded),
                        cmp::ge(&t.created_at, &parent.created_at),
                    ),
                );
                let owned_detached = logic::all(&[
                    logic::not(t.archived),
                    cmp::ne(t.task_id.as_str(), ctx.parent_task_id),
                    cmp::is_none(&t.parent_task_id),
                    t.task_category.is_standard(),
                    cmp::ne(t.stage, Some(TaskStage::Closed)),
                    cmp::eq(
                        t.project_id.as_deref().map(canonical_project_id),
                        parent_proj,
                    ),
                    owned_by_parent,
                    outcome_eligible_on_success,
                    settle_state_ready,
                ]);
                let admit = mux::mux2_lazy(
                    owned_detached,
                    (&mut visited, &t.task_id),
                    |(vis, tid)| vis.insert(tid.clone()),
                    |_| false,
                );
                mux::mux2_lazy(
                    admit,
                    (&mut found, &mut bfs, &t.task_id),
                    |(f_vec, b_q, tid)| {
                        f_vec.push((1, tid.clone()));
                        b_q.push_back((1, tid.clone()));
                    },
                    |_| {},
                );
            }
        });
        while let Some((depth, pid)) = bfs.pop_front() {
            let next_depth = depth + 1;
            let direct: Vec<&TaskSnapshot> = ctx
                .tasks
                .values()
                .filter(|t| {
                    logic::and(
                        logic::not(t.archived),
                        cmp::eq(t.parent_task_id.as_deref(), Some(pid.as_str())),
                    )
                })
                .map(|t| t.as_ref())
                .collect();
            for t in direct {
                let newly_visited = visited.insert(t.task_id.clone());
                mux::mux2_lazy(
                    newly_visited,
                    (&mut found, &mut bfs, &t.task_id),
                    |(f_vec, b_q, tid)| {
                        f_vec.push((next_depth, tid.clone()));
                        b_q.push_back((next_depth, tid.clone()));
                    },
                    |_| {},
                );
            }
        }
        found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        Ok(DeepestFirstDescendants {
            parent_outcome_succeeded: req.parent_outcome_succeeded,
            ordered_ids: found.into_iter().map(|(_, id)| id).collect(),
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CascadeSettlementDirectiveRow {
    action: ParentCloseChildSettlementAction,
    is_ready_for_review: Option<bool>,
    use_parent_outcome: bool,
    fixed_outcome: &'static str,
    summary: &'static str,
}

// @table:decisions module=s5_terminal_review_plan object=CascadeChildSettlementDirective
const CASCADE_SETTLEMENT_DIRECTIVE_TABLE: &[CascadeSettlementDirectiveRow] = &[
    CascadeSettlementDirectiveRow {
        action: ParentCloseChildSettlementAction::CloseWithParentOutcome,
        is_ready_for_review: Some(true),
        use_parent_outcome: true,
        fixed_outcome: "",
        summary: "父任务已正式关闭，级联收口待验收子任务",
    },
    CascadeSettlementDirectiveRow {
        action: ParentCloseChildSettlementAction::CloseWithParentOutcome,
        is_ready_for_review: Some(false),
        use_parent_outcome: true,
        fixed_outcome: "",
        summary: "父任务已非成功关闭，级联收口未关闭子任务",
    },
    CascadeSettlementDirectiveRow {
        action: ParentCloseChildSettlementAction::CloseWithOutcome("succeeded"),
        is_ready_for_review: None,
        use_parent_outcome: false,
        fixed_outcome: "succeeded",
        summary: "父任务已关闭，级联收口已完成子任务",
    },
    CascadeSettlementDirectiveRow {
        action: ParentCloseChildSettlementAction::CloseWithOutcome("failed"),
        is_ready_for_review: None,
        use_parent_outcome: false,
        fixed_outcome: "failed",
        summary: "父任务已关闭，级联收口已终结子任务",
    },
    CascadeSettlementDirectiveRow {
        action: ParentCloseChildSettlementAction::CloseWithOutcome("stopped"),
        is_ready_for_review: None,
        use_parent_outcome: false,
        fixed_outcome: "stopped",
        summary: "父任务已关闭，级联收口已终结子任务",
    },
];

fn simulate_bottom_up_cascade_settlement(
    ctx: &CascadeCloseContext<'_>,
    descendants: DeepestFirstDescendants,
) -> Result<CascadeClosePlan, String> {
    let mut closed_in_wave: HashSet<String> = HashSet::new();
    let mut directives: Vec<CascadeChildCloseDirective> = Vec::new();

    for cid in descendants.ordered_ids {
        ctx.tasks.get(&cid).into_iter().for_each(|t| {
            let is_active = logic::or(
                ctx.active.contains(&cid),
                logic::and(
                    logic::not(closed_in_wave.contains(&cid)),
                    ctx.queue.iter().any(|q| cmp::eq(q, &cid)),
                ),
            );
            let has_live_descendants = logic::not(
                collect_live_descendant_ids_with_closed_pure(
                    ctx.tasks,
                    ctx.active,
                    ctx.queue,
                    &closed_in_wave,
                    &cid,
                )
                .is_empty(),
            );
            let facts = ParentCloseChildSettlementFacts {
                archived: t.archived,
                is_closed: cmp::eq(t.stage, Some(TaskStage::Closed)),
                is_active,
                has_live_descendants,
                parent_outcome_is_succeeded: descendants.parent_outcome_succeeded,
                status: t.status,
            };
            let is_ready_for_review = cmp::eq(t.status, TaskStatus::ReadyForReview);
            let decision = evaluate_parent_close_child_settlement(facts)
                .ok()
                .and_then(|action| {
                    lut::lookup_unique(CASCADE_SETTLEMENT_DIRECTIVE_TABLE, |row| {
                        logic::and(
                            cmp::eq(row.action, action),
                            lut::cell_eq(row.is_ready_for_review, is_ready_for_review),
                        )
                    })
                    .ok()
                });
            decision.into_iter().for_each(|row| {
                let child_outcome = mux::mux2(
                    row.use_parent_outcome,
                    ctx.parent_outcome,
                    row.fixed_outcome,
                )
                .to_string();
                let delivery_outcome = mux::mux2(
                    cmp::eq(child_outcome.as_str(), "succeeded"),
                    None,
                    Some(DeliveryOutcome::Rejected),
                );
                closed_in_wave.insert(cid.clone());
                directives.push(CascadeChildCloseDirective {
                    child_task_id: cid.clone(),
                    outcome: child_outcome,
                    summary: row.summary,
                    delivery_outcome,
                });
            });
        });
    }

    Ok(CascadeClosePlan { directives })
}

/// Compile-time wired S5 bottom-up descendant cascade close planner (`S5CascadeCloseChildrenPlan`).
#[compile_chips(typed)]
pub fn s5_cascade_close_children_plan<'a>(
) -> impl CompositeChip<CascadeCloseContext<'a>, CascadeCloseRequest, CascadeClosePlan> {
    StaticChain::bind_chips(
        "S5CascadeCloseChildrenPlan",
        "cascade_close_request",
        "cascade_close_plan",
        [
            Chip::new(
                "L0DagCascade",
                "cascade_close_request",
                "deepest_first_descendants",
                Effect::Pure,
                order_cascade_close_descendants,
            ),
            Chip::new(
                "SimulateBottomUpCascadeSettlement",
                "deepest_first_descendants",
                "cascade_close_plan",
                Effect::Pure,
                simulate_bottom_up_cascade_settlement,
            ),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::TicketStatus;
    use serde_json::json;

    fn sample_task(id: &str, parent: Option<&str>, agent: &str, status: TaskStatus) -> TaskSnapshot {
        let mut t: TaskSnapshot = serde_json::from_value(json!({
            "taskId": id,
            "title": format!("Task {id}"),
            "directive": "run",
            "ownerEpoch": 1,
            "status": status,
            "createdAt": "2026-12-15T00:00:00Z",
            "updatedAt": "2026-12-15T00:00:00Z",
        }))
        .expect("sample TaskSnapshot");
        t.parent_task_id = parent.map(ToString::to_string);
        t.agent_key = Some(agent.to_string());
        t.current_owner = Some(agent.to_string());
        t.stage = Some(match status {
            TaskStatus::ReadyForReview => TaskStage::ReadyForReview,
            _ => TaskStage::Executing,
        });
        t
    }

    #[test]
    fn explicit_conclusion_plan_blocks_subagent_and_emits_top_level_explicit() {
        let mut root = sample_task("t-root", None, "proj-a:explicit", TaskStatus::Succeeded);
        root.project_id = Some("proj-a".to_string());
        let mut worker = sample_task(
            "t-worker",
            Some("t-root"),
            "proj-a:implicit",
            TaskStatus::Succeeded,
        );
        worker.subagent_role = Some(SubagentRole::Worker);

        let tasks = HashMap::from([
            ("t-root".to_string(), Arc::new(root.clone())),
            ("t-worker".to_string(), Arc::new(worker.clone())),
        ]);
        let reg = HashSet::from(["proj-a:explicit".to_string()]);

        let sub_ctx = ExplicitConclusionPlanContext {
            snap: &worker,
            all_tasks: &tasks,
            registered_agents: &reg,
            origin_initiator_key: "proj-a:explicit",
            explicit_outcome: Some("succeeded"),
            summary: "worker done",
            user_delivery: "worker done",
        };
        let sub_plan = s5_explicit_session_conclusion_plan()
            .run(
                &sub_ctx,
                ExplicitConclusionPlanRequest {
                    has_live_parent: false,
                    has_inflight_delegations: false,
                },
            )
            .expect("subagent conclusion check");
        assert_eq!(sub_plan, ExplicitConclusionPlan::Skip);

        let root_ctx = ExplicitConclusionPlanContext {
            snap: &root,
            all_tasks: &tasks,
            registered_agents: &reg,
            origin_initiator_key: "proj-a:explicit",
            explicit_outcome: None,
            summary: "交付已完成",
            user_delivery: "  交付已完成  ",
        };
        let inflight_plan = s5_explicit_session_conclusion_plan()
            .run(
                &root_ctx,
                ExplicitConclusionPlanRequest {
                    has_live_parent: false,
                    has_inflight_delegations: true,
                },
            )
            .expect("inflight suspension must suppress premature conclusion card");
        assert_eq!(inflight_plan, ExplicitConclusionPlan::Skip);

        let root_plan = s5_explicit_session_conclusion_plan()
            .run(
                &root_ctx,
                ExplicitConclusionPlanRequest {
                    has_live_parent: false,
                    has_inflight_delegations: false,
                },
            )
            .expect("root conclusion check");
        let ExplicitConclusionPlan::Emit(payload) = root_plan else {
            panic!("expected Emit for top-level explicit task");
        };
        assert_eq!(payload.target_hub, "proj-a:explicit");
        assert_eq!(payload.task_outcome, "succeeded");
        assert_eq!(payload.trimmed_user_delivery, "交付已完成");
        assert_eq!(payload.delegated_steps.len(), 1);
    }

    #[test]
    fn cascade_close_plan_settles_bottom_up_once_leaf_closes() {
        let root = sample_task("t-root", None, "proj-a:explicit", TaskStatus::Succeeded);
        let mid = sample_task(
            "t-mid",
            Some("t-root"),
            "proj-a:implicit",
            TaskStatus::ReadyForReview,
        );
        let leaf = sample_task(
            "t-leaf",
            Some("t-mid"),
            "proj-a:implicit",
            TaskStatus::ReadyForReview,
        );
        let tasks = HashMap::from([
            ("t-root".to_string(), Arc::new(root)),
            ("t-mid".to_string(), Arc::new(mid)),
            ("t-leaf".to_string(), Arc::new(leaf)),
        ]);
        let active = HashSet::new();
        let queue = VecDeque::new();
        let ctx = CascadeCloseContext {
            parent_task_id: "t-root",
            parent_outcome: "succeeded",
            tasks: &tasks,
            active: &active,
            queue: &queue,
        };
        let plan = s5_cascade_close_children_plan()
            .run(
                &ctx,
                CascadeCloseRequest {
                    parent_outcome_succeeded: true,
                },
            )
            .expect("cascade plan");
        assert_eq!(plan.directives.len(), 2);
        assert_eq!(plan.directives[0].child_task_id, "t-leaf");
        assert_eq!(plan.directives[1].child_task_id, "t-mid");
        assert_eq!(plan.directives[0].outcome, "succeeded");
        assert_eq!(plan.directives[0].delivery_outcome, None);
    }

    #[test]
    fn cascade_close_plan_closes_detached_ready_for_review_and_skips_unrelated_running_peers() {
        let mut root = sample_task("t-explicit", None, "proj-a:explicit", TaskStatus::Succeeded);
        root.project_id = Some("proj-a".into());
        let mut detached_done = sample_task(
            "t-implicit-done",
            None,
            "proj-a:implicit",
            TaskStatus::ReadyForReview,
        );
        detached_done.project_id = Some("proj-a".into());
        detached_done.creator_id = Some("proj-a:explicit".into());
        let mut detached_sub = sample_task(
            "t-subworker-done",
            Some("t-implicit-done"),
            "proj-a:implicit",
            TaskStatus::ReadyForReview,
        );
        detached_sub.project_id = Some("proj-a".into());
        let mut unrelated_running = sample_task(
            "t-parallel-running",
            None,
            "proj-a:implicit",
            TaskStatus::Running,
        );
        unrelated_running.project_id = Some("proj-a".into());
        unrelated_running.creator_id = Some("proj-a:explicit".into());

        let tasks = HashMap::from([
            ("t-explicit".to_string(), Arc::new(root)),
            ("t-implicit-done".to_string(), Arc::new(detached_done)),
            ("t-subworker-done".to_string(), Arc::new(detached_sub)),
            ("t-parallel-running".to_string(), Arc::new(unrelated_running)),
        ]);
        let active = HashSet::from(["t-parallel-running".to_string()]);
        let queue = VecDeque::new();
        let ctx = CascadeCloseContext {
            parent_task_id: "t-explicit",
            parent_outcome: "succeeded",
            tasks: &tasks,
            active: &active,
            queue: &queue,
        };
        let plan = s5_cascade_close_children_plan()
            .run(
                &ctx,
                CascadeCloseRequest {
                    parent_outcome_succeeded: true,
                },
            )
            .expect("cascade plan");
        assert_eq!(plan.directives.len(), 2);
        assert_eq!(plan.directives[0].child_task_id, "t-subworker-done");
        assert_eq!(plan.directives[1].child_task_id, "t-implicit-done");

        let mut unreviewed_map = tasks.clone();
        if let Some(t) = unreviewed_map.get_mut("t-implicit-done") {
            Arc::make_mut(t).delivery_outcome = Some(DeliveryOutcome::ExecutedPendingReview);
        }
        let ctx_unreviewed = CascadeCloseContext {
            parent_task_id: "t-explicit",
            parent_outcome: "succeeded",
            tasks: &unreviewed_map,
            active: &active,
            queue: &queue,
        };
        let plan_unreviewed = s5_cascade_close_children_plan()
            .run(
                &ctx_unreviewed,
                CascadeCloseRequest {
                    parent_outcome_succeeded: true,
                },
            )
            .expect("cascade plan");
        assert!(
            plan_unreviewed.directives.is_empty(),
            "unreviewed detached ReadyForReview task and its subtree must not auto-close on parent success: {:?}",
            plan_unreviewed.directives
        );
    }

    #[test]
    fn ticket_delivery_acceptance_plan_allows_exempt_and_denies_unreviewed_coding() {
        let mut simple_tkt = TicketRecord {
            ticket_id: "tkt-simple".to_string(),
            parent_ticket_id: None,
            project_id: "proj-a".to_string(),
            kind: "simple".to_string(),
            title: "Quick check".to_string(),
            description: "check status".to_string(),
            status: TicketStatus::InProgress,
            assignee_agent_key: "proj-a:implicit".to_string(),
            from_agent_key: "proj-a:explicit".to_string(),
            from_project_id: None,
            from_task_id: None,
            linked_task_id: None,
            remote_origin: None,
            bug_ids: Vec::new(),
            review_receipts: Vec::new(),
            summary: None,
            resolution: None,
            remote_delivery_outcome: None,
            remote_report_idempotency_key: None,
            remote_report_summary: None,
            remote_delivery_proof: None,
            created_at: "2026-12-15T00:00:00Z".to_string(),
            updated_at: "2026-12-15T00:00:00Z".to_string(),
        };
        let empty_facts = BTreeMap::new();
        let ctx_simple = TicketAcceptancePlanContext {
            rec: &simple_tkt,
            remote_receipt_project_id: None,
            local_linked_snap: None,
            local_linked_has_live_kids: false,
            parent_confirmed_ticket_receipts: &[],
            preprobed_report_facts: &empty_facts,
            review_tier: ReviewTier::L1ConsolidatedRoot,
        };
        let verdict_simple = s5_ticket_delivery_acceptance_plan()
            .run(
                &ctx_simple,
                TicketAcceptancePlanRequest {
                    consumer: AcceptanceConsumer::TicketResolve,
                    explicit_outcome: None,
                },
            )
            .expect("simple ticket acceptance");
        assert!(matches!(
            verdict_simple,
            EngineeringDeliveryAcceptanceVerdict::Allow { .. }
        ));

        simple_tkt.ticket_id = "tkt-coding".to_string();
        simple_tkt.kind = "coding".to_string();
        let ctx_coding = TicketAcceptancePlanContext {
            rec: &simple_tkt,
            remote_receipt_project_id: None,
            local_linked_snap: None,
            local_linked_has_live_kids: false,
            parent_confirmed_ticket_receipts: &[],
            preprobed_report_facts: &empty_facts,
            review_tier: ReviewTier::L1ConsolidatedRoot,
        };
        let verdict_coding = s5_ticket_delivery_acceptance_plan()
            .run(
                &ctx_coding,
                TicketAcceptancePlanRequest {
                    consumer: AcceptanceConsumer::TicketResolve,
                    explicit_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                },
            )
            .expect("coding ticket acceptance");
        assert!(matches!(
            verdict_coding,
            EngineeringDeliveryAcceptanceVerdict::Deny { .. }
        ));
    }

    #[test]
    fn cold_policy_table_replacement_controls_root_hops_and_summary_truncation() {
        let t0 = sample_task("t0", None, "proj:explicit", TaskStatus::Running);
        let t1 = sample_task("t1", Some("t0"), "proj:implicit", TaskStatus::Running);
        let t2 = sample_task("t2", Some("t1"), "proj:implicit", TaskStatus::Running);
        let tasks = HashMap::from([
            ("t0".to_string(), Arc::new(t0)),
            ("t1".to_string(), Arc::new(t1)),
            ("t2".to_string(), Arc::new(t2)),
        ]);
        let custom = TerminalReviewPolicyTable {
            root_chain_max_hops: 1,
            dispatch_summary_max_chars: 5,
        };
        assert_eq!(resolve_root_task_id_pure(&tasks, "t2", &custom), "t1");
        assert_eq!(
            resolve_root_task_id_pure(&tasks, "t2", &DEFAULT_TERMINAL_REVIEW_POLICY_TABLE),
            "t0"
        );
        let ev = build_dispatch_log_event_pure(
            &custom,
            "2026-12-15T00:00:00Z".into(),
            "t1".into(),
            "t2",
            Some("t1"),
            None,
            "proj:implicit",
            None,
            Some(SubagentRole::Worker),
            Some(TaskKind::Coding),
            "ownership.return",
            "succeeded",
            None,
            Some("1234567890"),
        );
        assert_eq!(ev.summary.as_deref(), Some("12345"));
    }

    #[test]
    fn detached_cascade_outcome_table_covers_every_delivery_outcome_exhaustively() {
        for (outcome, expected) in [
            (None, true),
            (Some(DeliveryOutcome::VerifiedDelivered), true),
            (Some(DeliveryOutcome::InvestigatedOnly), true),
            (Some(DeliveryOutcome::PlanProposed), true),
            (Some(DeliveryOutcome::ExecutedPendingReview), false),
            (Some(DeliveryOutcome::Rejected), false),
            (Some(DeliveryOutcome::HandedOff), false),
        ] {
            assert_eq!(
                evaluate_detached_cascade_outcome(outcome),
                expected,
                "mismatch for {outcome:?}"
            );
        }
    }
}
