use super::*;

fn is_delegated_contract_error(err: &str) -> bool {
    err.contains("HA-ERR-INPUT-002")
        || err.contains("独立 Review 契约拒绝")
        || err.contains("缺少执行权接收方")
}

impl KernelRuntime {
    fn count_self_repair_submit_attempts(&self, task_id: &str) -> u32 {
        self.store
            .replay_fold(&self.store.journal_path(task_id), 0u32, |count, e| {
                if e.kind == "task.input"
                    && e.data.get("source").and_then(Value::as_str) == Some("self_repair_submit")
                {
                    *count = count.saturating_add(1);
                }
            })
    }

    fn try_resume_delegated_in_place_for_contract(
        self: &Arc<Self>,
        authorized: &TaskSnapshot,
        err: &str,
        text: &str,
        process: &str,
        changes: &[FileChangeRecord],
    ) -> bool {
        use ha_operators::stream_fold_op::{
            evaluate_delegated_turn_return_recovery, DelegatedTurnReturnRecoveryAction,
            DelegatedTurnReturnRecoveryFacts, MAX_DELEGATED_SELF_REPAIR_ATTEMPTS,
        };
        let is_contract_error = is_delegated_contract_error(err);
        let prior_self_repair_count = self.count_self_repair_submit_attempts(&authorized.task_id);
        let action = evaluate_delegated_turn_return_recovery(DelegatedTurnReturnRecoveryFacts {
            is_contract_error,
            prior_self_repair_count,
        });
        if action != DelegatedTurnReturnRecoveryAction::ResumeInPlaceWithRepairNudge {
            return false;
        }
        let id = &authorized.task_id;
        let summary: String = text.chars().take(240).collect();
        let next_attempt = prior_self_repair_count + 1;
        let ckpt_res = self.store.with_task_journal(id, |journal| {
            ha_operators::checkpoint_op::commit_checkpoint_with_task_status(
                journal,
                id,
                CommitCheckpointInput {
                    outcome: "succeeded".into(),
                    summary: format!(
                        "[契约补交续推 #{next_attempt}/{MAX_DELEGATED_SELF_REPAIR_ATTEMPTS}] {summary}"
                    ),
                    turn_count: authorized.turn_count,
                    compressed: Some(CompressedCheckpoint {
                        summary: summary.clone(),
                        purpose: Some(authorized.title.clone()),
                        process: Some(process.into()),
                        result: Some(text.into()),
                        key_facts: Vec::new(),
                        artifacts: Vec::new(),
                        file_changes: changes.to_vec(),
                    }),
                    recovery_state: None,
                },
                Some(ha_types::TaskStatus::Queued),
            )
        });
        if let Err(e) = ckpt_res.and_then(|r| r) {
            eprintln!("[backend_dispatch] failed intermediate checkpoint before self-repair {id}: {e}");
            return false;
        }
        let repair_prompt = if authorized.subagent_role == Some(ha_types::SubagentRole::Reviewer) {
            format!(
                "[契约补交续推 · 第 {next_attempt}/{MAX_DELEGATED_SELF_REPAIR_ATTEMPTS} 次 · 请直接提交结论]\n上一轮已完成审查推理，但未按契约提交导致交回被拒：{err}\n请直接基于当前上下文保留的既有审查结论完成提交，禁止从头重读源码：\n- 若你在只读 AGY 模式（无内核工具）：请在回答第一行非空文本精确输出 `HA_REVIEW_VERDICT: ok` 或 `HA_REVIEW_VERDICT: rejected`，随后附上完整 Markdown 审查正文。\n- 若你可调用工具：请先调用 `review.write_report(content=\"...\")` 写独立报告，再调用 `turn.end(outcome=\"succeeded\", verdict=\"ok|rejected\", reportPath=\"...\", summary=\"...\")`。"
            )
        } else {
            format!(
                "[契约补交续推 · 第 {next_attempt}/{MAX_DELEGATED_SELF_REPAIR_ATTEMPTS} 次 · 请直接交回结果]\n上一轮产出尚未按执行权契约完成提交：{err}\n请直接基于已有成果完成合规收口/交回，不要重头重做。"
            )
        };
        if let Err(e) = self.record_task_input(
            id,
            &repair_prompt,
            "self_repair_submit",
            None,
            &[],
            false,
        ) {
            eprintln!("[backend_dispatch] failed recording self_repair_submit for {id}: {e}");
            return false;
        }
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(id) {
            self.write_state().tasks.insert(id.clone(), rebuilt);
        }
        self.broadcast_update(
            "task.updated",
            json!({
                "taskId": id,
                "selfRepairRetry": true,
                "selfRepairAttempt": next_attempt,
            }),
        );
        if !self.defer_requeue_if_active(id) {
            if let Err(err) = self.enqueue(id) {
                eprintln!(
                    "[ha-runtime][turn] failed to re-enqueue task {id} for self-repair retry: {err}"
                );
            }
        }
        true
    }

    pub(super) fn execute_turn_output(
        self: &Arc<Self>,
        snap: &TaskSnapshot,
        holder: &str,
        effect: ha_operators::fsm::object_coupling_table::OutputEffect,
        text: &str,
        process: &str,
        changes: &[FileChangeRecord],
    ) {
        use ha_operators::fsm::object_coupling_table::OutputEffect::*;
        use crate::review_gate::TurnFailureAuthority::{Checkpoint, Running};
        let id = &snap.task_id;
        if effect == RecordOnly {
            return;
        }
        let authorized = match self.turn_return_snapshot(id, snap) {
            Ok(current) => current,
            Err(err) => {
                self.broadcast_update("task.state_anomaly", json!({
                    "taskId": id, "reason": "stale_turn", "message": err.to_string()
                }));
                return;
            }
        };
        let report = |authority, code: &str, message: &str| {
            let detail = match self.record_authorized_failure(authority, code, message) {
                Ok(true) => message.to_owned(),
                Ok(false) => format!("{message}。原轮次已结束，保留当前状态。"),
                Err(err) => format!("{message}。无法登记原轮次失败，原因是 {err}"),
            };
            self.broadcast_update("task.state_anomaly", json!({
                "taskId": id, "reason": code, "message": detail,
            }));
        };
        let summary: String = text.chars().take(240).collect();
        let close_actor = match effect {
            ReturnToCreator => {
                if let Err(err) = self.finish_delegated_turn(
                    &authorized, holder, &summary, text, process, changes,
                ) {
                    if !self.try_resume_delegated_in_place_for_contract(
                        &authorized, &err, text, process, changes,
                    ) {
                        report(Running(&authorized), "turn.return_failed", &err);
                    }
                }
                return;
            }
            RequireExit { .. } => {
                report(Running(&authorized), "missing_exit_contract", "输出缺少执行权接收方。");
                return;
            }
            CloseAsHolder => Some(holder),
            CloseAsCoordinator => Some("admin"),
            RecordOnly | WaitForDelegations { .. } | DisplayShared | WaitForTimer => None,
        };
        let admission = close_actor.map(|_| self.admit_task_close(
            &authorized, true, "succeeded", authorized.delivery_outcome, !changes.is_empty(),
        )).transpose();
        let outcome = if admission.is_ok() { "succeeded" } else { "failed" };
        let result = self.store.with_task_journal(id, |journal| {
            commit_checkpoint(journal, id, CommitCheckpointInput {
                outcome: outcome.into(),
                summary: summary.clone(),
                turn_count: authorized.turn_count,
                compressed: Some(CompressedCheckpoint {
                    summary: summary.clone(),
                    purpose: Some(authorized.title.clone()),
                    process: Some(process.into()),
                    result: Some(text.into()),
                    key_facts: Vec::new(),
                    artifacts: Vec::new(),
                    file_changes: changes.to_vec(),
                }),
                recovery_state: None,
            })?;
            journal.rebuild_task_snapshot(id)
                .ok_or_else(|| ha_types::KernelError::UnknownTask(id.clone()))
        }).and_then(|result| result);
        let committed = match result {
            Ok(value) => value,
            Err(err) => {
                report(Running(&authorized), "checkpoint.write_failed", &err.to_string());
                return;
            }
        };
        if let Err(err) = self.store.ensure_hierarchical_checkpoint_index(
            id, 0, self.config.context_window_tokens,
        ) {
            eprintln!("checkpoint index {id}: {err}");
        }
        if let Err(err) = admission {
            report(Checkpoint(&committed), "task.close_failed", &err);
            return;
        }
        if let Some(actor) = close_actor {
            if let Err(err) = self.commit_admitted_close(&committed, actor, outcome, &summary) {
                report(Checkpoint(&committed), "task.close_failed", &err);
            }
            return;
        }
        if matches!(effect, DisplayShared | WaitForDelegations { display: true }) {
            self.append_chat("assistant", text, Some(holder), Some(id), &[]);
        }
        match effect {
            WaitForDelegations { .. } => self.broadcast_update(
                "task.updated", json!({ "taskId": id, "standbyWaitingChildren": true }),
            ),
            WaitForTimer => self.broadcast_update(
                "task.updated", json!({ "taskId": id, "waitingForTimer": true }),
            ),
            _ => {}
        }
    }

    pub(super) async fn run_agy_stream_branch(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &String,
        endpoint: &ha_types::ModelEndpointConfig,
        resolved_provider_id: &str,
        turn_file_changes: &mut Vec<FileChangeRecord>,
        request: &crate::agy_backend::AgyRequest,
        agy_prompt_mode: String,
        agy_effort: Option<String>,
        abort_rx: &mut watch::Receiver<bool>,
    ) -> std::ops::ControlFlow<(), RetryError> {
        let agy_started = std::time::Instant::now();
        let agy_exec_res = self
            .run_agy_turn(
                task_id,
                snap,
                holder,
                resolved_provider_id,
                &endpoint.model,
                &agy_prompt_mode,
                agy_effort.as_deref(),
                request,
                abort_rx,
            )
            .await
            .map_err(|err| crate::agy_backend::classify_agy_error(&err, *abort_rx.borrow()));
        // The single handover of this turn's settled file differences. A cancelled turn
        // classifies as non-retryable abort and keeps the backend's original reason.
        let file_changes = match agy_exec_res {
            Ok(ref agy_out) if !*abort_rx.borrow() => agy_out.file_changes.clone(),
            _ => Vec::new(),
        };
        if *abort_rx.borrow() {
            let mut cancelled = agy_exec_res
                .err()
                .unwrap_or_else(|| RetryError {
                    code: "task.aborted".into(),
                    message: "任务已取消".into(),
                    retryable: false,
                });
            cancelled.retryable = false;
            cancelled.code = "task.aborted".into();
            // Cancellation ends the turn here, so this is the last place the backend's own
            // reason can reach the upper layer. A stop is not a task failure: report the
            // reason without rewriting the status the stopper is about to settle.
            self.broadcast_update("task.state_anomaly", json!({
                "taskId": task_id,
                "reason": cancelled.code,
                "message": cancelled.message,
                "retryable": false,
            }));
            return std::ops::ControlFlow::Continue(cancelled);
        }
        crate::turn_loop::tool_exec::merge_bounded_turn_file_changes(
            turn_file_changes,
            &file_changes,
        );
        match agy_exec_res {
            Ok(agy_out) => {
                self.record_provider_outcome(
                    &resolved_provider_id,
                    true,
                    agy_started.elapsed().as_millis() as u64,
                    Some(&endpoint.model),
                    None,
                );
                let Some(latest_snap) = self.store.rebuild_task_snapshot(task_id) else {
                    self.report_turn_failure(
                        task_id,
                        "agy.turn_failed",
                        &ha_types::KernelError::UnknownTask(task_id.into()).to_string(),
                    );
                    return std::ops::ControlFlow::Break(());
                };
                use ha_operators::fsm::object_coupling_table::{OutputContract, OutputFacts};
                let effect = OutputFacts::from_task(
                    &latest_snap,
                    holder,
                    Self::is_shared_main_session_task(&latest_snap),
                    self.has_inflight_delegations(task_id),
                    self.has_pending_timer(task_id),
                ).resolve(OutputContract::CompletedRun);
                self.execute_turn_output(
                    snap, holder, effect, &agy_out.response_text,
                    &format!("AGY ({agy_prompt_mode}) 单轮执行完成"), turn_file_changes,
                );
                return std::ops::ControlFlow::Break(());
            }
            Err(err) => std::ops::ControlFlow::Continue(err),
        }
    }

    pub(super) async fn run_pi_stream_branch(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &String,
        endpoint: &ha_types::ModelEndpointConfig,
        resolved_provider_id: &str,
        turn_file_changes: &mut Vec<FileChangeRecord>,
        request: &crate::pi_backend::PiRequest,
        pi_prompt_mode: String,
        pi_effort: Option<String>,
        abort_rx: &mut watch::Receiver<bool>,
    ) -> std::ops::ControlFlow<(), RetryError> {
        let pi_started = std::time::Instant::now();
        let pi_exec_res = self
            .run_pi_turn(
                task_id,
                snap,
                holder,
                resolved_provider_id,
                endpoint,
                &pi_prompt_mode,
                pi_effort.as_deref(),
                request,
                abort_rx,
            )
            .await
            .map_err(|err| crate::pi_backend::classify_pi_error(&err, *abort_rx.borrow()));
        let file_changes = match pi_exec_res {
            Ok(ref pi_out) if !*abort_rx.borrow() => pi_out.file_changes.clone(),
            _ => Vec::new(),
        };
        if *abort_rx.borrow() {
            let mut cancelled = pi_exec_res
                .err()
                .unwrap_or_else(|| RetryError {
                    code: "task.aborted".into(),
                    message: "任务已取消".into(),
                    retryable: false,
                });
            cancelled.retryable = false;
            cancelled.code = "task.aborted".into();
            self.broadcast_update("task.state_anomaly", json!({
                "taskId": task_id,
                "reason": cancelled.code,
                "message": cancelled.message,
                "retryable": false,
            }));
            return std::ops::ControlFlow::Continue(cancelled);
        }
        crate::turn_loop::tool_exec::merge_bounded_turn_file_changes(
            turn_file_changes,
            &file_changes,
        );
        match pi_exec_res {
            Ok(pi_out) => {
                self.record_provider_outcome(
                    resolved_provider_id,
                    true,
                    pi_started.elapsed().as_millis() as u64,
                    Some(&endpoint.model),
                    None,
                );
                if pi_out.terminal_outcome_committed {
                    return std::ops::ControlFlow::Break(());
                }
                let Some(latest_snap) = self.store.rebuild_task_snapshot(task_id) else {
                    self.report_turn_failure(
                        task_id,
                        "pi.turn_failed",
                        &ha_types::KernelError::UnknownTask(task_id.into()).to_string(),
                    );
                    return std::ops::ControlFlow::Break(());
                };
                use ha_operators::fsm::object_coupling_table::{OutputContract, OutputFacts};
                let effect = OutputFacts::from_task(
                    &latest_snap,
                    holder,
                    Self::is_shared_main_session_task(&latest_snap),
                    self.has_inflight_delegations(task_id),
                    self.has_pending_timer(task_id),
                )
                .resolve(OutputContract::CompletedRun);
                self.execute_turn_output(
                    snap,
                    holder,
                    effect,
                    &pi_out.response_text,
                    &format!("Pi ({pi_prompt_mode}) 执行完成"),
                    turn_file_changes,
                );
                std::ops::ControlFlow::Break(())
            }
            Err(err) => std::ops::ControlFlow::Continue(err),
        }
    }
}

#[cfg(test)]
mod self_repair_submit_tests {
    use super::*;
    use crate::CreateTrustLevel;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_operators::fsm::object_coupling_table::OutputEffect;
    use ha_operators::stream_fold_op::MAX_DELEGATED_SELF_REPAIR_ATTEMPTS;
    use ha_operators::task_ops::TaskCreateInput;

    #[tokio::test]
    async fn delegated_reviewer_contract_error_resumes_in_place_bounded_then_fails_explicitly() {
        let dir = std::env::temp_dir().join(format!(
            "ha-self-repair-rev-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        rt.write_state().startup_inference_gate.paused = true;
        let ws = rt.create_workspace("self-repair", &dir.display().to_string());
        let proj = ws.projects[0].id.clone();
        let explicit = ha_types::default_explicit_agent_for_project(&proj);
        let implicit = ha_types::default_implicit_agent_for_project(&proj);

        let leader = rt
            .create_task(
                TaskCreateInput {
                    title: "Leader".into(),
                    directive: "Review slice".into(),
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
        let rev = rt
            .create_task(
                TaskCreateInput {
                    title: "Reviewer-R4".into(),
                    directive: "Read-only review".into(),
                    project_id: Some(proj),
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

        let simulate_running_turn = |tid: &str| {
            let mut st_data = BTreeMap::new();
            st_data.insert("holder".into(), json!(implicit));
            rt.store
                .append(&rt.store.journal_path(tid), "task.started", st_data)
                .unwrap();
            let rebuilt = rt.store.rebuild_task_snapshot(tid).unwrap();
            rt.write_state().tasks.insert(tid.to_string(), rebuilt);
        };

        // Simulate attempts 1..=MAX_DELEGATED_SELF_REPAIR_ATTEMPTS missing header:
        // must resume in place (status=Queued, self_repair_submit input appended), NOT Failed.
        for attempt in 1..=MAX_DELEGATED_SELF_REPAIR_ATTEMPTS {
            simulate_running_turn(&rev.task_id);
            let cur = rt.get_task(&rev.task_id).unwrap().snapshot;
            rt.execute_turn_output(
                &cur,
                &implicit,
                OutputEffect::ReturnToCreator,
                "未包含 HA_REVIEW_VERDICT 头部的长正文审查内容，用于测试原地续推。",
                "AGY (native)",
                &[],
            );
            let after = rt.store.rebuild_task_snapshot(&rev.task_id).unwrap();
            assert_eq!(
                after.status,
                ha_types::TaskStatus::Queued,
                "attempt {attempt} should preserve task live in Queued for in-place resume"
            );
            assert_eq!(rt.count_self_repair_submit_attempts(&rev.task_id), attempt);
        }

        // Next contract failure after budget exhaustion MUST fail explicitly!
        simulate_running_turn(&rev.task_id);
        let exhausted = rt.get_task(&rev.task_id).unwrap().snapshot;
        rt.execute_turn_output(
            &exhausted,
            &implicit,
            OutputEffect::ReturnToCreator,
            "仍然没有头部。",
            "AGY (native)",
            &[],
        );
        let final_snap = rt.store.rebuild_task_snapshot(&rev.task_id).unwrap();
        assert_eq!(
            final_snap.status,
            ha_types::TaskStatus::Failed,
            "once MAX_DELEGATED_SELF_REPAIR_ATTEMPTS is exhausted, contract error must fail explicitly"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
