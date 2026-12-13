use super::{ok_json, KernelToolCtx};
use ha_operators::{
    checkpoint_op::{commit_checkpoint_with_task_status, CommitCheckpointInput},
    task_ops::{task_close_op, task_close_with_delivery_op},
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
    let target_snap_owned = if tid != ctx.task_id {
        Some(
            ctx.rt
                .get_task(tid)
                .ok_or_else(|| {
                    ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::ResourceNotFound,
                        &format!("unknown task: {tid}"),
                    )
                })?
                .snapshot,
        )
    } else {
        None
    };
    let target_snap = target_snap_owned.as_ref().unwrap_or(ctx.snap);
    let is_self_shared_main_session =
        tid == ctx.task_id && crate::KernelRuntime::is_shared_main_session_task(target_snap);
    let unsettled_inbound_tkt_id: Option<String> = if is_self_shared_main_session {
        target_snap
            .ticket_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|btid| ctx.rt.get_structured_ticket(btid))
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
    let parsed_delivery_outcome = match ctx.args.trimmed("deliveryOutcome") {
        Some(raw) => Some(ha_types::DeliveryOutcome::parse_loose(raw).ok_or_else(|| {
            ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::InvalidInput,
                &format!(
                    "非法 deliveryOutcome `{raw}`：仅允许 investigated_only | plan_proposed | executed_pending_review | verified_delivered | rejected | handed_off。"
                ),
            )
        })?),
        None => None,
    };
    let effective_delivery_outcome = if outcome == "succeeded" {
        parsed_delivery_outcome.or(target_snap.delivery_outcome)
    } else {
        Some(ha_types::DeliveryOutcome::Rejected)
    };
    let mut verified_review_receipt_id: Option<String> = None;
    if outcome == "succeeded" {
        let live_kids = ctx.rt.live_child_ids(tid);
        let live_tickets = ctx.rt.live_outgoing_ticket_ids(tid);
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
        if let Some(rec) = ctx
            .rt
            .evaluate_task_delivery_acceptance(
                tid,
                ha_operators::review_op::AcceptanceConsumer::TaskCloseSucceeded,
                effective_delivery_outcome,
            )
            .into_result()?
        {
            verified_review_receipt_id = Some(rec.receipt_id);
        }
    }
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
    ctx.rt.commit_terminal_summary(
        tid, outcome, raw_summary, "完成本轮收口校验并执行 task.close 交付关闭", fc,
    ).map_err(|e| e.to_string())?;
    ctx.rt.reconcile_plan_steps_on_terminal(tid, outcome);
    match task_close_with_delivery_op(
        &ctx.rt.store,
        tid,
        ctx.holder,
        close_roles,
        outcome,
        Some(raw_summary),
        effective_delivery_outcome,
    ) {
        Ok(s) => {
            ctx.rt.record_dispatch_event(
                tid, None, None, ctx.holder, None, None, None, "task.close", outcome,
                verified_review_receipt_id.as_deref(), Some(raw_summary),
            );
            ctx.rt.apply_closed_task(tid, s.clone(), tid != ctx.task_id);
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
    let reviewed_delivery_version = ctx
        .rt
        .store
        .replay(&ctx.rt.store.journal_path(ctx.task_id))
        .into_iter()
        .find(|event| event.kind == "task.created")
        .and_then(|event| {
            event
                .data
                .get("reviewedDeliveryVersion")
                .and_then(Value::as_u64)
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
        let has_explicit_verdict = matches!(
            explicit_verdict.as_deref(),
            Some(
                "ok" | "pass"
                    | "passed"
                    | "approved"
                    | "approve"
                    | "rejected"
                    | "reject"
                    | "failed"
                    | "fail"
            )
        );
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
    let mut user_summary = ctx
        .args
        .trimmed("userSummary")
        .unwrap_or(&summary)
        .to_string();
    let ckpt_title = ctx.args.trimmed("title").or(Some(summary.as_str()));
    if let (Some(pid), Some(auto_name)) = (
        ctx.snap.project_id.as_deref(),
        ha_operators::intake_op::derive_auto_project_name(ckpt_title, None, &ctx.snap.title),
    ) {
        ctx.rt.auto_rename_project_if_unlocked(pid, &auto_name);
    }
    let should_rollback = ctx.args.bool_or("shouldRollback", false);
    let is_design_agent = ctx.snap.is_design_member();
    let holder_turn_policy = ha_operators::fsm::lookup_role_policy_for_key(
        ctx.holder,
        ctx.snap.subagent_role,
        is_design_agent,
    );
    let mut review_breaker_escalated = false;
    let mut actual_returned_to: Option<String> = None;
    if !should_rollback && outcome == "succeeded" && !ctx.rt.has_inflight_delegations(ctx.task_id) {
        let rejected_rounds = ctx
            .snap
            .review_receipts
            .iter()
            .filter(|r| r.verdict != "ok")
            .count();
        let latest_not_ok = ctx
            .snap
            .review_receipts
            .last()
            .is_some_and(|r| r.verdict != "ok");
        if rejected_rounds >= ha_types::MAX_REVIEW_REJECT_ROUNDS
            && latest_not_ok
            && ctx.rt.task_requires_plan_and_review(ctx.task_id)
        {
            // Break Catch-22 deadlock: once the 2-round review rejection breaker has tripped,
            // task.create(worker/planner/reviewer) is forbidden, so turn.end MUST cleanly
            // escalate back to Explicit/CEO as `failed` (never falsely resolving the Ticket).
            review_breaker_escalated = true;
            outcome = "failed".to_string();
            let tag = format!("[审查满 {rejected_rounds} 轮熔断上交裁决] ");
            if !summary.contains("熔断") {
                summary = format!("{tag}{summary}");
            }
            if !user_summary.contains("熔断") {
                user_summary = format!("{tag}{user_summary}");
            }
        } else if holder_turn_policy.requires_review_receipt_on_turn_end {
            ctx.rt.check_review_receipt_gate(ctx.task_id)?;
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
    let has_inflight = ctx.rt.has_inflight_delegations(ctx.task_id);
    let all_proj_tickets = ctx
        .rt
        .list_structured_tickets(ctx.snap.project_id.as_deref());
    let bound_tid = ctx
        .snap
        .ticket_id
        .as_deref()
        .filter(|s| !s.trim().is_empty());
    let active_holder_ticket = all_proj_tickets.iter().find(|t| {
        matches!(
            t.status,
            ha_types::TicketStatus::Open
                | ha_types::TicketStatus::Triaged
                | ha_types::TicketStatus::InProgress
        ) && (bound_tid.is_some_and(|btid| t.ticket_id == btid)
            || (bound_tid.is_none()
                && t.assignee_agent_key == ctx.holder
                && t.linked_task_id
                    .as_deref()
                    .map(|s| s.trim().is_empty())
                    .unwrap_or(true)))
    });
    let effective_tid = bound_tid.or_else(|| active_holder_ticket.map(|t| t.ticket_id.as_str()));
    // Strictly require an ACTIVE (non-terminal) holder ticket; NEVER resurrect an already-closed
    // historical ticket (`Resolved` / `Rejected`) to trap `turn.end` in `HA-ERR-GATE-003`.
    let linked_ticket_for_bug = active_holder_ticket;
    let has_unresolved_bug_without_implicit_driver =
        if holder_turn_policy.blocks_unresolved_bug_on_turn_end && !has_inflight {
            if let Some(tkt) = linked_ticket_for_bug.filter(|t| !t.bug_ids.is_empty()) {
                let proj_bugs = ctx.rt.list_bugs(ctx.snap.project_id.as_deref(), None, true);
                let has_unresolved_bug = tkt.bug_ids.iter().any(|bid| {
                    proj_bugs.iter().any(|b| {
                        b.bug_id.eq_ignore_ascii_case(bid)
                            && !matches!(
                                b.status,
                                ha_types::BugStatus::Resolved | ha_types::BugStatus::Closed
                            )
                    })
                });
                has_unresolved_bug
                    && !all_proj_tickets.iter().any(|ot| {
                        ot.ticket_id != tkt.ticket_id
                            && ot.assignee_agent_key != ctx.holder
                            && matches!(
                                ot.status,
                                ha_types::TicketStatus::Open
                                    | ha_types::TicketStatus::Triaged
                                    | ha_types::TicketStatus::InProgress
                            )
                            && ot
                                .bug_ids
                                .iter()
                                .any(|b| tkt.bug_ids.iter().any(|tb| tb.eq_ignore_ascii_case(b)))
                    })
            } else {
                false
            }
        } else {
            false
        };
    ha_operators::fsm::evaluate_turn_end_conservation_table(
        ha_operators::fsm::TurnEndConservationFacts {
            should_rollback,
            is_design_agent,
            outcome_is_succeeded: outcome == "succeeded",
            is_closed: ctx.snap.stage == Some(TaskStage::Closed),
            has_parent_or_subagent: has_parent_task,
            has_agent_creator,
            has_active_ticket: active_holder_ticket.is_some(),
            active_ticket_id: effective_tid,
            has_inflight_delegations: has_inflight,
            has_unresolved_bug_without_implicit_driver,
        },
    )?;

    if should_rollback {
        let mut rb = BTreeMap::new();
        rb.insert(
            "checkpointId".into(),
            Value::String(format!(
                "rb-{}",
                &uuid::Uuid::new_v4().simple().to_string()[..8]
            )),
        );
        if let Some(parent_cid) = ctx.args.str("rollbackToCheckpointId").or_else(|| {
            ctx.snap
                .checkpoint
                .as_ref()
                .map(|c| c.checkpoint_id.as_str())
        }) {
            rb.insert(
                "parentCheckpointId".into(),
                Value::String(parent_cid.to_string()),
            );
        }
        rb.insert(
            "reason".into(),
            Value::String(ctx.args.str_or("rollbackReason", "探索回退").to_string()),
        );
        if let Some(p) = ctx.args.str("purpose") {
            rb.insert("purpose".into(), Value::String(p.to_string()));
        }
        rb.insert("summary".into(), Value::String(summary.clone()));
        ctx.rt
            .store
            .append(
                &ctx.rt.store.journal_path(ctx.task_id),
                "checkpoint.rollback",
                rb,
            )
            .map_err(|e| {
                ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::OperationFailed,
                    &format!("checkpoint.rollback 落盘失败：{e}"),
                )
            })?;
    } else {
        if let Some(raw_do) = ctx.args.trimmed("deliveryOutcome") {
            let parsed = ha_types::DeliveryOutcome::parse_loose(raw_do).ok_or_else(|| {
                ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::InvalidInput,
                    &format!("非法 deliveryOutcome `{raw_do}`。"),
                )
            })?;
            let mut upd = BTreeMap::new();
            upd.insert(
                "deliveryOutcome".into(),
                Value::String(parsed.as_str().to_string()),
            );
            ctx.rt
                .store
                .append(&ctx.rt.store.journal_path(ctx.task_id), "task.updated", upd)
                .map_err(|e| {
                    ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::OperationFailed,
                        &format!("deliveryOutcome 落盘失败：{e}"),
                    )
                })?;
        }
        let standby_status = ha_operators::fsm::task_fsm_op::turn_end_standby_status(
            &outcome,
            has_inflight,
            ctx.snap.requires_manager_acceptance,
        );
        commit_checkpoint_with_task_status(
            &ctx.rt.store,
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
            standby_status,
        )
        .map_err(|e| {
            ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::OperationFailed,
                &format!("checkpoint 落盘失败：{e}"),
            )
        })?;
        if let Err(err) = ctx.rt.store.ensure_hierarchical_checkpoint_index(
            ctx.task_id,
            0,
            ctx.rt.config.context_window_tokens,
        ) {
            eprintln!("checkpoint index {}: {err}", ctx.task_id);
        }
        if holder_turn_policy.self_closes_on_turn_end {
            ctx.rt.reconcile_plan_steps_on_terminal(ctx.task_id, &outcome);
            let closed_mem = task_close_op(
                &ctx.rt.store,
                ctx.task_id,
                "admin",
                &[],
                &outcome,
                Some(&user_summary),
            ).map_err(|e| e.to_string())?;
            ctx.rt.cache_task_snapshot_and_dequeue(ctx.task_id, closed_mem);
            ctx.rt.broadcast_update(
                "task.updated",
                json!({ "taskId": ctx.task_id, "closed": true, "outcome": outcome }),
            );
        } else if standby_status.is_some() {
            let fresh_snap = ctx
                .rt
                .store
                .rebuild_task_snapshot(ctx.task_id)
                .ok_or_else(|| {
                    ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::OperationFailed,
                        "turn.end 已写入待命状态，但无法从 Organ Journal 重建任务快照。",
                    )
                })?;
            ctx.rt.cache_task_snapshot(ctx.task_id, fresh_snap);
            ctx.rt.dequeue_task(ctx.task_id);
            if ctx.rt.get_task(ctx.task_id).is_some_and(|task| task.snapshot.status == ha_types::TaskStatus::ReadyForReview) {
                ctx.rt.wake_dependency_dependents(ctx.task_id).map_err(|e| {
                    ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::OperationFailed,
                        &format!("提交后依赖重算失败：{e}"),
                    )
                })?;
            }
            ctx.rt.broadcast_update(
                "task.updated",
                json!({ "taskId": ctx.task_id, "standbyWaitingChildren": true }),
            );
        } else if crate::KernelRuntime::is_shared_main_session_task(ctx.snap) {
            ctx.rt.dequeue_task(ctx.task_id);
            ctx.rt.broadcast_update(
                "task.updated",
                json!({ "taskId": ctx.task_id, "idleYielded": true }),
            );
        } else {
            ctx.rt.dequeue_task(ctx.task_id);
            ctx.rt
                .reconcile_plan_steps_on_terminal(ctx.task_id, &outcome);
            let fresh_snap = ctx
                .rt
                .store
                .rebuild_task_snapshot(ctx.task_id)
                .unwrap_or_else(|| ctx.snap.clone());
            ctx.rt.cache_task_snapshot(ctx.task_id, fresh_snap.clone());
            let returned_to = ctx
                .rt
                .try_return_ownership_to_creator_with_report(
                    ctx.task_id,
                    &fresh_snap,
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
            // Contract 1 & Contract 4:
            // - Internal leaf subagents (`subagent_role.is_some()`) NEVER resolve, reject, or
            //   close any parent/inbound Ticket on `turn.end`.
            // - Top-level driver tasks bound to an engineering Ticket ONLY reject/return on
            //   failure/breaker (`is_rej == true`); formal resolution (`Resolved`) requires
            //   explicit `ticket.resolve` (exempt fast/simple/search/discussion tickets may settle).
            if fresh_snap.subagent_role.is_none() {
                if let Some(ref bound_tkt) = fresh_snap.ticket_id {
                    let is_rej =
                        ha_operators::status_projection_op::is_rejected_outcome(outcome.as_str());
                    if let Some(tkt_rec) = ctx.rt.get_structured_ticket(bound_tkt) {
                        let is_linked_driver = tkt_rec
                            .linked_task_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(|ltid| ltid == ctx.task_id)
                            .unwrap_or(true);
                        let requires_formal_resolve =
                            ha_operators::fsm::ticket_kind_requires_review(&tkt_rec.kind);
                        if is_linked_driver && (is_rej || !requires_formal_resolve) {
                            let _ = ctx
                                .rt
                                .resolve_or_reject_ticket(
                                    bound_tkt,
                                    ctx.holder,
                                    is_rej,
                                    &user_summary,
                                )
                                .map_err(|e| {
                                    ha_operators::fsm::format_agent_error(
                                        ha_operators::fsm::AgentErrorCode::OperationFailed,
                                        &format!("Ticket 结案落盘失败：{e}"),
                                    )
                                })?;
                        }
                    }
                }
            }
        }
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
    let standby_waiting_children = !should_rollback && ctx.rt.has_inflight_delegations(ctx.task_id);
    let is_shared_idle_yield = !should_rollback
        && !standby_waiting_children
        && !holder_turn_policy.self_closes_on_turn_end
        && crate::KernelRuntime::is_shared_main_session_task(ctx.snap);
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
        "idleYielded": is_shared_idle_yield,
        "reviewCircuitBreakerEscalated": review_breaker_escalated,
        "standbyWaitingChildren": standby_waiting_children,
        "returnedToCreator": returned_to,
        "deliveryEventId": delivery_event_id,
        "deliveryVersion": delivery_version,
    }))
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
            arguments: args(json!({"outcome":"succeeded", "deliveryOutcome":"verified_delivered", "summary":"Closed from the current reviewed delegation"})),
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
}
