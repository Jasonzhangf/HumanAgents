use super::{ok_json, KernelToolCtx};
use ha_operators::{
    checkpoint_op::commit_checkpoint_with_task_status,
    fsm::{format_agent_error, AgentErrorCode},
    subjects::s5_close_turn_execution_plan::{
        build_board_lost_wakeup_catchup_spec_pure, build_idempotent_review_return_ack_json_pure,
        build_review_report_written_event_and_ack_pure, build_task_closed_broadcast_json_pure,
        build_turn_end_ack_json_pure, finalize_delegated_reviewer_turn_end_args_pure,
        format_close_turn_kernel_error_pure, format_close_turn_operation_error_pure,
        s5_delegated_turn_finish_plan, s5_turn_end_journal_mutation_plan,
        s5_turn_end_post_commit_plan, AdmittedTurnEndJournalMutationPlan, DelegatedTurnFinishContext,
        DelegatedTurnFinishRequest, TurnEndJournalMutationContext, TurnEndJournalMutationRequest,
        TurnEndPostCommitContext, TurnEndPostCommitRequest, TurnEndPostCommitRoute,
        TurnEndUserDeliveryMode, DEFAULT_CLOSE_TURN_EXECUTION_POLICY_TABLE,
    },
    subjects::s5_turn_settlement::{
        plan_review_report_write, s5_hybrid_peer_handoff_settlement, AdmittedHybridPeerHandoffPlan,
        HybridPeerHandoffContext, HybridPeerHandoffRequest, HybridPeerHandoffRequestBody,
    },
    task_ops::task_close_at_snapshot_op,
};
use ha_types::{CloseTurnEffectKind, KernelError, TaskStage};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) fn op_task_close(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let tid = ctx.args.trimmed_or("taskId", ctx.task_id);
    let outcome = ctx.args.trimmed_or("outcome", "succeeded");
    let user_reply = ctx.args.alias_trimmed(&["userReply", "user_reply", "report"]);
    let pending_edits = tid == ctx.task_id && !ctx.turn_file_changes.is_empty();
    let (target_snap, admitted) = crate::subjects::s4_execution::admit_task_close_tool_via_chip(
        ctx.rt, tid, ctx.task_id, ctx.holder, outcome, ctx.args.trimmed("summary"),
        user_reply, ctx.args.trimmed("deliveryOutcome"), pending_edits,
    )
    .map_err(format_close_turn_kernel_error_pure)?;
    close_task(ctx, &target_snap, &admitted)
}

impl crate::KernelRuntime {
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
        let finish_ctx = DelegatedTurnFinishContext { task_title: &snap.title, summary, result, process };
        let mut finish_plan = s5_delegated_turn_finish_plan().run(
            &finish_ctx,
            DelegatedTurnFinishRequest { subagent_role: snap.subagent_role },
        )?;
        if let Some(step) = finish_plan.reviewer_report_step {
            let report_call = ha_types::ToolCall {
                call_id: String::new(),
                name: "review.write_report".into(),
                arguments: step.write_report_args,
            };
            let report_out = op_review_write_report(&KernelToolCtx {
                rt: self, task_id: &snap.task_id, snap: &latest_snap, holder,
                call: &report_call, args: ha_types::JsonOpArgs(&report_call.arguments),
                turn_file_changes: changes,
            })?;
            finalize_delegated_reviewer_turn_end_args_pure(&mut finish_plan.base_turn_end_args, step.verdict, &report_out)?;
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(&snap.task_id) {
                self.write_state().tasks.insert(snap.task_id.clone(), rebuilt.clone());
                latest_snap = rebuilt;
            }
        }
        let call = ha_types::ToolCall {
            call_id: String::new(),
            name: "turn.end".into(),
            arguments: finish_plan.base_turn_end_args,
        };
        op_turn_end(&KernelToolCtx {
            rt: self, task_id: &latest_snap.task_id, snap: &latest_snap, holder,
            call: &call, args: ha_types::JsonOpArgs(&call.arguments), turn_file_changes: changes,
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
            self, target_snap, closing_self, outcome, delivery, pending_edits,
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
            task_close_at_snapshot_op(journal, snap, actor, &[], outcome, Some(summary), snap.delivery_outcome)
        })
        .map_err(|e| e.to_string())?;
        self.reconcile_plan_steps_on_terminal(tid, outcome);
        self.cascade_close_reviewed_children(tid, outcome);
        self.broadcast_update("task.updated", build_task_closed_broadcast_json_pure(tid, outcome));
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
    let fc = if tid == ctx.task_id { ctx.turn_file_changes } else { &[] };
    let closed = ctx
        .rt
        .store
        .with_task_journal(tid, |journal| {
            let expected = if tid == ctx.task_id { ctx.snap } else { target_snap };
            let locked = ctx.rt.turn_return_snapshot(tid, expected)?;
            let _checkpoint = crate::KernelRuntime::commit_terminal_summary_with_detail(
                journal, &locked, outcome, raw_summary, effective_user_delivery,
                DEFAULT_CLOSE_TURN_EXECUTION_POLICY_TABLE.task_close_process_note_zh, fc,
            )?;
            task_close_at_snapshot_op(
                journal, &locked, ctx.holder, &admitted.close_roles, outcome,
                Some(raw_summary), admitted.effective_delivery_outcome,
            )
        })
        .flatten();
    match closed {
        Ok(s) => {
            ctx.rt.apply_closed_task(tid, s.clone(), tid != ctx.task_id);
            ctx.rt.emit_explicit_session_conclusion_if_top_level(tid, outcome, raw_summary, effective_user_delivery);
            ctx.rt.reconcile_plan_steps_on_terminal(tid, outcome);
            ctx.rt.record_dispatch_event(
                tid, None, None, ctx.holder, None, None, None, "task.close", outcome,
                admitted.verified_review_receipt_id.as_deref(), Some(raw_summary),
            );
            ctx.rt.cascade_close_reviewed_children(tid, outcome);
            ctx.rt
                .schedule_post_close_background_hooks(s.clone(), outcome.to_string());
            ctx.rt.broadcast_update("task.updated", build_task_closed_broadcast_json_pure(tid, outcome));
            ctx.rt.notify_dag_reevaluation(tid, "task_closed");
            ctx.rt.drain_queue();
            ok_json(s)
        }
        Err(e) => Err(format_close_turn_kernel_error_pure(e)),
    }
}

pub(super) fn op_review_write_report(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let reviewer_events = ctx.rt.store.replay(&ctx.rt.store.journal_path(ctx.task_id));
    let generated_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let plan = plan_review_report_write(
        ctx.snap, ctx.task_id, ctx.holder, ctx.args.trimmed_or("content", ""),
        ctx.args.trimmed("title"), &reviewer_events, &generated_at,
    )?;
    let reviews_dir = ctx.rt.config.data_root.join("reviews");
    std::fs::create_dir_all(&reviews_dir).map_err(|e| {
        format_agent_error(AgentErrorCode::OperationFailed, &format!("创建审查报告目录失败：{e}"))
    })?;
    let report_path = reviews_dir.join(&plan.file_name);
    std::fs::write(&report_path, &plan.full_markdown).map_err(|e| {
        format_agent_error(AgentErrorCode::OperationFailed, &format!("写入独立审查报告失败：{e}"))
    })?;
    let (ev_data, ack) = build_review_report_written_event_and_ack_pure(&report_path.display().to_string(), &plan);
    ctx.rt.store.append(&ctx.rt.store.journal_path(ctx.task_id), "review.report_written", ev_data).map_err(|e| {
        format_agent_error(AgentErrorCode::OperationFailed, &format!("review.report_written 落盘失败：{e}"))
    })?;
    ok_json(ack)
}

pub(super) fn op_turn_end(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let explicit_verdict = ctx.args.trimmed("verdict").map(str::to_ascii_lowercase);
    let admitted = crate::subjects::s4_execution::admit_turn_end_via_chip(
        ctx.rt, ctx.snap, ctx.task_id, ctx.holder,
        ctx.args.trimmed_or("outcome", "succeeded"),
        ctx.args.trimmed("summary"), ctx.args.trimmed("userSummary"),
        ctx.args.trimmed("deliveryOutcome"), ctx.args.trimmed("title"),
        ctx.args.bool_or("shouldRollback", false), explicit_verdict.as_deref(),
        ctx.args.alias_trimmed(&["reportPath", "reviewReportPath"]),
        ctx.args.alias_u64(&["waitSinceBoardSeq", "wait_since_board_seq"]),
        ctx.args.alias_trimmed(&["wakeOn", "wake_on"]),
    )
    .map_err(format_close_turn_kernel_error_pure)?;

    if admitted.effect == CloseTurnEffectKind::Return && admitted.closing_self {
        if let Some(target) = ctx.rt.resume_review_return(
            ctx.snap, ctx.holder, &admitted.outcome, admitted.explicit_verdict.as_deref(),
            admitted.verified_review_report_path.as_deref(), admitted.reviewed_delivery_version,
        ).map_err(format_close_turn_operation_error_pure)? {
            return ok_json(build_idempotent_review_return_ack_json_pure(
                &admitted.outcome, admitted.review_breaker_escalated, &target,
            ));
        }
    }

    let rollback_uuid = uuid::Uuid::new_v4().simple().to_string();
    let (committed, retain_from_queue, update_in_memory_task) = ctx.rt.store.with_task_journal(ctx.task_id, |journal| {
        let authorized = ctx.rt.turn_return_snapshot(ctx.task_id, ctx.snap).map_err(format_close_turn_operation_error_pure)?;
        let mutation_ctx = TurnEndJournalMutationContext {
                policy: &DEFAULT_CLOSE_TURN_EXECUTION_POLICY_TABLE,
                admitted: &admitted,
                authorized_checkpoint_id: authorized.checkpoint.as_ref().map(|c| c.checkpoint_id.as_str()),
                rollback_short_id: &rollback_uuid[..8],
                raw_rollback_reason: ctx.args.str("rollbackReason"),
                raw_rollback_to_cid: ctx.args.str("rollbackToCheckpointId"),
                raw_purpose: ctx.args.str("purpose"),
                raw_process: ctx.args.str("process"),
                raw_result: ctx.args.str("result"),
                turn_file_changes: ctx.turn_file_changes,
        };
        let mutation_plan = s5_turn_end_journal_mutation_plan().run(
            &mutation_ctx,
            TurnEndJournalMutationRequest { effect: admitted.effect, turn_count: ctx.snap.turn_count },
        )?;
        match mutation_plan {
            AdmittedTurnEndJournalMutationPlan::Rollback { rollback_event } => {
                journal.append(&journal.journal_path(ctx.task_id), "checkpoint.rollback", rollback_event).map_err(|e| {
                    format_agent_error(AgentErrorCode::OperationFailed, &format!("checkpoint.rollback 落盘失败：{e}"))
                })?;
                Ok::<_, String>((authorized, false, false))
            }
            AdmittedTurnEndJournalMutationPlan::CommitCheckpoint {
                pre_updates, checkpoint_input, turn_end_task_status, retain_from_queue, update_in_memory_task,
            } => {
                for (label, upd) in pre_updates {
                    journal.append(&journal.journal_path(ctx.task_id), "task.updated", upd).map_err(|e| {
                        format_agent_error(AgentErrorCode::OperationFailed, &format!("{label} 落盘失败：{e}"))
                    })?;
                }
                commit_checkpoint_with_task_status(journal, ctx.task_id, checkpoint_input, turn_end_task_status).map_err(|e| {
                    format_agent_error(AgentErrorCode::OperationFailed, &format!("checkpoint 落盘失败：{e}"))
                })?;
                let committed = journal.rebuild_task_snapshot(ctx.task_id).ok_or_else(|| {
                    format_close_turn_operation_error_pure(KernelError::UnknownTask(ctx.task_id.into()))
                })?;
                Ok((committed, retain_from_queue, update_in_memory_task))
            }
        }
    }).map_err(format_close_turn_operation_error_pure)??;
    if retain_from_queue || update_in_memory_task {
        let mut st = ctx.rt.write_state();
        if retain_from_queue {
            st.queue.retain(|id| id != ctx.task_id);
        }
        if update_in_memory_task {
            let mut next_snap = committed.clone();
            let should_insert = match st.tasks.get(ctx.task_id) {
                Some(existing) if existing.owner_epoch > next_snap.owner_epoch => false,
                Some(existing)
                    if existing.owner_epoch == next_snap.owner_epoch
                        && existing.updated_at > next_snap.updated_at =>
                {
                    false
                }
                Some(existing) if existing.owner_epoch == next_snap.owner_epoch => {
                    next_snap.last_board_seq = match (existing.last_board_seq, next_snap.last_board_seq) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (Some(a), None) => Some(a),
                        (None, b) => b,
                    };
                    true
                }
                _ => true,
            };
            if should_insert {
                st.tasks.insert(ctx.task_id.into(), next_snap);
            }
        }
    }

    let post_ctx = TurnEndPostCommitContext {
        task_id: ctx.task_id, snap_project_id: ctx.snap.project_id.as_deref(),
        committed: &committed, admitted: &admitted,
    };
    let post_plan = s5_turn_end_post_commit_plan().run(
        &post_ctx,
        TurnEndPostCommitRequest {
            effect: admitted.effect,
            check_board_lost_wakeup: admitted.check_board_lost_wakeup,
            post_review_ok_board_message: admitted.post_review_ok_board_message,
            emit_user_chat: admitted.emit_user_chat,
        },
    )?;

    if post_plan.ensure_checkpoint_index {
        if let Err(err) = ctx.rt.store.ensure_hierarchical_checkpoint_index(
            ctx.task_id, 0, ctx.rt.config.context_window_tokens,
        ) {
            eprintln!("checkpoint index {}: {err}", ctx.task_id);
        }
    }

    let mut actual_returned_to: Option<String> = None;
    let mut peer_handoff_receipt: Option<Value> = None;

    match post_plan.route {
        TurnEndPostCommitRoute::SkipRollback | TurnEndPostCommitRoute::PassiveAckOnly => {}
        TurnEndPostCommitRoute::CommitAdmittedClose => {
            ctx.rt.commit_admitted_close(&committed, "admin", &admitted.outcome, &admitted.user_summary)?;
        }
        TurnEndPostCommitRoute::BoardLostWakeupStandby { .. } => {
            if let Some(payload) = post_plan.wait_or_idle_broadcast {
                ctx.rt.broadcast_update("task.updated", payload);
            }
            if let Some(since_seq) = post_plan.board_catchup_since_seq {
                let swarm_root = ctx.rt.resolve_swarm_root_task_id(ctx.task_id);
                let unseen = ctx.rt.unseen_matching_board_messages(&swarm_root, &committed, since_seq);
                let unseen_seqs: Vec<u64> = unseen.iter().map(|e| e.seq).collect();
                if let Some((max_seq, wake_reason, wake_title, corr_id)) = build_board_lost_wakeup_catchup_spec_pure(
                    &DEFAULT_CLOSE_TURN_EXECUTION_POLICY_TABLE, ctx.task_id, since_seq, &unseen_seqs,
                ) {
                    let digest = crate::KernelRuntime::format_board_entries_digest(&unseen);
                    if let Err(err) = ctx.rt.record_task_board_cursor(ctx.task_id, max_seq) {
                        eprintln!("[swarm-board] record cursor {}: {err}", ctx.task_id);
                    }
                    if let Err(err) = ctx.rt.wake_task_with_correlated_input(
                        ctx.task_id, &digest, wake_reason, Some(wake_title), "swarm_board", Some(&corr_id),
                    ) {
                        eprintln!("[swarm-board] lost-wakeup {} seq {max_seq}: {err}", ctx.task_id);
                    }
                }
            }
        }
        TurnEndPostCommitRoute::AuthorizedReturnHandoff => {
            let returned_to = ctx.rt.return_authorized_turn(
                &committed, ctx.holder, &admitted.outcome, admitted.explicit_verdict.as_deref(),
                &admitted.user_summary, admitted.verified_review_report_path.as_deref(),
                admitted.reviewed_delivery_version,
            ).map_err(|e| {
                format_agent_error(AgentErrorCode::OperationFailed, &format!("任务交回或审查权威写入失败：{e}"))
            })?.ok_or_else(|| {
                format_agent_error(AgentErrorCode::OperationFailed, "任务交回未产生实际接收回执。")
            })?;
            actual_returned_to = Some(returned_to);
            ctx.rt.reconcile_plan_steps_on_terminal(ctx.task_id, &admitted.outcome);
            ctx.rt.wake_dependency_dependents(ctx.task_id).map_err(format_close_turn_operation_error_pure)?;
            peer_handoff_receipt = execute_hybrid_board_peer_handoff(ctx, &committed, &admitted)?;
            if let Some(board_msg) = post_plan.review_ok_board_message {
                let swarm_root = ctx.rt.resolve_swarm_root_task_id(ctx.task_id);
                if let Err(err) = ctx.rt.post_swarm_board_message(
                    &swarm_root, None, &committed.title, "reviewer", "review_ok", &board_msg, &[],
                ) {
                    eprintln!("[swarm-board] post review_ok {swarm_root}: {err}");
                }
            }
        }
    }

    if let Some((pid, auto_name)) = post_plan.auto_rename_project {
        ctx.rt.auto_rename_project_if_unlocked(&pid, &auto_name);
    }
    match post_plan.user_delivery_mode {
        TurnEndUserDeliveryMode::None => {}
        TurnEndUserDeliveryMode::PlainStandbyNote => {
            ctx.rt
                .append_chat("assistant", &admitted.user_summary, Some(ctx.holder), Some(ctx.task_id), &[]);
        }
        TurnEndUserDeliveryMode::StructuredConclusionCard => {
            if let Some(ref conclusion_body) = post_plan.conclusion_body {
                ctx.rt.emit_explicit_session_conclusion_if_top_level(
                    ctx.task_id,
                    &admitted.outcome,
                    &admitted.summary,
                    conclusion_body,
                );
            }
        }
    }
    let submitted_delivery = ctx.rt.get_task(ctx.task_id).map(|t| t.snapshot);
    let latest_snap = submitted_delivery.as_ref().unwrap_or(&committed);
    if actual_returned_to.is_some()
        || latest_snap.status == ha_types::TaskStatus::ReadyForReview
        || latest_snap.stage == Some(TaskStage::ReadyForReview)
        || latest_snap.stage == Some(TaskStage::Closed)
        || latest_snap.status.is_terminal()
    {
        ctx.rt.cancel_timers_for_task(ctx.task_id);
        ctx.rt
            .cancel_managed_exec_for_task(ctx.task_id, "任务轮次已交回/进入验收/终态，终止托管命令");
    }
    ok_json(build_turn_end_ack_json_pure(
        &admitted, actual_returned_to.as_deref(), submitted_delivery.as_ref(), peer_handoff_receipt,
    ))
}

fn execute_hybrid_board_peer_handoff(
    ctx: &KernelToolCtx<'_>,
    committed: &ha_types::TaskSnapshot,
    admitted: &ha_types::AdmittedCloseTurn,
) -> Result<Option<Value>, String> {
    if matches!(admitted.hybrid_handoff, ha_types::CloseTurnHybridHandoffAction::NotApplicable) {
        return Ok(None);
    }
    let parent_tid = committed.parent_task_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let target_peer_tid = match &admitted.hybrid_handoff {
        ha_types::CloseTurnHybridHandoffAction::WakeReviewerPeer { target_task_id }
        | ha_types::CloseTurnHybridHandoffAction::WakeWorkerPeerForRework { target_task_id } => Some(target_task_id.as_str()),
        _ => None,
    };
    let target_peer_is_closed_or_terminal = target_peer_tid
        .and_then(|tid| ctx.rt.store.rebuild_task_snapshot(tid))
        .is_some_and(|s| s.stage == Some(TaskStage::Closed) || s.status.is_terminal());
    let parent_delivery_version = parent_tid
        .and_then(|pid| ctx.rt.store.rebuild_task_snapshot(pid))
        .map(|p| p.delivery_version);

    let handoff_ctx = HybridPeerHandoffContext { committed, target_peer_is_closed_or_terminal, parent_delivery_version };
    let plan = s5_hybrid_peer_handoff_settlement().run(
        &handoff_ctx,
        HybridPeerHandoffRequest(Box::new(HybridPeerHandoffRequestBody {
            action: admitted.hybrid_handoff.clone(),
            user_summary: admitted.user_summary.clone(),
            verified_review_report_path: admitted.verified_review_report_path.clone(),
        })),
    )?;

    match plan {
        AdmittedHybridPeerHandoffPlan::NotApplicable => Ok(None),
        AdmittedHybridPeerHandoffPlan::LeaderWakeReceipt(receipt) => Ok(Some(receipt)),
        AdmittedHybridPeerHandoffPlan::ExecutePeerWake(wake) => {
            let target_tid = wake.target_task_id.as_str();
            if let Some(reopen_reason) = wake.reopen_reason {
                let reopen_data = BTreeMap::from([
                    ("reason".into(), Value::String(reopen_reason.into())),
                    ("reopenedBy".into(), Value::String(ctx.holder.to_string())),
                ]);
                ctx.rt.store.append(&ctx.rt.store.journal_path(target_tid), "task.reopened", reopen_data).map_err(|e| e.to_string())?;
                if let Some(rebuilt) = ctx.rt.store.rebuild_task_snapshot(target_tid) {
                    ctx.rt.cache_task_snapshot(target_tid, rebuilt);
                }
            }
            if let Some(bound) = wake.round_bound_event {
                ctx.rt.store.append(&ctx.rt.store.journal_path(target_tid), "review.round_bound", bound).map_err(|e| e.to_string())?;
            }
            ctx.rt.wake_task_with_correlated_input(
                target_tid, &wake.wake_message, wake.wake_reason, Some(wake.wake_note), "comm_send", Some(&wake.peer_event_id),
            ).map_err(|e| e.to_string())?;
            ctx.rt.store.append(&ctx.rt.store.journal_path(ctx.task_id), "board.peer_handoff", wake.peer_handoff_event).map_err(|e| e.to_string())?;
            ctx.rt.record_dispatch_event(
                ctx.task_id, parent_tid, committed.ticket_id.as_deref(), ctx.holder, Some(target_tid),
                Some(wake.target_subagent_role), committed.task_kind, "board.peer_handoff",
                wake.action_name, None, Some(&wake.summary),
            );
            let swarm_root = ctx.rt.resolve_swarm_root_task_id(ctx.task_id);
            if let Err(err) = ctx.rt.post_swarm_board_message(
                &swarm_root, None, &committed.title, wake.board_author_role, "handoff", &wake.board_message, &[],
            ) {
                eprintln!("[swarm-board] post handoff->{} {swarm_root}: {err}", wake.action_name);
            }
            Ok(Some(wake.receipt))
        }
    }
}

