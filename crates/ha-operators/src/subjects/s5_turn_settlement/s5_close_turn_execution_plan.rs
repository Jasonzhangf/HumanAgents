// @chip:circuit-pure
//! S5 Close-Turn, Delegated Finish & Post-Commit Execution Planner
//! (`S5_CLOSE_TURN_EXECUTION_PLAN`):
//! pure, zero-IO `#[appsdk_chip_compiler::compile_chips(typed)]` `CompositeChip` circuits and
//! frozen cold policy tables extracted from `crates/ha-runtime/src/dispatch/task/close_turn.rs`.
//!
//! Compiled `Effect::Pure` circuits (all hot-port requests `<= 64` bytes):
//! 1. `S5DelegatedTurnFinishPlan`:
//!    `DetectExplicitDelegatedReviewerVerdict -> SynthesizeDelegatedCloseToolCalls`
//! 2. `S5TurnEndJournalMutationPlan`:
//!    `ResolveRollbackOrPreCheckpointUpdates -> BuildTurnEndCheckpointMutationSpec`
//! 3. `S5TurnEndPostCommitPlan`:
//!    `AdjudicatePostCommitEffectChoreography -> SynthesizeBoardCatchupAndReviewOkNotices`

use crate::checkpoint_op::CommitCheckpointInput;
use crate::fsm::{format_agent_error, AgentErrorCode};
use crate::stream_fold_op::parse_explicit_delegated_review_verdict;
use crate::subjects::s5_turn_settlement::AdmittedReviewReportWritePlan;
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    AdmittedCloseTurn, CloseTurnEffectKind, CompressedCheckpoint, FileChangeRecord, KernelError,
    ReviewReceipt, SubagentRole, TaskSnapshot, TaskStatus,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{cmp, logic, mux};
use serde_json::{json, Value};
use std::collections::BTreeMap;

// ---------------------------------------------------------------------------
// 1. Frozen Cold Policy Tables (replaceable in unit/blackbox tests)
// ---------------------------------------------------------------------------

/// Tunable cold policy strings & parameters for S5 close-turn / turn-end execution choreography.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloseTurnExecutionPolicyTable {
    pub default_rollback_reason_zh: &'static str,
    pub task_close_process_note_zh: &'static str,
    pub board_lost_wakeup_reason: &'static str,
    pub board_lost_wakeup_title_zh: &'static str,
}

// Policy defaults for CloseTurnExecutionPolicy (single constant struct; not a row table).
pub const DEFAULT_CLOSE_TURN_EXECUTION_POLICY_TABLE: CloseTurnExecutionPolicyTable =
    CloseTurnExecutionPolicyTable {
        default_rollback_reason_zh: "探索回退",
        task_close_process_note_zh: "完成本轮收口校验并执行 task.close 交付关闭",
        board_lost_wakeup_reason: "swarm_board_lost_wakeup",
        board_lost_wakeup_title_zh: "Swarm Board 补充唤醒",
    };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnEndPostCommitRoute {
    SkipRollback,
    CommitAdmittedClose,
    BoardLostWakeupStandby { waiting_children: bool },
    AuthorizedReturnHandoff,
    PassiveAckOnly,
}

#[derive(Debug, Clone, Copy)]
pub struct TurnEndEffectChoreographyRow {
    pub matches: fn(CloseTurnEffectKind, bool) -> bool,
    pub ensure_checkpoint_index: bool,
    pub route: TurnEndPostCommitRoute,
}

// @table:decisions object=TurnEndEffectChoreography module=s5_close_turn_execution_plan
pub const TURN_END_EFFECT_CHOREOGRAPHY_TABLE: &[TurnEndEffectChoreographyRow] = &[
    TurnEndEffectChoreographyRow {
        matches: |effect, _| effect == CloseTurnEffectKind::Rollback,
        ensure_checkpoint_index: false,
        route: TurnEndPostCommitRoute::SkipRollback,
    },
    TurnEndEffectChoreographyRow {
        matches: |effect, _| effect == CloseTurnEffectKind::Close,
        ensure_checkpoint_index: true,
        route: TurnEndPostCommitRoute::CommitAdmittedClose,
    },
    TurnEndEffectChoreographyRow {
        matches: |effect, check_board| {
            effect != CloseTurnEffectKind::Rollback
                && effect != CloseTurnEffectKind::Close
                && check_board
                && effect == CloseTurnEffectKind::Wait
        },
        ensure_checkpoint_index: true,
        route: TurnEndPostCommitRoute::BoardLostWakeupStandby {
            waiting_children: true,
        },
    },
    TurnEndEffectChoreographyRow {
        matches: |effect, check_board| {
            effect != CloseTurnEffectKind::Rollback
                && effect != CloseTurnEffectKind::Close
                && check_board
                && effect != CloseTurnEffectKind::Wait
        },
        ensure_checkpoint_index: true,
        route: TurnEndPostCommitRoute::BoardLostWakeupStandby {
            waiting_children: false,
        },
    },
    TurnEndEffectChoreographyRow {
        matches: |effect, check_board| !check_board && effect == CloseTurnEffectKind::Return,
        ensure_checkpoint_index: true,
        route: TurnEndPostCommitRoute::AuthorizedReturnHandoff,
    },
    TurnEndEffectChoreographyRow {
        matches: |effect, check_board| {
            effect != CloseTurnEffectKind::Rollback
                && effect != CloseTurnEffectKind::Close
                && !check_board
                && effect != CloseTurnEffectKind::Return
        },
        ensure_checkpoint_index: true,
        route: TurnEndPostCommitRoute::PassiveAckOnly,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnEndUserDeliveryMode {
    None,
    PlainStandbyNote,
    StructuredConclusionCard,
}

#[derive(Debug, Clone, Copy)]
pub struct TurnEndUserDeliveryRow {
    pub effect: Option<CloseTurnEffectKind>,
    pub can_emit_user_chat: Option<bool>,
    pub has_inflight_delegations: Option<bool>,
    pub mode: TurnEndUserDeliveryMode,
}

/// @table:decisions object=TurnEndUserDelivery module=s5_close_turn_execution_plan
pub const TURN_END_USER_DELIVERY_TABLE: &[TurnEndUserDeliveryRow] = &[
    TurnEndUserDeliveryRow {
        effect: Some(CloseTurnEffectKind::Wait),
        can_emit_user_chat: Some(true),
        has_inflight_delegations: None,
        mode: TurnEndUserDeliveryMode::PlainStandbyNote,
    },
    TurnEndUserDeliveryRow {
        effect: Some(CloseTurnEffectKind::Idle),
        can_emit_user_chat: Some(true),
        has_inflight_delegations: Some(true),
        mode: TurnEndUserDeliveryMode::PlainStandbyNote,
    },
    TurnEndUserDeliveryRow {
        effect: Some(CloseTurnEffectKind::Idle),
        can_emit_user_chat: Some(true),
        has_inflight_delegations: Some(false),
        mode: TurnEndUserDeliveryMode::StructuredConclusionCard,
    },
    TurnEndUserDeliveryRow {
        effect: Some(CloseTurnEffectKind::Close),
        can_emit_user_chat: Some(true),
        has_inflight_delegations: None,
        mode: TurnEndUserDeliveryMode::StructuredConclusionCard,
    },
    TurnEndUserDeliveryRow {
        effect: Some(CloseTurnEffectKind::Rollback),
        can_emit_user_chat: None,
        has_inflight_delegations: None,
        mode: TurnEndUserDeliveryMode::None,
    },
    TurnEndUserDeliveryRow {
        effect: Some(CloseTurnEffectKind::Return),
        can_emit_user_chat: None,
        has_inflight_delegations: None,
        mode: TurnEndUserDeliveryMode::None,
    },
    TurnEndUserDeliveryRow {
        effect: Some(CloseTurnEffectKind::Wait),
        can_emit_user_chat: Some(false),
        has_inflight_delegations: None,
        mode: TurnEndUserDeliveryMode::None,
    },
    TurnEndUserDeliveryRow {
        effect: Some(CloseTurnEffectKind::Idle),
        can_emit_user_chat: Some(false),
        has_inflight_delegations: None,
        mode: TurnEndUserDeliveryMode::None,
    },
    TurnEndUserDeliveryRow {
        effect: Some(CloseTurnEffectKind::Close),
        can_emit_user_chat: Some(false),
        has_inflight_delegations: None,
        mode: TurnEndUserDeliveryMode::None,
    },
];

pub fn evaluate_turn_end_user_delivery(
    effect: CloseTurnEffectKind,
    can_emit_user_chat: bool,
    has_inflight_delegations: bool,
) -> TurnEndUserDeliveryMode {
    appsdk_table_engine::find_rule(TURN_END_USER_DELIVERY_TABLE, |r| {
        r.effect.is_none_or(|e| e == effect)
            && r.can_emit_user_chat
                .is_none_or(|allowed| allowed == can_emit_user_chat)
            && r.has_inflight_delegations
                .is_none_or(|inflight| inflight == has_inflight_delegations)
    })
    .expect("unique table rule")
    .expect("TURN_END_USER_DELIVERY_TABLE is complete and disjoint")
    .mode
}

// ---------------------------------------------------------------------------
// 2. Pure Error Formatting, Journal & Wire Response Helpers
// ---------------------------------------------------------------------------

fn is_task_close_forbidden(err: &KernelError) -> bool {
    let KernelError::TaskCloseForbidden { .. } = err else {
        return false;
    };
    true
}

fn is_cas_conflict(err: &KernelError) -> bool {
    let KernelError::CasConflict { .. } = err else {
        return false;
    };
    true
}

fn is_unknown_task(err: &KernelError) -> bool {
    let KernelError::UnknownTask(_) = err else {
        return false;
    };
    true
}

pub fn format_close_turn_kernel_error_pure(err: KernelError) -> String {
    let raw = err.to_string();
    let forbidden = is_task_close_forbidden(&err);
    let operation_failed = logic::or(is_cas_conflict(&err), is_unknown_task(&err));
    mux::mux2_owned(
        forbidden,
        format_agent_error(AgentErrorCode::TaskCloseForbidden, &raw),
        mux::mux2_owned(
            operation_failed,
            format_agent_error(AgentErrorCode::OperationFailed, &raw),
            raw,
        ),
    )
}

pub fn format_close_turn_operation_error_pure(err: KernelError) -> String {
    format_agent_error(AgentErrorCode::OperationFailed, &err.to_string())
}

pub fn build_task_closed_broadcast_json_pure(task_id: &str, outcome: &str) -> Value {
    json!({
        "taskId": task_id,
        "closed": true,
        "outcome": outcome,
    })
}

pub fn build_review_report_written_event_and_ack_pure(
    abs_path: &str,
    plan: &AdmittedReviewReportWritePlan,
) -> (BTreeMap<String, Value>, Value) {
    let mut ev_data = BTreeMap::new();
    ev_data.insert("reportPath".into(), Value::String(abs_path.to_owned()));
    ev_data.insert(
        "reviewedTaskId".into(),
        Value::String(plan.reviewed_task_id.clone()),
    );
    ev_data.insert(
        "reviewedDeliveryVersion".into(),
        Value::from(plan.reviewed_delivery_version),
    );
    plan.review_ticket_id
        .as_ref()
        .map(|rtkt| {
            ev_data.insert("reviewTicketId".into(), Value::String(rtkt.clone()));
        })
        .unwrap_or(());
    let ack = json!({
        "ok": true,
        "reportPath": abs_path,
        "reviewTicketId": plan.review_ticket_id,
        "bytes": plan.full_markdown.len(),
    });
    (ev_data, ack)
}

pub fn build_idempotent_review_return_ack_json_pure(
    outcome: &str,
    review_breaker_escalated: bool,
    target: &str,
) -> Value {
    json!({
        "committed": true,
        "outcome": outcome,
        "idleYielded": false,
        "reviewCircuitBreakerEscalated": review_breaker_escalated,
        "standbyWaitingChildren": false,
        "returnedToCreator": target,
    })
}

pub fn build_turn_end_ack_json_pure(
    admitted: &AdmittedCloseTurn,
    actual_returned_to: Option<&str>,
    submitted_delivery: Option<&TaskSnapshot>,
    peer_handoff_receipt: Option<Value>,
) -> Value {
    let effect = admitted.effect;
    let delivery_event_id = submitted_delivery
        .and_then(|s| s.checkpoint.as_ref())
        .map(|c| c.checkpoint_id.as_str());
    let delivery_version = submitted_delivery.map(|s| s.delivery_version);
    json!({
        "committed": true,
        "outcome": admitted.outcome,
        "idleYielded": effect == CloseTurnEffectKind::Idle,
        "reviewCircuitBreakerEscalated": admitted.review_breaker_escalated,
        "standbyWaitingChildren": effect == CloseTurnEffectKind::Wait,
        "returnedToCreator": actual_returned_to,
        "deliveryEventId": delivery_event_id,
        "deliveryVersion": delivery_version,
        "peerHandoff": peer_handoff_receipt,
    })
}

/// Validates the JSON response returned by `review.write_report` and enriches `turn.end` arguments
/// with `"outcome": "succeeded"`, `"verdict"`, and `"reportPath"`.
pub fn finalize_delegated_reviewer_turn_end_args_pure(
    turn_end_args: &mut BTreeMap<String, Value>,
    verdict: &str,
    report_out_raw: &str,
) -> Result<(), String> {
    let report_json: Value = serde_json::from_str(report_out_raw)
        .map_err(|e| format!("解析审查报告写入结果失败：{e}"))?;
    let report_path = report_json
        .get("reportPath")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "review.write_report 未返回有效 reportPath".to_string())?;
    turn_end_args.insert("outcome".into(), json!("succeeded"));
    turn_end_args.insert("verdict".into(), json!(verdict));
    turn_end_args.insert("reportPath".into(), json!(report_path));
    Ok(())
}

/// Computes the Swarm Board lost-wakeup catch-up wake specification when unseen board posts exist.
pub fn build_board_lost_wakeup_catchup_spec_pure(
    policy: &'static CloseTurnExecutionPolicyTable,
    task_id: &str,
    since_seq: u64,
    unseen_seqs: &[u64],
) -> Option<(u64, &'static str, &'static str, String)> {
    logic::not(unseen_seqs.is_empty()).then(|| {
        let max_seq = unseen_seqs.iter().copied().max().unwrap_or(since_seq);
        let correlation_id = format!("swarm-board-catchup:{task_id}:{max_seq}");
        (
            max_seq,
            policy.board_lost_wakeup_reason,
            policy.board_lost_wakeup_title_zh,
            correlation_id,
        )
    })
}

// ---------------------------------------------------------------------------
// 3. Chip #1: S5DelegatedTurnFinishPlan
// ---------------------------------------------------------------------------

/// Compact hot-port request (`<= 64` bytes) for `S5DelegatedTurnFinishPlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DelegatedTurnFinishRequest {
    pub subagent_role: Option<SubagentRole>,
}

pub struct DelegatedTurnFinishContext<'a> {
    pub task_title: &'a str,
    pub summary: &'a str,
    pub result: &'a str,
    pub process: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedDelegatedReviewerVerdictPort {
    pub parsed_reviewer: Option<(&'static str, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelegatedReviewerReportStep {
    pub verdict: &'static str,
    pub write_report_args: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedDelegatedTurnFinishPlan {
    pub base_turn_end_args: BTreeMap<String, Value>,
    pub reviewer_report_step: Option<DelegatedReviewerReportStep>,
}

fn detect_explicit_delegated_reviewer_verdict(
    ctx: &DelegatedTurnFinishContext<'_>,
    req: DelegatedTurnFinishRequest,
) -> Result<DetectedDelegatedReviewerVerdictPort, String> {
    let parsed_reviewer = mux::mux2_lazy(
        cmp::eq(req.subagent_role, Some(SubagentRole::Reviewer)),
        ctx,
        |ctx| parse_explicit_delegated_review_verdict(ctx.result),
        |_| None,
    );
    Ok(DetectedDelegatedReviewerVerdictPort { parsed_reviewer })
}

fn synthesize_delegated_close_tool_calls(
    ctx: &DelegatedTurnFinishContext<'_>,
    detected: DetectedDelegatedReviewerVerdictPort,
) -> Result<AdmittedDelegatedTurnFinishPlan, String> {
    let base_turn_end_args = BTreeMap::from([
        ("summary".into(), json!(ctx.summary)),
        ("purpose".into(), json!(ctx.task_title)),
        ("process".into(), json!(ctx.process)),
        ("result".into(), json!(ctx.result)),
    ]);
    let reviewer_report_step =
        detected
            .parsed_reviewer
            .map(|(verdict, report_body)| DelegatedReviewerReportStep {
                verdict,
                write_report_args: BTreeMap::from([
                    ("content".into(), json!(report_body)),
                    ("title".into(), json!(ctx.task_title)),
                ]),
            });
    Ok(AdmittedDelegatedTurnFinishPlan {
        base_turn_end_args,
        reviewer_report_step,
    })
}

/// Compile-time validated pure circuit #1: synthesizes `finish_delegated_turn` tool call plans,
/// promoting explicit `HA_REVIEW_VERDICT:` Reviewer responses into a two-step
/// `review.write_report -> turn.end` execution contract.
#[compile_chips(typed)]
pub fn s5_delegated_turn_finish_plan<'a>(
) -> impl CompositeChip<DelegatedTurnFinishContext<'a>, DelegatedTurnFinishRequest, AdmittedDelegatedTurnFinishPlan, > {
    StaticChain::bind_chips(
        "S5DelegatedTurnFinishPlan",
        "delegated_finish_req",
        "admitted_delegated_finish_plan",
        [
            Chip::new(
                "DetectExplicitDelegatedReviewerVerdict",
                "delegated_finish_req",
                "detected_verdict",
                Effect::Pure,
                detect_explicit_delegated_reviewer_verdict,
            ),
            Chip::new(
                "SynthesizeDelegatedCloseToolCalls",
                "detected_verdict",
                "admitted_delegated_finish_plan",
                Effect::Pure,
                synthesize_delegated_close_tool_calls,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 4. Chip #2: S5TurnEndJournalMutationPlan
// ---------------------------------------------------------------------------

/// Compact hot-port request (`<= 64` bytes) for `S5TurnEndJournalMutationPlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnEndJournalMutationRequest {
    pub effect: CloseTurnEffectKind,
    pub turn_count: u64,
}

pub struct TurnEndJournalMutationContext<'a> {
    pub policy: &'a CloseTurnExecutionPolicyTable,
    pub admitted: &'a AdmittedCloseTurn,
    pub authorized_checkpoint_id: Option<&'a str>,
    pub rollback_short_id: &'a str,
    pub raw_rollback_reason: Option<&'a str>,
    pub raw_rollback_to_cid: Option<&'a str>,
    pub raw_purpose: Option<&'a str>,
    pub raw_process: Option<&'a str>,
    pub raw_result: Option<&'a str>,
    pub turn_file_changes: &'a [FileChangeRecord],
}

#[derive(Debug, Clone)]
pub struct PreCheckpointUpdatesPort {
    pub is_rollback: bool,
    pub rollback_event: Option<BTreeMap<String, Value>>,
    pub turn_count: u64,
    pub pre_updates: Vec<(&'static str, BTreeMap<String, Value>)>,
}

#[derive(Debug, Clone)]
pub enum AdmittedTurnEndJournalMutationPlan {
    Rollback {
        rollback_event: BTreeMap<String, Value>,
    },
    CommitCheckpoint {
        pre_updates: Vec<(&'static str, BTreeMap<String, Value>)>,
        checkpoint_input: CommitCheckpointInput,
        turn_end_task_status: Option<TaskStatus>,
        retain_from_queue: bool,
        update_in_memory_task: bool,
    },
}

fn build_rollback_event(ctx: &TurnEndJournalMutationContext<'_>) -> BTreeMap<String, Value> {
    let mut rb = BTreeMap::from([
        (
            "checkpointId".into(),
            json!(format!("rb-{}", ctx.rollback_short_id)),
        ),
        (
            "reason".into(),
            json!(ctx
                .raw_rollback_reason
                .unwrap_or(ctx.policy.default_rollback_reason_zh)),
        ),
        ("summary".into(), json!(ctx.admitted.summary)),
    ]);
    ctx.raw_rollback_to_cid
        .or(ctx.authorized_checkpoint_id)
        .map(|parent_cid| {
            rb.insert("parentCheckpointId".into(), json!(parent_cid));
        })
        .unwrap_or(());
    ctx.raw_purpose
        .map(|p| {
            rb.insert("purpose".into(), json!(p));
        })
        .unwrap_or(());
    rb
}

fn build_pre_checkpoint_updates(ctx: &TurnEndJournalMutationContext<'_>) -> Vec<(&'static str, BTreeMap<String, Value>)> {
    let mut pre_updates = Vec::new();
    ctx.admitted
        .parsed_delivery_outcome
        .map(|parsed| {
            let mut upd = BTreeMap::new();
            upd.insert(
                "deliveryOutcome".into(),
                Value::String(parsed.as_str().to_string()),
            );
            pre_updates.push(("deliveryOutcome", upd));
        })
        .unwrap_or(());
    logic::or(
        ctx.admitted.wait_since_board_seq.is_some(),
        ctx.admitted.wake_on_board.is_some(),
    )
    .then(|| {
        let mut upd = BTreeMap::new();
        ctx.admitted
            .wait_since_board_seq
            .map(|seq| {
                upd.insert("lastBoardSeq".into(), Value::from(seq));
            })
            .unwrap_or(());
        ctx.admitted
            .wake_on_board
            .as_ref()
            .map(|mode| {
                upd.insert("wakeOnBoard".into(), Value::String(mode.clone()));
            })
            .unwrap_or(());
        pre_updates.push(("Swarm Board 游标", upd));
    })
    .unwrap_or(());
    pre_updates
}

fn resolve_rollback_or_pre_checkpoint_updates(
    ctx: &TurnEndJournalMutationContext<'_>,
    req: TurnEndJournalMutationRequest,
) -> Result<PreCheckpointUpdatesPort, String> {
    Ok(mux::mux2_owned(
        cmp::eq(req.effect, CloseTurnEffectKind::Rollback),
        PreCheckpointUpdatesPort {
            is_rollback: true,
            rollback_event: Some(build_rollback_event(ctx)),
            turn_count: req.turn_count,
            pre_updates: Vec::new(),
        },
        PreCheckpointUpdatesPort {
            is_rollback: false,
            rollback_event: None,
            turn_count: req.turn_count,
            pre_updates: build_pre_checkpoint_updates(ctx),
        },
    ))
}

fn build_turn_end_checkpoint_mutation_spec(
    ctx: &TurnEndJournalMutationContext<'_>,
    port: PreCheckpointUpdatesPort,
) -> Result<AdmittedTurnEndJournalMutationPlan, String> {
    mux::mux2_lazy(
        port.is_rollback,
        port,
        |port| {
            Ok(AdmittedTurnEndJournalMutationPlan::Rollback {
                rollback_event: port.rollback_event.unwrap_or_default(),
            })
        },
        |port| {
            let checkpoint_input = CommitCheckpointInput {
                outcome: ctx.admitted.outcome.clone(),
                summary: ctx.admitted.summary.clone(),
                turn_count: port.turn_count,
                compressed: Some(CompressedCheckpoint {
                    summary: ctx.admitted.summary.clone(),
                    purpose: ctx.raw_purpose.map(String::from),
                    process: ctx.raw_process.map(String::from),
                    result: ctx.raw_result.map(String::from),
                    key_facts: Vec::new(),
                    artifacts: Vec::new(),
                    file_changes: ctx.turn_file_changes.to_vec(),
                }),
                recovery_state: None,
            };
            Ok(AdmittedTurnEndJournalMutationPlan::CommitCheckpoint {
                pre_updates: port.pre_updates,
                checkpoint_input,
                turn_end_task_status: ctx.admitted.turn_end_task_status,
                retain_from_queue: ctx.admitted.retain_from_queue,
                update_in_memory_task: ctx.admitted.update_in_memory_task,
            })
        },
    )
}

/// Compile-time validated pure circuit #2: constructs the atomic task-journal mutation plan
/// (`checkpoint.rollback` vs pre-checkpoint `task.updated` entries + `CommitCheckpointInput`)
/// inside `op_turn_end`.
#[compile_chips(typed)]
pub fn s5_turn_end_journal_mutation_plan<'a>(
) -> impl CompositeChip<TurnEndJournalMutationContext<'a>, TurnEndJournalMutationRequest, AdmittedTurnEndJournalMutationPlan, > {
    StaticChain::bind_chips(
        "S5TurnEndJournalMutationPlan",
        "journal_mutation_req",
        "admitted_journal_mutation_plan",
        [
            Chip::new(
                "ResolveRollbackOrPreCheckpointUpdates",
                "journal_mutation_req",
                "pre_checkpoint_updates",
                Effect::Pure,
                resolve_rollback_or_pre_checkpoint_updates,
            ),
            Chip::new(
                "BuildTurnEndCheckpointMutationSpec",
                "pre_checkpoint_updates",
                "admitted_journal_mutation_plan",
                Effect::Pure,
                build_turn_end_checkpoint_mutation_spec,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 5. Chip #3: S5TurnEndPostCommitPlan
// ---------------------------------------------------------------------------

/// Compact hot-port request (`<= 64` bytes) for `S5TurnEndPostCommitPlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnEndPostCommitRequest {
    pub effect: CloseTurnEffectKind,
    pub check_board_lost_wakeup: bool,
    pub post_review_ok_board_message: bool,
    pub emit_user_chat: bool,
    pub has_inflight_delegations: bool,
}

pub struct TurnEndPostCommitContext<'a> {
    pub task_id: &'a str,
    pub snap_project_id: Option<&'a str>,
    pub committed: &'a TaskSnapshot,
    pub admitted: &'a AdmittedCloseTurn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PostCommitChoreographyPort {
    pub req: TurnEndPostCommitRequest,
    pub ensure_checkpoint_index: bool,
    pub route: TurnEndPostCommitRoute,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedTurnEndPostCommitPlan {
    pub ensure_checkpoint_index: bool,
    pub route: TurnEndPostCommitRoute,
    pub wait_or_idle_broadcast: Option<Value>,
    pub board_catchup_since_seq: Option<u64>,
    pub review_ok_board_message: Option<String>,
    pub auto_rename_project: Option<(String, String)>,
    pub emit_user_chat: bool,
    pub user_delivery_mode: TurnEndUserDeliveryMode,
    pub conclusion_body: Option<String>,
}

fn adjudicate_post_commit_effect_choreography(
    _ctx: &TurnEndPostCommitContext<'_>,
    req: TurnEndPostCommitRequest,
) -> Result<PostCommitChoreographyPort, String> {
    let row = appsdk_table_engine::find_rule(TURN_END_EFFECT_CHOREOGRAPHY_TABLE, |r| {
        (r.matches)(req.effect, req.check_board_lost_wakeup)
    }).expect("unique table rule")
    .ok_or_else(|| {
        format!(
            "missing TURN_END_EFFECT_CHOREOGRAPHY_TABLE rule for {:?}",
            req.effect
        )
    })?;
    Ok(PostCommitChoreographyPort {
        req,
        ensure_checkpoint_index: row.ensure_checkpoint_index,
        route: row.route,
    })
}

fn standby_waiting_children(route: TurnEndPostCommitRoute) -> Option<bool> {
    let TurnEndPostCommitRoute::BoardLostWakeupStandby { waiting_children } = route else {
        return None;
    };
    Some(waiting_children)
}

fn is_authorized_return_route(route: TurnEndPostCommitRoute) -> bool {
    let TurnEndPostCommitRoute::AuthorizedReturnHandoff = route else {
        return false;
    };
    true
}

fn resolve_conclusion_body(ctx: &TurnEndPostCommitContext<'_>) -> String {
    let explicit_summary = ctx.admitted.user_summary.trim();
    let explicit_ready = logic::and(
        ctx.admitted.explicit_user_summary_provided,
        logic::not(explicit_summary.is_empty()),
    );
    let fallback = ctx
        .committed
        .checkpoint
        .as_ref()
        .and_then(|c| c.compressed.as_ref())
        .and_then(|cc| cc.result.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let us = ctx.admitted.user_summary.trim();
            mux::mux2(
                logic::not(us.is_empty()),
                us,
                ctx.admitted.summary.as_str(),
            )
        });
    mux::mux2_owned(
        explicit_ready,
        explicit_summary.to_string(),
        fallback.to_string(),
    )
}

fn synthesize_board_catchup_and_review_ok_notices(
    ctx: &TurnEndPostCommitContext<'_>,
    port: PostCommitChoreographyPort,
) -> Result<AdmittedTurnEndPostCommitPlan, String> {
    let (wait_or_idle_broadcast, board_catchup_since_seq) =
        standby_waiting_children(port.route).map_or((None, None), |waiting_children| {
            let payload = mux::mux2_owned(
                waiting_children,
                json!({ "taskId": ctx.task_id, "standbyWaitingChildren": true }),
                json!({ "taskId": ctx.task_id, "idleYielded": true }),
            );
            let since_seq = ctx
                .admitted
                .wait_since_board_seq
                .or(ctx.committed.last_board_seq);
            (Some(payload), since_seq)
        });

    let review_ok_ready = logic::and(
        is_authorized_return_route(port.route),
        port.req.post_review_ok_board_message,
    );
    let review_ok_board_message = review_ok_ready.then(|| {
        format!(
            "[review ok] Reviewer `{}`（{}）验收通过（reviewedVersion={:?}）：{}",
            ctx.committed.task_id,
            ctx.committed.title,
            ctx.admitted.reviewed_delivery_version,
            ctx.admitted.user_summary
        )
    });

    let auto_rename_project = ctx
        .snap_project_id
        .zip(ctx.admitted.auto_project_name.as_deref())
        .map(|(pid, name)| (pid.to_string(), name.to_string()));

    let user_delivery_mode = evaluate_turn_end_user_delivery(
        port.req.effect,
        port.req.emit_user_chat,
        port.req.has_inflight_delegations,
    );
    let conclusion_body = cmp::eq(
        user_delivery_mode,
        TurnEndUserDeliveryMode::StructuredConclusionCard,
    )
    .then(|| resolve_conclusion_body(ctx));

    Ok(AdmittedTurnEndPostCommitPlan {
        ensure_checkpoint_index: port.ensure_checkpoint_index,
        route: port.route,
        wait_or_idle_broadcast,
        board_catchup_since_seq,
        review_ok_board_message,
        auto_rename_project,
        emit_user_chat: port.req.emit_user_chat,
        user_delivery_mode,
        conclusion_body,
    })
}

// ---------------------------------------------------------------------------
// 6. Chip #4: S5DelegatedOutcomeNoticePlan
//    AdjudicateDelegatedOutcomeNoticeKind -> FormatDelegatedOutcomeNotice
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelegatedOutcomeNoticeKind {
    ReviewerReceiptJson,
    ReviewerPlainNotice,
    InternalLeaderChildReturn,
    UserFacingChildCloseout,
    UserFacingDetachedCloseout,
}

#[derive(Debug, Clone, Copy)]
pub struct DelegatedOutcomeNoticeRule {
    pub is_reviewer: Option<bool>,
    pub has_current_receipt: Option<bool>,
    pub recipient_is_user_facing: Option<bool>,
    pub has_parent_task_id: Option<bool>,
    pub kind: DelegatedOutcomeNoticeKind,
}

/// @table:decisions module=s5_close_turn_execution_plan object=DelegatedOutcomeNotice
pub const DELEGATED_OUTCOME_NOTICE_TABLE: &[DelegatedOutcomeNoticeRule] = &[
    DelegatedOutcomeNoticeRule {
        is_reviewer: Some(true),
        has_current_receipt: Some(true),
        recipient_is_user_facing: None,
        has_parent_task_id: None,
        kind: DelegatedOutcomeNoticeKind::ReviewerReceiptJson,
    },
    DelegatedOutcomeNoticeRule {
        is_reviewer: Some(true),
        has_current_receipt: Some(false),
        recipient_is_user_facing: None,
        has_parent_task_id: None,
        kind: DelegatedOutcomeNoticeKind::ReviewerPlainNotice,
    },
    DelegatedOutcomeNoticeRule {
        is_reviewer: Some(false),
        has_current_receipt: None,
        recipient_is_user_facing: Some(false),
        has_parent_task_id: None,
        kind: DelegatedOutcomeNoticeKind::InternalLeaderChildReturn,
    },
    DelegatedOutcomeNoticeRule {
        is_reviewer: Some(false),
        has_current_receipt: None,
        recipient_is_user_facing: Some(true),
        has_parent_task_id: Some(true),
        kind: DelegatedOutcomeNoticeKind::UserFacingChildCloseout,
    },
    DelegatedOutcomeNoticeRule {
        is_reviewer: Some(false),
        has_current_receipt: None,
        recipient_is_user_facing: Some(true),
        has_parent_task_id: Some(false),
        kind: DelegatedOutcomeNoticeKind::UserFacingDetachedCloseout,
    },
];

/// Compact hot-port request (`4B <= 64B`) for `S5DelegatedOutcomeNoticePlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DelegatedOutcomeNoticeRequest {
    pub is_reviewer: bool,
    pub has_current_receipt: bool,
    pub recipient_is_user_facing: bool,
    pub has_parent_task_id: bool,
}

pub struct DelegatedOutcomeNoticeContext<'a> {
    pub task_id: &'a str,
    pub task_title: &'a str,
    pub holder: &'a str,
    pub status_label: &'a str,
    pub detail: &'a str,
    pub current_delivery_version: Option<u64>,
    pub receipt: Option<&'a ReviewReceipt>,
    pub changed_files: &'a [String],
    pub latest_verification: Option<&'a str>,
    pub review_tier_label: Option<&'a str>,
}

pub fn evaluate_delegated_outcome_notice_kind(
    req: DelegatedOutcomeNoticeRequest,
) -> DelegatedOutcomeNoticeKind {
    appsdk_table_engine::find_rule(DELEGATED_OUTCOME_NOTICE_TABLE, |r| {
        r.is_reviewer.is_none_or(|b| b == req.is_reviewer)
            && r.has_current_receipt
                .is_none_or(|b| b == req.has_current_receipt)
            && r.recipient_is_user_facing
                .is_none_or(|b| b == req.recipient_is_user_facing)
            && r.has_parent_task_id
                .is_none_or(|b| b == req.has_parent_task_id)
    })
    .expect("unique table rule")
    .expect("DELEGATED_OUTCOME_NOTICE_TABLE is complete and disjoint")
    .kind
}

fn adjudicate_delegated_outcome_notice_kind(
    _ctx: &DelegatedOutcomeNoticeContext<'_>,
    req: DelegatedOutcomeNoticeRequest,
) -> Result<DelegatedOutcomeNoticeKind, String> {
    Ok(evaluate_delegated_outcome_notice_kind(req))
}

fn format_inline_child_telemetry(ctx: &DelegatedOutcomeNoticeContext<'_>) -> String {
    let mut sections = Vec::new();
    logic::not(ctx.changed_files.is_empty())
        .then(|| {
            let shown: Vec<&str> = ctx
                .changed_files
                .iter()
                .take(15)
                .map(String::as_str)
                .collect();
            let extra = ctx.changed_files.len().saturating_sub(shown.len());
            let suffix = mux::mux2_owned(
                extra > 0,
                format!("（另有 {} 个文件未展开）", extra),
                String::new(),
            );
            sections.push(format!(
                "变更文件（共 {} 个）：{}{}",
                ctx.changed_files.len(),
                shown.join(", "),
                suffix
            ));
        })
        .unwrap_or(());
    ctx.latest_verification
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|ver| {
            sections.push(format!("最近验证回执：{}", ver));
        })
        .unwrap_or(());
    ctx.review_tier_label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|tier| {
            sections.push(format!("建议审查分级：{}", tier));
        })
        .unwrap_or(());
    mux::mux2_owned(
        sections.is_empty(),
        String::new(),
        format!("\n{}", sections.join("\n")),
    )
}

fn delegated_reply_format_rule(ctx: &DelegatedOutcomeNoticeContext<'_>) -> &'static str {
    let is_concise_l0 = logic::or(
        ctx.review_tier_label
            .is_some_and(|t| t.starts_with("L0")),
        logic::and(ctx.changed_files.len() <= 3, ctx.receipt.is_none()),
    );
    mux::mux2(
        is_concise_l0,
        "`userReply` 直接用精炼结论（建议 <= 5 行，写清结论/改动文件与验证结果，免写四段式长文模板），严禁只回「已在上一条回复交付」等空话。",
        "`userReply` 将与终结 checkpoint 同步生成唯一一张结构化 Summary 卡片，必须直接呈现最终结论/核心产物或报告路径、验证证据与待定决策，按【结论摘要】【执行来龙去脉】【核心结果与证据】【遗留问题与下一步】写全，严禁只回「已在上一条回复交付」等空话。",
    )
}

fn format_delegated_outcome_notice(
    ctx: &DelegatedOutcomeNoticeContext<'_>,
    kind: DelegatedOutcomeNoticeKind,
) -> Result<String, String> {
    let inline_meta = format_inline_child_telemetry(ctx);
    let text = mux::mux2_lazy(
        cmp::eq(kind, DelegatedOutcomeNoticeKind::ReviewerReceiptJson),
        (),
        |_| {
            json!({
                "kind": "review_handoff",
                "reviewerTaskId": ctx.task_id,
                "currentDeliveryVersion": ctx.current_delivery_version,
                "reviewedDeliveryVersion": ctx.receipt.and_then(|r| r.reviewed_delivery_version),
                "receipt": ctx.receipt,
            })
            .to_string()
        },
        |_| {
            mux::mux2_lazy(
                cmp::eq(kind, DelegatedOutcomeNoticeKind::ReviewerPlainNotice),
                (),
                |_| {
                    format!(
                        "[派发任务结果通知]\nReviewer 子任务「{}」（{}，执行方 {}）已进入「{}」状态。\n结果/原因：{}",
                        ctx.task_title, ctx.task_id, ctx.holder, ctx.status_label, ctx.detail
                    )
                },
                |_| {
                    mux::mux2_lazy(
                        cmp::eq(kind, DelegatedOutcomeNoticeKind::InternalLeaderChildReturn),
                        (),
                        |_| {
                            format!(
                                "[子任务结果回报]\n子任务「{}」（{}，执行方 {}）已进入「{}」状态。\n交付结果：\n{}{}\n\n以上摘要、变更文件与验证回执已由内核内联，请直接决策下一步（常规非高风险改动 L0 验证后直接收口，仅 L2 高风险改动或用户明确要求审查时才派 1 次独立 Reviewer），无需重复调用 swarm.list / swarm.read / comm.inbox。",
                                ctx.task_title, ctx.task_id, ctx.holder, ctx.status_label, ctx.detail, inline_meta
                            )
                        },
                        |_| {
                            mux::mux2_lazy(
                                cmp::eq(kind, DelegatedOutcomeNoticeKind::UserFacingChildCloseout),
                                (),
                                |_| {
                                    let reply_format_rule = delegated_reply_format_rule(ctx);
                                    format!(
                                        "[派发任务结果通知 · 必须向用户交代]\n子任务「{}」（{}，执行方 {}）已进入「{}」状态。\n执行方完整交付结果：\n{}{}\n\n请立即核对以上结果并推进父任务收口：\n1. 若已可向用户交付，请直接调用当前主会话的 `task.close(taskId=\"\", outcome=\"succeeded\", summary=\"一句简短总结\", userReply=\"...\")` 一次性关闭主会话（框架会自动级联关闭已交付下级任务；严禁把 `userReply` 传给子任务 ID）；\n2. {}\n3. 若子任务失败/受阻/停止，请决定重试改派或向用户清晰说明原因与下一步。",
                                        ctx.task_title, ctx.task_id, ctx.holder, ctx.status_label, ctx.detail, inline_meta, reply_format_rule
                                    )
                                },
                                |_| {
                                    let reply_format_rule = delegated_reply_format_rule(ctx);
                                    format!(
                                        "[派发任务结果通知 · 必须向用户交代]\n你派发的并行任务「{}」（{}，执行方 {}）已进入「{}」状态。\n执行方完整交付结果：\n{}{}\n\n请向用户汇报结论并按需收口：\n1. 若已可向用户交付，请直接调用当前主会话的 `task.close(taskId=\"\", outcome=\"succeeded\", summary=\"一句简短总结\", userReply=\"...\")` 一次性完成本轮交付（框架会自动级联收口已交付的派生任务；严禁把 `userReply` 传给子任务 ID）；\n2. {}\n3. 若任务失败/受阻/停止，请决定重试改派或向用户清晰说明原因与下一步。",
                                        ctx.task_title, ctx.task_id, ctx.holder, ctx.status_label, ctx.detail, inline_meta, reply_format_rule
                                    )
                                },
                            )
                        },
                    )
                },
            )
        },
    );
    Ok(text)
}

/// Compile-time validated pure circuit #4: selects role-aware parent wakeup notice template
/// via `DELEGATED_OUTCOME_NOTICE_TABLE` and formats the deliverable/instructions.
#[compile_chips(typed)]
pub fn s5_delegated_outcome_notice_plan<'a>(
) -> impl CompositeChip<DelegatedOutcomeNoticeContext<'a>, DelegatedOutcomeNoticeRequest, String> {
    StaticChain::bind_chips(
        "S5DelegatedOutcomeNoticePlan",
        "delegated_outcome_notice_req",
        "formatted_delegated_outcome_notice",
        [
            Chip::new(
                "AdjudicateDelegatedOutcomeNoticeKind",
                "delegated_outcome_notice_req",
                "delegated_outcome_notice_kind",
                Effect::Pure,
                adjudicate_delegated_outcome_notice_kind,
            ),
            Chip::new(
                "FormatDelegatedOutcomeNotice",
                "delegated_outcome_notice_kind",
                "formatted_delegated_outcome_notice",
                Effect::Pure,
                format_delegated_outcome_notice,
            ),
        ],
    )
}

/// Compile-time validated pure circuit #3: adjudicates post-commit turn-end choreography
/// (hierarchical checkpoint indexing, close vs board lost-wakeup standby vs authorized return,
/// `[review ok]` Swarm Board digest, project auto-rename, and chat emission).
#[compile_chips(typed)]
pub fn s5_turn_end_post_commit_plan<'a>(
) -> impl CompositeChip<TurnEndPostCommitContext<'a>, TurnEndPostCommitRequest, AdmittedTurnEndPostCommitPlan, > {
    StaticChain::bind_chips(
        "S5TurnEndPostCommitPlan",
        "post_commit_req",
        "admitted_post_commit_plan",
        [
            Chip::new(
                "AdjudicatePostCommitEffectChoreography",
                "post_commit_req",
                "post_commit_choreography",
                Effect::Pure,
                adjudicate_post_commit_effect_choreography,
            ),
            Chip::new(
                "SynthesizeBoardCatchupAndReviewOkNotices",
                "post_commit_choreography",
                "admitted_post_commit_plan",
                Effect::Pure,
                synthesize_board_catchup_and_review_ok_notices,
            ),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::size_of;
    use ha_types::{
        CloseTurnHybridHandoffAction, CloseTurnMode, DeliveryOutcome, TaskExecutionRef,
    };

    fn sample_task(id: &str) -> TaskSnapshot {
        serde_json::from_value(json!({
            "taskId": id,
            "title": "Sample Task",
            "directive": "do work",
            "ownerEpoch": 1,
            "status": "running",
            "lastBoardSeq": 12,
            "createdAt": "2026-12-16T00:00:00Z",
            "updatedAt": "2026-12-16T00:00:00Z",
        }))
        .expect("sample TaskSnapshot")
    }

    fn sample_admitted(effect: CloseTurnEffectKind) -> AdmittedCloseTurn {
        AdmittedCloseTurn {
            mode: CloseTurnMode::TurnEnd,
            task: TaskExecutionRef::new("t-1", None).unwrap(),
            closing_self: true,
            effect,
            outcome: "succeeded".into(),
            ui_conclusion_outcome: "succeeded".into(),
            summary: "阶段小结".into(),
            user_summary: "用户可见交付摘要".into(),
            explicit_user_summary_provided: true,
            effective_user_delivery: "用户可见交付摘要".into(),
            stop_reason: None,
            next_step: None,
            parsed_delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
            effective_delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
            close_roles: Vec::new(),
            turn_end_task_status: Some(TaskStatus::Succeeded),
            review_breaker_escalated: false,
            explicit_verdict: Some("ok".into()),
            verified_review_report_path: None,
            reviewed_delivery_version: Some(3),
            verified_review_receipt_id: None,
            wait_since_board_seq: Some(20),
            wake_on_board: Some("mention_or_all".into()),
            hybrid_handoff: CloseTurnHybridHandoffAction::NotApplicable,
            auto_project_name: Some("Auto Project".into()),
            emit_user_chat: true,
            update_in_memory_task: true,
            retain_from_queue: true,
            check_board_lost_wakeup: matches!(
                effect,
                CloseTurnEffectKind::Wait | CloseTurnEffectKind::Idle
            ),
            post_review_ok_board_message: effect == CloseTurnEffectKind::Return,
        }
    }

    #[test]
    fn hot_port_requests_stay_within_64_bytes() {
        assert!(size_of::<DelegatedTurnFinishRequest>() <= 64);
        assert!(size_of::<TurnEndJournalMutationRequest>() <= 64);
        assert!(size_of::<TurnEndPostCommitRequest>() <= 64);
        assert!(size_of::<DelegatedOutcomeNoticeRequest>() <= 64);
    }

    #[test]
    fn delegated_reviewer_explicit_header_mints_write_report_and_enriches_turn_end() {
        let body = format!(
            "HA_REVIEW_VERDICT: ok\n# Review Report\n{}",
            "Verified evidence line.\n".repeat(12)
        );
        let finish_ctx = DelegatedTurnFinishContext {
            task_title: "Review PR",
            summary: "审查完成",
            result: &body,
            process: "读取 diff 与单测",
        };
        let mut plan = s5_delegated_turn_finish_plan()
            .run(
                &finish_ctx,
                DelegatedTurnFinishRequest {
                    subagent_role: Some(SubagentRole::Reviewer),
                },
            )
            .unwrap();
        let step = plan.reviewer_report_step.expect("reviewer report step");
        assert_eq!(step.verdict, "ok");
        finalize_delegated_reviewer_turn_end_args_pure(
            &mut plan.base_turn_end_args,
            step.verdict,
            r#"{"ok":true,"reportPath":"/tmp/reviews/r1.md"}"#,
        )
        .unwrap();
        assert_eq!(
            plan.base_turn_end_args.get("reportPath"),
            Some(&json!("/tmp/reviews/r1.md"))
        );
        assert_eq!(plan.base_turn_end_args.get("verdict"), Some(&json!("ok")));
    }

    #[test]
    fn journal_mutation_and_post_commit_choreography_cover_all_effects() {
        let rb_admitted = sample_admitted(CloseTurnEffectKind::Rollback);
        let rb_ctx = TurnEndJournalMutationContext {
            policy: &DEFAULT_CLOSE_TURN_EXECUTION_POLICY_TABLE,
            admitted: &rb_admitted,
            authorized_checkpoint_id: Some("cp-prev"),
            rollback_short_id: "1234abcd",
            raw_rollback_reason: None,
            raw_rollback_to_cid: None,
            raw_purpose: Some("try alt"),
            raw_process: None,
            raw_result: None,
            turn_file_changes: &[],
        };
        let rb_plan = s5_turn_end_journal_mutation_plan()
            .run(
                &rb_ctx,
                TurnEndJournalMutationRequest {
                    effect: CloseTurnEffectKind::Rollback,
                    turn_count: 2,
                },
            )
            .unwrap();
        match rb_plan {
            AdmittedTurnEndJournalMutationPlan::Rollback { rollback_event } => {
                assert_eq!(rollback_event.get("checkpointId"), Some(&json!("rb-1234abcd")));
                assert_eq!(
                    rollback_event.get("parentCheckpointId"),
                    Some(&json!("cp-prev"))
                );
                assert_eq!(rollback_event.get("reason"), Some(&json!("探索回退")));
            }
            _ => panic!("expected Rollback plan"),
        }

        let committed = sample_task("t-1");
        let ret_admitted = sample_admitted(CloseTurnEffectKind::Return);
        let post_ctx = TurnEndPostCommitContext {
            task_id: "t-1",
            snap_project_id: Some("proj-a"),
            committed: &committed,
            admitted: &ret_admitted,
        };
        let post = s5_turn_end_post_commit_plan()
            .run(
                &post_ctx,
                TurnEndPostCommitRequest {
                    effect: CloseTurnEffectKind::Return,
                    check_board_lost_wakeup: false,
                    post_review_ok_board_message: true,
                    emit_user_chat: true,
                    has_inflight_delegations: false,
                },
            )
            .unwrap();
        assert!(post.ensure_checkpoint_index);
        assert_eq!(post.route, TurnEndPostCommitRoute::AuthorizedReturnHandoff);
        assert!(post
            .review_ok_board_message
            .as_deref()
            .unwrap()
            .contains("[review ok] Reviewer `t-1`"));
        assert_eq!(
            post.auto_rename_project,
            Some(("proj-a".into(), "Auto Project".into()))
        );
        assert_eq!(post.user_delivery_mode, TurnEndUserDeliveryMode::None);
    }

    #[test]
    fn turn_end_user_delivery_table_covers_all_effect_permission_and_inflight_combinations() {
        for effect in [
            CloseTurnEffectKind::Rollback,
            CloseTurnEffectKind::Wait,
            CloseTurnEffectKind::Close,
            CloseTurnEffectKind::Idle,
            CloseTurnEffectKind::Return,
        ] {
            for can_emit in [false, true] {
                for has_inflight in [false, true] {
                    let mode = evaluate_turn_end_user_delivery(effect, can_emit, has_inflight);
                    let expected = match (effect, can_emit, has_inflight) {
                        (CloseTurnEffectKind::Wait, true, _) => {
                            TurnEndUserDeliveryMode::PlainStandbyNote
                        }
                        (CloseTurnEffectKind::Idle, true, true) => {
                            TurnEndUserDeliveryMode::PlainStandbyNote
                        }
                        (CloseTurnEffectKind::Idle, true, false) => {
                            TurnEndUserDeliveryMode::StructuredConclusionCard
                        }
                        (CloseTurnEffectKind::Close, true, _) => {
                            TurnEndUserDeliveryMode::StructuredConclusionCard
                        }
                        _ => TurnEndUserDeliveryMode::None,
                    };
                    assert_eq!(
                        mode, expected,
                        "mismatch for ({effect:?}, {can_emit}, {has_inflight})"
                    );
                }
            }
        }
    }

    #[test]
    fn delegated_outcome_notice_table_and_chip_cover_all_16_combinations() {
        let changed_files = vec!["crates/ha-runtime/src/inbox.rs".to_string()];
        let ctx = DelegatedOutcomeNoticeContext {
            task_id: "t-child",
            task_title: "子任务",
            holder: "proj:implicit",
            status_label: "已完成",
            detail: "调研正文",
            current_delivery_version: Some(1),
            receipt: None,
            changed_files: &changed_files,
            latest_verification: Some("通过: cargo test -p ha-runtime"),
            review_tier_label: Some("L0 机械可证免独立审"),
        };
        for is_reviewer in [false, true] {
            for has_current_receipt in [false, true] {
                for recipient_is_user_facing in [false, true] {
                    for has_parent_task_id in [false, true] {
                        let req = DelegatedOutcomeNoticeRequest {
                            is_reviewer,
                            has_current_receipt,
                            recipient_is_user_facing,
                            has_parent_task_id,
                        };
                        let kind = evaluate_delegated_outcome_notice_kind(req);
                        let expected = match (
                            is_reviewer,
                            has_current_receipt,
                            recipient_is_user_facing,
                            has_parent_task_id,
                        ) {
                            (true, true, _, _) => DelegatedOutcomeNoticeKind::ReviewerReceiptJson,
                            (true, false, _, _) => DelegatedOutcomeNoticeKind::ReviewerPlainNotice,
                            (false, _, false, _) => {
                                DelegatedOutcomeNoticeKind::InternalLeaderChildReturn
                            }
                            (false, _, true, true) => {
                                DelegatedOutcomeNoticeKind::UserFacingChildCloseout
                            }
                            (false, _, true, false) => {
                                DelegatedOutcomeNoticeKind::UserFacingDetachedCloseout
                            }
                        };
                        assert_eq!(kind, expected, "mismatch for {req:?}");
                        let text = s5_delegated_outcome_notice_plan()
                            .run(&ctx, req)
                            .expect("notice plan");
                        if kind == DelegatedOutcomeNoticeKind::InternalLeaderChildReturn {
                            assert!(text.contains("[子任务结果回报]"));
                            assert!(text.contains("变更文件（共 1 个）：crates/ha-runtime/src/inbox.rs"));
                            assert!(text.contains("最近验证回执：通过: cargo test -p ha-runtime"));
                            assert!(text.contains("建议审查分级：L0 机械可证免独立审"));
                            assert!(text.contains("无需重复调用 swarm.list / swarm.read / comm.inbox"));
                            assert!(!text.contains("必须向用户交代"));
                            assert!(!text.contains("task.close"));
                            assert!(!text.contains("userReply"));
                        }
                    }
                }
            }
        }
    }
}
