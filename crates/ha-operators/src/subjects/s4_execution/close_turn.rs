// @chip:circuit-pure
use super::*;
use crate::review_op::{
    close_turn_delegated_children_fact_to_review, close_turn_report_file_fact_to_review,
};
use pipeline_runtime::operators::{cmp, logic, lut, mux, parse_gate};

// ---------------------------------------------------------------------------
// 4. S4_TASK_CLOSE_TURN (`@chip:circuit-pure`)
//    ValidateCloseTurnOwnership -> AdjudicateCloseTurnConservation -> PlanCloseTurnSideEffects
// ---------------------------------------------------------------------------

const TURN_END_EFFECT_MAP: &[(TurnEndEffect, CloseTurnEffectKind)] = &[
    (TurnEndEffect::Rollback, CloseTurnEffectKind::Rollback),
    (TurnEndEffect::Wait, CloseTurnEffectKind::Wait),
    (TurnEndEffect::Close, CloseTurnEffectKind::Close),
    (TurnEndEffect::Idle, CloseTurnEffectKind::Idle),
    (TurnEndEffect::Return, CloseTurnEffectKind::Return),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WakeOnBoardRule {
    raw: &'static str,
    canonical: &'static str,
}

// @table:decisions module=s4_execution object=CloseTurnWakeOnBoard
const WAKE_ON_BOARD_TABLE: &[WakeOnBoardRule] = &[
    WakeOnBoardRule {
        raw: "mentions",
        canonical: "mentions",
    },
    WakeOnBoardRule {
        raw: "mentions_only",
        canonical: "mentions",
    },
    WakeOnBoardRule {
        raw: "any",
        canonical: "any",
    },
    WakeOnBoardRule {
        raw: "all",
        canonical: "any",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CloseContractUiRow {
    verdict: UserFacingCloseContractVerdict,
    ui_outcome: Option<&'static str>,
    err_code: AgentErrorCode,
    err_msg: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TaskCloseOutcomeAliasRule {
    raw: &'static str,
    canonical: &'static str,
    default_stop_reason: Option<ha_types::CloseStopReason>,
}

// @table:decisions module=s4_execution object=TaskCloseOutcomeAlias
const TASK_CLOSE_OUTCOME_ALIAS_TABLE: &[TaskCloseOutcomeAliasRule] = &[
    TaskCloseOutcomeAliasRule { raw: "succeeded", canonical: "succeeded", default_stop_reason: None },
    TaskCloseOutcomeAliasRule { raw: "success", canonical: "succeeded", default_stop_reason: None },
    TaskCloseOutcomeAliasRule { raw: "completed", canonical: "succeeded", default_stop_reason: None },
    TaskCloseOutcomeAliasRule { raw: "complete", canonical: "succeeded", default_stop_reason: None },
    TaskCloseOutcomeAliasRule { raw: "done", canonical: "succeeded", default_stop_reason: None },
    TaskCloseOutcomeAliasRule { raw: "ok", canonical: "succeeded", default_stop_reason: None },
    TaskCloseOutcomeAliasRule { raw: "stopped", canonical: "stopped", default_stop_reason: None },
    TaskCloseOutcomeAliasRule { raw: "stop", canonical: "stopped", default_stop_reason: None },
    TaskCloseOutcomeAliasRule { raw: "cancelled", canonical: "stopped", default_stop_reason: None },
    TaskCloseOutcomeAliasRule { raw: "canceled", canonical: "stopped", default_stop_reason: None },
    TaskCloseOutcomeAliasRule { raw: "aborted", canonical: "stopped", default_stop_reason: None },
    TaskCloseOutcomeAliasRule { raw: "blocked", canonical: "stopped", default_stop_reason: Some(ha_types::CloseStopReason::Blocked) },
    TaskCloseOutcomeAliasRule { raw: "failed", canonical: "failed", default_stop_reason: None },
    TaskCloseOutcomeAliasRule { raw: "fail", canonical: "failed", default_stop_reason: None },
    TaskCloseOutcomeAliasRule { raw: "error", canonical: "failed", default_stop_reason: None },
];

// @table:decisions module=s4_execution object=CloseTurnUserFacingContractUi
const USER_FACING_CLOSE_CONTRACT_UI_TABLE: &[CloseContractUiRow] = &[
    CloseContractUiRow {
        verdict: UserFacingCloseContractVerdict::Allow {
            ui_outcome: "succeeded",
        },
        ui_outcome: Some("succeeded"),
        err_code: AgentErrorCode::InvalidInput,
        err_msg: "",
    },
    CloseContractUiRow {
        verdict: UserFacingCloseContractVerdict::Allow {
            ui_outcome: "stopped",
        },
        ui_outcome: Some("stopped"),
        err_code: AgentErrorCode::InvalidInput,
        err_msg: "",
    },
    CloseContractUiRow {
        verdict: UserFacingCloseContractVerdict::Allow {
            ui_outcome: "blocked",
        },
        ui_outcome: Some("blocked"),
        err_code: AgentErrorCode::InvalidInput,
        err_msg: "",
    },
    CloseContractUiRow {
        verdict: UserFacingCloseContractVerdict::Allow {
            ui_outcome: "failed",
        },
        ui_outcome: Some("failed"),
        err_code: AgentErrorCode::InvalidInput,
        err_msg: "",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CloseTurnEffectSideFlagsRow {
    effect: CloseTurnEffectKind,
    update_in_memory_task: bool,
    retain_from_queue: bool,
    check_board_lost_wakeup: bool,
}

// @table:decisions module=s4_execution object=CloseTurnEffectSideFlags
const CLOSE_TURN_EFFECT_SIDE_FLAGS_TABLE: &[CloseTurnEffectSideFlagsRow] = &[
    CloseTurnEffectSideFlagsRow {
        effect: CloseTurnEffectKind::Rollback,
        update_in_memory_task: false,
        retain_from_queue: false,
        check_board_lost_wakeup: false,
    },
    CloseTurnEffectSideFlagsRow {
        effect: CloseTurnEffectKind::Wait,
        update_in_memory_task: true,
        retain_from_queue: false,
        check_board_lost_wakeup: true,
    },
    CloseTurnEffectSideFlagsRow {
        effect: CloseTurnEffectKind::Close,
        update_in_memory_task: true,
        retain_from_queue: false,
        check_board_lost_wakeup: false,
    },
    CloseTurnEffectSideFlagsRow {
        effect: CloseTurnEffectKind::Idle,
        update_in_memory_task: true,
        retain_from_queue: true,
        check_board_lost_wakeup: true,
    },
    CloseTurnEffectSideFlagsRow {
        effect: CloseTurnEffectKind::Return,
        update_in_memory_task: false,
        retain_from_queue: false,
        check_board_lost_wakeup: false,
    },
];

struct OwnershipModeHandlerRow {
    mode: CloseTurnMode,
    run: for<'a> fn(
        &CloseTurnContext,
        &TaskSnapshot,
        TaskExecutionRef,
        bool,
        String,
        &CloseTurnRequest<'a>,
    ) -> Result<ValidatedCloseTurnOwnership, KernelError>,
}

// @table:decisions module=s4_execution object=CloseTurnOwnershipMode
static CLOSE_TURN_OWNERSHIP_MODE_TABLE: &[OwnershipModeHandlerRow] = &[
    OwnershipModeHandlerRow {
        mode: CloseTurnMode::TaskClose,
        run: validate_task_close_mode,
    },
    OwnershipModeHandlerRow {
        mode: CloseTurnMode::AdmitClose,
        run: validate_admit_close_mode,
    },
    OwnershipModeHandlerRow {
        mode: CloseTurnMode::TurnEnd,
        run: validate_turn_end_mode,
    },
];

struct ConservationModeHandlerRow {
    mode: CloseTurnMode,
    run: fn(
        &CloseTurnContext,
        &TaskSnapshot,
        ValidatedCloseTurnOwnership,
    ) -> Result<AdjudicatedCloseTurnConservation, KernelError>,
}

// @table:decisions module=s4_execution object=CloseTurnConservationMode
static CLOSE_TURN_CONSERVATION_MODE_TABLE: &[ConservationModeHandlerRow] = &[
    ConservationModeHandlerRow {
        mode: CloseTurnMode::TaskClose,
        run: adjudicate_task_close_mode,
    },
    ConservationModeHandlerRow {
        mode: CloseTurnMode::AdmitClose,
        run: adjudicate_admit_close_mode,
    },
    ConservationModeHandlerRow {
        mode: CloseTurnMode::TurnEnd,
        run: adjudicate_turn_end_mode,
    },
];

struct SideEffectModeHandlerRow {
    mode: CloseTurnMode,
    run: fn(
        &TaskSnapshot,
        AdjudicatedCloseTurnConservation,
    ) -> Result<AdmittedCloseTurn, KernelError>,
}

// @table:decisions module=s4_execution object=CloseTurnSideEffectMode
static CLOSE_TURN_SIDE_EFFECT_MODE_TABLE: &[SideEffectModeHandlerRow] = &[
    SideEffectModeHandlerRow {
        mode: CloseTurnMode::TaskClose,
        run: plan_close_or_admit_side_effects,
    },
    SideEffectModeHandlerRow {
        mode: CloseTurnMode::AdmitClose,
        run: plan_close_or_admit_side_effects,
    },
    SideEffectModeHandlerRow {
        mode: CloseTurnMode::TurnEnd,
        run: plan_turn_end_side_effects,
    },
];

fn parse_close_turn_delivery_outcome(
    raw: Option<&str>,
) -> Result<Option<DeliveryOutcome>, KernelError> {
    raw.map(|value| {
        DeliveryOutcome::parse_loose(value).ok_or_else(|| {
            KernelError::Invalid(format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!(
                    "非法 deliveryOutcome `{value}`：仅允许 investigated_only | plan_proposed | executed_pending_review | verified_delivered | rejected | handed_off。"
                ),
            ))
        })
    })
    .transpose()
}

fn parse_close_stop_reason(
    raw: Option<&str>,
) -> Result<Option<ha_types::CloseStopReason>, KernelError> {
    parse_gate::first_non_empty(&[raw])
        .map(|value| {
            ha_types::CloseStopReason::parse_str(value).ok_or_else(|| {
                KernelError::Invalid(format_agent_error(
                    AgentErrorCode::InvalidInput,
                    &format!(
                        "非法 stopReason `{value}`：仅允许 completed | blocked | failed | cancelled。"
                    ),
                ))
            })
        })
        .transpose()
}

fn is_user_facing_top_level_task(
    target: &TaskSnapshot,
    holder: &str,
    closing_self: bool,
) -> bool {
    let is_internal_ticket_task = target.is_internal_ticket_task();
    let has_parent = cmp::is_some(&parse_gate::first_non_empty(&[target
        .parent_task_id
        .as_deref()]));
    let target_owner_key = target
        .agent_key
        .as_deref()
        .or(target.current_owner.as_deref())
        .unwrap_or(holder);
    let target_role = ConsoleAgentRole::from_agent_key(target_owner_key);
    let chat_source = classify_task_conclusion_chat_source(
        target_role,
        cmp::is_some(&target.subagent_role),
        has_parent,
        is_internal_ticket_task,
    );
    logic::all(&[
        closing_self,
        logic::not(target.is_design_member()),
        logic::not(target.is_memory_background()),
        logic::not(target.is_system_diagnostic()),
        cmp::eq(chat_source, SessionChatSource::ExplicitUserFacingConclusion),
    ])
}

fn map_turn_end_effect(effect: TurnEndEffect) -> CloseTurnEffectKind {
    lut::map_key_or(TURN_END_EFFECT_MAP, &effect, CloseTurnEffectKind::Return)
        .expect("TURN_END_EFFECT_MAP has unique keys")
}

fn validate_task_close_mode(
    ctx: &CloseTurnContext,
    target: &TaskSnapshot,
    task: TaskExecutionRef,
    closing_self: bool,
    outcome: String,
    req: &CloseTurnRequest<'_>,
) -> Result<ValidatedCloseTurnOwnership, KernelError> {
    let outcome_lower = outcome.trim().to_ascii_lowercase();
    let alias_row = appsdk_table_engine::find_rule(TASK_CLOSE_OUTCOME_ALIAS_TABLE, |row| {
        cmp::eq(row.raw, outcome_lower.as_str())
    })
    .map_err(|code| {
        KernelError::Invalid(format!("TASK_CLOSE_OUTCOME_ALIAS_TABLE error: {code}"))
    })?;
    let outcome = alias_row
        .map(|row| row.canonical.to_string())
        .unwrap_or(outcome);
    let alias_default_stop_reason = alias_row.and_then(|row| row.default_stop_reason);

    let found_outcome = appsdk_table_engine::find_rule(TASK_OUTCOME_CLASSIFICATION_TABLE, |row| {
        cmp::eq(row.outcome, outcome.as_str())
    })
    .map_err(|code| {
        KernelError::Invalid(format!("TASK_OUTCOME_CLASSIFICATION_TABLE error: {code}"))
    })?;
    mux::require(cmp::is_some(&found_outcome), "INVALID_OUTCOME").map_err(|_| {
        KernelError::Invalid(format_agent_error(
            AgentErrorCode::InvalidInput,
            &format!("非法 task.close outcome: {outcome}"),
        ))
    })?;

    let summary = parse_gate::first_non_empty(&[req.raw_summary])
        .map(ToString::to_string)
        .ok_or_else(|| {
            KernelError::Invalid(format_agent_error(
                AgentErrorCode::MissingRequiredSummary,
                "没有 summary 不可以停止/关闭任务：调用 task.close 必须提供非空 summary（说明目标、过程与结果），以写入最终 checkpoint 并推进显式会话总结。",
            ))
        })?;

    let holder_policy = lookup_role_policy_for_key(req.holder, target.policy_subagent_role(), false);
    let scope = holder_policy.close_authority_scope;
    let project_admin_allowed = logic::and(
        logic::not(project_id_from_agent_key(req.holder).is_empty()),
        ctx.target_belongs_to_holder_project,
    );
    let has_manager_authority = mux::priority_mux(
        [
            (cmp::eq(scope, TaskCloseAuthorityScope::GlobalAdmin), true),
            (
                cmp::eq(scope, TaskCloseAuthorityScope::ProjectAdmin),
                project_admin_allowed,
            ),
        ],
        false,
    );
    let close_roles = mux::mux2_lazy(
        has_manager_authority,
        (),
        |()| vec![TaskAuthorityRole::Admin],
        |()| Vec::new(),
    );
    mux::require(
        can_actor_close_task(target, req.holder, &close_roles),
        "TASK_CLOSE_FORBIDDEN",
    )
    .map_err(|_| KernelError::TaskCloseForbidden {
        task_id: target.task_id.clone(),
        caller_id: req.holder.to_string(),
    })?;

    let parsed_delivery_outcome = parse_close_turn_delivery_outcome(req.raw_delivery_outcome)?;
    let parsed_stop_reason =
        parse_close_stop_reason(req.raw_stop_reason)?.or(alias_default_stop_reason);
    let next_step =
        parse_gate::first_non_empty(&[req.raw_next_step]).map(ToString::to_string);
    let effective_delivery_outcome = mux::mux2(
        cmp::eq(outcome.as_str(), "succeeded"),
        parsed_delivery_outcome,
        Some(DeliveryOutcome::Rejected),
    );
    let trimmed_reply = parse_gate::first_non_empty(&[req.user_reply]);

    Ok(ValidatedCloseTurnOwnership {
        mode: req.mode,
        task,
        closing_self,
        holder: req.holder.to_string(),
        outcome,
        summary: summary.clone(),
        user_summary: summary,
        explicit_user_summary_provided: cmp::is_some(&trimmed_reply),
        user_reply: trimmed_reply.map(ToString::to_string),
        parsed_stop_reason,
        next_step,
        parsed_delivery_outcome,
        effective_delivery_outcome,
        checkpoint_title: req.checkpoint_title.map(ToString::to_string),
        should_rollback: false,
        explicit_verdict: None,
        verified_review_report_path: None,
        reviewed_delivery_version: None,
        wait_since_board_seq: None,
        wake_on_board: None,
        is_shared_main_session: ctx.is_shared_main_session,
        close_roles,
        unsettled_inbound_ticket_id: ctx.unsettled_inbound_ticket_id.clone(),
        has_inflight_delegations: ctx.has_inflight_delegations,
        requires_engineering_review: ctx.requires_engineering_review,
        has_valid_review_escalation_recipient: ctx.has_valid_review_escalation_recipient,
        delivery_facts: ctx.delivery_facts.clone(),
        delivery_facts_error: ctx.delivery_facts_error.clone(),
        parent_prior_valid_rejection_count: ctx.parent_prior_valid_rejection_count,
    })
}

fn validate_admit_close_mode(
    ctx: &CloseTurnContext,
    target: &TaskSnapshot,
    task: TaskExecutionRef,
    closing_self: bool,
    outcome: String,
    req: &CloseTurnRequest<'_>,
) -> Result<ValidatedCloseTurnOwnership, KernelError> {
    let summary = req.raw_summary.map(str::trim).unwrap_or_default().to_string();
    let parsed_delivery_outcome = parse_close_turn_delivery_outcome(req.raw_delivery_outcome)?;
    let effective_delivery_outcome = parsed_delivery_outcome.or(target.delivery_outcome);
    Ok(ValidatedCloseTurnOwnership {
        mode: req.mode,
        task,
        closing_self,
        holder: req.holder.to_string(),
        outcome,
        summary: summary.clone(),
        user_summary: summary,
        explicit_user_summary_provided: false,
        user_reply: req.user_reply.map(ToString::to_string),
        parsed_stop_reason: None,
        next_step: None,
        parsed_delivery_outcome,
        effective_delivery_outcome,
        checkpoint_title: req.checkpoint_title.map(ToString::to_string),
        should_rollback: false,
        explicit_verdict: None,
        verified_review_report_path: None,
        reviewed_delivery_version: None,
        wait_since_board_seq: None,
        wake_on_board: None,
        is_shared_main_session: ctx.is_shared_main_session,
        close_roles: Vec::new(),
        unsettled_inbound_ticket_id: ctx.unsettled_inbound_ticket_id.clone(),
        has_inflight_delegations: ctx.has_inflight_delegations,
        requires_engineering_review: ctx.requires_engineering_review,
        has_valid_review_escalation_recipient: ctx.has_valid_review_escalation_recipient,
        delivery_facts: ctx.delivery_facts.clone(),
        delivery_facts_error: ctx.delivery_facts_error.clone(),
        parent_prior_valid_rejection_count: ctx.parent_prior_valid_rejection_count,
    })
}

fn verify_reviewer_turn_end_contract(
    ctx: &CloseTurnContext,
    target: &TaskSnapshot,
    explicit_verdict: Option<&str>,
    outcome: &str,
) -> Result<(Option<String>, Option<u64>), KernelError> {
    let has_explicit_verdict = resolve_review_verdict(explicit_verdict, outcome)
        .map_err(KernelError::Invalid)?
        .is_some();
    mux::require(has_explicit_verdict, "MISSING_REVIEW_VERDICT").map_err(|_| {
        KernelError::Invalid(format_agent_error(
            AgentErrorCode::InvalidInput,
            "独立 Review 契约拒绝：Reviewer 调用 turn.end 必须显式传入 verdict=\"ok\" 或 verdict=\"rejected\"。",
        ))
    })?;
    let report_event = ctx.report_event.as_ref().ok_or_else(|| {
        KernelError::Invalid(format_agent_error(
            AgentErrorCode::ErpReviewReceiptMissing,
            "独立 Review 契约拒绝：严禁内联文本或引用无关文档代替审查报告！请先调用 review.write_report(content=\"...\") 生成独立 .md 审查报告文件，再在 turn.end 中传入 reportPath。",
        ))
    })?;
    let _rp = report_event.report_path.as_deref().ok_or_else(|| {
        KernelError::Invalid(format_agent_error(
            AgentErrorCode::ErpReviewReceiptMissing,
            "review.report_written 缺少报告路径。",
        ))
    })?;
    let reviewed_delivery_version = report_event.reviewed_delivery_version;
    let binding_matches = logic::and(
        cmp::eq(
            report_event.reviewed_task_id.as_deref(),
            target.parent_task_id.as_deref(),
        ),
        cmp::is_some(&reviewed_delivery_version),
    );
    mux::require(binding_matches, "REVIEW_VERSION_BINDING_MISMATCH").map_err(|_| {
        KernelError::Invalid(format_agent_error(
            AgentErrorCode::ErpReviewReceiptMissing,
            "review.report_written 缺少与 Reviewer 父任务匹配的交付版本绑定。",
        ))
    })?;
    let verified_path = ctx
        .probed_report_file
        .clone()
        .ok_or_else(|| {
            KernelError::Invalid(format_agent_error(
                AgentErrorCode::ErpReviewReceiptMissing,
                "review.report_written 缺少报告校验事实。",
            ))
        })?
        .map_err(|err| {
            KernelError::Invalid(format_agent_error(
                AgentErrorCode::ErpReviewReceiptMissing,
                &err,
            ))
        })?;
    Ok((Some(verified_path), reviewed_delivery_version))
}

fn validate_turn_end_mode(
    ctx: &CloseTurnContext,
    target: &TaskSnapshot,
    task: TaskExecutionRef,
    closing_self: bool,
    outcome: String,
    req: &CloseTurnRequest<'_>,
) -> Result<ValidatedCloseTurnOwnership, KernelError> {
    let explicit_verdict = parse_gate::first_non_empty(&[req.explicit_verdict])
        .map(str::to_ascii_lowercase);
    let is_reviewer_turn =
        crate::shared_chips::shared_actor_role_identity("", target.subagent_role, false)
            .is_reviewer;
    let requires_review_report = target
        .dispatch_purpose
        .as_ref()
        .map(|dp| lookup_dispatch_purpose_policy(dp.kind).requires_review_report)
        .unwrap_or(true);
    let must_verify_reviewer_report = logic::and4(
        is_reviewer_turn,
        requires_review_report,
        cmp::eq(outcome.as_str(), "succeeded"),
        logic::not(ctx.has_inflight_delegations),
    );
    let (verified_review_report_path, reviewed_delivery_version) = mux::mux2_lazy(
        must_verify_reviewer_report,
        (ctx, target, explicit_verdict.as_deref(), outcome.as_str()),
        |(c, t, verdict, out)| verify_reviewer_turn_end_contract(c, t, verdict, out),
        |_| Ok((None, None)),
    )?;

    let summary = parse_gate::first_non_empty(&[req.raw_summary])
        .map(ToString::to_string)
        .ok_or_else(|| {
            KernelError::Invalid(format_agent_error(
                AgentErrorCode::MissingRequiredSummary,
                "交还 Ticket/任务时必须携带非空 summary 字段（包含目标、结果与证据），严禁空摘要交回。",
            ))
        })?;
    let trimmed_user_reply = parse_gate::first_non_empty(&[req.user_reply]);
    let explicit_user_summary_provided = cmp::is_some(&trimmed_user_reply);
    let user_summary = trimmed_user_reply.unwrap_or(summary.as_str()).to_string();
    let wake_on_board = parse_gate::first_non_empty(&[req.raw_wake_on_board])
        .map(|v| {
            let lower = v.to_ascii_lowercase();
            lut::lookup_unique(WAKE_ON_BOARD_TABLE, |r| cmp::eq(r.raw, lower.as_str()))
                .map(|r| r.canonical.to_string())
                .map_err(|_| {
                    KernelError::Invalid(format_agent_error(
                        AgentErrorCode::InvalidInput,
                        &format!("wakeOn 仅支持 mentions 或 any，收到 `{v}`。"),
                    ))
                })
        })
        .transpose()?;
    let parsed_delivery_outcome = parse_close_turn_delivery_outcome(req.raw_delivery_outcome)?;
    let effective_delivery_outcome = parsed_delivery_outcome.or(target.delivery_outcome);

    Ok(ValidatedCloseTurnOwnership {
        mode: req.mode,
        task,
        closing_self,
        holder: req.holder.to_string(),
        outcome,
        summary,
        user_summary,
        explicit_user_summary_provided,
        user_reply: req.user_reply.map(ToString::to_string),
        parsed_stop_reason: None,
        next_step: None,
        parsed_delivery_outcome,
        effective_delivery_outcome,
        checkpoint_title: req.checkpoint_title.map(ToString::to_string),
        should_rollback: req.should_rollback,
        explicit_verdict,
        verified_review_report_path,
        reviewed_delivery_version,
        wait_since_board_seq: req.wait_since_board_seq,
        wake_on_board,
        is_shared_main_session: ctx.is_shared_main_session,
        close_roles: Vec::new(),
        unsettled_inbound_ticket_id: ctx.unsettled_inbound_ticket_id.clone(),
        has_inflight_delegations: ctx.has_inflight_delegations,
        requires_engineering_review: ctx.requires_engineering_review,
        has_valid_review_escalation_recipient: ctx.has_valid_review_escalation_recipient,
        delivery_facts: ctx.delivery_facts.clone(),
        delivery_facts_error: ctx.delivery_facts_error.clone(),
        parent_prior_valid_rejection_count: ctx.parent_prior_valid_rejection_count,
    })
}

/// Step 1 of `s4_task_close_turn`: validates target identity, turn ownership epoch,
/// close authority (`can_actor_close_task`), and Reviewer report contracts.
fn validate_close_turn_ownership<'a>(
    ctx: &CloseTurnContext,
    req: CloseTurnRequest<'a>,
) -> Result<Result<ValidatedCloseTurnOwnership, KernelError>, String> {
    Ok((|| -> Result<ValidatedCloseTurnOwnership, KernelError> {
        let target = ctx.target_task.as_ref().ok_or_else(|| {
            mux::mux2_lazy(
                cmp::eq(req.mode, CloseTurnMode::TaskClose),
                (req.target_task_id, req.holder),
                |(tid, holder)| {
                    let detail = mux::mux2_lazy(
                        cmp::eq(tid.trim(), holder.trim()),
                        tid,
                        |t| {
                            format!(
                                "unknown task: {t}（这是你的 agentKey 而非 taskId；关闭当前自身任务请省略 taskId 或传 taskId=\"\"）"
                            )
                        },
                        |t| format!("unknown task: {t}"),
                    );
                    KernelError::Invalid(format_agent_error(
                        AgentErrorCode::ResourceNotFound,
                        &detail,
                    ))
                },
                |(tid, _)| KernelError::UnknownTask(tid.to_string()),
            )
        })?;

        let closing_self = cmp::eq(target.task_id.as_str(), req.caller_task_id);
        let check_turn_snapshot = cmp::eq(req.mode, CloseTurnMode::TurnEnd);
        mux::mux2_lazy(
            check_turn_snapshot,
            (ctx, target, closing_self),
            |(c, tgt, self_close)| {
                let allow_review_handoff_resume = logic::and3(
                    c.has_committed_review_handoff,
                    self_close,
                    crate::shared_chips::shared_actor_role_identity("", tgt.subagent_role, false)
                        .is_reviewer,
                );
                c.expected_turn_snapshot
                    .as_ref()
                    .map_or(Ok(()), |expected| {
                        mux::require(
                            cmp::eq(&expected.task_id, &tgt.task_id),
                            "TURN_SNAPSHOT_MISMATCH",
                        )
                        .map_err(|_| {
                            KernelError::Invalid("turn snapshot belongs to another task".into())
                        })?;
                        let epoch_ok = logic::or(
                            allow_review_handoff_resume,
                            cmp::eq(tgt.owner_epoch, expected.owner_epoch),
                        );
                        mux::require(epoch_ok, "TURN_CAS_CONFLICT").map_err(|_| {
                            KernelError::CasConflict {
                                task_id: tgt.task_id.clone(),
                                expected: expected.owner_epoch,
                                actual: tgt.owner_epoch,
                            }
                        })?;
                        let owner_ok = logic::or(
                            allow_review_handoff_resume,
                            cmp::eq(&tgt.current_owner, &expected.current_owner),
                        );
                        mux::require(owner_ok, "TURN_OWNER_CHANGED").map_err(|_| {
                            KernelError::Invalid(format!(
                                "任务 {} 的执行权已变更。",
                                tgt.task_id
                            ))
                        })
                    })
            },
            |_| Ok(()),
        )?;

        let task = TaskExecutionRef::new(
            &target.task_id,
            ProjectScopeId::parse_optional(target.project_id.as_deref()),
        )
        .map_err(KernelError::Invalid)?;
        let outcome = req.outcome.trim().to_string();

        let mode_row = lut::lookup_unique(CLOSE_TURN_OWNERSHIP_MODE_TABLE, |r| {
            cmp::eq(r.mode, req.mode)
        })
        .expect("CLOSE_TURN_OWNERSHIP_MODE_TABLE covers every CloseTurnMode");
        (mode_row.run)(ctx, target, task, closing_self, outcome, &req)
    })())
}

fn deny_decision_table_mismatch(reason: String) -> KernelError {
    let formatted = EngineeringDeliveryAcceptanceVerdict::Deny {
        kind: EngineeringAcceptanceFailureKind::DecisionTableMismatch,
        reason: reason.clone(),
    }
    .into_result()
    .err()
    .unwrap_or(reason);
    KernelError::Invalid(formatted)
}

fn evaluate_close_conservation(
    target: &TaskSnapshot,
    is_self_shared_main_session: bool,
    outcome: &str,
    effective_delivery_outcome: Option<DeliveryOutcome>,
    unsettled_inbound_ticket_id: Option<&str>,
    live_child_ids: &[String],
    live_outgoing_ticket_ids: &[String],
    delivery_facts: Option<ha_types::CloseTurnDeliveryFacts>,
    delivery_facts_error: Option<&str>,
) -> Result<Option<String>, KernelError> {
    let is_succeeded = cmp::eq(outcome, "succeeded");
    let has_live_children = logic::not(live_child_ids.is_empty());
    mux::mux2_lazy(
        has_live_children,
        (target, outcome, live_child_ids),
        |(tgt, out, c_ids)| {
            Err(KernelError::Invalid(format_agent_error(
                AgentErrorCode::LiveChildrenBlockClose,
                &format!(
                    "拒绝关闭任务 {}（outcome={}）：仍有 {} 个在途子任务（{}）。Leader 可以等待/休眠，但绝不允许在子任务存活时关闭或消失；请等待子任务收口，或使用 task.stop 级联停止整棵子树。",
                    tgt.task_id,
                    out,
                    c_ids.len(),
                    c_ids.join(", ")
                ),
            )))
        },
        |_| Ok(()),
    )?;
    evaluate_task_close_ticket_conservation_table(TaskCloseTicketConservationFacts {
        outcome_is_succeeded: is_succeeded,
        is_self_shared_main_session,
        has_unsettled_unlinked_inbound_ticket: cmp::is_some(&unsettled_inbound_ticket_id),
        active_ticket_id: unsettled_inbound_ticket_id,
    })
    .map_err(KernelError::Invalid)?;

    mux::mux2_lazy(
        is_succeeded,
        (
            target,
            effective_delivery_outcome,
            live_outgoing_ticket_ids,
            delivery_facts,
            delivery_facts_error,
        ),
        |(tgt, eff_outcome, ticket_ids, facts_opt, facts_err)| {
            let has_live_tickets = logic::not(ticket_ids.is_empty());
            mux::mux2_lazy(
                has_live_tickets,
                (tgt, ticket_ids),
                |(t, t_ids)| {
                    Err(KernelError::Invalid(format_agent_error(
                        AgentErrorCode::LiveChildrenBlockClose,
                        &format!(
                            "拒绝过早关闭任务 {}：仍有 {} 个未结案跨项目 Ticket（{}） 尚未完成或收口。严禁在跨项目 Ticket 尚在途时将父任务标为 succeeded 关闭；请等待所有回执返回后再验收关闭，或先显式停止/退回不再需要的在途项。",
                            t.task_id,
                            t_ids.len(),
                            t_ids.join(", ")
                        ),
                    )))
                },
                |_| Ok(()),
            )?;

            facts_err.map_or(Ok(()), |err| Err(deny_decision_table_mismatch(err.to_string())))?;

            facts_opt.map_or(Ok(None), |facts| {
                let dispatch_review_policy = resolve_dispatch_review_policy(
                    tgt.canonical_dispatch_kind.as_deref(),
                    tgt.task_kind,
                    facts.ticket_kind.as_deref(),
                )
                .map_err(deny_decision_table_mismatch)?;

                let delegated_children =
                    close_turn_delegated_children_fact_to_review(facts.delegated_children);
                let round_summary = summarize_valid_review_round(
                    &tgt.review_receipts,
                    Some(tgt.task_id.as_str()),
                );
                let latest_receipt = facts.latest_receipt.map(|receipt| ReceiptVerificationFact {
                    receipt,
                    report_fact: close_turn_report_file_fact_to_review(
                        facts.latest_receipt_report_fact,
                    ),
                });
                let label = format!("任务 `{}`", tgt.task_id);
                let verdict = adjudicate_engineering_delivery_acceptance(
                    &EngineeringDeliveryAcceptanceFacts {
                        consumer: AcceptanceConsumer::TaskCloseSucceeded,
                        subject_label: &label,
                        target_task_id: Some(tgt.task_id.as_str()),
                        requires_engineering_review: facts.requires_engineering_review,
                        review_tier: facts.review_tier,
                        dispatch_review_policy,
                        delivery_outcome: eff_outcome,
                        has_code_or_file_changes: facts.has_code_or_file_changes,
                        has_live_children_or_delegations: facts.has_live_children_or_delegations,
                        current_delivery_version: tgt.delivery_version,
                        rejected_rounds: round_summary.valid_rejection_count,
                        latest_receipt,
                        delegated_children,
                    },
                );
                verdict
                    .into_result()
                    .map(|receipt| receipt.map(|r| r.receipt_id))
                    .map_err(KernelError::Invalid)
            })
        },
        |_| Ok(None),
    )
}

fn derive_verified_delivery_outcome(
    outcome: &str,
    verified_review_receipt_id: &Option<String>,
    effective_delivery_outcome: Option<DeliveryOutcome>,
) -> Option<DeliveryOutcome> {
    let promote = logic::and3(
        cmp::eq(outcome, "succeeded"),
        cmp::is_some(verified_review_receipt_id),
        cmp::ne(effective_delivery_outcome, Some(DeliveryOutcome::Rejected)),
    );
    mux::mux2(
        promote,
        Some(DeliveryOutcome::VerifiedDelivered),
        effective_delivery_outcome,
    )
}

fn adjudicate_task_close_mode(
    ctx: &CloseTurnContext,
    target: &TaskSnapshot,
    v: ValidatedCloseTurnOwnership,
) -> Result<AdjudicatedCloseTurnConservation, KernelError> {
    let is_user_facing_top_level =
        is_user_facing_top_level_task(target, &v.holder, v.closing_self);
    let delivery_verdict =
        evaluate_user_facing_task_close_delivery(UserFacingTaskCloseDeliveryFacts {
            is_user_facing_top_level,
            outcome_is_succeeded: cmp::eq(v.outcome.as_str(), "succeeded"),
            has_user_reply: cmp::is_some(&v.user_reply),
        });
    mux::require(
        cmp::ne(
            delivery_verdict,
            UserFacingTaskCloseDeliveryVerdict::RejectMissingUserReply,
        ),
        "MISSING_USER_REPLY",
    )
    .map_err(|_| {
        KernelError::Invalid(format_agent_error(
            AgentErrorCode::MissingRequiredSummary,
            "显式 Agent / CEO 关闭顶层任务（无论 succeeded / stopped / failed）都必须提供完整 userReply，说明做了什么、为什么停止/受阻以及下一步动作；严禁仅传内部 summary 静默关闭。",
        ))
    })?;

    let v = ValidatedCloseTurnOwnership {
        user_reply: mux::mux2_owned(is_user_facing_top_level, v.user_reply, None),
        explicit_user_summary_provided: logic::and(
            is_user_facing_top_level,
            v.explicit_user_summary_provided,
        ),
        ..v
    };

    let contract_verdict = evaluate_user_facing_close_contract(UserFacingCloseContractFacts {
        is_user_facing_top_level,
        outcome: CloseOutcomeKind::from_outcome_str(&v.outcome),
        stop_reason: v.parsed_stop_reason,
        has_next_step: cmp::is_some(&v.next_step),
    });
    let contract_row = lut::lookup_unique(USER_FACING_CLOSE_CONTRACT_UI_TABLE, |r| {
        cmp::eq(r.verdict, contract_verdict)
    })
    .expect("USER_FACING_CLOSE_CONTRACT_UI_TABLE covers every UserFacingCloseContractVerdict");
    let ui_conclusion_outcome = contract_row
        .ui_outcome
        .map(str::to_string)
        .ok_or_else(|| {
            KernelError::Invalid(format_agent_error(
                contract_row.err_code,
                contract_row.err_msg,
            ))
        })?;

    let top_outcome_verdict =
        evaluate_top_level_close_delivery_outcome(TopLevelCloseDeliveryOutcomeFacts {
            is_user_facing_top_level,
            outcome_is_succeeded: cmp::eq(v.outcome.as_str(), "succeeded"),
            delivery_outcome: v.effective_delivery_outcome,
        });
    mux::require(
        cmp::eq(top_outcome_verdict, TopLevelCloseDeliveryOutcomeVerdict::Allow),
        "NON_TERMINAL_DELIVERY_OUTCOME",
    )
    .map_err(|_| {
        KernelError::Invalid(format_agent_error(
            AgentErrorCode::DeliveryOutcomeNotDelivered,
            "顶层任务 `outcome=\"succeeded\"` 严禁携带未完成/未审查的 `deliveryOutcome`（`executed_pending_review` / `handed_off` / `rejected`）；若阶段未完需人类拍板请改用 `ask.user`，若止损关闭请传 `outcome=\"stopped\"` + `stopReason=\"blocked\"`。",
        ))
    })?;

    let verified_review_receipt_id = evaluate_close_conservation(
        target,
        logic::and(v.closing_self, v.is_shared_main_session),
        &v.outcome,
        v.effective_delivery_outcome,
        v.unsettled_inbound_ticket_id.as_deref(),
        &ctx.live_child_ids,
        &ctx.live_outgoing_ticket_ids,
        v.delivery_facts,
        v.delivery_facts_error.as_deref(),
    )?;
    let derived_delivery_outcome = derive_verified_delivery_outcome(
        &v.outcome,
        &verified_review_receipt_id,
        v.effective_delivery_outcome,
    );
    Ok(AdjudicatedCloseTurnConservation {
        mode: v.mode,
        task: v.task,
        closing_self: v.closing_self,
        holder: v.holder,
        effect: CloseTurnEffectKind::Close,
        outcome: v.outcome,
        ui_conclusion_outcome,
        summary: v.summary,
        user_summary: v.user_summary,
        explicit_user_summary_provided: v.explicit_user_summary_provided,
        user_reply: v.user_reply,
        stop_reason: v.parsed_stop_reason,
        next_step: v.next_step,
        parsed_delivery_outcome: v.parsed_delivery_outcome,
        effective_delivery_outcome: derived_delivery_outcome,
        checkpoint_title: v.checkpoint_title,
        close_roles: v.close_roles,
        turn_end_task_status: Some(TaskStatus::Succeeded),
        review_breaker_escalated: false,
        explicit_verdict: v.explicit_verdict,
        verified_review_report_path: v.verified_review_report_path,
        reviewed_delivery_version: v.reviewed_delivery_version,
        verified_review_receipt_id,
        wait_since_board_seq: v.wait_since_board_seq,
        wake_on_board: v.wake_on_board,
        parent_prior_valid_rejection_count: v.parent_prior_valid_rejection_count,
    })
}

fn adjudicate_admit_close_mode(
    ctx: &CloseTurnContext,
    target: &TaskSnapshot,
    v: ValidatedCloseTurnOwnership,
) -> Result<AdjudicatedCloseTurnConservation, KernelError> {
    let verified_review_receipt_id = evaluate_close_conservation(
        target,
        logic::and(v.closing_self, v.is_shared_main_session),
        &v.outcome,
        v.effective_delivery_outcome,
        v.unsettled_inbound_ticket_id.as_deref(),
        &ctx.live_child_ids,
        &ctx.live_outgoing_ticket_ids,
        v.delivery_facts,
        v.delivery_facts_error.as_deref(),
    )?;
    let derived_delivery_outcome = derive_verified_delivery_outcome(
        &v.outcome,
        &verified_review_receipt_id,
        v.effective_delivery_outcome,
    );
    Ok(AdjudicatedCloseTurnConservation {
        mode: v.mode,
        task: v.task,
        closing_self: v.closing_self,
        holder: v.holder,
        effect: CloseTurnEffectKind::Close,
        ui_conclusion_outcome: v.outcome.clone(),
        outcome: v.outcome,
        summary: v.summary,
        user_summary: v.user_summary,
        explicit_user_summary_provided: v.explicit_user_summary_provided,
        user_reply: v.user_reply,
        stop_reason: None,
        next_step: None,
        parsed_delivery_outcome: v.parsed_delivery_outcome,
        effective_delivery_outcome: derived_delivery_outcome,
        checkpoint_title: v.checkpoint_title,
        close_roles: v.close_roles,
        turn_end_task_status: Some(TaskStatus::Succeeded),
        review_breaker_escalated: false,
        explicit_verdict: v.explicit_verdict,
        verified_review_report_path: v.verified_review_report_path,
        reviewed_delivery_version: v.reviewed_delivery_version,
        verified_review_receipt_id,
        wait_since_board_seq: v.wait_since_board_seq,
        wake_on_board: v.wake_on_board,
        parent_prior_valid_rejection_count: v.parent_prior_valid_rejection_count,
    })
}

fn prefix_breaker_tag(text: String, tag: &str) -> String {
    let already_tagged = text.contains("熔断");
    mux::mux2_lazy(
        already_tagged,
        (text, tag),
        |(t, _)| t,
        |(t, prefix)| format!("{prefix}{t}"),
    )
}

fn adjudicate_turn_end_mode(
    ctx: &CloseTurnContext,
    target: &TaskSnapshot,
    v: ValidatedCloseTurnOwnership,
) -> Result<AdjudicatedCloseTurnConservation, KernelError> {
    let non_succeeded_with_live_children = logic::and(
        logic::not(cmp::eq(v.outcome.as_str(), "succeeded")),
        logic::not(ctx.live_child_ids.is_empty()),
    );
    mux::mux2_lazy(
        non_succeeded_with_live_children,
        (target, &ctx.live_child_ids, v.outcome.as_str()),
        |(tgt, c_ids, out)| {
            Err(KernelError::Invalid(format_agent_error(
                AgentErrorCode::LiveChildrenBlockClose,
                &format!(
                    "拒绝结束任务 {}（outcome={}）：仍有 {} 个在途子任务（{}）存活，不可通过 turn.end(outcome=failed/stopped) 使 Leader 消失；若需休眠等待子任务请使用 outcome=\"succeeded\"，若需终止整棵任务树请使用 task.stop。",
                    tgt.task_id,
                    out,
                    c_ids.len(),
                    c_ids.join(", ")
                ),
            )))
        },
        |_| Ok(()),
    )?;
    let is_design_agent = target.is_design_member();
    let holder_turn_policy =
        lookup_role_policy_for_key(&v.holder, target.policy_subagent_role(), is_design_agent);
    let effect = map_turn_end_effect(TurnEndEffect::resolve(
        v.should_rollback,
        v.has_inflight_delegations,
        holder_turn_policy.self_closes_on_turn_end,
        v.is_shared_main_session,
    ));

    let review_round =
        summarize_valid_review_round(&target.review_receipts, Some(target.task_id.as_str()));
    let subject_to_breaker = logic::and3(
        logic::not(v.should_rollback),
        cmp::eq(v.outcome.as_str(), "succeeded"),
        logic::not(v.has_inflight_delegations),
    );
    let breaker_action = evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
        surface: ReviewCircuitBreakerSurface::TurnEnd,
        current_delivery_version: target.delivery_version,
        latest_reviewed_delivery_version: review_round.latest_reviewed_delivery_version,
        latest_valid_verdict: review_round.latest_valid_verdict,
        valid_rejection_count: review_round.valid_rejection_count,
        requires_engineering_review: logic::and(
            v.requires_engineering_review,
            subject_to_breaker,
        ),
        subject_to_breaker,
        has_valid_escalation_recipient: v.has_valid_review_escalation_recipient,
    })
    .map_err(KernelError::Invalid)?;

    mux::require(
        cmp::ne(
            breaker_action,
            ReviewCircuitBreakerAction::DenyTurnEndNoRecipient,
        ),
        "BREAKER_NO_RECIPIENT",
    )
    .map_err(|_| {
        KernelError::Invalid(format_review_circuit_breaker_error(
            breaker_action,
            review_round.valid_rejection_count,
        ))
    })?;

    let is_allow = cmp::eq(breaker_action, ReviewCircuitBreakerAction::Allow);
    let is_escalate = cmp::eq(
        breaker_action,
        ReviewCircuitBreakerAction::EscalateTurnEndAsFailed,
    );
    mux::require(logic::or(is_allow, is_escalate), "BREAKER_UNEXPECTED").map_err(|_| {
        KernelError::Invalid(format_agent_error(
            AgentErrorCode::OperationFailed,
            &format!("unexpected review circuit-breaker action on turn.end: {breaker_action:?}"),
        ))
    })?;

    let (outcome, summary, user_summary, review_breaker_escalated) = mux::mux2_lazy(
        is_escalate,
        (
            v.outcome,
            v.summary,
            v.user_summary,
            review_round.valid_rejection_count,
        ),
        |(_, sum, usum, rej_cnt)| {
            let tag = format!("[审查满 {} 轮熔断上交裁决] ", rej_cnt);
            (
                "failed".to_string(),
                prefix_breaker_tag(sum, &tag),
                prefix_breaker_tag(usum, &tag),
                true,
            )
        },
        |(out, sum, usum, _)| (out, sum, usum, false),
    );

    let is_memory_background = logic::or(
        target
            .dispatch_purpose
            .as_ref()
            .is_some_and(|dp| lookup_dispatch_purpose_policy(dp.kind).is_memory_background),
        holder_turn_policy.self_closes_on_turn_end,
    );
    let has_agent_creator = logic::or(
        target.creator_id.as_deref().is_some_and(|c| {
            logic::and3(
                logic::not(c.trim().is_empty()),
                cmp::ne(c, v.holder.as_str()),
                cmp::ne(c, "user"),
            )
        }),
        is_memory_background,
    );
    let has_parent_task = logic::or(
        cmp::is_some(&parse_gate::first_non_empty(&[target
            .parent_task_id
            .as_deref()])),
        cmp::is_some(&target.subagent_role),
    );
    let turn_end_task_status = evaluate_turn_end_standby(
        &outcome,
        v.has_inflight_delegations,
        target.requires_manager_acceptance,
    );
    evaluate_turn_end_conservation_table(TurnEndConservationFacts {
        should_rollback: v.should_rollback,
        is_design_agent,
        is_closed: cmp::eq(target.stage, Some(TaskStage::Closed)),
        has_parent_or_subagent: has_parent_task,
        has_agent_creator,
        has_inflight_delegations: v.has_inflight_delegations,
    })
    .map_err(KernelError::Invalid)?;

    let is_user_facing_top_level =
        is_user_facing_top_level_task(target, &v.holder, v.closing_self);
    let idle_verdict =
        evaluate_user_facing_turn_end_idle_delivery(UserFacingTurnEndIdleDeliveryFacts {
            is_user_facing_top_level,
            effect_is_idle: cmp::eq(effect, CloseTurnEffectKind::Idle),
            is_already_closed: cmp::eq(target.stage, Some(TaskStage::Closed)),
            has_explicit_user_summary: v.explicit_user_summary_provided,
        });
    mux::require(
        cmp::eq(idle_verdict, UserFacingTurnEndIdleDeliveryVerdict::Allow),
        "SILENT_IDLE_YIELD",
    )
    .map_err(|_| {
        KernelError::Invalid(format_agent_error(
            AgentErrorCode::MissingRequiredSummary,
            "无在途子任务、后台命令或定时器等待时，严禁不传 `userSummary` 静默调用 `turn.end` 停止！若需人类二选一/拍板请调用 `ask.user`；若任务已完成或受阻要结案请调用 `task.close(taskId=\"\", outcome=..., stopReason=..., nextStep=..., userReply=\"...\")`；若确需阶段性待命请显式传入面向用户的完整 `userSummary`。",
        ))
    })?;

    let verified_review_receipt_id = mux::mux2_lazy(
        cmp::eq(effect, CloseTurnEffectKind::Close),
        (
            target,
            v.is_shared_main_session,
            outcome.as_str(),
            v.effective_delivery_outcome,
            v.unsettled_inbound_ticket_id.as_deref(),
            &ctx.live_child_ids,
            &ctx.live_outgoing_ticket_ids,
            v.delivery_facts,
            v.delivery_facts_error.as_deref(),
        ),
        |(t, shared, out, eff_out, unsettled, kids, tkts, d_facts, d_err)| {
            evaluate_close_conservation(
                t, shared, out, eff_out, unsettled, kids, tkts, d_facts, d_err,
            )
        },
        |_| Ok(None),
    )?;

    Ok(AdjudicatedCloseTurnConservation {
        mode: v.mode,
        task: v.task,
        closing_self: v.closing_self,
        holder: v.holder,
        effect,
        ui_conclusion_outcome: outcome.clone(),
        outcome,
        summary,
        user_summary,
        explicit_user_summary_provided: v.explicit_user_summary_provided,
        user_reply: v.user_reply,
        stop_reason: None,
        next_step: None,
        parsed_delivery_outcome: v.parsed_delivery_outcome,
        effective_delivery_outcome: v.effective_delivery_outcome,
        checkpoint_title: v.checkpoint_title,
        close_roles: v.close_roles,
        turn_end_task_status,
        review_breaker_escalated,
        explicit_verdict: v.explicit_verdict,
        verified_review_report_path: v.verified_review_report_path,
        reviewed_delivery_version: v.reviewed_delivery_version,
        verified_review_receipt_id,
        wait_since_board_seq: v.wait_since_board_seq,
        wake_on_board: v.wake_on_board,
        parent_prior_valid_rejection_count: v.parent_prior_valid_rejection_count,
    })
}

/// Step 2 of `s4_task_close_turn`: adjudicates `CROSS_OBJECT_EXIT_TABLE` (user-facing close
/// delivery, ticket conservation, review circuit breaker, turn-end conservation) and
/// `adjudicate_engineering_delivery_acceptance`.
fn adjudicate_close_turn_conservation(
    ctx: &CloseTurnContext,
    validated_res: Result<ValidatedCloseTurnOwnership, KernelError>,
) -> Result<Result<AdjudicatedCloseTurnConservation, KernelError>, String> {
    Ok(validated_res.and_then(|v| {
        let target = ctx
            .target_task
            .as_ref()
            .ok_or_else(|| KernelError::UnknownTask(v.task.task_id().to_string()))?;
        let mode_row = lut::lookup_unique(CLOSE_TURN_CONSERVATION_MODE_TABLE, |r| {
            cmp::eq(r.mode, v.mode)
        })
        .expect("CLOSE_TURN_CONSERVATION_MODE_TABLE covers every CloseTurnMode");
        (mode_row.run)(ctx, target, v)
    }))
}

fn plan_close_or_admit_side_effects(
    _target: &TaskSnapshot,
    a: AdjudicatedCloseTurnConservation,
) -> Result<AdmittedCloseTurn, KernelError> {
    let effective_user_delivery =
        parse_gate::first_non_empty_or(&[a.user_reply.as_deref()], a.summary.as_str())
            .to_string();
    Ok(AdmittedCloseTurn {
        mode: a.mode,
        task: a.task,
        closing_self: a.closing_self,
        effect: a.effect,
        ui_conclusion_outcome: a.ui_conclusion_outcome,
        outcome: a.outcome,
        summary: a.summary,
        user_summary: a.user_summary,
        explicit_user_summary_provided: a.explicit_user_summary_provided,
        effective_user_delivery,
        stop_reason: a.stop_reason,
        next_step: a.next_step,
        parsed_delivery_outcome: a.parsed_delivery_outcome,
        effective_delivery_outcome: a.effective_delivery_outcome,
        close_roles: a.close_roles,
        turn_end_task_status: a.turn_end_task_status,
        review_breaker_escalated: false,
        explicit_verdict: a.explicit_verdict,
        verified_review_report_path: a.verified_review_report_path,
        reviewed_delivery_version: a.reviewed_delivery_version,
        verified_review_receipt_id: a.verified_review_receipt_id,
        wait_since_board_seq: None,
        wake_on_board: None,
        hybrid_handoff: CloseTurnHybridHandoffAction::NotApplicable,
        auto_project_name: None,
        emit_user_chat: false,
        update_in_memory_task: true,
        retain_from_queue: false,
        check_board_lost_wakeup: false,
        post_review_ok_board_message: false,
    })
}

fn evaluate_turn_end_hybrid_handoff(
    target: &TaskSnapshot,
    a: &AdjudicatedCloseTurnConservation,
) -> Result<CloseTurnHybridHandoffAction, KernelError> {
    let actor_role = HybridHandoffActorRole::from_subagent_role(target.subagent_role);
    let eligible_actor = logic::and(
        cmp::eq(a.effect, CloseTurnEffectKind::Return),
        cmp::ne(actor_role, HybridHandoffActorRole::Other),
    );
    mux::mux2_lazy(
        eligible_actor,
        (target, a, actor_role),
        |(tgt, adj, role)| {
            let parent_tid =
                parse_gate::first_non_empty(&[tgt.parent_task_id.as_deref()])
                    .map(ToString::to_string);
            let adds_valid_rejection = logic::all(&[
                cmp::eq(role, HybridHandoffActorRole::Reviewer),
                cmp::is_some(&parent_tid),
                cmp::eq(adj.outcome.as_str(), "succeeded"),
                cmp::eq(adj.explicit_verdict.as_deref(), Some("rejected")),
                cmp::is_some(&adj.verified_review_report_path),
            ]);
            let rejection_breaker_tripped = cmp::ge(
                adj.parent_prior_valid_rejection_count + usize::from(adds_valid_rejection),
                ha_types::MAX_REVIEW_REJECT_ROUNDS,
            );
            let action = evaluate_hybrid_board_handoff(HybridBoardHandoffFacts {
                actor_role: role,
                outcome_succeeded: cmp::eq(adj.outcome.as_str(), "succeeded"),
                delivery_outcome_pending_review: cmp::eq(
                    adj.effective_delivery_outcome,
                    Some(DeliveryOutcome::ExecutedPendingReview),
                ),
                review_verdict: HybridReviewVerdict::from_opt(adj.explicit_verdict.as_deref()),
                rejection_breaker_tripped,
            })
            .map_err(KernelError::Invalid)?;

            Ok(mux::mux2_owned(
                cmp::eq(action, HybridBoardHandoffAction::WakeLeader),
                CloseTurnHybridHandoffAction::WakeLeader {
                    target_task_id: parent_tid,
                    rejection_breaker_tripped,
                },
                CloseTurnHybridHandoffAction::NotApplicable,
            ))
        },
        |_| Ok(CloseTurnHybridHandoffAction::NotApplicable),
    )
}

fn plan_turn_end_side_effects(
    target: &TaskSnapshot,
    a: AdjudicatedCloseTurnConservation,
) -> Result<AdmittedCloseTurn, KernelError> {
    let holder_turn_policy = lookup_role_policy_for_key(
        &a.holder,
        target.policy_subagent_role(),
        target.is_design_member(),
    );
    let hybrid_handoff = evaluate_turn_end_hybrid_handoff(target, &a)?;

    let ckpt_title = a.checkpoint_title.as_deref().or(Some(a.summary.as_str()));
    let auto_project_name = target
        .project_id
        .as_deref()
        .and_then(|_| derive_auto_project_name(ckpt_title, None, &target.title));
    let summary_fallback = a.summary.clone();
    let user_summary = mux::mux2_owned(
        holder_turn_policy.can_emit_user_chat,
        a.user_summary,
        summary_fallback,
    );
    let emit_user_chat = logic::and(
        cmp::is_some(&parse_gate::first_non_empty(&[Some(
            user_summary.as_str(),
        )])),
        holder_turn_policy.can_emit_user_chat,
    );
    let side_flags = lut::lookup_unique(CLOSE_TURN_EFFECT_SIDE_FLAGS_TABLE, |r| {
        cmp::eq(r.effect, a.effect)
    })
    .expect("CLOSE_TURN_EFFECT_SIDE_FLAGS_TABLE covers every CloseTurnEffectKind");
    let post_review_ok_board_message = logic::and(
        cmp::eq(a.effect, CloseTurnEffectKind::Return),
        cmp::eq(a.explicit_verdict.as_deref(), Some("ok")),
    );

    Ok(AdmittedCloseTurn {
        mode: a.mode,
        task: a.task,
        closing_self: a.closing_self,
        effect: a.effect,
        ui_conclusion_outcome: a.ui_conclusion_outcome,
        outcome: a.outcome,
        summary: a.summary,
        user_summary: user_summary.clone(),
        explicit_user_summary_provided: a.explicit_user_summary_provided,
        effective_user_delivery: user_summary,
        stop_reason: a.stop_reason,
        next_step: a.next_step,
        parsed_delivery_outcome: a.parsed_delivery_outcome,
        effective_delivery_outcome: a.effective_delivery_outcome,
        close_roles: a.close_roles,
        turn_end_task_status: a.turn_end_task_status,
        review_breaker_escalated: a.review_breaker_escalated,
        explicit_verdict: a.explicit_verdict,
        verified_review_report_path: a.verified_review_report_path,
        reviewed_delivery_version: a.reviewed_delivery_version,
        verified_review_receipt_id: a.verified_review_receipt_id,
        wait_since_board_seq: a.wait_since_board_seq,
        wake_on_board: a.wake_on_board,
        hybrid_handoff,
        auto_project_name,
        emit_user_chat,
        update_in_memory_task: side_flags.update_in_memory_task,
        retain_from_queue: side_flags.retain_from_queue,
        check_board_lost_wakeup: side_flags.check_board_lost_wakeup,
        post_review_ok_board_message,
    })
}

/// Step 3 of `s4_task_close_turn`: plans delegation returns, hybrid Swarm-Board peer handoffs,
/// project auto-naming, queue retention, and user chat notification side effects.
fn plan_close_turn_side_effects(
    ctx: &CloseTurnContext,
    adj_res: Result<AdjudicatedCloseTurnConservation, KernelError>,
) -> Result<Result<AdmittedCloseTurn, KernelError>, String> {
    Ok(adj_res.and_then(|a| {
        let target = ctx
            .target_task
            .as_ref()
            .ok_or_else(|| KernelError::UnknownTask(a.task.task_id().to_string()))?;
        let mode_row = lut::lookup_unique(CLOSE_TURN_SIDE_EFFECT_MODE_TABLE, |r| {
            cmp::eq(r.mode, a.mode)
        })
        .expect("CLOSE_TURN_SIDE_EFFECT_MODE_TABLE covers every CloseTurnMode");
        (mode_row.run)(target, a)
    }))
}

/// Compile-time wired S4 Task close / turn-end / delegation-return chip (`S4TaskCloseTurn`).
#[compile_chips(typed)]
pub fn s4_task_close_turn<'a>(
) -> impl CompositeChip<CloseTurnContext, CloseTurnRequest<'a>, Result<AdmittedCloseTurn, KernelError>> {
    StaticChain::bind_chips(
        "S4TaskCloseTurn",
        "close_turn_request",
        "admitted_close_turn",
        [
            Chip::new(
                "ValidateCloseTurnOwnership",
                "close_turn_request",
                "validated_close_turn_ownership",
                Effect::Pure,
                validate_close_turn_ownership,
            ),
            Chip::new(
                "AdjudicateCloseTurnConservation",
                "validated_close_turn_ownership",
                "adjudicated_close_turn_conservation",
                Effect::Pure,
                adjudicate_close_turn_conservation,
            ),
            Chip::new(
                "PlanCloseTurnSideEffects",
                "adjudicated_close_turn_conservation",
                "admitted_close_turn",
                Effect::Pure,
                plan_close_turn_side_effects,
            ),
        ],
    )
}
