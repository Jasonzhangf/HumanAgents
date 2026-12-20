use super::*;
use crate::review_op::{
    close_turn_report_file_fact_to_review, review_acceptance_failure_kind_to_engineering,
};


// ---------------------------------------------------------------------------
// 4. S4_TASK_CLOSE_TURN
//    ValidateCloseTurnOwnership -> AdjudicateCloseTurnConservation -> PlanCloseTurnSideEffects
// ---------------------------------------------------------------------------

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
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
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
    let has_parent = target
        .parent_task_id
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    let target_owner_key = target
        .agent_key
        .as_deref()
        .or(target.current_owner.as_deref())
        .unwrap_or(holder);
    let target_role = ConsoleAgentRole::from_agent_key(target_owner_key);
    let chat_source = classify_task_conclusion_chat_source(
        target_role,
        target.subagent_role.is_some(),
        has_parent,
        is_internal_ticket_task,
    );
    closing_self
        && !target.is_design_member()
        && !target.is_memory_background()
        && !target.is_system_diagnostic()
        && chat_source == SessionChatSource::ExplicitUserFacingConclusion
}

fn map_turn_end_effect(effect: TurnEndEffect) -> CloseTurnEffectKind {
    match effect {
        TurnEndEffect::Rollback => CloseTurnEffectKind::Rollback,
        TurnEndEffect::Wait => CloseTurnEffectKind::Wait,
        TurnEndEffect::Close => CloseTurnEffectKind::Close,
        TurnEndEffect::Idle => CloseTurnEffectKind::Idle,
        TurnEndEffect::Return => CloseTurnEffectKind::Return,
    }
}

/// Step 1 of `s4_task_close_turn`: validates target identity, turn ownership epoch,
/// close authority (`can_actor_close_task`), and Reviewer report contracts.
fn validate_close_turn_ownership<'a>(
    ctx: &CloseTurnContext,
    req: CloseTurnRequest<'a>,
) -> Result<Result<ValidatedCloseTurnOwnership, KernelError>, String> {
    Ok((|| -> Result<ValidatedCloseTurnOwnership, KernelError> {
        let target = match ctx.target_task.as_ref() {
            Some(t) => t,
            None => {
                return Err(match req.mode {
                    CloseTurnMode::TaskClose => {
                        let detail = if req.target_task_id.trim() == req.holder.trim() {
                            format!(
                                "unknown task: {}（这是你的 agentKey 而非 taskId；关闭当前自身任务请省略 taskId 或传 taskId=\"\"）",
                                req.target_task_id
                            )
                        } else {
                            format!("unknown task: {}", req.target_task_id)
                        };
                        KernelError::Invalid(format_agent_error(
                            AgentErrorCode::ResourceNotFound,
                            &detail,
                        ))
                    }
                    CloseTurnMode::AdmitClose | CloseTurnMode::TurnEnd => {
                        KernelError::UnknownTask(req.target_task_id.to_string())
                    }
                });
            }
        };

        let closing_self = target.task_id == req.caller_task_id;
        if req.mode == CloseTurnMode::TurnEnd {
            let allow_review_handoff_resume = ctx.has_committed_review_handoff
                && closing_self
                && crate::shared_chips::shared_actor_role_identity("", target.subagent_role, false).is_reviewer;
            if let Some(ref expected) = ctx.expected_turn_snapshot {
                if expected.task_id != target.task_id {
                    return Err(KernelError::Invalid(
                        "turn snapshot belongs to another task".into(),
                    ));
                }
                if !allow_review_handoff_resume {
                    if target.owner_epoch != expected.owner_epoch {
                        return Err(KernelError::CasConflict {
                            task_id: target.task_id.clone(),
                            expected: expected.owner_epoch,
                            actual: target.owner_epoch,
                        });
                    }
                    if target.current_owner != expected.current_owner {
                        return Err(KernelError::Invalid(format!(
                            "任务 {} 的执行权已变更。",
                            target.task_id
                        )));
                    }
                }
            }
        }

        let task = TaskExecutionRef::new(
            &target.task_id,
            ProjectScopeId::parse_optional(target.project_id.as_deref()),
        )
        .map_err(KernelError::Invalid)?;
        let outcome = req.outcome.trim().to_string();

        match req.mode {
            CloseTurnMode::TaskClose => {
                if appsdk_table_engine::find_rule(TASK_OUTCOME_CLASSIFICATION_TABLE, |row| {
                    row.outcome == outcome
                })
                .map_err(|code| KernelError::Invalid(format!("TASK_OUTCOME_CLASSIFICATION_TABLE error: {code}")))?
                .is_none()
                {
                    return Err(KernelError::Invalid(format_agent_error(
                        AgentErrorCode::InvalidInput,
                        &format!("非法 task.close outcome: {outcome}"),
                    )));
                }
                let summary = req.raw_summary
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .ok_or_else(|| {
                        KernelError::Invalid(format_agent_error(
                            AgentErrorCode::MissingRequiredSummary,
                            "没有 summary 不可以停止/关闭任务：调用 task.close 必须提供非空 summary（说明目标、过程与结果），以写入最终 checkpoint 并推进显式会话总结。",
                        ))
                    })?;

                let holder_policy = lookup_role_policy_for_key(req.holder, None, false);
                let has_manager_authority = match holder_policy.close_authority_scope {
                    TaskCloseAuthorityScope::GlobalAdmin => true,
                    TaskCloseAuthorityScope::ProjectAdmin => {
                        !project_id_from_agent_key(req.holder).is_empty()
                            && ctx.target_belongs_to_holder_project
                    }
                    TaskCloseAuthorityScope::SelfOrCreatorOnly => false,
                };
                let close_roles = if has_manager_authority {
                    vec![TaskAuthorityRole::Admin]
                } else {
                    Vec::new()
                };
                if !can_actor_close_task(target, req.holder, &close_roles) {
                    return Err(KernelError::TaskCloseForbidden {
                        task_id: target.task_id.clone(),
                        caller_id: req.holder.to_string(),
                    });
                }

                let parsed_delivery_outcome =
                    parse_close_turn_delivery_outcome(req.raw_delivery_outcome)?;
                let parsed_stop_reason = parse_close_stop_reason(req.raw_stop_reason)?;
                let next_step = req
                    .raw_next_step
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                let effective_delivery_outcome = if outcome == "succeeded" {
                    parsed_delivery_outcome.or(target.delivery_outcome)
                } else {
                    Some(DeliveryOutcome::Rejected)
                };

                Ok(ValidatedCloseTurnOwnership {
                    mode: req.mode,
                    task,
                    closing_self,
                    holder: req.holder.to_string(),
                    outcome,
                    summary: summary.clone(),
                    user_summary: summary,
                    explicit_user_summary_provided: req
                        .user_reply
                        .map(str::trim)
                        .is_some_and(|s| !s.is_empty()),
                    user_reply: req.user_reply
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string),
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
            CloseTurnMode::AdmitClose => {
                let summary = req.raw_summary
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_string();
                let parsed_delivery_outcome =
                    parse_close_turn_delivery_outcome(req.raw_delivery_outcome)?;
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
            CloseTurnMode::TurnEnd => {
                let explicit_verdict = req.explicit_verdict
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_ascii_lowercase);
                let is_reviewer_turn =
                    crate::shared_chips::shared_actor_role_identity("", target.subagent_role, false)
                        .is_reviewer;
                let requires_review_report = target
                    .dispatch_purpose
                    .as_ref()
                    .map(|dp| lookup_dispatch_purpose_policy(dp.kind).requires_review_report)
                    .unwrap_or(true);
                let mut verified_review_report_path: Option<String> = None;
                let mut reviewed_delivery_version: Option<u64> = None;

                if is_reviewer_turn
                    && requires_review_report
                    && outcome == "succeeded"
                    && !ctx.has_inflight_delegations
                {
                    let has_explicit_verdict =
                        resolve_review_verdict(explicit_verdict.as_deref(), &outcome)
                            .map_err(KernelError::Invalid)?
                            .is_some();
                    if !has_explicit_verdict {
                        return Err(KernelError::Invalid(format_agent_error(
                            AgentErrorCode::InvalidInput,
                            "独立 Review 契约拒绝：Reviewer 调用 turn.end 必须显式传入 verdict=\"ok\" 或 verdict=\"rejected\"。",
                        )));
                    }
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
                    reviewed_delivery_version = report_event.reviewed_delivery_version;
                    if report_event.reviewed_task_id.as_deref() != target.parent_task_id.as_deref()
                        || reviewed_delivery_version.is_none()
                    {
                        return Err(KernelError::Invalid(format_agent_error(
                            AgentErrorCode::ErpReviewReceiptMissing,
                            "review.report_written 缺少与 Reviewer 父任务匹配的交付版本绑定。",
                        )));
                    }
                    let verified = match ctx.probed_report_file.clone() {
                        Some(Ok(path)) => path,
                        Some(Err(err)) => {
                            return Err(KernelError::Invalid(format_agent_error(
                                AgentErrorCode::ErpReviewReceiptMissing,
                                &err,
                            )));
                        }
                        None => {
                            return Err(KernelError::Invalid(format_agent_error(
                                AgentErrorCode::ErpReviewReceiptMissing,
                                "review.report_written 缺少报告校验事实。",
                            )));
                        }
                    };
                    verified_review_report_path = Some(verified);
                }

                let summary = req.raw_summary
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .ok_or_else(|| {
                        KernelError::Invalid(format_agent_error(
                            AgentErrorCode::MissingRequiredSummary,
                            "交还 Ticket/任务时必须携带非空 summary 字段（包含目标、结果与证据），严禁空摘要交回。",
                        ))
                    })?;
                let explicit_user_summary_provided = req
                    .user_reply
                    .map(str::trim)
                    .is_some_and(|s| !s.is_empty());
                let user_summary = req.user_reply
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&summary)
                    .to_string();
                let wake_on_board = match req.raw_wake_on_board
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(v) => match v.to_ascii_lowercase().as_str() {
                        "mentions" | "mentions_only" => Some("mentions".to_string()),
                        "any" | "all" => Some("any".to_string()),
                        _ => {
                            return Err(KernelError::Invalid(format_agent_error(
                                AgentErrorCode::InvalidInput,
                                &format!("wakeOn 仅支持 mentions 或 any，收到 `{v}`。"),
                            )));
                        }
                    },
                    None => None,
                };
                let parsed_delivery_outcome =
                    parse_close_turn_delivery_outcome(req.raw_delivery_outcome)?;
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
        }
    })())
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
    evaluate_task_close_ticket_conservation_table(TaskCloseTicketConservationFacts {
        outcome_is_succeeded: outcome == "succeeded",
        is_self_shared_main_session,
        has_unsettled_unlinked_inbound_ticket: unsettled_inbound_ticket_id.is_some(),
        active_ticket_id: unsettled_inbound_ticket_id,
    })
    .map_err(KernelError::Invalid)?;

    if outcome != "succeeded" {
        return Ok(None);
    }

    if !live_child_ids.is_empty() || !live_outgoing_ticket_ids.is_empty() {
        let mut parts = Vec::new();
        if !live_child_ids.is_empty() {
            parts.push(format!(
                "{} 个在途子任务（{}）",
                live_child_ids.len(),
                live_child_ids.join(", ")
            ));
        }
        if !live_outgoing_ticket_ids.is_empty() {
            parts.push(format!(
                "{} 个未结案跨项目 Ticket（{}）",
                live_outgoing_ticket_ids.len(),
                live_outgoing_ticket_ids.join(", ")
            ));
        }
        return Err(KernelError::Invalid(format_agent_error(
            AgentErrorCode::LiveChildrenBlockClose,
            &format!(
                "拒绝过早关闭任务 {}：仍有 {} 尚未完成或收口。严禁在子任务（含独立 review）或跨项目 Ticket 尚在途时将父任务标为 succeeded 关闭；请等待所有回执返回后再验收关闭，或先显式停止/退回不再需要的在途项。",
                target.task_id,
                parts.join("、")
            ),
        )));
    }

    if let Some(err) = delivery_facts_error {
        return Err(KernelError::Invalid(
            EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: EngineeringAcceptanceFailureKind::DecisionTableMismatch,
                reason: err.to_string(),
            }
            .into_result()
            .unwrap_err(),
        ));
    }

    let Some(facts) = delivery_facts else {
        return Ok(None);
    };
    let dispatch_review_policy = resolve_dispatch_review_policy(
        target.canonical_dispatch_kind.as_deref(),
        target.task_kind,
        facts.ticket_kind.as_deref(),
    )
    .map_err(|reason| {
        KernelError::Invalid(
            EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: EngineeringAcceptanceFailureKind::DecisionTableMismatch,
                reason,
            }
            .into_result()
            .unwrap_err(),
        )
    })?;

    let delegated_children = match facts.delegated_children {
        CloseTurnDelegatedChildrenFact::NotApplicable => {
            DelegatedChildrenAcceptanceFact::NotApplicable
        }
        CloseTurnDelegatedChildrenFact::AllPassed { verified_receipt } => {
            DelegatedChildrenAcceptanceFact::AllPassed { verified_receipt }
        }
        CloseTurnDelegatedChildrenFact::Failed { kind, reason } => {
            DelegatedChildrenAcceptanceFact::Failed {
                kind: review_acceptance_failure_kind_to_engineering(kind),
                reason,
            }
        }
    };
    let round_summary =
        summarize_valid_review_round(&target.review_receipts, Some(target.task_id.as_str()));
    let latest_receipt = facts.latest_receipt.map(|receipt| ReceiptVerificationFact {
        receipt,
        report_fact: close_turn_report_file_fact_to_review(facts.latest_receipt_report_fact),
    });
    let label = format!("任务 `{}`", target.task_id);
    let verdict = adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
        consumer: AcceptanceConsumer::TaskCloseSucceeded,
        subject_label: &label,
        target_task_id: Some(target.task_id.as_str()),
        requires_engineering_review: facts.requires_engineering_review,
        review_tier: facts.review_tier,
        dispatch_review_policy,
        delivery_outcome: effective_delivery_outcome,
        has_code_or_file_changes: facts.has_code_or_file_changes,
        has_live_children_or_delegations: facts.has_live_children_or_delegations,
        current_delivery_version: target.delivery_version,
        rejected_rounds: round_summary.valid_rejection_count,
        latest_receipt,
        delegated_children,
    });
    verdict
        .into_result()
        .map(|receipt| receipt.map(|r| r.receipt_id))
        .map_err(KernelError::Invalid)
}

/// Step 2 of `s4_task_close_turn`: adjudicates `CROSS_OBJECT_EXIT_TABLE` (user-facing close
/// delivery, ticket conservation, review circuit breaker, turn-end conservation) and
/// `adjudicate_engineering_delivery_acceptance`.
fn adjudicate_close_turn_conservation(
    ctx: &CloseTurnContext,
    validated_res: Result<ValidatedCloseTurnOwnership, KernelError>,
) -> Result<Result<AdjudicatedCloseTurnConservation, KernelError>, String> {
    let v = match validated_res {
        Ok(v) => v,
        Err(err) => return Ok(Err(err)),
    };
    Ok((|| -> Result<AdjudicatedCloseTurnConservation, KernelError> {
        let target = ctx
            .target_task
            .as_ref()
            .ok_or_else(|| KernelError::UnknownTask(v.task.task_id().to_string()))?;
        match v.mode {
            CloseTurnMode::TaskClose => {
                let is_user_facing_top_level =
                    is_user_facing_top_level_task(target, &v.holder, v.closing_self);
                match evaluate_user_facing_task_close_delivery(UserFacingTaskCloseDeliveryFacts {
                    is_user_facing_top_level,
                    outcome_is_succeeded: v.outcome == "succeeded",
                    has_user_reply: v.user_reply.is_some(),
                }) {
                    UserFacingTaskCloseDeliveryVerdict::Allow => {}
                    UserFacingTaskCloseDeliveryVerdict::RejectMissingUserReply => {
                        return Err(KernelError::Invalid(format_agent_error(
                            AgentErrorCode::MissingRequiredSummary,
                            "显式 Agent / CEO 关闭顶层任务（无论 succeeded / stopped / failed）都必须提供完整 userReply，说明做了什么、为什么停止/受阻以及下一步动作；严禁仅传内部 summary 静默关闭。",
                        )));
                    }
                    UserFacingTaskCloseDeliveryVerdict::RejectUserReplyOnNonUserFacingTask => {
                        return Err(KernelError::Invalid(format_agent_error(
                            AgentErrorCode::InvalidInput,
                            &format!(
                                "禁止向非用户顶层任务（{}）传递 userReply，避免面向用户的交付正文被写入内部 checkpoint 而用户不可见；如需向用户交付并结束本轮，请直接调用 task.close(taskId=\"\", outcome=\"succeeded\", stopReason=\"completed\", nextStep=\"...\", summary=\"...\", userReply=\"...\") 一次性关闭显式/CEO 主会话（系统会自动级联关闭已交付子任务）；如仅需关闭内部子任务，请不要传 userReply。",
                                target.task_id
                            ),
                        )));
                    }
                }
                let ui_conclusion_outcome = match evaluate_user_facing_close_contract(
                    UserFacingCloseContractFacts {
                        is_user_facing_top_level,
                        outcome: CloseOutcomeKind::from_outcome_str(&v.outcome),
                        stop_reason: v.parsed_stop_reason,
                        has_next_step: v.next_step.is_some(),
                    },
                ) {
                    UserFacingCloseContractVerdict::Allow { ui_outcome } => ui_outcome.to_string(),
                    UserFacingCloseContractVerdict::RejectMissingStopReason => {
                        return Err(KernelError::Invalid(format_agent_error(
                            AgentErrorCode::MissingRequiredSummary,
                            "顶层任务关闭必须显式传入 `stopReason`（`completed` | `blocked` | `failed` | `cancelled`），说明停止原因是任务完成、受阻还是失败。若需人类拍板/二选一，请改用 `ask.user`。",
                        )));
                    }
                    UserFacingCloseContractVerdict::RejectMissingNextStep => {
                        return Err(KernelError::Invalid(format_agent_error(
                            AgentErrorCode::MissingRequiredSummary,
                            "顶层任务关闭必须显式传入非空 `nextStep`，说明下一步行动（如「无需后续动作」或「等待用户确认方案后继续」）。",
                        )));
                    }
                    UserFacingCloseContractVerdict::RejectStopReasonOutcomeMismatch => {
                        return Err(KernelError::Invalid(format_agent_error(
                            AgentErrorCode::InvalidInput,
                            "`outcome` 与 `stopReason` 语义冲突：仅 `outcome=\"succeeded\"` 可配 `stopReason=\"completed\"`；若受阻止损请传 `outcome=\"stopped\"` + `stopReason=\"blocked\"`；若需人类二选一请改用 `ask.user`。",
                        )));
                    }
                };
                match evaluate_top_level_close_delivery_outcome(
                    TopLevelCloseDeliveryOutcomeFacts {
                        is_user_facing_top_level,
                        outcome_is_succeeded: v.outcome == "succeeded",
                        delivery_outcome: v.effective_delivery_outcome,
                    },
                ) {
                    TopLevelCloseDeliveryOutcomeVerdict::Allow => {}
                    TopLevelCloseDeliveryOutcomeVerdict::DenyNonTerminalDeliveryOutcome => {
                        return Err(KernelError::Invalid(format_agent_error(
                            AgentErrorCode::DeliveryOutcomeNotDelivered,
                            "顶层任务 `outcome=\"succeeded\"` 严禁携带未完成/未审查的 `deliveryOutcome`（`executed_pending_review` / `handed_off` / `rejected`）；若阶段未完需人类拍板请改用 `ask.user`，若止损关闭请传 `outcome=\"stopped\"` + `stopReason=\"blocked\"`。",
                        )));
                    }
                }
                let verified_review_receipt_id = evaluate_close_conservation(
                    target,
                    v.closing_self && v.is_shared_main_session,
                    &v.outcome,
                    v.effective_delivery_outcome,
                    v.unsettled_inbound_ticket_id.as_deref(),
                    &ctx.live_child_ids,
                    &ctx.live_outgoing_ticket_ids,
                    v.delivery_facts,
                    v.delivery_facts_error.as_deref(),
                )?;
                let derived_delivery_outcome = if v.outcome == "succeeded"
                    && verified_review_receipt_id.is_some()
                    && v.effective_delivery_outcome != Some(DeliveryOutcome::Rejected)
                {
                    Some(DeliveryOutcome::VerifiedDelivered)
                } else {
                    v.effective_delivery_outcome
                };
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
            CloseTurnMode::AdmitClose => {
                let verified_review_receipt_id = evaluate_close_conservation(
                    target,
                    v.closing_self && v.is_shared_main_session,
                    &v.outcome,
                    v.effective_delivery_outcome,
                    v.unsettled_inbound_ticket_id.as_deref(),
                    &ctx.live_child_ids,
                    &ctx.live_outgoing_ticket_ids,
                    v.delivery_facts,
                    v.delivery_facts_error.as_deref(),
                )?;
                let derived_delivery_outcome = if v.outcome == "succeeded"
                    && verified_review_receipt_id.is_some()
                    && v.effective_delivery_outcome != Some(DeliveryOutcome::Rejected)
                {
                    Some(DeliveryOutcome::VerifiedDelivered)
                } else {
                    v.effective_delivery_outcome
                };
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
            CloseTurnMode::TurnEnd => {
                let is_design_agent = target.is_design_member();
                let holder_turn_policy = lookup_role_policy_for_key(
                    &v.holder,
                    target.subagent_role,
                    is_design_agent,
                );
                let effect = map_turn_end_effect(TurnEndEffect::resolve(
                    v.should_rollback,
                    v.has_inflight_delegations,
                    holder_turn_policy.self_closes_on_turn_end,
                    v.is_shared_main_session,
                ));
                let mut outcome = v.outcome;
                let mut summary = v.summary;
                let mut user_summary = v.user_summary;
                let mut review_breaker_escalated = false;

                let review_round = summarize_valid_review_round(
                    &target.review_receipts,
                    Some(target.task_id.as_str()),
                );
                let subject_to_breaker = !v.should_rollback
                    && outcome == "succeeded"
                    && !v.has_inflight_delegations;
                match evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
                    surface: ReviewCircuitBreakerSurface::TurnEnd,
                    current_delivery_version: target.delivery_version,
                    latest_reviewed_delivery_version: review_round
                        .latest_reviewed_delivery_version,
                    latest_valid_verdict: review_round.latest_valid_verdict,
                    valid_rejection_count: review_round.valid_rejection_count,
                    requires_engineering_review: v.requires_engineering_review && subject_to_breaker,
                    subject_to_breaker,
                    has_valid_escalation_recipient: v.has_valid_review_escalation_recipient,
                })
                .map_err(KernelError::Invalid)?
                {
                    ReviewCircuitBreakerAction::Allow => {}
                    ReviewCircuitBreakerAction::EscalateTurnEndAsFailed => {
                        review_breaker_escalated = true;
                        outcome = "failed".to_string();
                        let tag = format!(
                            "[审查满 {} 轮熔断上交裁决] ",
                            review_round.valid_rejection_count
                        );
                        if !summary.contains("熔断") {
                            summary = format!("{tag}{summary}");
                        }
                        if !user_summary.contains("熔断") {
                            user_summary = format!("{tag}{user_summary}");
                        }
                    }
                    action @ ReviewCircuitBreakerAction::DenyTurnEndNoRecipient => {
                        return Err(KernelError::Invalid(format_review_circuit_breaker_error(
                            action,
                            review_round.valid_rejection_count,
                        )));
                    }
                    unexpected => {
                        return Err(KernelError::Invalid(format_agent_error(
                            AgentErrorCode::OperationFailed,
                            &format!(
                                "unexpected review circuit-breaker action on turn.end: {unexpected:?}"
                            ),
                        )));
                    }
                }

                let is_memory_background = target
                    .dispatch_purpose
                    .as_ref()
                    .is_some_and(|dp| lookup_dispatch_purpose_policy(dp.kind).is_memory_background)
                    || holder_turn_policy.self_closes_on_turn_end;
                let has_agent_creator = target
                    .creator_id
                    .as_deref()
                    .is_some_and(|c| !c.trim().is_empty() && c != v.holder && c != "user")
                    || is_memory_background;
                let has_parent_task = target
                    .parent_task_id
                    .as_deref()
                    .is_some_and(|p| !p.trim().is_empty())
                    || target.subagent_role.is_some();
                let turn_end_task_status = evaluate_turn_end_standby(
                    &outcome,
                    v.has_inflight_delegations,
                    target.requires_manager_acceptance,
                );
                evaluate_turn_end_conservation_table(TurnEndConservationFacts {
                    should_rollback: v.should_rollback,
                    is_design_agent,
                    is_closed: target.stage == Some(TaskStage::Closed),
                    has_parent_or_subagent: has_parent_task,
                    has_agent_creator,
                    has_inflight_delegations: v.has_inflight_delegations,
                })
                .map_err(KernelError::Invalid)?;

                let is_user_facing_top_level =
                    is_user_facing_top_level_task(target, &v.holder, v.closing_self);
                match evaluate_user_facing_turn_end_idle_delivery(
                    UserFacingTurnEndIdleDeliveryFacts {
                        is_user_facing_top_level,
                        effect_is_idle: effect == CloseTurnEffectKind::Idle,
                        is_already_closed: target.stage == Some(TaskStage::Closed),
                        has_explicit_user_summary: v.explicit_user_summary_provided,
                    },
                ) {
                    UserFacingTurnEndIdleDeliveryVerdict::Allow => {}
                    UserFacingTurnEndIdleDeliveryVerdict::RejectSilentIdleYield => {
                        return Err(KernelError::Invalid(format_agent_error(
                            AgentErrorCode::MissingRequiredSummary,
                            "无在途子任务、后台命令或定时器等待时，严禁不传 `userSummary` 静默调用 `turn.end` 停止！若需人类二选一/拍板请调用 `ask.user`；若任务已完成或受阻要结案请调用 `task.close(taskId=\"\", outcome=..., stopReason=..., nextStep=..., userReply=\"...\")`；若确需阶段性待命请显式传入面向用户的完整 `userSummary`。",
                        )));
                    }
                }

                let verified_review_receipt_id = if effect == CloseTurnEffectKind::Close {
                    evaluate_close_conservation(
                        target,
                        v.is_shared_main_session,
                        &outcome,
                        v.effective_delivery_outcome,
                        v.unsettled_inbound_ticket_id.as_deref(),
                        &ctx.live_child_ids,
                        &ctx.live_outgoing_ticket_ids,
                        v.delivery_facts,
                        v.delivery_facts_error.as_deref(),
                    )?
                } else {
                    None
                };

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
        }
    })())
}

/// Step 3 of `s4_task_close_turn`: plans delegation returns, hybrid Swarm-Board peer handoffs,
/// project auto-naming, queue retention, and user chat notification side effects.
fn plan_close_turn_side_effects(
    ctx: &CloseTurnContext,
    adj_res: Result<AdjudicatedCloseTurnConservation, KernelError>,
) -> Result<Result<AdmittedCloseTurn, KernelError>, String> {
    let a = match adj_res {
        Ok(a) => a,
        Err(err) => return Ok(Err(err)),
    };
    Ok((|| -> Result<AdmittedCloseTurn, KernelError> {
        let target = ctx
            .target_task
            .as_ref()
            .ok_or_else(|| KernelError::UnknownTask(a.task.task_id().to_string()))?;
        match a.mode {
            CloseTurnMode::TaskClose | CloseTurnMode::AdmitClose => {
                let effective_user_delivery = a
                    .user_reply
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&a.summary)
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
            CloseTurnMode::TurnEnd => {
                let holder_turn_policy = lookup_role_policy_for_key(
                    &a.holder,
                    target.subagent_role,
                    target.is_design_member(),
                );
                let hybrid_handoff = if a.effect == CloseTurnEffectKind::Return {
                    let actor_role = HybridHandoffActorRole::from_subagent_role(target.subagent_role);
                    if actor_role == HybridHandoffActorRole::Other {
                        CloseTurnHybridHandoffAction::NotApplicable
                    } else {
                        let parent_tid = target
                            .parent_task_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string);
                        let adds_valid_rejection = actor_role == HybridHandoffActorRole::Reviewer
                            && parent_tid.is_some()
                            && a.outcome == "succeeded"
                            && a.explicit_verdict.as_deref() == Some("rejected")
                            && a.verified_review_report_path.is_some();
                        let rejection_breaker_tripped = (a.parent_prior_valid_rejection_count
                            + usize::from(adds_valid_rejection))
                            >= ha_types::MAX_REVIEW_REJECT_ROUNDS;
                        let action = evaluate_hybrid_board_handoff(HybridBoardHandoffFacts {
                            actor_role,
                            outcome_succeeded: a.outcome == "succeeded",
                            delivery_outcome_pending_review: a.effective_delivery_outcome
                                == Some(DeliveryOutcome::ExecutedPendingReview),
                            review_verdict: HybridReviewVerdict::from_opt(
                                a.explicit_verdict.as_deref(),
                            ),
                            rejection_breaker_tripped,
                        })
                        .map_err(KernelError::Invalid)?;

                        match action {
                            HybridBoardHandoffAction::NotApplicable => {
                                CloseTurnHybridHandoffAction::NotApplicable
                            }
                            HybridBoardHandoffAction::WakeLeader => {
                                CloseTurnHybridHandoffAction::WakeLeader {
                                    target_task_id: parent_tid,
                                    rejection_breaker_tripped,
                                }
                            }
                        }
                    }
                } else {
                    CloseTurnHybridHandoffAction::NotApplicable
                };

                let ckpt_title = a.checkpoint_title.as_deref().or(Some(a.summary.as_str()));
                let auto_project_name = target
                    .project_id
                    .as_deref()
                    .and_then(|_| derive_auto_project_name(ckpt_title, None, &target.title));
                let user_summary = if holder_turn_policy.can_emit_user_chat {
                    a.user_summary
                } else {
                    a.summary.clone()
                };
                let emit_user_chat =
                    !user_summary.trim().is_empty() && holder_turn_policy.can_emit_user_chat;
                let update_in_memory_task = matches!(
                    a.effect,
                    CloseTurnEffectKind::Close
                        | CloseTurnEffectKind::Wait
                        | CloseTurnEffectKind::Idle
                );
                let retain_from_queue = a.effect == CloseTurnEffectKind::Idle;
                let check_board_lost_wakeup =
                    matches!(a.effect, CloseTurnEffectKind::Wait | CloseTurnEffectKind::Idle);
                let post_review_ok_board_message = a.effect == CloseTurnEffectKind::Return
                    && a.explicit_verdict.as_deref() == Some("ok");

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
                    update_in_memory_task,
                    retain_from_queue,
                    check_board_lost_wakeup,
                    post_review_ok_board_message,
                })
            }
        }
    })())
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
