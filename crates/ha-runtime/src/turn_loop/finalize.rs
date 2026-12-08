use super::*;

impl KernelRuntime {
    pub(super) fn run_fake_turn(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &String,
    ) {
        if snap.directive.contains("[block]") {
            let _ = self.escalate_task_blocked(
                task_id,
                ha_types::ApprovalKind::Permission,
                "需要权限审批：执行受限操作需上级或发起人批准",
                &holder,
            );
        } else if snap.directive.contains("[ask]") {
            let _ = self.escalate_task_blocked(
                task_id,
                ha_types::ApprovalKind::Feedback,
                "请确认输出格式",
                &holder,
            );
        } else {
            if snap.directive.contains("[retry]") {
                for attempt in 1..=2u64 {
                    let mut rm = BTreeMap::new();
                    rm.insert("attempt".into(), Value::from(attempt));
                    rm.insert("delayMs".into(), Value::from(10u64));
                    rm.insert("error".into(), Value::String("transient 429".into()));
                    let _ = self
                        .store
                        .append(&self.store.journal_path(task_id), "task.retry", rm);
                }
            }
            let summary = format!("已完成指令：{}", snap.directive);
            let _ = commit_checkpoint(
                &self.store,
                task_id,
                CommitCheckpointInput {
                    outcome: "succeeded".into(),
                    summary: summary.clone(),
                    turn_count: snap.turn_count + 1,
                    compressed: Some(CompressedCheckpoint {
                        summary: summary.clone(),
                        purpose: Some(snap.title.clone()),
                        process: Some(if snap.directive.contains("[retry]") {
                            "已自动退避重试 2 次并完成".into()
                        } else {
                            "rust-fake-provider".into()
                        }),
                        result: Some(summary.clone()),
                        key_facts: Vec::new(),
                        artifacts: Vec::new(),
                        file_changes: Vec::new(),
                    }),
                    recovery_state: None,
                },
            );
            if let Err(err) = task_close_op(
                &self.store,
                task_id,
                "admin",
                &[],
                "succeeded",
                Some(&summary),
            ) {
                eprintln!("[finalize] task_close_op failed for {task_id}: {err}");
            }
        }
    }

    pub(super) fn finalize_turn(
        &self,
        task_id: &str,
        live_turn_out: Option<crate::LiveTurnContext>,
    ) {
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            let ended_terminally = rebuilt.stage == Some(ha_types::TaskStage::Closed)
                || matches!(
                    rebuilt.status,
                    ha_types::TaskStatus::Succeeded | ha_types::TaskStatus::Failed
                );
            let terminal_outcome = if rebuilt.stage == Some(ha_types::TaskStage::Closed)
                || matches!(rebuilt.status, ha_types::TaskStatus::Succeeded)
            {
                Some("succeeded")
            } else if matches!(rebuilt.status, ha_types::TaskStatus::Failed) {
                Some("failed")
            } else if matches!(rebuilt.status, ha_types::TaskStatus::Stopped) {
                Some("stopped")
            } else {
                None
            };
            let rebuilt_ckpt_count = rebuilt.checkpoints.len();
            let mut to_store = rebuilt;
            if ended_terminally {
                Self::slim_cold_task_snapshot(&mut to_store);
            }
            self.write_state()
                .tasks
                .insert(task_id.to_string(), to_store);
            self.bump_tasks_version();
            if ended_terminally {
                // Task ended terminally (Closed/Succeeded/Failed): clear live turn context so
                // any future turn starts fresh.
                self.clear_live_turn_context(task_id);
            } else if let Some(mut ctx) = live_turn_out {
                // Task NOT ended (Stopped/Paused/Waiting/Blocked/Queued): persist live messages
                // to disk (and bounded LRU in memory) so resume/restart continues in-place.
                ctx.checkpoint_count = rebuilt_ckpt_count;
                ctx.seen_journal_len = self
                    .store
                    .count_journal_entries(&self.store.journal_path(task_id));
                self.save_live_turn_context(task_id, ctx);
            }
            if let Some(out) = terminal_outcome {
                self.ensure_terminal_checkpoint_and_summary(
                    task_id,
                    out,
                    None,
                    "Live Turn 结束收口",
                    &[],
                );
            }
        }
        // Memory Agent post-task scan: record Layer 1 stream memory + queue pending approval candidate
        let _ = self.scan_completed_task_for_memory(task_id);
        {
            let mut st = self.write_state();
            st.active.remove(task_id);
            st.abort_txs.remove(task_id);
        }
        self.broadcast_update("task.updated", json!({ "taskId": task_id }));
    }
}
