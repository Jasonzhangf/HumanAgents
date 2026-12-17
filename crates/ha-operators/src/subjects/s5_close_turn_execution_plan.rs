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
    SubagentRole, TaskSnapshot, TaskStatus,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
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

// @table:runtime object=CloseTurnExecutionPolicy kind=close_turn_execution_policy module=s5_close_turn_execution_plan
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

// ---------------------------------------------------------------------------
// 2. Pure Error Formatting, Journal & Wire Response Helpers
// ---------------------------------------------------------------------------

pub fn format_close_turn_kernel_error_pure(err: KernelError) -> String {
    match err {
        KernelError::TaskCloseForbidden { .. } => {
            format_agent_error(AgentErrorCode::TaskCloseForbidden, &err.to_string())
        }
        KernelError::CasConflict { .. } | KernelError::UnknownTask(_) => {
            format_agent_error(AgentErrorCode::OperationFailed, &err.to_string())
        }
        other => other.to_string(),
    }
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
    if let Some(ref rtkt) = plan.review_ticket_id {
        ev_data.insert("reviewTicketId".into(), Value::String(rtkt.clone()));
    }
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
    if unseen_seqs.is_empty() {
        return None;
    }
    let max_seq = unseen_seqs.iter().copied().max().unwrap_or(since_seq);
    let correlation_id = format!("swarm-board-catchup:{task_id}:{max_seq}");
    Some((
        max_seq,
        policy.board_lost_wakeup_reason,
        policy.board_lost_wakeup_title_zh,
        correlation_id,
    ))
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
    let parsed_reviewer = if req.subagent_role == Some(SubagentRole::Reviewer) {
        parse_explicit_delegated_review_verdict(ctx.result)
    } else {
        None
    };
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
) -> impl CompositeChip<
    DelegatedTurnFinishContext<'a>,
    DelegatedTurnFinishRequest,
    AdmittedDelegatedTurnFinishPlan,
> {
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
pub enum PreCheckpointUpdatesPort {
    Rollback {
        rollback_event: BTreeMap<String, Value>,
    },
    CheckpointUpdates {
        turn_count: u64,
        pre_updates: Vec<(&'static str, BTreeMap<String, Value>)>,
    },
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

fn resolve_rollback_or_pre_checkpoint_updates(
    ctx: &TurnEndJournalMutationContext<'_>,
    req: TurnEndJournalMutationRequest,
) -> Result<PreCheckpointUpdatesPort, String> {
    if req.effect == CloseTurnEffectKind::Rollback {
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
        if let Some(parent_cid) = ctx.raw_rollback_to_cid.or(ctx.authorized_checkpoint_id) {
            rb.insert("parentCheckpointId".into(), json!(parent_cid));
        }
        if let Some(p) = ctx.raw_purpose {
            rb.insert("purpose".into(), json!(p));
        }
        return Ok(PreCheckpointUpdatesPort::Rollback { rollback_event: rb });
    }

    let mut pre_updates = Vec::new();
    if let Some(parsed) = ctx.admitted.parsed_delivery_outcome {
        let mut upd = BTreeMap::new();
        upd.insert(
            "deliveryOutcome".into(),
            Value::String(parsed.as_str().to_string()),
        );
        pre_updates.push(("deliveryOutcome", upd));
    }
    if ctx.admitted.wait_since_board_seq.is_some() || ctx.admitted.wake_on_board.is_some() {
        let mut upd = BTreeMap::new();
        if let Some(seq) = ctx.admitted.wait_since_board_seq {
            upd.insert("lastBoardSeq".into(), Value::from(seq));
        }
        if let Some(ref mode) = ctx.admitted.wake_on_board {
            upd.insert("wakeOnBoard".into(), Value::String(mode.clone()));
        }
        pre_updates.push(("Swarm Board 游标", upd));
    }

    Ok(PreCheckpointUpdatesPort::CheckpointUpdates {
        turn_count: req.turn_count,
        pre_updates,
    })
}

fn build_turn_end_checkpoint_mutation_spec(
    ctx: &TurnEndJournalMutationContext<'_>,
    port: PreCheckpointUpdatesPort,
) -> Result<AdmittedTurnEndJournalMutationPlan, String> {
    match port {
        PreCheckpointUpdatesPort::Rollback { rollback_event } => {
            Ok(AdmittedTurnEndJournalMutationPlan::Rollback { rollback_event })
        }
        PreCheckpointUpdatesPort::CheckpointUpdates {
            turn_count,
            pre_updates,
        } => {
            let checkpoint_input = CommitCheckpointInput {
                outcome: ctx.admitted.outcome.clone(),
                summary: ctx.admitted.summary.clone(),
                turn_count,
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
                pre_updates,
                checkpoint_input,
                turn_end_task_status: ctx.admitted.turn_end_task_status,
                retain_from_queue: ctx.admitted.retain_from_queue,
                update_in_memory_task: ctx.admitted.update_in_memory_task,
            })
        }
    }
}

/// Compile-time validated pure circuit #2: constructs the atomic task-journal mutation plan
/// (`checkpoint.rollback` vs pre-checkpoint `task.updated` entries + `CommitCheckpointInput`)
/// inside `op_turn_end`.
#[compile_chips(typed)]
pub fn s5_turn_end_journal_mutation_plan<'a>(
) -> impl CompositeChip<
    TurnEndJournalMutationContext<'a>,
    TurnEndJournalMutationRequest,
    AdmittedTurnEndJournalMutationPlan,
> {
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

fn synthesize_board_catchup_and_review_ok_notices(
    ctx: &TurnEndPostCommitContext<'_>,
    port: PostCommitChoreographyPort,
) -> Result<AdmittedTurnEndPostCommitPlan, String> {
    let (wait_or_idle_broadcast, board_catchup_since_seq) = match port.route {
        TurnEndPostCommitRoute::BoardLostWakeupStandby { waiting_children } => {
            let payload = if waiting_children {
                json!({ "taskId": ctx.task_id, "standbyWaitingChildren": true })
            } else {
                json!({ "taskId": ctx.task_id, "idleYielded": true })
            };
            let since_seq = ctx
                .admitted
                .wait_since_board_seq
                .or(ctx.committed.last_board_seq);
            (Some(payload), since_seq)
        }
        _ => (None, None),
    };

    let review_ok_board_message = if port.route == TurnEndPostCommitRoute::AuthorizedReturnHandoff
        && port.req.post_review_ok_board_message
    {
        Some(format!(
            "[review ok] Reviewer `{}`（{}）验收通过（reviewedVersion={:?}）：{}",
            ctx.committed.task_id,
            ctx.committed.title,
            ctx.admitted.reviewed_delivery_version,
            ctx.admitted.user_summary
        ))
    } else {
        None
    };

    let auto_rename_project = match (ctx.snap_project_id, ctx.admitted.auto_project_name.as_deref())
    {
        (Some(pid), Some(name)) => Some((pid.to_string(), name.to_string())),
        _ => None,
    };

    Ok(AdmittedTurnEndPostCommitPlan {
        ensure_checkpoint_index: port.ensure_checkpoint_index,
        route: port.route,
        wait_or_idle_broadcast,
        board_catchup_since_seq,
        review_ok_board_message,
        auto_rename_project,
        emit_user_chat: port.req.emit_user_chat,
    })
}

/// Compile-time validated pure circuit #3: adjudicates post-commit turn-end choreography
/// (hierarchical checkpoint indexing, close vs board lost-wakeup standby vs authorized return,
/// `[review ok]` Swarm Board digest, project auto-rename, and chat emission).
#[compile_chips(typed)]
pub fn s5_turn_end_post_commit_plan<'a>(
) -> impl CompositeChip<
    TurnEndPostCommitContext<'a>,
    TurnEndPostCommitRequest,
    AdmittedTurnEndPostCommitPlan,
> {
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
            summary: "阶段小结".into(),
            user_summary: "用户可见交付摘要".into(),
            effective_user_delivery: "用户可见交付摘要".into(),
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
    }
}
