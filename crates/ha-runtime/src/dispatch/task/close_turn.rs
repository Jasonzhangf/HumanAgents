use super::{ok_json, KernelToolCtx};
use ha_operators::{
    checkpoint_op::{commit_checkpoint_with_task_status, CommitCheckpointInput},
    subjects::s5_turn_settlement::{
        plan_review_report_write, s5_hybrid_peer_handoff_settlement, AdmittedHybridPeerHandoffPlan,
        HybridPeerHandoffContext, HybridPeerHandoffRequest, HybridPeerHandoffRequestBody,
    },
    task_ops::task_close_at_snapshot_op,
};
use ha_types::{CloseTurnEffectKind, CompressedCheckpoint, KernelError, TaskStage};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn format_close_turn_kernel_error(err: KernelError) -> String {
    match err {
        KernelError::TaskCloseForbidden { .. } => ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::TaskCloseForbidden,
            &err.to_string(),
        ),
        KernelError::CasConflict { .. } | KernelError::UnknownTask(_) => {
            ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::OperationFailed,
                &err.to_string(),
            )
        }
        other => other.to_string(),
    }
}

pub(super) fn op_task_close(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let tid = ctx.args.trimmed_or("taskId", ctx.task_id);
    let outcome = ctx.args.trimmed_or("outcome", "succeeded");
    let raw_summary = ctx.args.trimmed("summary");
    let user_reply = ctx.args.alias_trimmed(&["userReply", "user_reply", "report"]);
    let raw_delivery_outcome = ctx.args.trimmed("deliveryOutcome");
    let pending_edits = tid == ctx.task_id && !ctx.turn_file_changes.is_empty();

    let (target_snap, admitted) = crate::subjects::s4_execution::admit_task_close_tool_via_chip(
        ctx.rt,
        tid,
        ctx.task_id,
        ctx.holder,
        outcome,
        raw_summary,
        user_reply,
        raw_delivery_outcome,
        pending_edits,
    )
    .map_err(format_close_turn_kernel_error)?;

    close_task(ctx, &target_snap, &admitted)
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
        let mut latest_snap = snap.clone();
        let mut extra_args = BTreeMap::from([
            ("summary".into(), json!(summary)),
            ("purpose".into(), json!(snap.title)),
            ("process".into(), json!(process)),
            ("result".into(), json!(result)),
        ]);

        if snap.subagent_role == Some(ha_types::SubagentRole::Reviewer) {
            if let Some((verdict, report_body)) =
                ha_operators::stream_fold_op::parse_explicit_delegated_review_verdict(result)
            {
                let report_call = ha_types::ToolCall {
                    call_id: String::new(),
                    name: "review.write_report".into(),
                    arguments: BTreeMap::from([
                        ("content".into(), json!(report_body)),
                        ("title".into(), json!(snap.title)),
                    ]),
                };
                let report_out = op_review_write_report(&KernelToolCtx {
                    rt: self,
                    task_id: &snap.task_id,
                    snap: &latest_snap,
                    holder,
                    call: &report_call,
                    args: ha_types::JsonOpArgs(&report_call.arguments),
                    turn_file_changes: changes,
                })?;
                let report_json: Value = serde_json::from_str(&report_out)
                    .map_err(|e| format!("解析审查报告写入结果失败：{e}"))?;
                let report_path = report_json
                    .get("reportPath")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "review.write_report 未返回有效 reportPath".to_string())?;
                if let Some(rebuilt) = self.store.rebuild_task_snapshot(&snap.task_id) {
                    self.write_state()
                        .tasks
                        .insert(snap.task_id.clone(), rebuilt.clone());
                    latest_snap = rebuilt;
                }
                extra_args.insert("outcome".into(), json!("succeeded"));
                extra_args.insert("verdict".into(), json!(verdict));
                extra_args.insert("reportPath".into(), json!(report_path));
            }
        }

        let call = ha_types::ToolCall {
            call_id: String::new(),
            name: "turn.end".into(),
            arguments: extra_args,
        };
        op_turn_end(&KernelToolCtx {
            rt: self,
            task_id: &latest_snap.task_id,
            snap: &latest_snap,
            holder,
            call: &call,
            args: ha_types::JsonOpArgs(&call.arguments),
            turn_file_changes: changes,
        })
        .map(|_| ())
    }

    pub(crate) fn admit_task_close(
        &self,
        target_snap: &ha_types::TaskSnapshot,
        closing_self: bool,
        outcome: &str,
        delivery: Option<ha_types::DeliveryOutcome>,
        pending_edits: bool,
    ) -> Result<Option<String>, String> {
        crate::subjects::s4_execution::admit_task_close_via_chip(
            self,
            target_snap,
            closing_self,
            outcome,
            delivery,
            pending_edits,
        )
        .map(|admitted| admitted.verified_review_receipt_id)
        .map_err(|e| e.to_string())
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
            ha_operators::task_ops::task_close_at_snapshot_op(
                journal,
                snap,
                actor,
                &[],
                outcome,
                Some(summary),
                snap.delivery_outcome,
            )
        })
        .map_err(|e| e.to_string())?;
        self.reconcile_plan_steps_on_terminal(tid, outcome);
        self.cascade_close_reviewed_children(tid, outcome);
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
    admitted: &ha_types::AdmittedCloseTurn,
) -> Result<String, String> {
    let tid = admitted.task.task_id();
    let outcome = admitted.outcome.as_str();
    let raw_summary = admitted.summary.as_str();
    let effective_user_delivery = admitted.effective_user_delivery.as_str();
    let close_roles = admitted.close_roles.as_slice();
    let fc = if tid == ctx.task_id {
        ctx.turn_file_changes
    } else {
        &[]
    };
    let closed = ctx
        .rt
        .store
        .with_task_journal(tid, |journal| {
            let expected = if tid == ctx.task_id {
                ctx.snap
            } else {
                target_snap
            };
            let locked = ctx.rt.turn_return_snapshot(tid, expected)?;
            let _checkpoint = crate::KernelRuntime::commit_terminal_summary_with_detail(
                journal,
                &locked,
                outcome,
                raw_summary,
                effective_user_delivery,
                "完成本轮收口校验并执行 task.close 交付关闭",
                fc,
            )?;
            task_close_at_snapshot_op(
                journal,
                &locked,
                ctx.holder,
                close_roles,
                outcome,
                Some(raw_summary),
                admitted.effective_delivery_outcome,
            )
        })
        .flatten();
    match closed {
        Ok(s) => {
            ctx.rt.apply_closed_task(tid, s.clone(), tid != ctx.task_id);
            ctx.rt.emit_explicit_session_conclusion_if_top_level(
                tid,
                outcome,
                raw_summary,
                effective_user_delivery,
            );
            ctx.rt.reconcile_plan_steps_on_terminal(tid, outcome);
            ctx.rt.record_dispatch_event(
                tid,
                None,
                None,
                ctx.holder,
                None,
                None,
                None,
                "task.close",
                outcome,
                admitted.verified_review_receipt_id.as_deref(),
                Some(raw_summary),
            );
            ctx.rt.cascade_close_reviewed_children(tid, outcome);
            let _ = ctx.rt.activate_memory_agent_for_closed_task(&s, outcome);
            ctx.rt.broadcast_update(
                "task.updated",
                json!({ "taskId": tid, "closed": true, "outcome": outcome }),
            );
            ctx.rt.notify_dag_reevaluation(tid, "task_closed");
            ctx.rt.drain_queue();
            let _ = ctx.rt.inspect_task_anomalies();
            ok_json(s)
        }
        Err(e) => Err(format_close_turn_kernel_error(e)),
    }
}

pub(super) fn op_review_write_report(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let reviewer_events = ctx
        .rt
        .store
        .replay(&ctx.rt.store.journal_path(ctx.task_id));
    let generated_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let plan = plan_review_report_write(
        ctx.snap,
        ctx.task_id,
        ctx.holder,
        ctx.args.trimmed_or("content", ""),
        ctx.args.trimmed("title"),
        &reviewer_events,
        &generated_at,
    )?;

    let reviews_dir = ctx.rt.config.data_root.join("reviews");
    std::fs::create_dir_all(&reviews_dir).map_err(|e| {
        ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::OperationFailed,
            &format!("创建审查报告目录失败：{e}"),
        )
    })?;
    let report_path = reviews_dir.join(&plan.file_name);
    std::fs::write(&report_path, &plan.full_markdown).map_err(|e| {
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
        Value::String(plan.reviewed_task_id),
    );
    ev_data.insert(
        "reviewedDeliveryVersion".into(),
        Value::from(plan.reviewed_delivery_version),
    );
    if let Some(ref rtkt) = plan.review_ticket_id {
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
        "reviewTicketId": plan.review_ticket_id,
        "bytes": plan.full_markdown.len(),
    }))
}

pub(super) fn op_turn_end(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let raw_outcome = ctx.args.trimmed_or("outcome", "succeeded");
    let explicit_verdict = ctx.args.trimmed("verdict").map(str::to_ascii_lowercase);
    let raw_report_path = ctx.args.alias_trimmed(&["reportPath", "reviewReportPath"]);
    let raw_summary = ctx.args.trimmed("summary");
    let raw_user_summary = ctx.args.trimmed("userSummary");
    let should_rollback = ctx.args.bool_or("shouldRollback", false);
    let wait_since_board_seq = ctx
        .args
        .alias_u64(&["waitSinceBoardSeq", "wait_since_board_seq"]);
    let raw_wake_on = ctx.args.alias_trimmed(&["wakeOn", "wake_on"]);
    let raw_delivery_outcome = ctx.args.trimmed("deliveryOutcome");
    let ckpt_title = ctx.args.trimmed("title");

    let admitted = crate::subjects::s4_execution::admit_turn_end_via_chip(
        ctx.rt,
        ctx.snap,
        ctx.task_id,
        ctx.holder,
        raw_outcome,
        raw_summary,
        raw_user_summary,
        raw_delivery_outcome,
        ckpt_title,
        should_rollback,
        explicit_verdict.as_deref(),
        raw_report_path,
        wait_since_board_seq,
        raw_wake_on,
    )
    .map_err(format_close_turn_kernel_error)?;

    let effect = admitted.effect;
    let outcome = admitted.outcome.as_str();
    let summary = admitted.summary.as_str();
    let user_summary = admitted.user_summary.as_str();
    let mut actual_returned_to: Option<String> = None;
    let mut peer_handoff_receipt: Option<Value> = None;

    let operation_error = |e: KernelError| {
        ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::OperationFailed,
            &e.to_string(),
        )
    };
    if effect == CloseTurnEffectKind::Return && admitted.closing_self {
        if let Some(target) = ctx
            .rt
            .resume_review_return(
                ctx.snap,
                ctx.holder,
                outcome,
                admitted.explicit_verdict.as_deref(),
                admitted.verified_review_report_path.as_deref(),
                admitted.reviewed_delivery_version,
            )
            .map_err(operation_error)?
        {
            return ok_json(json!({
                "committed": true, "outcome": outcome, "idleYielded": false,
                "reviewCircuitBreakerEscalated": admitted.review_breaker_escalated,
                "standbyWaitingChildren": false, "returnedToCreator": target,
            }));
        }
    }
    let mut st = ctx.rt.write_state();
    let committed = ctx
        .rt
        .store
        .with_task_journal(ctx.task_id, |journal| {
            let authorized = ctx
                .rt
                .turn_return_snapshot(ctx.task_id, ctx.snap)
                .map_err(operation_error)?;
            if effect == CloseTurnEffectKind::Rollback {
                let mut rb = BTreeMap::from([
                    (
                        "checkpointId".into(),
                        json!(format!(
                            "rb-{}",
                            &uuid::Uuid::new_v4().simple().to_string()[..8]
                        )),
                    ),
                    (
                        "reason".into(),
                        json!(ctx.args.str_or("rollbackReason", "探索回退")),
                    ),
                    ("summary".into(), json!(summary)),
                ]);
                if let Some(parent_cid) = ctx
                    .args
                    .str("rollbackToCheckpointId")
                    .or_else(|| authorized.checkpoint.as_ref().map(|c| c.checkpoint_id.as_str()))
                {
                    rb.insert("parentCheckpointId".into(), json!(parent_cid));
                }
                if let Some(p) = ctx.args.str("purpose") {
                    rb.insert("purpose".into(), json!(p));
                }
                journal
                    .append(&journal.journal_path(ctx.task_id), "checkpoint.rollback", rb)
                    .map_err(|e| {
                        ha_operators::fsm::format_agent_error(
                            ha_operators::fsm::AgentErrorCode::OperationFailed,
                            &format!("checkpoint.rollback 落盘失败：{e}"),
                        )
                    })?;
                return Ok::<_, String>(authorized);
            }
            if let Some(parsed) = admitted.parsed_delivery_outcome {
                let mut upd = BTreeMap::new();
                upd.insert(
                    "deliveryOutcome".into(),
                    Value::String(parsed.as_str().to_string()),
                );
                journal
                    .append(&journal.journal_path(ctx.task_id), "task.updated", upd)
                    .map_err(|e| {
                        ha_operators::fsm::format_agent_error(
                            ha_operators::fsm::AgentErrorCode::OperationFailed,
                            &format!("deliveryOutcome 落盘失败：{e}"),
                        )
                    })?;
            }
            if admitted.wait_since_board_seq.is_some() || admitted.wake_on_board.is_some() {
                let mut upd = BTreeMap::new();
                if let Some(seq) = admitted.wait_since_board_seq {
                    upd.insert("lastBoardSeq".into(), Value::from(seq));
                }
                if let Some(ref mode) = admitted.wake_on_board {
                    upd.insert("wakeOnBoard".into(), Value::String(mode.clone()));
                }
                journal
                    .append(&journal.journal_path(ctx.task_id), "task.updated", upd)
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
                    outcome: outcome.to_string(),
                    summary: summary.to_string(),
                    turn_count: ctx.snap.turn_count,
                    compressed: Some(CompressedCheckpoint {
                        summary: summary.to_string(),
                        purpose: ctx.args.str("purpose").map(String::from),
                        process: ctx.args.str("process").map(String::from),
                        result: ctx.args.str("result").map(String::from),
                        key_facts: Vec::new(),
                        artifacts: Vec::new(),
                        file_changes: ctx.turn_file_changes.to_vec(),
                    }),
                    recovery_state: None,
                },
                admitted.turn_end_task_status,
            )
            .map_err(|e| {
                ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::OperationFailed,
                    &format!("checkpoint 落盘失败：{e}"),
                )
            })?;
            if admitted.retain_from_queue {
                st.queue.retain(|id| id != ctx.task_id);
            }
            let committed = journal
                .rebuild_task_snapshot(ctx.task_id)
                .ok_or_else(|| operation_error(KernelError::UnknownTask(ctx.task_id.into())))?;
            if admitted.update_in_memory_task {
                st.tasks.insert(ctx.task_id.into(), committed.clone());
            }
            Ok(committed)
        })
        .map_err(operation_error)??;
    drop(st);
    if effect != CloseTurnEffectKind::Rollback {
        if let Err(err) = ctx.rt.store.ensure_hierarchical_checkpoint_index(
            ctx.task_id,
            0,
            ctx.rt.config.context_window_tokens,
        ) {
            eprintln!("checkpoint index {}: {err}", ctx.task_id);
        }
        if effect == CloseTurnEffectKind::Close {
            ctx.rt
                .commit_admitted_close(&committed, "admin", outcome, user_summary)?;
        } else if admitted.check_board_lost_wakeup {
            if effect == CloseTurnEffectKind::Wait {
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
            if let Some(since_seq) = admitted.wait_since_board_seq.or(committed.last_board_seq) {
                let swarm_root = ctx.rt.resolve_swarm_root_task_id(ctx.task_id);
                let unseen = ctx
                    .rt
                    .unseen_matching_board_messages(&swarm_root, &committed, since_seq);
                if !unseen.is_empty() {
                    let max_seq = unseen.iter().map(|e| e.seq).max().unwrap_or(since_seq);
                    let digest = crate::KernelRuntime::format_board_entries_digest(&unseen);
                    if let Err(err) = ctx.rt.record_task_board_cursor(ctx.task_id, max_seq) {
                        eprintln!("[swarm-board] record cursor {}: {err}", ctx.task_id);
                    }
                    if let Err(err) = ctx.rt.wake_task_with_correlated_input(
                        ctx.task_id,
                        &digest,
                        "swarm_board_lost_wakeup",
                        Some("Swarm Board 补充唤醒"),
                        "swarm_board",
                        Some(&format!("swarm-board-catchup:{}:{max_seq}", ctx.task_id)),
                    ) {
                        eprintln!("[swarm-board] lost-wakeup {} seq {max_seq}: {err}", ctx.task_id);
                    }
                }
            }
        } else if effect == CloseTurnEffectKind::Return {
            let returned_to = ctx
                .rt
                .return_authorized_turn(
                    &committed,
                    ctx.holder,
                    outcome,
                    admitted.explicit_verdict.as_deref(),
                    user_summary,
                    admitted.verified_review_report_path.as_deref(),
                    admitted.reviewed_delivery_version,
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
            ctx.rt.reconcile_plan_steps_on_terminal(ctx.task_id, outcome);
            ctx.rt
                .wake_dependency_dependents(ctx.task_id)
                .map_err(operation_error)?;
            peer_handoff_receipt = execute_hybrid_board_peer_handoff(ctx, &committed, &admitted)?;
            if admitted.post_review_ok_board_message {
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
                        admitted.reviewed_delivery_version,
                        user_summary
                    ),
                    &[],
                ) {
                    eprintln!("[swarm-board] post review_ok {swarm_root}: {err}");
                }
            }
        }
    }
    if let (Some(pid), Some(auto_name)) = (
        ctx.snap.project_id.as_deref(),
        admitted.auto_project_name.as_deref(),
    ) {
        ctx.rt.auto_rename_project_if_unlocked(pid, auto_name);
    }
    if admitted.emit_user_chat {
        ctx.rt.append_chat(
            "assistant",
            user_summary,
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
        "idleYielded": effect == CloseTurnEffectKind::Idle,
        "reviewCircuitBreakerEscalated": admitted.review_breaker_escalated,
        "standbyWaitingChildren": effect == CloseTurnEffectKind::Wait,
        "returnedToCreator": returned_to,
        "deliveryEventId": delivery_event_id,
        "deliveryVersion": delivery_version,
        "peerHandoff": peer_handoff_receipt,
    }))
}

/// Executes the pure `S5HybridPeerHandoffSettlement` plan (`Worker -> Reviewer`,
/// `Reviewer(rejected) -> Worker`, or `WakeLeader`).
fn execute_hybrid_board_peer_handoff(
    ctx: &KernelToolCtx<'_>,
    committed: &ha_types::TaskSnapshot,
    admitted: &ha_types::AdmittedCloseTurn,
) -> Result<Option<Value>, String> {
    let parent_tid = committed
        .parent_task_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let target_peer_tid = match &admitted.hybrid_handoff {
        ha_types::CloseTurnHybridHandoffAction::WakeReviewerPeer { target_task_id }
        | ha_types::CloseTurnHybridHandoffAction::WakeWorkerPeerForRework { target_task_id } => {
            Some(target_task_id.as_str())
        }
        _ => None,
    };
    let target_peer_is_closed_or_terminal = target_peer_tid
        .and_then(|tid| ctx.rt.store.rebuild_task_snapshot(tid))
        .is_some_and(|s| s.stage == Some(TaskStage::Closed) || s.status.is_terminal());
    let parent_delivery_version = parent_tid
        .and_then(|pid| ctx.rt.store.rebuild_task_snapshot(pid))
        .map(|p| p.delivery_version);

    let plan = {
        let handoff_ctx = HybridPeerHandoffContext {
            committed,
            target_peer_is_closed_or_terminal,
            parent_delivery_version,
        };
        let res = s5_hybrid_peer_handoff_settlement().run(
            &handoff_ctx,
            HybridPeerHandoffRequest(Box::new(HybridPeerHandoffRequestBody {
                action: admitted.hybrid_handoff.clone(),
                user_summary: admitted.user_summary.clone(),
                verified_review_report_path: admitted.verified_review_report_path.clone(),
            })),
        )?;
        res
    };

    match plan {
        AdmittedHybridPeerHandoffPlan::NotApplicable => Ok(None),
        AdmittedHybridPeerHandoffPlan::LeaderWakeReceipt(receipt) => Ok(Some(receipt)),
        AdmittedHybridPeerHandoffPlan::ExecutePeerWake(wake) => {
            let target_tid = wake.target_task_id.as_str();
            if let Some(reopen_reason) = wake.reopen_reason {
                let mut reopen_data = BTreeMap::new();
                reopen_data.insert("reason".into(), Value::String(reopen_reason.into()));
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
            if let Some(bound) = wake.round_bound_event {
                ctx.rt
                    .store
                    .append(
                        &ctx.rt.store.journal_path(target_tid),
                        "review.round_bound",
                        bound,
                    )
                    .map_err(|e| e.to_string())?;
            }
            ctx.rt
                .wake_task_with_correlated_input(
                    target_tid,
                    &wake.wake_message,
                    wake.wake_reason,
                    Some(wake.wake_note),
                    "comm_send",
                    Some(&wake.peer_event_id),
                )
                .map_err(|e| e.to_string())?;
            ctx.rt
                .store
                .append(
                    &ctx.rt.store.journal_path(ctx.task_id),
                    "board.peer_handoff",
                    wake.peer_handoff_event,
                )
                .map_err(|e| e.to_string())?;
            ctx.rt.record_dispatch_event(
                ctx.task_id,
                parent_tid,
                committed.ticket_id.as_deref(),
                ctx.holder,
                Some(target_tid),
                Some(wake.target_subagent_role),
                committed.task_kind,
                "board.peer_handoff",
                wake.action_name,
                None,
                Some(&wake.summary),
            );
            let swarm_root = ctx.rt.resolve_swarm_root_task_id(ctx.task_id);
            if let Err(err) = ctx.rt.post_swarm_board_message(
                &swarm_root,
                None,
                &committed.title,
                wake.board_author_role,
                "handoff",
                &wake.board_message,
                &[],
            ) {
                eprintln!(
                    "[swarm-board] post handoff->{} {swarm_root}: {err}",
                    wake.action_name
                );
            }
            Ok(Some(wake.receipt))
        }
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
            ha_operators::review_op::AcceptanceConsumer::SystemReconcile,
            Some(ha_types::DeliveryOutcome::VerifiedDelivered));
        assert!(root_gate_before_child_acceptance.into_result().is_err(),
            "SystemReconcile must not auto-accept unclosed child whose recorded outcome is executed_pending_review");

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

        // Top-level Explicit succeeded close WITHOUT userReply succeeds cleanly using summary!
        let summary_only_root = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Summary only root".into(),
                    directive: "Simple lookup".into(),
                    project_id: root.project_id.clone(),
                    creator_id: Some("user".into()),
                    agent_key: Some(explicit.clone()),
                    initial_owner: Some(explicit.clone()),
                    task_kind: Some(ha_types::TaskKind::Simple),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let summary_only_close = rt
            .handle_kernel_tool(
                &summary_only_root.task_id,
                &summary_only_root,
                &explicit,
                &ha_types::ToolCall {
                    call_id: "close-no-reply".into(),
                    name: "task.close".into(),
                    arguments: mk_args(json!({
                        "taskId": summary_only_root.task_id,
                        "outcome": "succeeded",
                        "summary": "一句简短摘要",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(summary_only_close.ok, "top-level explicit succeeded close without userReply must succeed: {}", summary_only_close.output);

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

    #[tokio::test]
    async fn finish_delegated_turn_for_reviewer_with_explicit_header_mints_receipt_and_avoids_failure() {
        let dir = std::env::temp_dir().join(format!(
            "ha-rev-delegated-header-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = crate::KernelRuntime::new(cfg, false);
        let ws = rt.create_workspace("rev-header", &dir.display().to_string());
        let proj = ws.projects[0].id.clone();
        let explicit = ha_types::default_explicit_agent_for_project(&proj);
        let implicit = ha_types::default_implicit_agent_for_project(&proj);

        let leader = rt
            .create_task(
                TaskCreateInput {
                    title: "Leader".into(),
                    directive: "Review work".into(),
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
        let reviewer = rt
            .create_task(
                TaskCreateInput {
                    title: "Reviewer-Header".into(),
                    directive: "Read-only review".into(),
                    project_id: Some(proj.clone()),
                    parent_task_id: Some(leader.task_id.clone()),
                    creator_id: Some(implicit.clone()),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(implicit.clone()),
                    subagent_role: Some(ha_types::SubagentRole::Reviewer),
                    task_kind: Some(ha_types::TaskKind::Work),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;

        // Without header, finish_delegated_turn fails explicitly (never guesses verdict).
        let err_missing = rt
            .finish_delegated_turn(
                &reviewer,
                &implicit,
                "未按契约输出",
                "只写了正文，没有 HA_REVIEW_VERDICT 结论头，正文长度超过二十个字。",
                "AGY (native)",
                &[],
            )
            .expect_err("reviewer without HA_REVIEW_VERDICT header must fail closed");
        assert!(err_missing.contains("HA-ERR-INPUT-002"), "{err_missing}");

        // With explicit header, finish_delegated_turn writes .md report, mints ReviewReceipt, and succeeds.
        let body = "HA_REVIEW_VERDICT: ok\n\n# Independent Review\nChecked crates/ha-runtime/src/lib.rs line 10; all invariants verified cleanly.";
        rt.finish_delegated_turn(
            &reviewer,
            &implicit,
            "通过独立审查",
            body,
            "AGY (native)",
            &[],
        )
        .expect("reviewer with HA_REVIEW_VERDICT header must settle cleanly");

        let leader_after = rt.store.rebuild_task_snapshot(&leader.task_id).unwrap();
        assert!(
            leader_after
                .review_receipts
                .iter()
                .any(|r| r.reviewer_task_id == reviewer.task_id && r.verdict == "ok"),
            "leader must receive minted ReviewReceipt from delegated reviewer: {:?}",
            leader_after.review_receipts
        );
        let rev_after = rt.store.rebuild_task_snapshot(&reviewer.task_id).unwrap();
        assert_eq!(rev_after.status, ha_types::TaskStatus::Succeeded);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
