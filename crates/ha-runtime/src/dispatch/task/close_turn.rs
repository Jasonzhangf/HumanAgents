use std::sync::Arc;
use super::{err_text, ok_payload, DispatchArgsExt, KernelToolCtx};
use ha_operators::{
    closeout_checklist_op::{
        already_prompted_for_epoch, append_open_resources_handoff_note,
        derive_task_resource_ledger, evaluate_pre_close_checklist_gate, extract_closeout_metadata,
        format_closeout_resource_reminder, has_side_effect_tool_since_last_checkpoint,
        has_unverified_file_write_since_last_checkpoint, is_delivery_outcome_exempt,
        is_role_daemon_exempt, is_role_exempt, merge_child_resource_ledger,
        note_acknowledges_resource_state, note_acknowledges_verification_exemption,
        PreCloseChecklistDecision, PreCloseChecklistGateInput, PRE_CLOSE_PROMPTED_EVENT_KIND,
    },
    fsm::AgentErrorCode,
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

fn snapshot_role_suffix(snap: &ha_types::TaskSnapshot) -> Option<&str> {
    snap.agent_key.as_deref().and_then(|k| k.rsplit(':').next())
}

fn snapshot_is_pre_close_exempt(snap: &ha_types::TaskSnapshot) -> bool {
    let key = snap.agent_key.as_deref().unwrap_or("");
    let cap = ha_operators::fsm::lookup_tool_capability_for_key(
        key,
        snap.policy_subagent_role(),
        snap.is_design_member(),
        !snap.write_scope.is_empty(),
    );
    if cap.pre_close_checklist_exempt {
        return true;
    }
    snapshot_role_suffix(snap).is_some_and(is_role_exempt)
}

fn snapshot_is_daemon_exempt(snap: &ha_types::TaskSnapshot) -> bool {
    snapshot_role_suffix(snap).is_some_and(is_role_daemon_exempt)
}

fn maybe_nudge_pre_close_checklist(
    ctx: &KernelToolCtx<'_>,
    tool_name: &str,
    is_terminal_closeout: bool,
    outcome: &str,
    delivery_outcome: Option<ha_types::DeliveryOutcome>,
    closeout: &mut ha_types::CloseoutMetadata,
) -> Result<(), String> {
    let is_synthetic = ctx.call.call_id.is_empty();
    if is_synthetic || !is_terminal_closeout {
        return Ok(());
    }
    let outcome_is_succeeded = outcome.eq_ignore_ascii_case("succeeded");
    let role_exempt = snapshot_is_pre_close_exempt(ctx.snap);
    let role_is_daemon_exempt = snapshot_is_daemon_exempt(ctx.snap);
    let delivery_outcome_exempt =
        is_delivery_outcome_exempt(delivery_outcome.map(|d| d.as_str()));
    let entries = ctx.rt.store.replay(&ctx.rt.store.journal_path(ctx.task_id));
    let mut ledger = derive_task_resource_ledger(&entries);
    let mut had_side_effect_tools =
        has_side_effect_tool_since_last_checkpoint(&entries, !ctx.turn_file_changes.is_empty());
    if ctx.snap.subagent_role.is_none() {
        for child in ctx.rt.list_tasks(ctx.snap.project_id.as_deref()) {
            let child_cap = ha_operators::fsm::lookup_tool_capability_for_key(
                child.snapshot.agent_key.as_deref().unwrap_or(""),
                child.snapshot.policy_subagent_role(),
                child.snapshot.is_design_member(),
                !child.snapshot.write_scope.is_empty(),
            );
            let is_direct_exec_child = child.snapshot.parent_task_id.as_deref() == Some(ctx.task_id)
                && !child_cap.is_review_or_audit_subagent;
            if !is_direct_exec_child {
                continue;
            }
            let child_entries = ctx
                .rt
                .store
                .replay(&ctx.rt.store.journal_path(&child.snapshot.task_id));
            let child_ledger = derive_task_resource_ledger(&child_entries);
            if child_ledger.has_any_open_tracked() || child_ledger.has_soft_unverifiable() {
                merge_child_resource_ledger(&mut ledger, &child.snapshot.task_id, &child_ledger);
                had_side_effect_tools = true;
            }
        }
    }
    let already_prompted_this_epoch = already_prompted_for_epoch(&entries, ctx.snap.owner_epoch);
    let retention_noted = note_acknowledges_resource_state(closeout.note.as_deref());
    let non_scratch_turn_changes = ctx
        .turn_file_changes
        .iter()
        .any(|fc| {
            let lower = fc.path.to_ascii_lowercase();
            ![".live-qa/", ".ha-tmp/", "/tmp/", "scratch/", ".bak"]
                .iter()
                .any(|m| lower.contains(m))
        });
    let has_unverified_file_write =
        has_unverified_file_write_since_last_checkpoint(&entries, non_scratch_turn_changes);
    let checklist_explicitly_unverified = outcome_is_succeeded
        && closeout
            .closeout_checklist
            .as_ref()
            .is_some_and(|c| !c.verified || !c.goals_done);
    let verification_exemption_noted =
        note_acknowledges_verification_exemption(closeout.note.as_deref());
    let decision = evaluate_pre_close_checklist_gate(&PreCloseChecklistGateInput {
        is_synthetic_delegated_close: is_synthetic,
        is_terminal_closeout,
        outcome_is_succeeded,
        role_exempt,
        role_is_daemon_exempt,
        delivery_outcome_exempt,
        had_side_effect_tools,
        has_unverified_file_write,
        checklist_explicitly_unverified,
        verification_exemption_noted,
        has_open_browser: ledger.has_open_browser(),
        has_open_worktree: !ledger.open_worktrees.is_empty(),
        has_soft_unverifiable_resources: ledger.has_soft_unverifiable(),
        retention_noted,
        checklist_provided: closeout.closeout_checklist.is_some(),
        already_prompted_this_epoch,
    });
    match decision {
        PreCloseChecklistDecision::Allow => {
            closeout.note = append_open_resources_handoff_note(closeout.note.take(), &ledger);
            Ok(())
        }
        PreCloseChecklistDecision::NudgeOnce { .. } => {
            let message = format_closeout_resource_reminder(&ledger, outcome_is_succeeded);
            let mut ev_data = std::collections::BTreeMap::from([
                ("ownerEpoch".into(), serde_json::json!(ctx.snap.owner_epoch)),
                ("tool".into(), serde_json::json!(tool_name)),
            ]);
            if let Some(summary) = ledger.compact_open_summary() {
                ev_data.insert("openResources".into(), serde_json::json!(summary));
            }
            if let Err(err) = ctx.rt.store.append(
                &ctx.rt.store.journal_path(ctx.task_id),
                PRE_CLOSE_PROMPTED_EVENT_KIND,
                ev_data,
            ) {
                eprintln!(
                    "warn: failed to persist {PRE_CLOSE_PROMPTED_EVENT_KIND} for {}: {err}",
                    ctx.task_id
                );
            }
            // Advisory only: never hard-block closeout on resource checklist nudges.
            let existing = closeout.note.take().unwrap_or_default();
            let merged = if existing.trim().is_empty() {
                message
            } else {
                format!("{}\n\n{message}", existing.trim())
            };
            closeout.note = append_open_resources_handoff_note(Some(merged), &ledger);
            Ok(())
        }
        PreCloseChecklistDecision::RequireVerificationOnce { message } => {
            let ev_data = std::collections::BTreeMap::from([
                ("ownerEpoch".into(), serde_json::json!(ctx.snap.owner_epoch)),
                ("tool".into(), serde_json::json!(tool_name)),
                ("reason".into(), serde_json::json!("write_then_verify")),
            ]);
            if let Err(err) = ctx.rt.store.append(
                &ctx.rt.store.journal_path(ctx.task_id),
                PRE_CLOSE_PROMPTED_EVENT_KIND,
                ev_data,
            ) {
                eprintln!(
                    "warn: failed to persist {PRE_CLOSE_PROMPTED_EVENT_KIND} for {}: {err}",
                    ctx.task_id
                );
            }
            Err(err_text(AgentErrorCode::InvalidInput, &message))
        }
    }
}

pub(super) fn op_task_close(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let tid = ctx.args.trimmed_or("taskId", ctx.task_id);
    let outcome = ctx.args.trimmed_or("outcome", "succeeded");
    let user_reply = ctx.args.opt_str_any(&["userReply", "user_reply", "report"]);
    let pending_edits = tid == ctx.task_id && !ctx.turn_file_changes.is_empty();
    let mut closeout = extract_closeout_metadata(&ctx.call.arguments);
    let (target_snap, admitted) = crate::task_lifecycle::admit_task_close_tool_via_chip(
        ctx.rt,
        (tid, ctx.task_id, ctx.holder),
        outcome,
        (
            ctx.args.trimmed("summary"),
            user_reply,
            ctx.args.trimmed("stopReason"),
            ctx.args.trimmed("nextStep"),
        ),
        ctx.args.trimmed("deliveryOutcome"),
        pending_edits,
    )
    .map_err(|err| {
        let mut msg = format_close_turn_kernel_error_pure(err);
        let close_cap = ha_operators::fsm::lookup_tool_capability_for_key(
            ctx.holder,
            ctx.snap.policy_subagent_role(),
            ctx.snap.is_design_member(),
            !ctx.snap.write_scope.is_empty(),
        );
        if close_cap.is_reviewer_subagent
            && msg.contains("review.write_report(")
        {
            msg = msg.replace(
                "review.write_report(",
                "task.op(action=\"write_review\", ",
            );
            msg.push_str(
                "（说明：Reviewer 只读约束仅禁止修改工作区源码，调用 task.op(action=\"write_review\", ...) 写入独立 .md 报告是唯一允许且必需的落盘步骤。）",
            );
        }
        msg
    })?;
    let is_self_close = tid == ctx.task_id && !ctx.call.call_id.is_empty();
    let outcome_is_succeeded = admitted.outcome().eq_ignore_ascii_case("succeeded");
    let root_cap = ha_operators::fsm::lookup_tool_capability_for_key(
        ctx.snap.agent_key.as_deref().unwrap_or(ctx.holder),
        ctx.snap.policy_subagent_role(),
        ctx.snap.is_design_member(),
        !ctx.snap.write_scope.is_empty(),
    );
    let is_user_facing_root = ctx.snap.subagent_role.is_none()
        && ctx
            .snap
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
        && !ctx.snap.is_internal_ticket_task()
        && !ctx.snap.is_design_member()
        && !ctx.snap.is_memory_background()
        && !ctx.snap.is_system_diagnostic()
        && root_cap.user_facing_close_root;
    let open_verified_bugs = if is_self_close && outcome_is_succeeded && is_user_facing_root {
        ctx.rt
            .find_open_bugs_with_verified_child_delivery(ctx.task_id, ctx.snap.project_id.as_deref())
    } else {
        Vec::new()
    };
    let parent_bug_gate = ha_operators::fsm::bug_fsm_op::evaluate_parent_close_open_verified_bug_gate(
        ha_operators::fsm::bug_fsm_op::ParentCloseOpenVerifiedBugFacts {
            is_self_close,
            outcome_is_succeeded,
            is_user_facing_root,
            has_open_verified_child_bugs: !open_verified_bugs.is_empty(),
        },
    );
    if parent_bug_gate
        == ha_operators::fsm::bug_fsm_op::ParentCloseOpenVerifiedBugAction::DenyOpenVerifiedBugs
    {
        return Err(err_text(
            AgentErrorCode::ErpReviewReceiptMissing,
            &format!(
                "拒绝以 succeeded 正式结案：本任务派发的实施子任务已完成验证交付，但以下关联 Bug/Feature 仍未收口（{}）。请先调用 ledger.op(action=\"bug_update\", bugId=\"...\", status=\"resolved\", resolution=\"...\") 关闭已验收单据后再调用 task.close；若确需暂停请改用 outcome=\"stopped\"。",
                open_verified_bugs.join(", ")
            ),
        ));
    }
    maybe_nudge_pre_close_checklist(
        ctx,
        "task.close",
        tid == ctx.task_id,
        admitted.outcome(),
        admitted.effective_delivery_outcome(),
        &mut closeout,
    )?;
    close_task(ctx, &target_snap, &admitted, closeout)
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
                pre_save_messages: None,
                in_live_turn_loop: false,
            })?;
            finalize_delegated_reviewer_turn_end_args_pure(&mut finish_plan.base_turn_end_args, step.verdict, &report_out)?;
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(&snap.task_id) {
                self.write_scheduler().tasks.insert(snap.task_id.clone(), Arc::new(rebuilt.clone()));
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
            pre_save_messages: None,
            in_live_turn_loop: false,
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
        crate::task_lifecycle::admit_task_close_via_chip(
            self, target_snap, closing_self, outcome, delivery, pending_edits,
        )
        .map(|admitted| admitted.into_parts().verified_review_receipt_id)
        .map_err(|e| e.to_string())
    }

    pub(crate) fn commit_admitted_close(
        self: &std::sync::Arc<Self>,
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
        if matches!(outcome, "failed" | "stopped") {
            if let Some(pid) = snap.project_id.as_deref() {
                self.revoke_project_learned_permissions_one_strike(pid, &format!("task_closed:{outcome}"), Some(tid));
            }
        }
        // Internal / auto-close paths must run the same post-close hooks as `close_task`.
        self.schedule_post_close_background_hooks(snap.clone(), outcome.to_string());
        if let Err(err) = self.wake_dependency_dependents(tid) {
            eprintln!("[close] wake_dependency_dependents failed for {tid}: {err}");
        }
        if let Some(pid) = snap.parent_task_id.as_deref() {
            self.flush_parent_coalesced_wake_if_last_child(pid);
        }
        Ok(())
    }
}

fn close_task(
    ctx: &KernelToolCtx<'_>,
    target_snap: &ha_types::TaskSnapshot,
    admitted: &ha_types::AdmittedCloseTurn,
    closeout: ha_types::CloseoutMetadata,
) -> Result<String, String> {
    let tid = admitted.task().task_id();
    let outcome = admitted.outcome();
    let raw_summary = admitted.summary();
    let effective_user_delivery = admitted.effective_user_delivery();
    let fc = if tid == ctx.task_id { ctx.turn_file_changes } else { &[] };
    let process_label = match (admitted.stop_reason(), admitted.next_step()) {
        (Some(sr), Some(ns)) => format!(
            "{} (stopReason={}, nextStep={})",
            DEFAULT_CLOSE_TURN_EXECUTION_POLICY_TABLE.task_close_process_note_zh,
            sr.as_str(),
            ns
        ),
        (Some(sr), None) => format!(
            "{} (stopReason={})",
            DEFAULT_CLOSE_TURN_EXECUTION_POLICY_TABLE.task_close_process_note_zh,
            sr.as_str()
        ),
        (None, Some(ns)) => format!(
            "{} (nextStep={})",
            DEFAULT_CLOSE_TURN_EXECUTION_POLICY_TABLE.task_close_process_note_zh,
            ns
        ),
        (None, None) => DEFAULT_CLOSE_TURN_EXECUTION_POLICY_TABLE
            .task_close_process_note_zh
            .to_string(),
    };
    let (extra_file_changes, extra_changed_paths, extra_lookups) =
        ctx.rt.collect_subtree_checkpoint_evidence(tid, target_snap);
    let replay_entries = ctx.rt.store.replay(&ctx.rt.store.journal_path(tid));
    let has_pending_atomic_close = ctx.rt.has_pending_atomic_checkpoint_save(tid);
    let mut close_compaction_policy: Option<ha_operators::checkpoint_op::TurnStopCompactionPolicyRow> = None;
    let closed = ctx
        .rt
        .store
        .with_task_journal(tid, |journal| {
            let expected = if tid == ctx.task_id { ctx.snap } else { target_snap };
            let locked = ctx.rt.turn_return_snapshot(tid, expected)?;
            let raw_tags = ctx.args.str_vec("tags");
            let explicit_goal_id = ctx.args.trimmed("goalId").filter(|s| !s.is_empty());
            let close_tags = ha_operators::checkpoint_op::enrich_checkpoint_tags(
                &raw_tags,
                explicit_goal_id,
                Some(&locked),
            );
            let needs_compaction =
                ha_operators::checkpoint_op::needs_turn_stop_semantic_compaction(
                    &locked,
                    &replay_entries,
                    outcome,
                    has_pending_atomic_close,
                );
            let close_trigger = if has_pending_atomic_close {
                ha_operators::checkpoint_op::TurnStopTrigger::PendingAtomicSave
            } else {
                ha_operators::checkpoint_op::TurnStopTrigger::TaskClose
            };
            let policy = ha_operators::checkpoint_op::evaluate_turn_stop_compaction_policy(
                close_trigger,
                true,
                needs_compaction,
            );
            close_compaction_policy = Some(policy);
            let _checkpoint =
                crate::KernelRuntime::commit_terminal_summary_with_closeout_tags_and_status(
                    journal,
                    &locked,
                    crate::review_gate::TerminalSummaryInput {
                        outcome,
                        summary: raw_summary,
                        detail: effective_user_delivery,
                        process_label: &process_label,
                        file_changes: fc,
                        extra_file_changes: &extra_file_changes,
                        extra_changed_paths: &extra_changed_paths,
                        extra_lookups: &extra_lookups,
                        entries: &replay_entries,
                    },
                    closeout,
                    close_tags,
                    policy.initial_status,
                )?;
            task_close_at_snapshot_op(
                journal, &locked, ctx.holder, admitted.close_roles(), outcome,
                Some(raw_summary), admitted.effective_delivery_outcome(),
            )
        })
        .flatten();
    match closed {
        Ok(s) => {
            ctx.rt.apply_closed_task(tid, s.clone(), tid != ctx.task_id);
            if let Some(policy) = close_compaction_policy {
                let needs_async_job = policy.execution
                    == ha_operators::checkpoint_op::TurnStopCompactionExecution::PersistPendingThenAsync
                    || (has_pending_atomic_close && (!ctx.in_live_turn_loop || tid != ctx.task_id));
                let pre_clear_live = needs_async_job
                    .then(|| ctx.rt.inspect_live_turn_messages(tid))
                    .flatten();
                if policy.clear_live_turn_context {
                    ctx.rt.clear_live_turn_context(tid);
                }
                if needs_async_job {
                    let trigger = if has_pending_atomic_close {
                        ha_operators::checkpoint_op::CompactionLifecycleTrigger::PendingAtomicSave
                    } else {
                        ha_operators::checkpoint_op::CompactionLifecycleTrigger::TaskClose
                    };
                    ctx.rt.spawn_turn_stop_compaction_job(
                        tid.to_string(),
                        format!("task.close:{outcome}"),
                        trigger,
                        pre_clear_live,
                    );
                }
            }
            ctx.rt.emit_explicit_session_conclusion_if_top_level(
                tid,
                admitted.ui_conclusion_outcome(),
                raw_summary,
                effective_user_delivery,
            );
            if tid == ctx.task_id {
                ctx.rt.maybe_stamp_charter_explore_on_user_output(
                    ha_types::ConsoleAgentRole::from_agent_key(ctx.holder),
                    s.subagent_role.is_some() || s.is_tech_master_mode(),
                    ctx.caller_project_id(),
                    effective_user_delivery,
                    true,
                );
            }
            ctx.rt.reconcile_plan_steps_on_terminal(tid, outcome);
            ctx.rt.record_dispatch_event(
                ha_operators::subjects::s5_terminal_review_plan::DispatchLogEventSpec {
                    task_id: tid,
                    actor_agent_key: ctx.holder,
                    action: "task.close",
                    status: outcome,
                    review_receipt_id: admitted.verified_review_receipt_id(),
                    summary: Some(raw_summary),
                    ..Default::default()
                },
            );
            ctx.rt.cascade_close_reviewed_children(tid, outcome);
            if matches!(outcome, "failed" | "stopped") {
                if let Some(pid) = s.project_id.as_deref() {
                    ctx.rt.revoke_project_learned_permissions_one_strike(pid, &format!("task_close:{outcome}"), Some(tid));
                }
            }
            ctx.rt
                .schedule_post_close_background_hooks(s.clone(), outcome.to_string());
            if crate::dispatch::parse_needs_user_correction_flag(&ctx.call.arguments) {
                drop(ctx.rt.trigger_user_correction_memory_analysis(
                    &s,
                    ctx.holder,
                    "task.close",
                    Some(effective_user_delivery),
                ));
            }
            ctx.rt.broadcast_update("task.updated", build_task_closed_broadcast_json_pure(tid, outcome));
            ctx.rt.wake_waiting_same_ticket_siblings_on_close(&s, outcome);
            ctx.rt.notify_dag_reevaluation(tid, "task_closed");
            ctx.rt.drain_queue();
            ok_payload(s)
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
    let report_path = ctx.rt.config.data_root.join("reviews").join(&plan.file_name);
    ha_types::atomic_fs::atomic_write_str(&report_path, &plan.full_markdown).map_err(|e| {
        err_text(AgentErrorCode::OperationFailed, &format!("写入独立审查报告失败：{e}"))
    })?;
    let (ev_data, ack) = build_review_report_written_event_and_ack_pure(&report_path.display().to_string(), &plan);
    ctx.rt.store.append(&ctx.rt.store.journal_path(ctx.task_id), "review.report_written", ev_data).map_err(|e| {
        err_text(AgentErrorCode::OperationFailed, &format!("review.report_written 落盘失败：{e}"))
    })?;
    ok_payload(ack)
}

pub(super) fn op_turn_end(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let explicit_verdict = ctx.args.trimmed("verdict").map(str::to_ascii_lowercase);
    let mut closeout = extract_closeout_metadata(&ctx.call.arguments);
    let effective_snap = match ctx.rt.turn_return_snapshot(ctx.task_id, ctx.snap) {
        Ok(cur) => cur,
        Err(_) => ctx.snap.clone(),
    };
    let admitted = crate::task_lifecycle::admit_turn_end_via_chip(
        ctx.rt,
        (&effective_snap, ctx.task_id, ctx.holder),
        (
            ctx.args.trimmed_or("outcome", "succeeded"),
            ctx.args.trimmed("summary"),
            ctx.args.trimmed("userSummary"),
            ctx.args.trimmed("deliveryOutcome"),
        ),
        (ctx.args.trimmed("title"), ctx.args.bool_or("shouldRollback", false)),
        (
            explicit_verdict.as_deref(),
            ctx.args.opt_str_any(&["reportPath", "reviewReportPath"]),
        ),
        (
            ctx.args.alias_u64(&["waitSinceBoardSeq", "wait_since_board_seq"]),
            ctx.args.opt_str_any(&["wakeOn", "wake_on"]),
        ),
    )
    .map_err(|err| {
        let mut msg = format_close_turn_kernel_error_pure(err);
        let close_cap = ha_operators::fsm::lookup_tool_capability_for_key(
            ctx.holder,
            ctx.snap.policy_subagent_role(),
            ctx.snap.is_design_member(),
            !ctx.snap.write_scope.is_empty(),
        );
        if close_cap.is_reviewer_subagent
            && msg.contains("review.write_report(")
        {
            msg = msg.replace(
                "review.write_report(",
                "task.op(action=\"write_review\", ",
            );
            msg.push_str(
                "（说明：Reviewer 只读约束仅禁止修改工作区源码，调用 task.op(action=\"write_review\", ...) 写入独立 .md 报告是唯一允许且必需的落盘步骤。）",
            );
        }
        msg
    })?;
    let is_terminal_closeout = matches!(
        admitted.effect(),
        CloseTurnEffectKind::Close | CloseTurnEffectKind::Idle | CloseTurnEffectKind::Return
    );
    if !ctx.call.call_id.is_empty()
        && admitted.outcome().eq_ignore_ascii_case("succeeded")
        && matches!(
            admitted.effect(),
            CloseTurnEffectKind::Wait
                | CloseTurnEffectKind::Idle
                | CloseTurnEffectKind::Close
                | CloseTurnEffectKind::Return
        )
        && ctx.snap.subagent_role.is_none()
    {
        let caller_role = ha_types::ConsoleAgentRole::from_agent_key(ctx.holder);
        let caller_profile = ha_operators::fsm::approval_policy_op::resolve_role_profile_id(
            caller_role,
            ctx.snap.policy_subagent_role(),
            ctx.snap.is_design_member(),
            !ctx.snap.write_scope.is_empty(),
        );
        let caller_policy = ha_operators::fsm::approval_policy_op::lookup_swarm_role_policy(
            caller_profile,
        );
        let caller_can_approve = caller_policy.scope.can_approve_internal;
        let caller_can_stop = caller_policy.dispatch.can_create_subtasks
            || caller_policy.scope.can_approve_internal;
        let unresolved_approvals: Vec<String> = {
            let st = ctx.rt.read_scheduler();
            let mut items: Vec<String> = st
                .tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && t.task_id != ctx.task_id
                        && crate::KernelRuntime::effective_task_status_in_state(&st, t)
                            == ha_types::TaskStatus::Blocked
                })
                .filter_map(|t| {
                    let ap = t.pending_approval.as_ref()?;
                    if ap.requires_human {
                        return None;
                    }
                    let is_direct_child = t.parent_task_id.as_deref() == Some(ctx.task_id);
                    let handled_by_live_implicit_parent = t
                        .parent_task_id
                        .as_deref()
                        .filter(|pid| *pid != ctx.task_id)
                        .and_then(|pid| st.tasks.get(pid))
                        .is_some_and(|p| {
                            !p.archived
                                && !p.status.is_terminal()
                                && crate::KernelRuntime::effective_task_status_in_state(&st, p)
                                    != ha_types::TaskStatus::Blocked
                                && p.agent_key
                                    .as_deref()
                                    .is_some_and(ha_operators::fsm::is_implicit_agent_key)
                        });
                    let matches_approver =
                        ap.current_approver == ctx.holder && !handled_by_live_implicit_parent;
                    // Anti-deadlock guard: only hard-block turn.end when the current holder
                    // actually has authority to resolve or stop this blocked item.
                    let can_resolve = (is_direct_child && (caller_can_approve || caller_can_stop))
                        || (matches_approver && caller_can_approve);
                    can_resolve.then(|| {
                        format!(
                            "- `{}`「{}」（approvalId=`{}`）",
                            t.task_id, t.title, ap.approval_id
                        )
                    })
                })
                .collect();
            items.sort();
            items.truncate(8);
            items
        };
        if !unresolved_approvals.is_empty() {
            return Err(err_text(
                AgentErrorCode::InvalidInput,
                &format!(
                    "仍有下游内部审批/请示处于阻塞态，禁止静默 turn.end；请先逐项裁决（escalate.op(action=\"approve\", taskId=..., note=...) / escalate.op(action=\"reject\", taskId=..., note=...) / swarm.stop）后再结束本轮：\n{}",
                    unresolved_approvals.join("\n")
                ),
            ));
        }
    }
    maybe_nudge_pre_close_checklist(
        ctx,
        "turn.end",
        is_terminal_closeout,
        admitted.outcome(),
        admitted.parsed_delivery_outcome(),
        &mut closeout,
    )?;

    if admitted.effect() == CloseTurnEffectKind::Return && admitted.closing_self() {
        if let Some(target) = ctx.rt.resume_review_return(
            &effective_snap, ctx.holder, admitted.outcome(), admitted.explicit_verdict(),
            admitted.verified_review_report_path(), admitted.reviewed_delivery_version(),
        ).map_err(format_close_turn_operation_error_pure)? {
            return ok_payload(build_idempotent_review_return_ack_json_pure(
                admitted.outcome(), admitted.review_breaker_escalated(), &target,
            ));
        }
    }

    let rollback_uuid = uuid::Uuid::new_v4().simple().to_string();
    let (extra_file_changes, extra_changed_paths, extra_lookups) =
        ctx.rt.collect_subtree_checkpoint_evidence(ctx.task_id, &effective_snap);
    let replay_entries = ctx.rt.store.replay(&ctx.rt.store.journal_path(ctx.task_id));
    let has_pending_atomic_end = ctx.rt.has_pending_atomic_checkpoint_save(ctx.task_id);
    let mut turn_end_compaction_policy: Option<ha_operators::checkpoint_op::TurnStopCompactionPolicyRow> = None;
    let (committed, retain_from_queue, update_in_memory_task) = ctx.rt.store.with_task_journal(ctx.task_id, |journal| {
        let authorized = ctx.rt.turn_return_snapshot(ctx.task_id, &effective_snap).map_err(format_close_turn_operation_error_pure)?;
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
            TurnEndJournalMutationRequest { effect: admitted.effect(), turn_count: ctx.snap.turn_count },
        )?;
        match mutation_plan {
            AdmittedTurnEndJournalMutationPlan::Rollback { rollback_event } => {
                journal.append(&journal.journal_path(ctx.task_id), "checkpoint.rollback", rollback_event).map_err(|e| {
                    err_text(AgentErrorCode::OperationFailed, &format!("checkpoint.rollback 落盘失败：{e}"))
                })?;
                Ok::<_, String>((authorized, false, false))
            }
            AdmittedTurnEndJournalMutationPlan::CommitCheckpoint {
                pre_updates, mut checkpoint_input, turn_end_task_status, retain_from_queue, update_in_memory_task,
            } => {
                for (label, upd) in pre_updates {
                    journal.append(&journal.journal_path(ctx.task_id), "task.updated", upd).map_err(|e| {
                        err_text(AgentErrorCode::OperationFailed, &format!("{label} 落盘失败：{e}"))
                    })?;
                }
                checkpoint_input.outcome = ha_operators::checkpoint_op::resolve_turn_end_checkpoint_outcome(
                    &checkpoint_input.outcome,
                    admitted.parsed_delivery_outcome(),
                    closeout.closeout_checklist.as_ref().map(|c| c.goals_done),
                );
                let normalized_turn_outcome = checkpoint_input.outcome.clone();
                let raw_tags = ctx.args.str_vec("tags");
                let explicit_goal_id = ctx.args.trimmed("goalId").filter(|s| !s.is_empty());
                let turn_tags = ha_operators::checkpoint_op::enrich_checkpoint_tags(
                    &raw_tags,
                    explicit_goal_id,
                    Some(&authorized),
                );
                let mut prepared = ha_operators::checkpoint_op::prepare_checkpoint(checkpoint_input);
                prepared.set_closeout_metadata(closeout);
                if !turn_tags.is_empty() {
                    prepared.set_tags(turn_tags);
                }
                let needs_compaction =
                    ha_operators::checkpoint_op::needs_turn_stop_semantic_compaction(
                        &authorized,
                        &replay_entries,
                        &normalized_turn_outcome,
                        has_pending_atomic_end,
                    );
                let end_trigger = if has_pending_atomic_end {
                    ha_operators::checkpoint_op::TurnStopTrigger::PendingAtomicSave
                } else {
                    ha_operators::checkpoint_op::TurnStopTrigger::TurnEnd
                };
                let policy = ha_operators::checkpoint_op::evaluate_turn_stop_compaction_policy(
                    end_trigger,
                    admitted.effect() == CloseTurnEffectKind::Close,
                    needs_compaction,
                );
                turn_end_compaction_policy = Some(policy);
                ha_operators::checkpoint_op::enrich_checkpoint_with_subtree_evidence(
                    &mut prepared,
                    &authorized,
                    &replay_entries,
                    ha_types::CheckpointKind::TurnTerminal,
                    None,
                    &extra_file_changes,
                    &extra_changed_paths,
                    &extra_lookups,
                );
                prepared.set_compaction_status(policy.initial_status);
                prepared.commit(journal, ctx.task_id, turn_end_task_status).map_err(|e| {
                    err_text(AgentErrorCode::OperationFailed, &format!("checkpoint 落盘失败：{e}"))
                })?;
                let committed = journal.rebuild_task_snapshot(ctx.task_id).ok_or_else(|| {
                    format_close_turn_operation_error_pure(KernelError::UnknownTask(ctx.task_id.into()))
                })?;
                Ok((committed, retain_from_queue, update_in_memory_task))
            }
        }
    }).map_err(format_close_turn_operation_error_pure)??;
    if retain_from_queue || update_in_memory_task {
        let mut st = ctx.rt.write_scheduler();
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
                st.tasks.insert(ctx.task_id.into(), Arc::new(next_snap));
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
            effect: admitted.effect(),
            check_board_lost_wakeup: admitted.check_board_lost_wakeup(),
            post_review_ok_board_message: admitted.post_review_ok_board_message(),
            emit_user_chat: admitted.emit_user_chat(),
            has_inflight_delegations: ctx.rt.has_inflight_delegations(ctx.task_id),
            is_user_facing_interactive_role: ha_operators::stats_op::is_user_facing_role(
                ha_types::ConsoleAgentRole::from_agent_key(ctx.holder),
            ),
        },
    )?;

    if post_plan.fold_context_on_standby {
        if let Err(err) = ctx
            .rt
            .fold_task_standby_checkpoint(ctx.task_id, ctx.holder, &committed)
        {
            eprintln!("[close_turn] standby context fold failed for {}: {err}", ctx.task_id);
        }
    }
    if let Some(policy) = turn_end_compaction_policy {
        let needs_async_job = policy.execution
            == ha_operators::checkpoint_op::TurnStopCompactionExecution::PersistPendingThenAsync
            || (has_pending_atomic_end && !ctx.in_live_turn_loop);
        let pre_clear_live = needs_async_job
            .then(|| ctx.rt.inspect_live_turn_messages(ctx.task_id))
            .flatten();
        if policy.clear_live_turn_context {
            ctx.rt.clear_live_turn_context(ctx.task_id);
        }
        if needs_async_job {
            let trigger = if has_pending_atomic_end {
                ha_operators::checkpoint_op::CompactionLifecycleTrigger::PendingAtomicSave
            } else {
                ha_operators::checkpoint_op::CompactionLifecycleTrigger::TurnEnd
            };
            ctx.rt.spawn_turn_stop_compaction_job(
                ctx.task_id.to_string(),
                format!("turn.end:{}", admitted.outcome()),
                trigger,
                pre_clear_live,
            );
        }
    }

    if post_plan.ensure_checkpoint_index {
        let ckpt_batch_size = ctx
            .rt
            .bedrock_tunables()
            .storage_and_boot
            .checkpoint_index_batch_size;
        if let Err(err) = ctx.rt.store.ensure_hierarchical_checkpoint_index_with_tunables(
            ctx.task_id,
            0,
            ctx.rt.config.context_window_tokens,
            ckpt_batch_size,
            ctx.rt.config.compact_threshold_percent as u8,
        ) {
            eprintln!("checkpoint index {}: {err}", ctx.task_id);
        }
    }

    let mut actual_returned_to: Option<String> = None;
    let mut peer_handoff_receipt: Option<Value> = None;

    match post_plan.route {
        TurnEndPostCommitRoute::SkipRollback | TurnEndPostCommitRoute::PassiveAckOnly => {}
        TurnEndPostCommitRoute::CommitAdmittedClose => {
            ctx.rt.commit_admitted_close(&committed, "admin", admitted.outcome(), admitted.user_summary())?;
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
                &committed,
                ctx.holder,
                (admitted.outcome(), admitted.explicit_verdict(), admitted.user_summary()),
                (admitted.verified_review_report_path(), admitted.reviewed_delivery_version()),
            ).map_err(|e| {
                err_text(AgentErrorCode::OperationFailed, &format!("任务交回或审查权威写入失败：{e}"))
            })?.ok_or_else(|| {
                err_text(AgentErrorCode::OperationFailed, "任务交回未产生实际接收回执。")
            })?;
            actual_returned_to = Some(returned_to);
            ctx.rt.reconcile_plan_steps_on_terminal(ctx.task_id, admitted.outcome());
            ctx.rt.cascade_close_reviewed_children(ctx.task_id, admitted.outcome());
            ctx.rt.wake_dependency_dependents(ctx.task_id).map_err(format_close_turn_operation_error_pure)?;
            peer_handoff_receipt = execute_hybrid_board_peer_handoff(ctx, &committed, &admitted)?;
            if let Some(board_msg) = post_plan.review_ok_board_message {
                let swarm_root = ctx.rt.resolve_swarm_root_task_id(ctx.task_id);
                if let Err(err) = ctx.rt.post_swarm_board_message(
                    &swarm_root,
                    (None, &committed.title, "reviewer"),
                    ("review_ok", &board_msg),
                    &[],
                ) {
                    eprintln!("[swarm-board] post review_ok {swarm_root}: {err}");
                }
            }
        }
    }

    if let Some((pid, auto_name)) = post_plan.auto_rename_project {
        if crate::KernelRuntime::can_auto_rename_project_from_task(ctx.snap) {
            ctx.rt.auto_rename_project_if_unlocked(&pid, &auto_name);
        }
    }
    match post_plan.user_delivery_mode {
        TurnEndUserDeliveryMode::None => {}
        TurnEndUserDeliveryMode::PlainStandbyNote => {
            ctx.rt
                .append_chat("assistant", admitted.user_summary(), Some(ctx.holder), Some(ctx.task_id), &[]);
            ctx.rt.maybe_stamp_charter_explore_on_user_output(
                ha_types::ConsoleAgentRole::from_agent_key(ctx.holder),
                committed.subagent_role.is_some() || committed.is_tech_master_mode(),
                ctx.caller_project_id(),
                admitted.user_summary(),
                !ctx.rt.has_inflight_delegations(ctx.task_id),
            );
        }
        TurnEndUserDeliveryMode::StructuredConclusionCard => {
            if let Some(ref conclusion_body) = post_plan.conclusion_body {
                ctx.rt.emit_explicit_session_conclusion_if_top_level(
                    ctx.task_id,
                    admitted.outcome(),
                    admitted.summary(),
                    conclusion_body,
                );
                ctx.rt.maybe_stamp_charter_explore_on_user_output(
                    ha_types::ConsoleAgentRole::from_agent_key(ctx.holder),
                    committed.subagent_role.is_some() || committed.is_tech_master_mode(),
                    ctx.caller_project_id(),
                    conclusion_body,
                    !ctx.rt.has_inflight_delegations(ctx.task_id),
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
    let is_rollback_route = matches!(post_plan.route, TurnEndPostCommitRoute::SkipRollback);
    if matches!(admitted.outcome(), "failed" | "stopped") || is_rollback_route {
        if let Some(pid) = committed.project_id.as_deref() {
            let reason = if is_rollback_route {
                "turn_end:rollback".to_string()
            } else {
                format!("turn_end:{}", admitted.outcome())
            };
            ctx.rt.revoke_project_learned_permissions_one_strike(pid, &reason, Some(ctx.task_id));
        }
    }
    if crate::dispatch::parse_needs_user_correction_flag(&ctx.call.arguments) {
        drop(ctx.rt.trigger_user_correction_memory_analysis(
            &committed,
            ctx.holder,
            "turn.end",
            (!admitted.user_summary().is_empty()).then_some(admitted.user_summary()),
        ));
    }
    ok_payload(build_turn_end_ack_json_pure(
        &admitted, actual_returned_to.as_deref(), submitted_delivery.as_ref(), peer_handoff_receipt,
    ))
}

fn execute_hybrid_board_peer_handoff(
    _ctx: &KernelToolCtx<'_>,
    committed: &ha_types::TaskSnapshot,
    admitted: &ha_types::AdmittedCloseTurn,
) -> Result<Option<Value>, String> {
    if matches!(admitted.hybrid_handoff(), ha_types::CloseTurnHybridHandoffAction::NotApplicable) {
        return Ok(None);
    }
    let handoff_ctx = HybridPeerHandoffContext { committed };
    let plan = s5_hybrid_peer_handoff_settlement().run(
        &handoff_ctx,
        HybridPeerHandoffRequest(Box::new(HybridPeerHandoffRequestBody {
            action: admitted.hybrid_handoff().clone(),
        })),
    )?;
    match plan {
        AdmittedHybridPeerHandoffPlan::NotApplicable => Ok(None),
        AdmittedHybridPeerHandoffPlan::LeaderWakeReceipt(receipt) => Ok(Some(receipt)),
    }
}

