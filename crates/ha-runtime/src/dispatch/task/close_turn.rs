use super::{ok_json, KernelToolCtx};
use ha_operators::{
    checkpoint_op::{commit_checkpoint_with_task_status, CommitCheckpointInput},
    fsm::object_coupling_table::TurnEndEffect,
    task_ops::task_close_with_delivery_op,
};
use ha_types::{CompressedCheckpoint, TaskStage};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(super) fn op_task_close(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let tid = ctx.args.trimmed_or("taskId", ctx.task_id);
    let outcome = ctx.args.trimmed_or("outcome", "succeeded");
    if !ha_operators::status_projection_op::TASK_OUTCOME_CLASSIFICATION_TABLE
        .iter().any(|row| row.outcome == outcome)
    {
        return Err(ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::InvalidInput,
            &format!("非法 task.close outcome: {outcome}"),
        ));
    }
    let raw_summary = ctx.args.trimmed("summary").ok_or_else(|| {
        ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::MissingRequiredSummary,
            "没有 summary 不可以停止/关闭任务：调用 task.close 必须提供非空 summary（说明目标、过程与结果），以写入最终 checkpoint 并推进显式会话总结。",
        )
    })?;
    let user_reply = ctx
        .args
        .alias_trimmed(&["userReply", "user_reply", "report"]);
    let current = ctx.rt.store.rebuild_task_snapshot(tid).ok_or_else(|| {
        ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::ResourceNotFound,
            &format!("unknown task: {tid}"),
        )
    })?;
    // A standalone task.close has its own actor authority. A close from a
    // leased turn must also belong to that turn, including after release.
    if tid == ctx.task_id && (ctx.snap.active_lease.is_some()
        || current.active_lease.is_some() || ctx.snap.owner_epoch != current.owner_epoch)
    {
        crate::KernelRuntime::validate_turn_authority(&current, ctx.snap, ctx.holder)
            .map_err(|e| e.to_string())?;
    }
    let target_snap = &current;
    let parsed_delivery_outcome = parse_delivery_outcome(ctx.args.trimmed("deliveryOutcome"))?;
    let effective_delivery_outcome = if outcome == "succeeded" {
        parsed_delivery_outcome.or(target_snap.delivery_outcome)
    } else {
        Some(ha_types::DeliveryOutcome::Rejected)
    };
    let is_internal_ticket_task = target_snap.ticket_id.is_some()
        || target_snap.title.starts_with("Ticket [")
        || target_snap.title.starts_with("[记忆审计:");
    let has_parent = target_snap
        .parent_task_id
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    let holder_role = ha_types::ConsoleAgentRole::from_agent_key(ctx.holder);
    let chat_source = ha_operators::fsm::classify_task_conclusion_chat_source(
        holder_role,
        target_snap.subagent_role.is_some(),
        has_parent,
        is_internal_ticket_task,
    );
    let is_user_facing_top_level = tid == ctx.task_id
        && !target_snap.is_design_member()
        && !target_snap.is_memory_background()
        && !target_snap.is_system_diagnostic()
        && chat_source == ha_operators::fsm::SessionChatSource::ExplicitUserFacingConclusion;
    if ha_operators::fsm::evaluate_user_facing_task_close_delivery(
        ha_operators::fsm::UserFacingTaskCloseDeliveryFacts {
            is_user_facing_top_level,
            outcome_is_succeeded: outcome == "succeeded",
            has_user_reply: user_reply.is_some(),
        },
    ) == ha_operators::fsm::UserFacingTaskCloseDeliveryVerdict::RejectMissingUserReply
    {
        return Err(ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::MissingRequiredSummary,
            "显式 Agent / CEO 正式结案（task.close succeeded）必须提供完整 userReply：按固定结案格式向用户交代【结论摘要】【执行来龙去脉（含委派/协作情况）】【核心结果与证据】【遗留问题与下一步】，严禁仅传简短 summary 静默结束。",
        ));
    }
    let verified_review_receipt_id = ctx.rt.admit_task_close(
        target_snap, tid == ctx.task_id, outcome, effective_delivery_outcome,
        tid == ctx.task_id && !ctx.turn_file_changes.is_empty(),
    )?;
    close_task(
        ctx,
        target_snap,
        outcome,
        raw_summary,
        user_reply,
        effective_delivery_outcome,
        verified_review_receipt_id,
    )
}

fn parse_delivery_outcome(raw: Option<&str>) -> Result<Option<ha_types::DeliveryOutcome>, String> {
    raw.map(|value| ha_types::DeliveryOutcome::parse_loose(value).ok_or_else(|| {
        ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::InvalidInput,
            &format!("非法 deliveryOutcome `{value}`：仅允许 investigated_only | plan_proposed | executed_pending_review | verified_delivered | rejected | handed_off。"),
        )
    })).transpose()
}

impl crate::KernelRuntime {
    /// A provider reply supplies a result, never a review verdict or delivery classification.
    /// Reuse the same conservation, checkpoint and receiver contract as turn.end.
    pub(crate) fn finish_delegated_turn(
        self: &std::sync::Arc<Self>,
        snap: &ha_types::TaskSnapshot,
        holder: &str,
        summary: &str,
        result: &str,
        process: &str,
        changes: &[ha_types::FileChangeRecord],
    ) -> Result<(), String> {
        let call = ha_types::ToolCall {
            call_id: String::new(),
            name: "turn.end".into(),
            arguments: BTreeMap::from([
                ("summary".into(), json!(summary)),
                ("purpose".into(), json!(snap.title)),
                ("process".into(), json!(process)),
                ("result".into(), json!(result)),
            ]),
        };
        op_turn_end(&KernelToolCtx {
            rt: self,
            task_id: &snap.task_id,
            snap,
            holder,
            call: &call,
            args: ha_types::JsonOpArgs(&call.arguments),
            turn_file_changes: changes,
        }).map(|_| ())
    }

    pub(crate) fn admit_task_close(
        &self,
        target_snap: &ha_types::TaskSnapshot,
        closing_self: bool,
        outcome: &str,
        delivery: Option<ha_types::DeliveryOutcome>,
        pending_edits: bool,
    ) -> Result<Option<String>, String> {
    let tid = target_snap.task_id.as_str();
    let is_self_shared_main_session = closing_self && Self::is_shared_main_session_task(target_snap);
    let unsettled_inbound_tkt_id: Option<String> = if is_self_shared_main_session {
        target_snap
            .ticket_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|btid| self.get_structured_ticket(btid))
            .filter(|t| {
                !t.status.is_terminal()
                    && t.linked_task_id
                        .as_deref()
                        .map(|s| s.trim().is_empty() || s.trim() == tid)
                        .unwrap_or(true)
            })
            .map(|t| t.ticket_id)
    } else {
        None
    };
    ha_operators::fsm::evaluate_task_close_ticket_conservation_table(
        ha_operators::fsm::TaskCloseTicketConservationFacts {
            outcome_is_succeeded: outcome == "succeeded",
            is_self_shared_main_session,
            has_unsettled_unlinked_inbound_ticket: unsettled_inbound_tkt_id.is_some(),
            active_ticket_id: unsettled_inbound_tkt_id.as_deref(),
        },
    )?;
        if outcome != "succeeded" {
            return Ok(None);
        }
        let live_kids = self.live_child_ids(tid);
        let live_tickets = self.live_outgoing_ticket_ids(tid);
        if !live_kids.is_empty() || !live_tickets.is_empty() {
            let mut parts = Vec::new();
            if !live_kids.is_empty() {
                parts.push(format!(
                    "{} 个在途子任务（{}）",
                    live_kids.len(),
                    live_kids.join(", ")
                ));
            }
            if !live_tickets.is_empty() {
                parts.push(format!(
                    "{} 个未结案跨项目 Ticket（{}）",
                    live_tickets.len(),
                    live_tickets.join(", ")
                ));
            }
            return Err(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::LiveChildrenBlockClose,
                &format!(
                    "拒绝过早关闭任务 {tid}：仍有 {} 尚未完成或收口。严禁在子任务（含独立 review）或跨项目 Ticket 尚在途时将父任务标为 succeeded 关闭；请等待所有回执返回后再验收关闭，或先显式停止/退回不再需要的在途项。",
                    parts.join("、")
                ),
            ));
        }
        self.evaluate_snapshot_delivery(
            target_snap, ha_operators::review_op::AcceptanceConsumer::TaskCloseSucceeded, delivery, pending_edits,
        ).into_result().map(|receipt| receipt.map(|r| r.receipt_id))
    }



    fn close_turn_at_epoch(
        &self,
        snap: &ha_types::TaskSnapshot,
        actor: &str,
        outcome: &str,
        summary: &str,
    ) -> Result<(), String> {
        self.admit_task_close(snap, true, outcome, snap.delivery_outcome, false)?;
        self.commit_admitted_close(snap, actor, outcome, summary)
    }

    pub(crate) fn commit_admitted_close(
        &self,
        snap: &ha_types::TaskSnapshot,
        actor: &str,
        outcome: &str,
        summary: &str,
    ) -> Result<(), String> {
        let tid = &snap.task_id;
        self.commit_turn_transition(tid, |journal| {
            Self::require_admitted_snapshot(journal, snap)?;
            ha_operators::task_ops::task_close_at_snapshot_op(
                journal, snap, actor, &[], outcome, Some(summary), snap.delivery_outcome,
            )
        }).map_err(|e| e.to_string())?;
        self.reconcile_plan_steps_on_terminal(tid, outcome);
        self.broadcast_update(
            "task.updated",
            json!({ "taskId": tid, "closed": true, "outcome": outcome }),
        );
        Ok(())
    }
}

fn close_task(
    ctx: &KernelToolCtx<'_>,
    target_snap: &ha_types::TaskSnapshot,
    outcome: &str,
    raw_summary: &str,
    user_reply: Option<&str>,
    effective_delivery_outcome: Option<ha_types::DeliveryOutcome>,
    verified_review_receipt_id: Option<String>,
) -> Result<String, String> {
    let tid = target_snap.task_id.as_str();
    let holder_policy = ha_operators::fsm::lookup_role_policy_for_key(ctx.holder, None, false);
    let has_manager_authority = match holder_policy.close_authority_scope {
        ha_operators::fsm::TaskCloseAuthorityScope::GlobalAdmin => true,
        ha_operators::fsm::TaskCloseAuthorityScope::ProjectAdmin => {
            let holder_proj = ha_types::project_id_from_agent_key(ctx.holder);
            !holder_proj.is_empty()
                && ctx
                    .rt
                    .get_task(tid)
                    .is_some_and(|t| ctx.rt.task_belongs_to_project(&t.snapshot, holder_proj))
        }
        ha_operators::fsm::TaskCloseAuthorityScope::SelfOrCreatorOnly => false,
    };
    let close_roles: &[ha_types::TaskAuthorityRole] = if has_manager_authority {
        &[ha_types::TaskAuthorityRole::Admin]
    } else {
        &[]
    };
    if !ha_operators::task_ops::can_actor_close_task(target_snap, ctx.holder, close_roles) {
        return Err(ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::TaskCloseForbidden,
            &ha_types::KernelError::TaskCloseForbidden {
                task_id: tid.into(), caller_id: ctx.holder.into(),
            }.to_string(),
        ));
    }
    let fc = if tid == ctx.task_id { ctx.turn_file_changes } else { &[] };
    let effective_user_delivery = user_reply
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(raw_summary);
    let closed = ctx.rt.store.with_task_journal(tid, |journal| {
        crate::KernelRuntime::require_admitted_snapshot(journal, target_snap)?;
        let checkpoint = crate::KernelRuntime::commit_terminal_summary_with_detail(
            journal,
            target_snap,
            outcome,
            raw_summary,
            effective_user_delivery,
            "完成本轮收口校验并执行 task.close 交付关闭",
            fc,
        )?;
        let closed = task_close_with_delivery_op(
            journal, tid, ctx.holder, close_roles, outcome, Some(raw_summary), effective_delivery_outcome,
        )?;
        Ok((closed, checkpoint.summary))
    }).flatten();
    match closed {
        Ok((s, _summary)) => {
            ctx.rt.apply_closed_task(tid, s.clone(), tid != ctx.task_id);
            ctx.rt.emit_explicit_session_conclusion_if_top_level(
                tid,
                outcome,
                raw_summary,
                effective_user_delivery,
            );
            ctx.rt.reconcile_plan_steps_on_terminal(tid, outcome);
            ctx.rt.record_dispatch_event(
                tid, None, None, ctx.holder, None, None, None, "task.close", outcome,
                verified_review_receipt_id.as_deref(), Some(raw_summary),
            );
            ctx.rt.cascade_close_reviewed_children(tid, outcome);
            let _ = ctx.rt.activate_memory_agent_for_closed_task(&s, outcome);
            ctx.rt.broadcast_update(
                "task.updated",
                json!({ "taskId": tid, "closed": true, "outcome": outcome }),
            );
            ctx.rt.notify_dag_reevaluation(tid, "task_closed");
            let _ = ctx.rt.inspect_task_anomalies();
            ctx.rt.drain_queue();
            ok_json(s)
        }
        Err(e @ ha_types::KernelError::TaskCloseForbidden { .. }) => {
            Err(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::TaskCloseForbidden,
                &e.to_string(),
            ))
        }
        Err(e) => Err(e.to_string()),
    }
}

pub(super) fn op_review_write_report(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    if ctx.snap.subagent_role != Some(ha_types::SubagentRole::Reviewer) {
        return Err(ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::RoleToolNotAllowed,
            "权限契约拒绝：仅独立 Reviewer 子任务可调用 review.write_report 写入独立 .md 审查报告，执行方严禁伪造审查报告。",
        ));
    }
    let content = ctx.args.trimmed_or("content", "");
    if content.len() < ha_operators::review_op::MIN_REVIEW_REPORT_BYTES {
        return Err(ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::InvalidInput,
            &format!(
                "review.write_report 拒绝空/过短内容：审查报告必须至少 {} 字节，包含核查文件、Gate 1 正确性实测证据、Gate 2 计划一致性核对及结论。",
                ha_operators::review_op::MIN_REVIEW_REPORT_BYTES
            ),
        ));
    }
    let parent_task_id = ctx
        .snap
        .parent_task_id
        .as_deref()
        .filter(|id| !id.trim().is_empty());
    let reviewer_events = ctx
        .rt
        .store
        .replay(&ctx.rt.store.journal_path(ctx.task_id));
    let reviewed_delivery_version = reviewer_events
        .iter()
        .rev()
        .find(|event| event.kind == "review.round_bound")
        .and_then(|event| {
            event
                .data
                .get("reviewedDeliveryVersion")
                .and_then(Value::as_u64)
        })
        .or_else(|| {
            reviewer_events
                .iter()
                .find(|event| event.kind == "task.created")
                .and_then(|event| {
                    event
                        .data
                        .get("reviewedDeliveryVersion")
                        .and_then(Value::as_u64)
                })
        })
        .ok_or_else(|| {
            ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::OperationFailed,
                "review.write_report 无法读取 Reviewer 创建时持久化的被审交付版本。",
            )
        })?;
    let report_title = ctx.args.trimmed_or("title", ctx.snap.title.as_str());
    let reviews_dir = ctx.rt.config.data_root.join("reviews");
    std::fs::create_dir_all(&reviews_dir).map_err(|e| {
        ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::OperationFailed,
            &format!("创建审查报告目录失败：{e}"),
        )
    })?;
    let slug_src = ctx
        .snap
        .ticket_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(ctx.task_id);
    let safe_slug: String = slug_src
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let report_path = reviews_dir.join(format!("{safe_slug}-{}.md", ctx.task_id));
    let full_md = format!(
        "# Review Report · {report_title}\n\n\
         - Review Ticket: `{}`\n\
         - Reviewer Task: `{}`\n\
         - Parent Task: `{}`\n\
         - Reviewer Agent: `{}`\n\
         - Generated At: `{}`\n\n\
         ---\n\n\
         {content}\n",
        ctx.snap.ticket_id.as_deref().unwrap_or("N/A"),
        ctx.task_id,
        ctx.snap.parent_task_id.as_deref().unwrap_or("N/A"),
        ctx.holder,
        chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    );
    std::fs::write(&report_path, &full_md).map_err(|e| {
        ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::OperationFailed,
            &format!("写入独立审查报告失败：{e}"),
        )
    })?;
    let abs_path = report_path.display().to_string();
    let mut ev_data = BTreeMap::new();
    ev_data.insert("reportPath".into(), Value::String(abs_path.clone()));
    ev_data.insert(
        "reviewedTaskId".into(),
        Value::String(parent_task_id.unwrap().to_string()),
    );
    ev_data.insert(
        "reviewedDeliveryVersion".into(),
        Value::from(reviewed_delivery_version),
    );
    if let Some(ref rtkt) = ctx.snap.ticket_id {
        ev_data.insert("reviewTicketId".into(), Value::String(rtkt.clone()));
    }
    ctx.rt
        .store
        .append(
            &ctx.rt.store.journal_path(ctx.task_id),
            "review.report_written",
            ev_data,
        )
        .map_err(|e| {
            ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::OperationFailed,
                &format!("review.report_written 落盘失败：{e}"),
            )
        })?;
    ok_json(json!({
        "ok": true,
        "reportPath": abs_path,
        "reviewTicketId": ctx.snap.ticket_id,
        "bytes": full_md.len(),
    }))
}

pub(super) fn op_turn_end(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let mut outcome = ctx.args.trimmed_or("outcome", "succeeded").to_string();
    let explicit_verdict = ctx.args.trimmed("verdict").map(str::to_ascii_lowercase);
    let raw_report_path = ctx
        .args
        .alias_trimmed(&["reportPath", "reviewReportPath"])
        .map(String::from);
    let is_reviewer_turn = ctx.snap.subagent_role == Some(ha_types::SubagentRole::Reviewer);
    let requires_review_report = ctx
        .snap
        .dispatch_purpose
        .as_ref()
        .map(|dp| ha_operators::fsm::lookup_dispatch_purpose_policy(dp.kind).requires_review_report)
        .unwrap_or(true);
    let mut verified_review_report_path: Option<String> = None;
    let mut reviewed_delivery_version: Option<u64> = None;
    if is_reviewer_turn && requires_review_report && outcome == "succeeded" {
        let has_explicit_verdict =
            ha_operators::review_op::resolve_review_verdict(explicit_verdict.as_deref(), &outcome)?
                .is_some();
        if !has_explicit_verdict {
            return Err(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::InvalidInput,
                "独立 Review 契约拒绝：Reviewer 调用 turn.end 必须显式传入 verdict=\"ok\" 或 verdict=\"rejected\"。",
            ));
        }
        let report_event = ctx
            .rt
            .store
            .replay(&ctx.rt.store.journal_path(ctx.task_id))
            .into_iter()
            .rev()
            .find(|e| e.kind == "review.report_written")
            .ok_or_else(|| {
                ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::ErpReviewReceiptMissing,
                    "独立 Review 契约拒绝：严禁内联文本或引用无关文档代替审查报告！请先调用 review.write_report(content=\"...\") 生成独立 .md 审查报告文件，再在 turn.end 中传入 reportPath。",
                )
            })?;
        let rp = report_event
            .data
            .get("reportPath")
            .and_then(Value::as_str)
            .map(String::from)
            .ok_or_else(|| {
                ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::ErpReviewReceiptMissing,
                    "review.report_written 缺少报告路径。",
                )
            })?;
        let reported_task_id = report_event
            .data
            .get("reviewedTaskId")
            .and_then(Value::as_str);
        reviewed_delivery_version = report_event
            .data
            .get("reviewedDeliveryVersion")
            .and_then(Value::as_u64);
        if reported_task_id != ctx.snap.parent_task_id.as_deref()
            || reviewed_delivery_version.is_none()
        {
            return Err(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::ErpReviewReceiptMissing,
                "review.report_written 缺少与 Reviewer 父任务匹配的交付版本绑定。",
            ));
        }
        let passed = raw_report_path.as_deref().ok_or_else(|| {
            ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::ErpReviewReceiptMissing,
                "独立 Review 契约拒绝：Reviewer 调用 turn.end 必须传入 review.write_report 返回的 reportPath。",
            )
        })?;
        if passed.trim() != rp.trim() {
            return Err(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::ErpReviewReceiptMissing,
                &format!(
                    "独立 Review 契约拒绝：turn.end 传入的 reportPath（`{passed}`）与 review.write_report 实际生成的独立报告路径（`{rp}`）不一致。"
                ),
            ));
        }
        verified_review_report_path = Some(
            ha_operators::review_op::validate_review_report_file(&rp).map_err(|e| {
                ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::ErpReviewReceiptMissing,
                    &e,
                )
            })?,
        );
    }
    let mut summary = ctx
        .args
        .trimmed("summary")
        .ok_or_else(|| {
            ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::MissingRequiredSummary,
                "交还 Ticket/任务时必须携带非空 summary 字段（包含目标、结果与证据），严禁空摘要交回。",
            )
        })?
        .to_string();
    let mut user_summary = ctx.args.trimmed("userSummary").unwrap_or(&summary).to_string();
    let should_rollback = ctx.args.bool_or("shouldRollback", false);
    let wait_since_board_seq = ctx
        .args
        .alias_u64(&["waitSinceBoardSeq", "wait_since_board_seq"]);
    let wake_on_board = match ctx.args.alias_trimmed(&["wakeOn", "wake_on"]) {
        Some(v) => {
            let low = v.to_ascii_lowercase();
            match low.as_str() {
                "mentions" | "mentions_only" => Some("mentions".to_string()),
                "any" | "all" => Some("any".to_string()),
                _ => {
                    return Err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::InvalidInput,
                        &format!("wakeOn 仅支持 mentions 或 any，收到 `{v}`。"),
                    ));
                }
            }
        }
        None => None,
    };
    let is_design_agent = ctx.snap.is_design_member();
    let holder_turn_policy = ha_operators::fsm::lookup_role_policy_for_key(
        ctx.holder,
        ctx.snap.subagent_role,
        is_design_agent,
    );
    let mut review_breaker_escalated = false;
    let mut actual_returned_to: Option<String> = None;
    let mut peer_handoff_receipt: Option<Value> = None;
    let parsed_turn_delivery_outcome = parse_delivery_outcome(ctx.args.trimmed("deliveryOutcome"))?;
    let has_inflight = ctx.rt.has_inflight_delegations(ctx.task_id);
    let effect = TurnEndEffect::resolve(
        should_rollback, has_inflight, holder_turn_policy.self_closes_on_turn_end,
        crate::KernelRuntime::is_shared_main_session_task(ctx.snap),
    );
    let review_round = ha_operators::review_op::summarize_valid_review_round(
        &ctx.snap.review_receipts,
        Some(ctx.task_id),
    );
    let subject_to_breaker = !should_rollback && outcome == "succeeded" && !has_inflight;
    let requires_engineering_review = if subject_to_breaker {
        ctx.rt.task_requires_plan_and_review(ctx.task_id)?
    } else {
        false
    };
    let ticket_issuer = ctx
        .snap
        .ticket_id
        .as_deref()
        .and_then(|id| ctx.rt.get_structured_ticket(id))
        .map(|t| t.from_agent_key);
    let parent_agent = ctx.snap.parent_task_id.as_deref().and_then(|pid| {
        let st = ctx.rt.read_state();
        st.tasks
            .get(pid)
            .and_then(|p| p.agent_key.clone().or_else(|| p.current_owner.clone()))
    });
    let has_valid_escalation_recipient =
        ha_operators::review_op::has_valid_review_escalation_recipient(
            ctx.snap,
            ctx.holder,
            ticket_issuer.as_deref(),
            parent_agent.as_deref(),
        );
    match ha_operators::review_op::evaluate_review_circuit_breaker(
        ha_operators::review_op::ReviewCircuitBreakerFacts {
            surface: ha_operators::review_op::ReviewCircuitBreakerSurface::TurnEnd,
            current_delivery_version: ctx.snap.delivery_version,
            latest_reviewed_delivery_version: review_round.latest_reviewed_delivery_version,
            latest_valid_verdict: review_round.latest_valid_verdict,
            valid_rejection_count: review_round.valid_rejection_count,
            requires_engineering_review,
            subject_to_breaker,
            has_valid_escalation_recipient,
        },
    )? {
        ha_operators::review_op::ReviewCircuitBreakerAction::Allow => {}
        ha_operators::review_op::ReviewCircuitBreakerAction::EscalateTurnEndAsFailed => {
            // Break Catch-22 deadlock: once the 2-round review rejection breaker has tripped,
            // task.create(worker/planner/reviewer) is forbidden, so turn.end cleanly escalates
            // back to the valid upstream recipient as `failed` (never falsely resolving the Ticket).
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
        action @ ha_operators::review_op::ReviewCircuitBreakerAction::DenyTurnEndNoRecipient => {
            return Err(ha_operators::review_op::format_review_circuit_breaker_error(
                action,
                review_round.valid_rejection_count,
            ));
        }
        unexpected => {
            return Err(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::OperationFailed,
                &format!("unexpected review circuit-breaker action on turn.end: {unexpected:?}"),
            ));
        }
    }

    let is_memory_background = ctx.snap.dispatch_purpose.as_ref().is_some_and(|dp| {
        ha_operators::fsm::lookup_dispatch_purpose_policy(dp.kind).is_memory_background
    }) || holder_turn_policy.self_closes_on_turn_end;
    let has_agent_creator = ctx
        .snap
        .creator_id
        .as_deref()
        .is_some_and(|c| !c.trim().is_empty() && c != ctx.holder && c != "user")
        || is_memory_background;
    let has_parent_task = ctx
        .snap
        .parent_task_id
        .as_deref()
        .is_some_and(|p| !p.trim().is_empty())
        || ctx.snap.subagent_role.is_some();
    let turn_end_task_status = ha_operators::fsm::task_fsm_op::evaluate_turn_end_standby(
        &outcome,
        has_inflight,
        ctx.snap.requires_manager_acceptance,
    );
    ha_operators::fsm::evaluate_turn_end_conservation_table(
        ha_operators::fsm::TurnEndConservationFacts {
            should_rollback,
            is_design_agent,
            is_closed: ctx.snap.stage == Some(TaskStage::Closed),
            has_parent_or_subagent: has_parent_task,
            has_agent_creator,
            has_inflight_delegations: has_inflight,
        },
    )?;

    let operation_error = |e: ha_types::KernelError| ha_operators::fsm::format_agent_error(
        ha_operators::fsm::AgentErrorCode::OperationFailed, &e.to_string(),
    );
    if effect == TurnEndEffect::Return && ctx.task_id == ctx.snap.task_id {
        if let Some(target) = ctx.rt.resume_review_return(
            ctx.snap, ctx.holder, &outcome, explicit_verdict.as_deref(),
            verified_review_report_path.as_deref(), reviewed_delivery_version,
        ).map_err(operation_error)? {
            return ok_json(json!({
                "committed": true, "outcome": outcome, "idleYielded": false,
                "reviewCircuitBreakerEscalated": review_breaker_escalated,
                "standbyWaitingChildren": false, "returnedToCreator": target,
            }));
        }
    }
    // Use the same lock order as queue/start admission. A checkpoint may
    // release the lease, so carry this locked epoch into any following CAS.
    let mut st = ctx.rt.write_state();
    let committed = ctx.rt.store.with_task_journal(ctx.task_id, |journal| {
        let authorized = ctx.rt.turn_return_snapshot(ctx.task_id, ctx.snap, ctx.holder)
            .map_err(operation_error)?;
        if effect == TurnEndEffect::Rollback {
            let mut rb = BTreeMap::from([
                ("checkpointId".into(), json!(format!("rb-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]))),
                ("reason".into(), json!(ctx.args.str_or("rollbackReason", "探索回退"))),
                ("summary".into(), json!(summary)),
            ]);
            if let Some(parent_cid) = ctx.args.str("rollbackToCheckpointId")
                .or_else(|| authorized.checkpoint.as_ref().map(|c| c.checkpoint_id.as_str()))
            {
                rb.insert("parentCheckpointId".into(), json!(parent_cid));
            }
            if let Some(p) = ctx.args.str("purpose") {
                rb.insert("purpose".into(), json!(p));
            }
            journal.append(&journal.journal_path(ctx.task_id), "checkpoint.rollback", rb)
                .map_err(|e| ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::OperationFailed,
                    &format!("checkpoint.rollback 落盘失败：{e}"),
                ))?;
            return Ok::<_, String>(authorized);
        }
        if let Some(parsed) = parsed_turn_delivery_outcome {
            let mut upd = BTreeMap::new();
            upd.insert("deliveryOutcome".into(), Value::String(parsed.as_str().to_string()));
            journal.append(&journal.journal_path(ctx.task_id), "task.updated", upd)
                .map_err(|e| {
                    ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::OperationFailed,
                        &format!("deliveryOutcome 落盘失败：{e}"),
                    )
                })?;
        }
        if wait_since_board_seq.is_some() || wake_on_board.is_some() {
            let mut upd = BTreeMap::new();
            if let Some(seq) = wait_since_board_seq {
                upd.insert("lastBoardSeq".into(), Value::from(seq));
            }
            if let Some(ref mode) = wake_on_board {
                upd.insert("wakeOnBoard".into(), Value::String(mode.clone()));
            }
            journal.append(&journal.journal_path(ctx.task_id), "task.updated", upd)
                .map_err(|e| {
                    ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::OperationFailed,
                        &format!("Swarm Board 游标落盘失败：{e}"),
                    )
                })?;
        }
        commit_checkpoint_with_task_status(
            journal,
            ctx.task_id,
            CommitCheckpointInput {
                outcome: outcome.clone(),
                summary: summary.clone(),
                turn_count: ctx.snap.turn_count,
                compressed: Some(CompressedCheckpoint {
                    summary: summary.clone(),
                    purpose: ctx.args.str("purpose").map(String::from),
                    process: ctx.args.str("process").map(String::from),
                    result: ctx.args.str("result").map(String::from),
                    key_facts: Vec::new(),
                    artifacts: Vec::new(),
                    file_changes: ctx.turn_file_changes.to_vec(),
                }),
                recovery_state: None,
            },
            turn_end_task_status,
        )
        .map_err(|e| {
            ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::OperationFailed,
                &format!("checkpoint 落盘失败：{e}"),
            )
        })?;
        if effect == TurnEndEffect::Idle {
            st.queue.retain(|id| id != ctx.task_id);
        }
        let committed = journal.rebuild_task_snapshot(ctx.task_id)
            .ok_or_else(|| operation_error(ha_types::KernelError::UnknownTask(ctx.task_id.into())))?;
        if matches!(
            effect,
            TurnEndEffect::Close | TurnEndEffect::Wait | TurnEndEffect::Idle
        ) {
            st.tasks.insert(ctx.task_id.into(), committed.clone());
        }
        Ok(committed)
    }).map_err(operation_error)??;
    drop(st);
    if effect != TurnEndEffect::Rollback {
        if let Err(err) = ctx.rt.store.ensure_hierarchical_checkpoint_index(
            ctx.task_id,
            0,
            ctx.rt.config.context_window_tokens,
        ) {
            eprintln!("checkpoint index {}: {err}", ctx.task_id);
        }
        if effect == TurnEndEffect::Close {
            ctx.rt.close_turn_at_epoch(&committed, "admin", &outcome, &user_summary)?;
        } else if effect == TurnEndEffect::Wait || effect == TurnEndEffect::Idle {
            if effect == TurnEndEffect::Wait {
                ctx.rt.broadcast_update(
                    "task.updated",
                    json!({ "taskId": ctx.task_id, "standbyWaitingChildren": true }),
                );
            } else {
                ctx.rt.broadcast_update(
                    "task.updated",
                    json!({ "taskId": ctx.task_id, "idleYielded": true }),
                );
            }
            if let Some(since_seq) = wait_since_board_seq.or(committed.last_board_seq) {
                let swarm_root = ctx.rt.resolve_swarm_root_task_id(ctx.task_id);
                let unseen = ctx.rt.unseen_matching_board_messages(
                    &swarm_root,
                    &committed,
                    since_seq,
                );
                if !unseen.is_empty() {
                    let max_seq = unseen.iter().map(|e| e.seq).max().unwrap_or(since_seq);
                    let digest = crate::KernelRuntime::format_board_entries_digest(&unseen);
                    let wakeup_msg = format!(
                        "[Swarm Board Lost-Wakeup Guard]\n你在等待前到现在的 Swarm Board（root={swarm_root}, since={since_seq}..={max_seq}）已有匹配你的新消息，立即唤醒继续处理：\n\n{digest}"
                    );
                    if let Err(err) = ctx.rt.record_task_board_cursor(ctx.task_id, max_seq) {
                        eprintln!("[swarm-board] record cursor {}: {err}", ctx.task_id);
                    }
                    if let Err(err) = ctx.rt.wake_task_with_correlated_input(
                        ctx.task_id,
                        &wakeup_msg,
                        "swarm_board_lost_wakeup",
                        Some("Swarm Board 补充唤醒"),
                        "comm_send",
                        Some(&format!("swarm-board-catchup:{}:{max_seq}", ctx.task_id)),
                    ) {
                        eprintln!("[swarm-board] lost-wakeup {} seq {max_seq}: {err}", ctx.task_id);
                    }
                }
            }
        } else if effect == TurnEndEffect::Return {
            let returned_to = ctx.rt
                .return_authorized_turn(
                    &committed,
                    ctx.holder,
                    &outcome,
                    explicit_verdict.as_deref(),
                    &user_summary,
                    verified_review_report_path.as_deref(),
                    reviewed_delivery_version,
                )
                .map_err(|e| {
                    ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::OperationFailed,
                        &format!("任务交回或审查权威写入失败：{e}"),
                    )
                })?
                .ok_or_else(|| {
                    ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::OperationFailed,
                        "任务交回未产生实际接收回执。",
                    )
                })?;
            actual_returned_to = Some(returned_to);
            ctx.rt.reconcile_plan_steps_on_terminal(ctx.task_id, &outcome);
            ctx.rt
                .wake_dependency_dependents(ctx.task_id)
                .map_err(operation_error)?;
            peer_handoff_receipt = execute_hybrid_board_peer_handoff(
                ctx,
                &committed,
                &outcome,
                parsed_turn_delivery_outcome.or(committed.delivery_outcome),
                explicit_verdict.as_deref(),
                verified_review_report_path.as_deref(),
                &user_summary,
            )?;
            if explicit_verdict.as_deref() == Some("ok") {
                let swarm_root = ctx.rt.resolve_swarm_root_task_id(ctx.task_id);
                if let Err(err) = ctx.rt.post_swarm_board_message(
                    &swarm_root,
                    None,
                    &committed.title,
                    "reviewer",
                    "review_ok",
                    &format!(
                        "[review ok] Reviewer `{}`（{}）验收通过（reviewedVersion={:?}）：{}",
                        committed.task_id,
                        committed.title,
                        reviewed_delivery_version,
                        user_summary
                    ),
                    &[],
                ) {
                    eprintln!("[swarm-board] post review_ok {swarm_root}: {err}");
                }
            }
            // Execution authority has been returned. Ticket disposition belongs
            // to the ticket lifecycle and is independent of this turn's outcome.
        }
    }
    let ckpt_title = ctx.args.trimmed("title").or(Some(summary.as_str()));
    if let (Some(pid), Some(auto_name)) = (
        ctx.snap.project_id.as_deref(),
        ha_operators::intake_op::derive_auto_project_name(ckpt_title, None, &ctx.snap.title),
    ) {
        ctx.rt.auto_rename_project_if_unlocked(pid, &auto_name);
    }
    if !user_summary.trim().is_empty() && holder_turn_policy.can_emit_user_chat {
        ctx.rt.append_chat(
            "assistant",
            &user_summary,
            Some(ctx.holder),
            Some(ctx.task_id),
            &[],
        );
    }
    let returned_to = actual_returned_to.as_deref();
    let submitted_delivery = ctx.rt.get_task(ctx.task_id).map(|t| t.snapshot);
    let delivery_event_id = submitted_delivery
        .as_ref()
        .and_then(|s| s.checkpoint.as_ref())
        .map(|c| c.checkpoint_id.as_str());
    let delivery_version = submitted_delivery.as_ref().map(|s| s.delivery_version);
    ok_json(json!({
        "committed": true,
        "outcome": outcome,
        "idleYielded": effect == TurnEndEffect::Idle,
        "reviewCircuitBreakerEscalated": review_breaker_escalated,
        "standbyWaitingChildren": effect == TurnEndEffect::Wait,
        "returnedToCreator": returned_to,
        "deliveryEventId": delivery_event_id,
        "deliveryVersion": delivery_version,
        "peerHandoff": peer_handoff_receipt,
    }))
}

/// Evaluates `HYBRID_BOARD_HANDOFF_TABLE` (`appsdk_table_engine::find_rule`) on subagent `turn.end`
/// to route `Worker -> Reviewer` and `Reviewer(rejected) -> Worker` directly on the Swarm Board
/// without waking the Leader (`Implicit`) unless `verdict="ok"`, 2-round breaker trips, blocker,
/// or no bound peer exists.
fn execute_hybrid_board_peer_handoff(
    ctx: &KernelToolCtx<'_>,
    committed: &ha_types::TaskSnapshot,
    outcome: &str,
    effective_delivery_outcome: Option<ha_types::DeliveryOutcome>,
    explicit_verdict: Option<&str>,
    verified_report_path: Option<&str>,
    summary: &str,
) -> Result<Option<Value>, String> {
    use ha_operators::project_center_op::{
        evaluate_hybrid_board_handoff, HybridBoardHandoffAction, HybridBoardHandoffFacts,
        HybridHandoffActorRole, HybridReviewVerdict, PeerBindingCardinality,
    };

    let actor_role = HybridHandoffActorRole::from_subagent_role(committed.subagent_role);
    if actor_role == HybridHandoffActorRole::Other {
        return Ok(None);
    }

    let parent_tid = committed
        .parent_task_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let parent_is_open = parent_tid
        .and_then(|pid| ctx.rt.read_state().tasks.get(pid).cloned())
        .map(|p| !p.archived && p.stage != Some(TaskStage::Closed) && !p.status.is_terminal())
        .unwrap_or(false);

    let (reviewer_matches, worker_matches) = {
        let st = ctx.rt.read_state();
        let peer_reviewers: Vec<String> =
            if actor_role == HybridHandoffActorRole::Worker && parent_is_open {
                st.tasks
                    .values()
                    .filter(|cand| {
                        cand.task_id != committed.task_id
                            && !cand.archived
                            && cand.subagent_role == Some(ha_types::SubagentRole::Reviewer)
                            && !matches!(
                                cand.status,
                                ha_types::TaskStatus::Failed | ha_types::TaskStatus::Stopped
                            )
                            && cand.depends_on.iter().any(|d| d == &committed.task_id)
                    })
                    .map(|cand| cand.task_id.clone())
                    .collect()
            } else {
                Vec::new()
            };

        let peer_workers: Vec<String> =
            if actor_role == HybridHandoffActorRole::Reviewer && parent_is_open {
                st.tasks
                    .values()
                    .filter(|cand| {
                        cand.task_id != committed.task_id
                            && !cand.archived
                            && cand.subagent_role == Some(ha_types::SubagentRole::Worker)
                            && !matches!(
                                cand.status,
                                ha_types::TaskStatus::Failed | ha_types::TaskStatus::Stopped
                            )
                            && committed.depends_on.iter().any(|d| d == &cand.task_id)
                    })
                    .map(|cand| cand.task_id.clone())
                    .collect()
            } else {
                Vec::new()
            };

        (peer_reviewers, peer_workers)
    };
    let peer_reviewer_cardinality = PeerBindingCardinality::from_count(reviewer_matches.len());
    let peer_worker_cardinality = PeerBindingCardinality::from_count(worker_matches.len());

    let rejection_breaker_tripped = if actor_role == HybridHandoffActorRole::Reviewer {
        parent_tid
            .and_then(|pid| ctx.rt.store.rebuild_task_snapshot(pid))
            .map(|parent| {
                ha_operators::review_op::summarize_valid_review_round(
                    &parent.review_receipts,
                    Some(parent.task_id.as_str()),
                )
                .valid_rejection_count
                    >= ha_types::MAX_REVIEW_REJECT_ROUNDS
            })
            .unwrap_or(false)
    } else {
        false
    };

    let action = evaluate_hybrid_board_handoff(HybridBoardHandoffFacts {
        actor_role,
        outcome_succeeded: outcome == "succeeded",
        delivery_outcome_pending_review: effective_delivery_outcome
            == Some(ha_types::DeliveryOutcome::ExecutedPendingReview),
        review_verdict: HybridReviewVerdict::from_opt(explicit_verdict),
        peer_reviewer_cardinality,
        peer_worker_cardinality,
        rejection_breaker_tripped,
    })?;

    let delivery_event_id = committed
        .checkpoint
        .as_ref()
        .map(|c| c.checkpoint_id.as_str())
        .unwrap_or("");

    let reopen_peer_if_closed = |target_tid: &str, reason: &str| -> Result<(), String> {
        let needs_reopen = ctx
            .rt
            .store
            .rebuild_task_snapshot(target_tid)
            .map(|s| s.stage == Some(TaskStage::Closed) || s.status.is_terminal())
            .unwrap_or(false);
        if needs_reopen {
            let mut reopen_data = BTreeMap::new();
            reopen_data.insert("reason".into(), Value::String(reason.to_string()));
            reopen_data.insert("reopenedBy".into(), Value::String(ctx.holder.to_string()));
            ctx.rt
                .store
                .append(
                    &ctx.rt.store.journal_path(target_tid),
                    "task.reopened",
                    reopen_data,
                )
                .map_err(|e| e.to_string())?;
            if let Some(rebuilt) = ctx.rt.store.rebuild_task_snapshot(target_tid) {
                ctx.rt.cache_task_snapshot(target_tid, rebuilt);
            }
        }
        Ok(())
    };

    match action {
        HybridBoardHandoffAction::WakeReviewerPeer => {
            let target_tid = (reviewer_matches.len() == 1)
                .then(|| reviewer_matches.into_iter().next())
                .flatten()
                .ok_or_else(|| {
                    ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::OperationFailed,
                        "HYBRID_BOARD_HANDOFF_TABLE 命中 WakeReviewerPeer 但缺少唯一绑定 Reviewer taskId",
                    )
                })?;
            reopen_peer_if_closed(&target_tid, "hybrid_peer_handoff_to_reviewer")?;
            if let Some(pid) = parent_tid {
                if let Some(parent_snap) = ctx.rt.store.rebuild_task_snapshot(pid) {
                    let mut bound = BTreeMap::new();
                    bound.insert(
                        "reviewedDeliveryVersion".into(),
                        Value::from(parent_snap.delivery_version),
                    );
                    bound.insert("fromWorkerTaskId".into(), Value::String(committed.task_id.clone()));
                    ctx.rt
                        .store
                        .append(
                            &ctx.rt.store.journal_path(&target_tid),
                            "review.round_bound",
                            bound,
                        )
                        .map_err(|e| e.to_string())?;
                }
            }
            let peer_ev_id = format!("peer-handoff:{}:to:{target_tid}", delivery_event_id);
            let msg = format!(
                "[Swarm Board Peer Handoff · @reviewer]\nWorker 任务「{}」（{}）已提交待审查交付（executed_pending_review）。\n提交摘要：{}\n请独立复核并调用 review.write_report + turn.end(verdict=\"ok\"|\"rejected\", reportPath=\"...\")。",
                committed.title, committed.task_id, summary
            );
            ctx.rt
                .wake_task_with_correlated_input(
                    &target_tid,
                    &msg,
                    "hybrid_peer_handoff_to_reviewer",
                    Some("收到 Worker 提交，开始独立审查"),
                    "comm_send",
                    Some(&peer_ev_id),
                )
                .map_err(|e| e.to_string())?;
            let mut ev = BTreeMap::new();
            ev.insert("action".into(), Value::String(action.as_str().into()));
            ev.insert("targetTaskId".into(), Value::String(target_tid.clone()));
            ev.insert("targetRole".into(), Value::String("reviewer".into()));
            ev.insert("deliveryEventId".into(), Value::String(delivery_event_id.into()));
            ev.insert("wokeLeader".into(), Value::Bool(false));
            ctx.rt
                .store
                .append(&ctx.rt.store.journal_path(ctx.task_id), "board.peer_handoff", ev)
                .map_err(|e| e.to_string())?;
            ctx.rt.record_dispatch_event(
                ctx.task_id,
                parent_tid,
                committed.ticket_id.as_deref(),
                ctx.holder,
                Some(&target_tid),
                Some(ha_types::SubagentRole::Reviewer),
                committed.task_kind,
                "board.peer_handoff",
                action.as_str(),
                None,
                Some(summary),
            );
            let swarm_root = ctx.rt.resolve_swarm_root_task_id(ctx.task_id);
            if let Err(err) = ctx.rt.post_swarm_board_message(
                &swarm_root,
                None,
                &committed.title,
                "worker",
                "handoff",
                &format!(
                    "[handoff -> reviewer {}] Worker `{}`（{}）已提交待审查交付（version={}）：{}",
                    target_tid, committed.task_id, committed.title, committed.delivery_version, summary
                ),
                &[],
            ) {
                eprintln!("[swarm-board] post handoff->reviewer {swarm_root}: {err}");
            }
            Ok(Some(json!({
                "action": action.as_str(),
                "targetTaskId": target_tid,
                "targetRole": "reviewer",
                "wokeLeader": false,
            })))
        }
        HybridBoardHandoffAction::WakeWorkerPeerForRework => {
            let target_tid = (worker_matches.len() == 1)
                .then(|| worker_matches.into_iter().next())
                .flatten()
                .ok_or_else(|| {
                    ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::OperationFailed,
                        "HYBRID_BOARD_HANDOFF_TABLE 命中 WakeWorkerPeerForRework 但缺少唯一绑定 Worker taskId",
                    )
                })?;
            reopen_peer_if_closed(&target_tid, "hybrid_peer_handoff_review_rejected")?;
            let peer_ev_id = format!("peer-handoff:{}:to:{target_tid}", delivery_event_id);
            let report_line = verified_report_path
                .map(|p| format!("\n独立审查报告：{p}"))
                .unwrap_or_default();
            let msg = format!(
                "[Swarm Board Peer Handoff · @worker]\n独立 Reviewer（{}）判定 verdict=\"rejected\"，请直接按审查报告修复阻断缺陷后重新提交 executed_pending_review（未达 2 轮熔断上限，无需唤醒 Leader）。{}\n打回摘要：{}",
                committed.task_id, report_line, summary
            );
            ctx.rt
                .wake_task_with_correlated_input(
                    &target_tid,
                    &msg,
                    "hybrid_peer_handoff_review_rejected",
                    Some("收到 Reviewer 打回意见，开始修复"),
                    "comm_send",
                    Some(&peer_ev_id),
                )
                .map_err(|e| e.to_string())?;
            let mut ev = BTreeMap::new();
            ev.insert("action".into(), Value::String(action.as_str().into()));
            ev.insert("targetTaskId".into(), Value::String(target_tid.clone()));
            ev.insert("targetRole".into(), Value::String("worker".into()));
            ev.insert("deliveryEventId".into(), Value::String(delivery_event_id.into()));
            if let Some(rp) = verified_report_path {
                ev.insert("reportPath".into(), Value::String(rp.into()));
            }
            ev.insert("wokeLeader".into(), Value::Bool(false));
            ctx.rt
                .store
                .append(&ctx.rt.store.journal_path(ctx.task_id), "board.peer_handoff", ev)
                .map_err(|e| e.to_string())?;
            ctx.rt.record_dispatch_event(
                ctx.task_id,
                parent_tid,
                committed.ticket_id.as_deref(),
                ctx.holder,
                Some(&target_tid),
                Some(ha_types::SubagentRole::Worker),
                committed.task_kind,
                "board.peer_handoff",
                action.as_str(),
                None,
                Some(summary),
            );
            let swarm_root = ctx.rt.resolve_swarm_root_task_id(ctx.task_id);
            if let Err(err) = ctx.rt.post_swarm_board_message(
                &swarm_root,
                None,
                &committed.title,
                "reviewer",
                "handoff",
                &format!(
                    "[handoff -> worker {}] Reviewer `{}`（{}）判定 verdict=\"rejected\"，直转回 Worker 修复：{}",
                    target_tid, committed.task_id, committed.title, summary
                ),
                &[],
            ) {
                eprintln!("[swarm-board] post handoff->worker {swarm_root}: {err}");
            }
            Ok(Some(json!({
                "action": action.as_str(),
                "targetTaskId": target_tid,
                "targetRole": "worker",
                "wokeLeader": false,
            })))
        }
        HybridBoardHandoffAction::WakeLeader => Ok(Some(json!({
            "action": action.as_str(),
            "targetTaskId": parent_tid,
            "targetRole": "leader",
            "wokeLeader": true,
            "rejectionBreakerTripped": rejection_breaker_tripped,
        }))),
    }
}

#[cfg(test)]
mod root_delegated_acceptance_tests {
    use crate::CreateTrustLevel;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_operators::task_ops::TaskCreateInput;
    use ha_types::{TaskKind, ToolCall};
    use serde_json::json;
    use std::collections::BTreeMap;

    fn args(value: serde_json::Value) -> BTreeMap<String, serde_json::Value> {
        value.as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    #[tokio::test]
    async fn root_accepts_current_delegated_review_without_duplicate_review() {
        struct TestRoot(std::path::PathBuf);
        impl Drop for TestRoot {
            fn drop(&mut self) { std::fs::remove_dir_all(&self.0).expect("remove delegated review runtime"); }
        }
        let dir = TestRoot(std::env::temp_dir().join(format!("ha-delegated-close-{}", uuid::Uuid::new_v4())));
        std::fs::create_dir_all(&dir.0).unwrap();
        let rt = crate::KernelRuntime::new(resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.0.clone()), provider: Some("fake".into()), ..Default::default()
        })), false);
        let ws = rt.create_workspace("delegated close", &dir.0.to_string_lossy());
        let project = ws.projects[0].id.clone();
        let explicit = ha_types::default_explicit_agent_for_project(&project);
        let implicit = ha_types::default_implicit_agent_for_project(&project);
        let root = rt.create_task(TaskCreateInput {
            title: "Explicit root delivery".into(), directive: "Accept the verified delegation".into(),
            project_id: Some(project.clone()), creator_id: Some("user".into()),
            agent_key: Some(explicit.clone()), initial_owner: Some(explicit.clone()),
            task_kind: Some(TaskKind::Work), ..Default::default()
        }, false, CreateTrustLevel::Internal).unwrap().snapshot;
        let delegated = rt.create_task(TaskCreateInput {
            title: "Implicit engineering delivery".into(), directive: "Deliver this change".into(),
            project_id: Some(project.clone()), creator_id: Some(explicit.clone()),
            parent_task_id: Some(root.task_id.clone()), agent_key: Some(implicit.clone()),
            initial_owner: Some(implicit.clone()), task_kind: Some(TaskKind::Work), ..Default::default()
        }, false, CreateTrustLevel::Internal).unwrap().snapshot;
        let mut delivery = BTreeMap::new();
        delivery.insert("deliveryVersion".into(), serde_json::Value::from(4));
        delivery.insert("deliveryOutcome".into(), serde_json::Value::String("executed_pending_review".into()));
        rt.store.append(&rt.store.journal_path(&delegated.task_id), "task.updated", delivery).unwrap();
        let delegated = rt.store.rebuild_task_snapshot(&delegated.task_id).unwrap();
        let reviewer_dispatch = rt.handle_kernel_tool(&delegated.task_id, &delegated, &implicit, &ToolCall {
            call_id: "create-current-reviewer".into(), name: "task.create".into(),
            arguments: args(json!({"title":"Independent review", "directive":"Review current delivery", "subagentRole":"reviewer"})),
        }, &[]).await.unwrap();
        assert!(reviewer_dispatch.ok, "reviewer dispatch failed: {}", reviewer_dispatch.output);
        let reviewer_id = serde_json::from_str::<serde_json::Value>(&reviewer_dispatch.output).unwrap()["taskId"].as_str().unwrap().to_string();
        let reviewer = rt.store.rebuild_task_snapshot(&reviewer_id).unwrap();
        let report = rt.handle_kernel_tool(&reviewer_id, &reviewer, &implicit, &ToolCall {
            call_id: "write-current-review".into(), name: "review.write_report".into(),
            arguments: args(json!({"content":"# Independent review\n\nThe current delegated delivery was inspected. Public behavior was exercised and matches the requested result. No blocking defect was found. The evidence is complete."})),
        }, &[]).await.unwrap();
        assert!(report.ok, "review report failed: {}", report.output);
        let report_path = serde_json::from_str::<serde_json::Value>(&report.output).unwrap()["reportPath"].as_str().unwrap().to_string();
        let reviewer_end = rt.handle_kernel_tool(&reviewer_id, &reviewer, &implicit, &ToolCall {
            call_id: "finish-current-review".into(), name: "turn.end".into(),
            arguments: args(json!({"outcome":"succeeded", "verdict":"ok", "deliveryOutcome":"verified_delivered", "reportPath":report_path, "summary":"Current delegated review passed"})),
        }, &[]).await.unwrap();
        assert!(reviewer_end.ok, "reviewer turn.end failed: {}", reviewer_end.output);
        let reviewed = rt.store.rebuild_task_snapshot(&delegated.task_id).unwrap();
        assert_eq!(reviewed.delivery_version, 4);
        assert_eq!(reviewed.review_receipts.last().unwrap().reviewed_delivery_version, Some(4));

        let root_gate_before_child_acceptance = rt.evaluate_task_delivery_acceptance(&root.task_id,
            ha_operators::review_op::AcceptanceConsumer::TaskCloseSucceeded,
            Some(ha_types::DeliveryOutcome::VerifiedDelivered));
        assert!(root_gate_before_child_acceptance.into_result().is_err(),
            "root verified outcome must not replace the delegated Task's executed_pending_review outcome");

        let close_delegation = rt.handle_kernel_tool(&root.task_id, &root, &explicit, &ToolCall {
            call_id: "accept-reviewed-delegation".into(), name: "task.close".into(),
            arguments: args(json!({"taskId":delegated.task_id, "outcome":"succeeded", "deliveryOutcome":"verified_delivered", "summary":"Accepted current reviewed delegation"})),
        }, &[]).await.unwrap();
        assert!(close_delegation.ok, "verified delegation close failed: {}", close_delegation.output);

        let close_root = rt.handle_kernel_tool(&root.task_id, &root, &explicit, &ToolCall {
            call_id: "close-root-once".into(), name: "task.close".into(),
            arguments: args(json!({"outcome":"succeeded", "deliveryOutcome":"verified_delivered", "summary":"Closed from the current reviewed delegation", "userReply":"### 结论摘要\n已完成并验收。\n\n### 执行来龙去脉\n经独立审查后关闭。"})),
        }, &[]).await.unwrap();
        assert!(close_root.ok, "root must close from the current delegated receipt: {}", close_root.output);
        assert_eq!(rt.store.rebuild_task_snapshot(&root.task_id).unwrap().status, ha_types::TaskStatus::Succeeded);
        assert_eq!(rt.store.replay(&rt.store.journal_path(&root.task_id)).iter().filter(|event| event.kind == "task.closed").count(), 1,
            "the verified root delivery must have one formal close event");
        let end_after_close = rt.handle_kernel_tool(&root.task_id, &root, &explicit, &ToolCall {
            call_id: "end-after-close".into(), name: "turn.end".into(),
            arguments: args(json!({"outcome":"succeeded", "deliveryOutcome":"verified_delivered", "summary":"The task is already closed"})),
        }, &[]).await.unwrap();
        assert!(!end_after_close.ok, "turn.end after formal close must be rejected without another review");
        assert_eq!(rt.store.rebuild_task_snapshot(&root.task_id).unwrap().status, ha_types::TaskStatus::Succeeded,
            "a rejected turn.end must not reopen or downgrade the formally closed root");
        let reviewer_count = rt.list_tasks(Some(&project)).iter()
            .filter(|task| task.snapshot.parent_task_id.as_deref() == Some(delegated.task_id.as_str())
                && task.snapshot.subagent_role == Some(ha_types::SubagentRole::Reviewer))
            .count();
        assert_eq!(reviewer_count, 1, "the current delegated review is sufficient; do not require a duplicate Reviewer");
    }
}

#[cfg(test)]
mod task_close_inbound_ticket_conservation_tests {
    use crate::{CreateTrustLevel, KernelRuntime};
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_operators::task_ops::TaskCreateInput;
    use ha_types::{TicketStatus, ToolCall};
    use serde_json::{json, Value};
    use std::collections::BTreeMap;

    fn mk_args(v: Value) -> BTreeMap<String, Value> {
        v.as_object()
            .cloned()
            .map(|m| m.into_iter().collect())
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn shared_explicit_main_session_blocks_succeeded_close_while_inbound_ticket_unsettled() {
        let dir = std::env::temp_dir().join(format!(
            "ha-close-inbound-tkt-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ws_a_dir = dir.join("ws-a");
        let ws_b_dir = dir.join("ws-b");
        std::fs::create_dir_all(&ws_a_dir).unwrap();
        std::fs::create_dir_all(&ws_b_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws_a = rt.create_workspace("ProjA", &ws_a_dir.display().to_string());
        let ws_b = rt.create_workspace("ProjB", &ws_b_dir.display().to_string());
        let proj_a = ws_a.projects[0].id.clone();
        let proj_b = ws_b.projects[0].id.clone();
        let a_explicit = ha_types::default_explicit_agent_for_project(&proj_a);
        let b_explicit = ha_types::default_explicit_agent_for_project(&proj_b);

        let origin_a = rt
            .create_task(
                TaskCreateInput {
                    title: "A 发起跨项目咨询".into(),
                    directive: "询问 B 接口契约".into(),
                    project_id: Some(proj_a),
                    agent_key: Some(a_explicit.clone()),
                    creator_id: Some("user".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();

        // 1) Cross-project inbound Ticket #1 wakes B:explicit shared main session (linked_task_id = None)
        let tkt1 = rt
            .create_structured_ticket(
                &proj_b,
                "simple",
                "核对 B 接口字段",
                "请确认返回体字段",
                None,
                &a_explicit,
                Some(&origin_a.snapshot.task_id),
            )
            .unwrap();
        assert!(tkt1.linked_task_id.is_none());
        let b_main = rt
            .list_tasks(Some(&proj_b))
            .into_iter()
            .find(|t| t.snapshot.agent_key.as_deref() == Some(b_explicit.as_str()))
            .expect("B explicit main session must exist");
        let b_tid = b_main.snapshot.task_id.clone();

        // Premature task.close(outcome="succeeded") without settling tkt1 MUST be blocked by Gate 004!
        let premature1 = rt
            .handle_kernel_tool(
                &b_tid,
                &b_main.snapshot,
                &b_explicit,
                &ToolCall {
                    call_id: "close-premature-1".into(),
                    name: "task.close".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "summary": "未调用 ticket.resolve 直接试图关闭主会话",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            !premature1.ok
                && premature1.output.contains("HA-ERR-GATE-004")
                && premature1.output.contains(&tkt1.ticket_id),
            "premature succeeded close must fail with HA-ERR-GATE-004 + ticketId, got: {}",
            premature1.output
        );

        // Settling tkt1 via ticket.resolve then closing B main session succeeds!
        rt.resolve_or_reject_ticket(&tkt1.ticket_id, &b_explicit, false, "已核实返回字段无误")
            .unwrap();
        let b_snap_resolved = rt.get_task(&b_tid).unwrap().snapshot;
        let ok_close1 = rt
            .handle_kernel_tool(
                &b_tid,
                &b_snap_resolved,
                &b_explicit,
                &ToolCall {
                    call_id: "close-ok-1".into(),
                    name: "task.close".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "summary": "工单已结案回传，正式收口",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            ok_close1.ok,
            "close after ticket.resolve must succeed: {}",
            ok_close1.output
        );

        // 2) Second cross-project inbound Ticket #2 reuses the SAME B:explicit main session:
        //    `ticketId` MUST advance from terminal tkt1 to tkt2 and enforce conservation again!
        let tkt2 = rt
            .create_structured_ticket(
                &proj_b,
                "simple",
                "二次核对错误码契约",
                "请确认错误码枚举",
                None,
                &a_explicit,
                Some(&origin_a.snapshot.task_id),
            )
            .unwrap();
        let b_reused = rt.get_task(&b_tid).unwrap().snapshot;
        assert_eq!(
            b_reused.ticket_id.as_deref(),
            Some(tkt2.ticket_id.as_str()),
            "reused Explicit Main Session must advance ticketId once previous ticket is terminal"
        );
        let premature2 = rt
            .handle_kernel_tool(
                &b_tid,
                &b_reused,
                &b_explicit,
                &ToolCall {
                    call_id: "close-premature-2".into(),
                    name: "task.close".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "summary": "第二次工单再次试图未结案关闭",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            !premature2.ok
                && premature2.output.contains("HA-ERR-GATE-004")
                && premature2.output.contains(&tkt2.ticket_id),
            "second reused inbound ticket must also block premature succeeded close: {}",
            premature2.output
        );

        // Emergency/abort close (`outcome="stopped"`) is NEVER blocked.
        let stopped_close = rt
            .handle_kernel_tool(
                &b_tid,
                &b_reused,
                &b_explicit,
                &ToolCall {
                    call_id: "close-stopped-2".into(),
                    name: "task.close".into(),
                    arguments: mk_args(json!({
                        "outcome": "stopped",
                        "summary": "止损中止当前会话轮次",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            stopped_close.ok,
            "outcome=stopped must never be blocked: {}",
            stopped_close.output
        );
        assert_eq!(
            rt.get_structured_ticket(&tkt2.ticket_id).unwrap().status,
            TicketStatus::Open
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn finalize_outcome_notification_suppresses_leader_wake_on_peer_handoff_and_wakes_on_ok() {
        let dir = std::env::temp_dir().join(format!(
            "ha-peer-finalize-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = crate::KernelRuntime::new(cfg, false);
        rt.write_state().startup_inference_gate.paused = true;
        let ws = rt.create_workspace("peer-finalize", &dir.display().to_string());
        let proj = ws.projects[0].id.clone();
        let explicit = ha_types::default_explicit_agent_for_project(&proj);
        let implicit = ha_types::default_implicit_agent_for_project(&proj);

        let leader = rt
            .create_task(
                TaskCreateInput {
                    title: "Leader".into(),
                    directive: "等待审查通过".into(),
                    project_id: Some(proj.clone()),
                    creator_id: Some(explicit),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(implicit.clone()),
                    task_kind: Some(ha_types::TaskKind::Work),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let worker = rt
            .create_task(
                TaskCreateInput {
                    title: "Worker".into(),
                    directive: "实现".into(),
                    project_id: Some(proj.clone()),
                    parent_task_id: Some(leader.task_id.clone()),
                    creator_id: Some(implicit.clone()),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(implicit.clone()),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    task_kind: Some(ha_types::TaskKind::Work),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let reviewer = rt
            .create_task(
                TaskCreateInput {
                    title: "Reviewer".into(),
                    directive: "审查".into(),
                    project_id: Some(proj.clone()),
                    parent_task_id: Some(leader.task_id.clone()),
                    creator_id: Some(implicit.clone()),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(implicit.clone()),
                    subagent_role: Some(ha_types::SubagentRole::Reviewer),
                    task_kind: Some(ha_types::TaskKind::Work),
                    depends_on: vec![worker.task_id.clone()],
                    reviewed_delivery_version: Some(0),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;

        // 1. Worker submits -> peer handoff wakes Reviewer; finalize notification must NOT wake Leader
        let w_end = rt
            .handle_kernel_tool(
                &worker.task_id,
                &worker,
                &implicit,
                &ha_types::ToolCall {
                    call_id: "fin-w1".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "deliveryOutcome": "executed_pending_review",
                        "summary": "Worker 完成待审"
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(w_end.ok, "{}", w_end.output);
        let w_after = rt.store.rebuild_task_snapshot(&worker.task_id).unwrap();
        rt.dispatch_table_driven_outcome_notification(&w_after);
        assert_eq!(
            rt.store
                .replay(&rt.store.journal_path(&leader.task_id))
                .into_iter()
                .filter(|e| e.kind == "task.input")
                .count(),
            0,
            "Leader must NOT be woken when Worker hands off directly to bound Reviewer"
        );

        // 2. Reviewer rejects round 1 -> wakes Worker; finalize notification must NOT wake Leader
        let r_snap = rt.store.rebuild_task_snapshot(&reviewer.task_id).unwrap();
        let rep1 = rt
            .handle_kernel_tool(
                &reviewer.task_id,
                &r_snap,
                &implicit,
                &ha_types::ToolCall {
                    call_id: "fin-rep1".into(),
                    name: "review.write_report".into(),
                    arguments: mk_args(json!({
                        "content": "# Review\nGate 1: defect found in edge case. Gate 2: incomplete. Verdict: rejected."
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        let rp1 = serde_json::from_str::<Value>(&rep1.output).unwrap()["reportPath"]
            .as_str()
            .unwrap()
            .to_string();
        let r_rej = rt
            .handle_kernel_tool(
                &reviewer.task_id,
                &r_snap,
                &implicit,
                &ha_types::ToolCall {
                    call_id: "fin-r-rej".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "verdict": "rejected",
                        "reportPath": rp1,
                        "summary": "打回给 Worker 修复"
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(r_rej.ok, "{}", r_rej.output);
        let r_after_rej = rt.store.rebuild_task_snapshot(&reviewer.task_id).unwrap();
        rt.dispatch_table_driven_outcome_notification(&r_after_rej);
        assert_eq!(
            rt.store
                .replay(&rt.store.journal_path(&leader.task_id))
                .into_iter()
                .filter(|e| e.kind == "task.input")
                .count(),
            0,
            "Leader must NOT be woken when Reviewer round 1 rejects back to Worker"
        );

        // 3. Reviewer ok -> wakes Leader in finalize notification!
        let w2 = rt.store.rebuild_task_snapshot(&worker.task_id).unwrap();
        let _ = rt
            .handle_kernel_tool(
                &worker.task_id,
                &w2,
                &implicit,
                &ha_types::ToolCall {
                    call_id: "fin-w2".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "deliveryOutcome": "executed_pending_review",
                        "summary": "修复完成再审"
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        let r_snap2 = rt.store.rebuild_task_snapshot(&reviewer.task_id).unwrap();
        let rep2 = rt
            .handle_kernel_tool(
                &reviewer.task_id,
                &r_snap2,
                &implicit,
                &ha_types::ToolCall {
                    call_id: "fin-rep2".into(),
                    name: "review.write_report".into(),
                    arguments: mk_args(json!({
                        "content": "# Review 2\nGate 1: edge case verified green. Gate 2: matches plan. Verdict: ok."
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        let rp2 = serde_json::from_str::<Value>(&rep2.output).unwrap()["reportPath"]
            .as_str()
            .unwrap()
            .to_string();
        let r_ok = rt
            .handle_kernel_tool(
                &reviewer.task_id,
                &r_snap2,
                &implicit,
                &ha_types::ToolCall {
                    call_id: "fin-r-ok".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "verdict": "ok",
                        "reportPath": rp2,
                        "summary": "独立审查通过"
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(r_ok.ok, "{}", r_ok.output);
        let r_after_ok = rt.store.rebuild_task_snapshot(&reviewer.task_id).unwrap();
        rt.dispatch_table_driven_outcome_notification(&r_after_ok);
        assert_eq!(
            rt.store
                .replay(&rt.store.journal_path(&leader.task_id))
                .into_iter()
                .filter(|e| e.kind == "task.input")
                .count(),
            1,
            "Leader MUST be woken once Reviewer returns verdict=ok"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn parallel_worker_reviewer_pairs_only_wake_explicit_depends_on_partner() {
        let dir = std::env::temp_dir().join(format!(
            "ha-parallel-peer-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = crate::KernelRuntime::new(cfg, false);
        rt.write_state().startup_inference_gate.paused = true;
        let ws = rt.create_workspace("parallel-peer", &dir.display().to_string());
        let proj = ws.projects[0].id.clone();
        let explicit = ha_types::default_explicit_agent_for_project(&proj);
        let implicit = ha_types::default_implicit_agent_for_project(&proj);

        let leader = rt
            .create_task(
                TaskCreateInput {
                    title: "Leader".into(),
                    directive: "协调并行 pairs".into(),
                    project_id: Some(proj.clone()),
                    creator_id: Some(explicit),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(implicit.clone()),
                    task_kind: Some(ha_types::TaskKind::Work),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;

        let w1 = rt
            .create_task(
                TaskCreateInput {
                    title: "Worker 1".into(),
                    directive: "实现模块 1".into(),
                    project_id: Some(proj.clone()),
                    parent_task_id: Some(leader.task_id.clone()),
                    creator_id: Some(implicit.clone()),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(implicit.clone()),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    task_kind: Some(ha_types::TaskKind::Work),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let w2 = rt
            .create_task(
                TaskCreateInput {
                    title: "Worker 2".into(),
                    directive: "实现模块 2".into(),
                    project_id: Some(proj.clone()),
                    parent_task_id: Some(leader.task_id.clone()),
                    creator_id: Some(implicit.clone()),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(implicit.clone()),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    task_kind: Some(ha_types::TaskKind::Work),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        // Explicit 1-to-1 bindings via depends_on (`r1 -> w1`, `r2 -> w2`); created under same parent.
        let r1 = rt
            .create_task(
                TaskCreateInput {
                    title: "Reviewer 1".into(),
                    directive: "审查模块 1".into(),
                    project_id: Some(proj.clone()),
                    parent_task_id: Some(leader.task_id.clone()),
                    creator_id: Some(implicit.clone()),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(implicit.clone()),
                    subagent_role: Some(ha_types::SubagentRole::Reviewer),
                    task_kind: Some(ha_types::TaskKind::Work),
                    depends_on: vec![w1.task_id.clone()],
                    reviewed_delivery_version: Some(0),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        // Update r2 later than r1 so updated_at sorting would have picked r2 if fallback still existed.
        let r2 = rt
            .create_task(
                TaskCreateInput {
                    title: "Reviewer 2".into(),
                    directive: "审查模块 2".into(),
                    project_id: Some(proj.clone()),
                    parent_task_id: Some(leader.task_id.clone()),
                    creator_id: Some(implicit.clone()),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(implicit.clone()),
                    subagent_role: Some(ha_types::SubagentRole::Reviewer),
                    task_kind: Some(ha_types::TaskKind::Work),
                    depends_on: vec![w2.task_id.clone()],
                    reviewed_delivery_version: Some(0),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;

        // 1. w1 submits -> MUST wake r1 ONLY (never r2 even though r2 has newer updated_at)
        let w1_end = rt
            .handle_kernel_tool(
                &w1.task_id,
                &w1,
                &implicit,
                &ha_types::ToolCall {
                    call_id: "par-w1".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "deliveryOutcome": "executed_pending_review",
                        "summary": "Worker 1 提交待审"
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(w1_end.ok, "{}", w1_end.output);
        let w1_json: Value = serde_json::from_str(&w1_end.output).unwrap();
        assert_eq!(w1_json["peerHandoff"]["action"], "wake_reviewer");
        assert_eq!(w1_json["peerHandoff"]["targetTaskId"], r1.task_id);
        assert_eq!(w1_json["peerHandoff"]["wokeLeader"], false);
        assert_eq!(
            rt.store
                .replay(&rt.store.journal_path(&r2.task_id))
                .into_iter()
                .filter(|e| e.kind == "task.input")
                .count(),
            0,
            "r2 must NEVER be cross-woken by w1"
        );

        // 2. r2 rejects -> MUST wake w2 ONLY (never w1)
        let r2_rep = rt
            .handle_kernel_tool(
                &r2.task_id,
                &r2,
                &implicit,
                &ha_types::ToolCall {
                    call_id: "par-r2-rep".into(),
                    name: "review.write_report".into(),
                    arguments: mk_args(json!({
                        "content": "# Review 2\nGate 1: defect in module 2. Gate 2: missing test. Verdict: rejected."
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        let rp2 = serde_json::from_str::<Value>(&r2_rep.output).unwrap()["reportPath"]
            .as_str()
            .unwrap()
            .to_string();
        let r2_rej = rt
            .handle_kernel_tool(
                &r2.task_id,
                &r2,
                &implicit,
                &ha_types::ToolCall {
                    call_id: "par-r2-rej".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "verdict": "rejected",
                        "reportPath": rp2,
                        "summary": "模块 2 需返工"
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(r2_rej.ok, "{}", r2_rej.output);
        let r2_json: Value = serde_json::from_str(&r2_rej.output).unwrap();
        assert_eq!(r2_json["peerHandoff"]["action"], "wake_worker");
        assert_eq!(r2_json["peerHandoff"]["targetTaskId"], w2.task_id);
        assert_eq!(r2_json["peerHandoff"]["wokeLeader"], false);
        assert_eq!(
            rt.store
                .replay(&rt.store.journal_path(&w1.task_id))
                .into_iter()
                .filter(|e| e.kind == "task.input")
                .count(),
            0,
            "w1 must NEVER be cross-woken by r2"
        );

        // 3. Unbound sibling Worker w3 (zero explicit depends_on Reviewer) MUST escalate to Leader
        let w3 = rt
            .create_task(
                TaskCreateInput {
                    title: "Worker 3 unbound".into(),
                    directive: "无绑定 Reviewer".into(),
                    project_id: Some(proj.clone()),
                    parent_task_id: Some(leader.task_id.clone()),
                    creator_id: Some(implicit.clone()),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(implicit.clone()),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    task_kind: Some(ha_types::TaskKind::Work),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let w3_end = rt
            .handle_kernel_tool(
                &w3.task_id,
                &w3,
                &implicit,
                &ha_types::ToolCall {
                    call_id: "par-w3".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "deliveryOutcome": "executed_pending_review",
                        "summary": "无绑定 Reviewer，必须上报 Leader"
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(w3_end.ok, "{}", w3_end.output);
        let w3_json: Value = serde_json::from_str(&w3_end.output).unwrap();
        assert_eq!(w3_json["peerHandoff"]["action"], "wake_leader");
        assert_eq!(w3_json["peerHandoff"]["wokeLeader"], true);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn task_close_posts_full_user_reply_to_explicit_session_while_preserving_concise_ledger_summary() {
        let dir = std::env::temp_dir().join(format!(
            "ha-close-user-reply-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let rt = KernelRuntime::new(
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            })),
            true,
        );
        let ws = rt.create_workspace("reply-ws", &dir.to_string_lossy());
        let proj = ws.projects[0].id.clone();
        let explicit = ha_types::default_explicit_agent_for_project(&proj);

        let root = rt
            .create_task(
                TaskCreateInput {
                    title: "Readonly project audit".into(),
                    directive: "audit current state".into(),
                    project_id: Some(proj.clone()),
                    creator_id: Some("user".into()),
                    agent_key: Some(explicit.clone()),
                    initial_owner: Some(explicit.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let full_report = "## 审计过程\n已核对核心表与入口。\n\n## 核心发现\n1. A 处已表化。\n2. B 处存在表外分支。\n\n## 建议\n优先收口 B 处并补充回归测试。";
        let close_res = rt
            .handle_kernel_tool(
                &root.task_id,
                &root,
                &explicit,
                &ha_types::ToolCall {
                    call_id: "close-with-reply".into(),
                    name: "task.close".into(),
                    arguments: mk_args(json!({
                        "taskId": root.task_id,
                        "outcome": "succeeded",
                        "deliveryOutcome": "investigated_only",
                        "summary": "完成只读审计并输出报告",
                        "userReply": full_report
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(close_res.ok, "{}", close_res.output);

        let snap = rt.store.rebuild_task_snapshot(&root.task_id).unwrap();
        let ckpt = snap.checkpoint.expect("checkpoint persisted");
        assert_eq!(ckpt.summary, "完成只读审计并输出报告");
        assert_eq!(ckpt.detail, full_report);

        let chat = rt.read_chat_history(Some(&explicit));
        let posted = chat.iter().rev().find(|e| {
            e.kind == "chat.message"
                && e.data.get("isTaskConclusion").and_then(Value::as_bool) == Some(true)
        });
        assert!(posted.is_some(), "conclusion message must be posted to explicit chat");
        let posted_entry = posted.unwrap();
        assert_eq!(
            posted_entry.data.get("content").and_then(Value::as_str),
            Some(full_report)
        );
        assert_eq!(
            posted_entry.data.get("taskOutcome").and_then(Value::as_str),
            Some("succeeded")
        );
        assert_eq!(
            posted_entry.data.get("conclusionSummary").and_then(Value::as_str),
            Some("完成只读审计并输出报告")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn top_level_explicit_close_rejects_missing_user_reply_and_preserves_delegation_lineage() {
        let dir = std::env::temp_dir().join(format!(
            "ha-close-ceremony-gate-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let rt = KernelRuntime::new(
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            })),
            true,
        );
        let ws = rt.create_workspace("ceremony-ws", &dir.to_string_lossy());
        let proj = ws.projects[0].id.clone();
        let explicit = ha_types::default_explicit_agent_for_project(&proj);
        let implicit = ha_types::default_implicit_agent_for_project(&proj);

        let root = rt
            .create_task(
                TaskCreateInput {
                    title: "委派审计交付测试".into(),
                    directive: "请委派分析并给我完整交代".into(),
                    project_id: Some(proj.clone()),
                    creator_id: Some("user".into()),
                    agent_key: Some(explicit.clone()),
                    initial_owner: Some(explicit.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;

        let child = rt
            .create_task(
                TaskCreateInput {
                    title: "隐式分析子任务".into(),
                    directive: "核查仓库现状".into(),
                    project_id: Some(proj.clone()),
                    parent_task_id: Some(root.task_id.clone()),
                    creator_id: Some(explicit.clone()),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(implicit.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;

        // Implicit child finishes via turn.end, then parent Explicit closes child without userReply!
        let child_end = rt
            .handle_kernel_tool(
                &child.task_id,
                &child,
                &implicit,
                &ha_types::ToolCall {
                    call_id: "end-child".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "deliveryOutcome": "investigated_only",
                        "summary": "子任务核查完毕",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(child_end.ok, "implicit child turn.end must succeed: {}", child_end.output);
        let child_close = rt
            .handle_kernel_tool(
                &root.task_id,
                &root,
                &explicit,
                &ha_types::ToolCall {
                    call_id: "close-child".into(),
                    name: "task.close".into(),
                    arguments: mk_args(json!({
                        "taskId": child.task_id,
                        "outcome": "succeeded",
                        "deliveryOutcome": "investigated_only",
                        "summary": "子任务核查完毕",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(child_close.ok, "explicit accepting delegated child without userReply must succeed: {}", child_close.output);

        // Top-level Explicit succeeded close WITHOUT userReply MUST be rejected!
        let missing_reply = rt
            .handle_kernel_tool(
                &root.task_id,
                &rt.get_task(&root.task_id).unwrap().snapshot,
                &explicit,
                &ha_types::ToolCall {
                    call_id: "close-no-reply".into(),
                    name: "task.close".into(),
                    arguments: mk_args(json!({
                        "taskId": root.task_id,
                        "outcome": "succeeded",
                        "deliveryOutcome": "investigated_only",
                        "summary": "一句简短摘要",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(!missing_reply.ok, "top-level explicit succeeded close without userReply must be rejected");
        assert!(missing_reply.output.contains("userReply"));

        // With complete userReply, closure succeeds and persists delegatedSteps metadata!
        let full_reply = "### 结论摘要\n已完成核查。\n\n### 执行来龙去脉\n显式 Agent 派发给隐式执行完成了核查并收回结论。\n\n### 核心结果与证据\n子任务核查完毕。\n\n### 遗留问题与下一步\n无";
        let ok_close = rt
            .handle_kernel_tool(
                &root.task_id,
                &rt.get_task(&root.task_id).unwrap().snapshot,
                &explicit,
                &ha_types::ToolCall {
                    call_id: "close-with-lineage".into(),
                    name: "task.close".into(),
                    arguments: mk_args(json!({
                        "taskId": root.task_id,
                        "outcome": "succeeded",
                        "deliveryOutcome": "investigated_only",
                        "summary": "委派核查已完成",
                        "userReply": full_reply,
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(ok_close.ok, "{}", ok_close.output);

        let chat = rt.read_chat_history(Some(&explicit));
        let posted = chat.iter().rev().find(|e| {
            e.kind == "chat.message"
                && e.data.get("taskId").and_then(Value::as_str) == Some(root.task_id.as_str())
                && e.data.get("isTaskConclusion").and_then(Value::as_bool) == Some(true)
        }).expect("conclusion message must be persisted");
        assert_eq!(posted.data.get("taskOutcome").and_then(Value::as_str), Some("succeeded"));
        assert_eq!(posted.data.get("deliveryOutcome").and_then(Value::as_str), Some("investigated_only"));
        let steps = posted.data.get("delegatedSteps").and_then(Value::as_array).expect("delegatedSteps must be populated");
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0]["taskId"].as_str(), Some(child.task_id.as_str()));
        assert_eq!(steps[0]["title"].as_str(), Some("隐式分析子任务"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
