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
        self: &Arc<Self>,
        task_id: &str,
        live_turn_out: Option<crate::LiveTurnContext>,
    ) {
        let mut final_snap_for_notify: Option<TaskSnapshot> = None;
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
            final_snap_for_notify = Some(to_store.clone());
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
                if let Some(refreshed) = self.store.rebuild_task_snapshot(task_id) {
                    final_snap_for_notify = Some(refreshed);
                }
            }
        }
        // Memory Agent post-task scan: record Layer 1 stream memory + queue pending approval candidate
        let _ = self.scan_completed_task_for_memory(task_id);
        {
            let mut st = self.write_state();
            st.active.remove(task_id);
            st.abort_txs.remove(task_id);
        }
        if let Some(snap) = final_snap_for_notify {
            self.dispatch_table_driven_outcome_notification(&snap);
        }
        self.broadcast_update("task.updated", json!({ "taskId": task_id }));
    }

    /// Single-owner table-driven outcome notification driven by `TASK_OUTCOME_NOTIFICATION_TABLE`:
    /// - Delegated task (`Succeeded`/`Failed`/`Blocked`/`Stopped`) immediately wakes its delegating
    ///   Explicit/CEO parent via `TASK_WAKEUP_DAG` so it synthesizes and accounts to the user.
    /// - User-facing Explicit/CEO task stopping on `Succeeded`/`Failed`/`Blocked`/`Stopped`
    ///   guarantees a visible user-facing accounting summary in chat (deduplicated).
    pub(crate) fn dispatch_table_driven_outcome_notification(
        self: &Arc<Self>,
        snap: &TaskSnapshot,
    ) {
        let holder = snap
            .agent_key
            .as_deref()
            .or(snap.current_owner.as_deref())
            .unwrap_or("");
        if holder.trim().is_empty() {
            return;
        }
        let role = ConsoleAgentRole::from_agent_key(holder);
        let is_user_facing_role = matches!(role, ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit);
        let is_background_internal = snap.is_design_member()
            || snap.task_category == ha_types::TaskCategory::MemoryAudit
            || matches!(role, ConsoleAgentRole::Memory);
        let is_delegated_child = snap
            .parent_task_id
            .as_deref()
            .map(|p| !p.trim().is_empty())
            .unwrap_or(false)
            || snap
                .creator_id
                .as_deref()
                .map(|c| {
                    let c = c.trim();
                    !c.is_empty()
                        && c != "user"
                        && c != holder
                        && matches!(
                            ConsoleAgentRole::from_agent_key(c),
                            ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit
                        )
                })
                .unwrap_or(false);
        let bucket = ha_operators::fsm::TaskOutcomeStatusBucket::classify(
            snap.status,
            snap.stage == Some(ha_types::TaskStage::Closed),
        );
        let action = ha_operators::fsm::evaluate_task_outcome_notification_table(
            ha_operators::fsm::TaskOutcomeNotifyFacts {
                is_user_facing_role,
                is_delegated_child,
                is_background_internal,
                status_bucket: bucket,
            },
        );

        let status_label = match bucket {
            ha_operators::fsm::TaskOutcomeStatusBucket::SucceededOrClosed => "已完成",
            ha_operators::fsm::TaskOutcomeStatusBucket::Failed => "执行失败",
            ha_operators::fsm::TaskOutcomeStatusBucket::Blocked => "受阻卡住",
            ha_operators::fsm::TaskOutcomeStatusBucket::Stopped => "已停止",
            ha_operators::fsm::TaskOutcomeStatusBucket::Live => return,
        };
        let detail = snap
            .pending_approval
            .as_ref()
            .map(|p| p.reason.trim())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                snap.error
                    .as_ref()
                    .map(|e| e.message.trim())
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                snap.checkpoints
                    .last()
                    .map(|c| c.summary.trim())
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                snap.progress_note
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or("无附加摘要");

        match action {
            ha_operators::fsm::TaskOutcomeNotifyAction::None => {}
            ha_operators::fsm::TaskOutcomeNotifyAction::WakeParentToReport => {
                let dedupe_key = format!("outcome_notify:{}", snap.task_id);
                let sig = format!("{:?}:{}:{}", bucket, snap.status as u8, snap.updated_at);
                {
                    let mut st = self.write_state();
                    if st.patrol_woken_parents.get(&dedupe_key).map(String::as_str)
                        == Some(sig.as_str())
                    {
                        return;
                    }
                    st.patrol_woken_parents.insert(dedupe_key, sig);
                }
                let notice = format!(
                    "[派发任务结果通知 · 必须向用户交代]\n子任务「{}」（{}，执行方 {}）已进入「{}」状态。\n结果/原因：{}\n请立即核对结果：若已完成请总结交付并向用户交代；若失败/受阻/停止请决定重试改派或向用户清晰说明原因与下一步。",
                    snap.title, snap.task_id, holder, status_label, detail
                );
                let mut woken = false;
                if let Some(pid) = snap
                    .parent_task_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let progress = format!("子任务 {} {}", snap.task_id, status_label);
                    if let Ok(true) = self.wake_task_with_input(
                        pid,
                        &notice,
                        "delegated_task_outcome",
                        Some(&progress),
                    ) {
                        woken = true;
                    }
                }
                if !woken {
                    if let Some(creator) = snap
                        .creator_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|c| {
                            !c.is_empty()
                                && *c != "user"
                                && *c != holder
                                && matches!(
                                    ConsoleAgentRole::from_agent_key(c),
                                    ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit
                                )
                        })
                    {
                        let _ = self.wake_idle_ticket_holder(
                            creator,
                            snap.project_id.as_deref(),
                            "delegated_task_outcome",
                            &notice,
                        );
                    }
                }
            }
            ha_operators::fsm::TaskOutcomeNotifyAction::ReportDirectlyToUser => {
                // Only auto-post a visible status accounting when the Explicit/CEO session
                // stopped due to Failed / Blocked / Stopped, OR finished without posting a
                // conclusion message yet. Deduplicate strictly against recent chat messages.
                let report = match bucket {
                    ha_operators::fsm::TaskOutcomeStatusBucket::SucceededOrClosed => {
                        if detail == "无附加摘要" {
                            format!("任务「{}」已完成。", snap.title)
                        } else {
                            detail.to_string()
                        }
                    }
                    ha_operators::fsm::TaskOutcomeStatusBucket::Failed => {
                        format!("【任务失败交代】任务「{}」因异常停止：{detail}", snap.title)
                    }
                    ha_operators::fsm::TaskOutcomeStatusBucket::Blocked => {
                        format!("【任务受阻交代】任务「{}」当前受阻：{detail}", snap.title)
                    }
                    ha_operators::fsm::TaskOutcomeStatusBucket::Stopped => {
                        if detail.eq_ignore_ascii_case("steered")
                            || detail.contains("已停止：steered")
                            || detail.contains("steered")
                        {
                            return;
                        }
                        format!("【任务已停止】任务「{}」已停止：{detail}", snap.title)
                    }
                    ha_operators::fsm::TaskOutcomeStatusBucket::Live => return,
                };
                let history = self.read_chat_history(Some(holder));
                let already_posted = history.iter().rev().take(8).any(|e| {
                    e.data.get("role").and_then(|v| v.as_str()) == Some("assistant")
                        && e.data
                            .get("content")
                            .and_then(|v| v.as_str())
                            .map(|c| c.trim() == report.trim())
                            .unwrap_or(false)
                });
                if !already_posted {
                    if bucket == ha_operators::fsm::TaskOutcomeStatusBucket::SucceededOrClosed {
                        self.append_task_conclusion_chat(&report, holder, &snap.task_id);
                    } else {
                        self.append_chat("assistant", &report, Some(holder), Some(&snap.task_id), &[]);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[tokio::test]
    async fn delegated_failure_wakes_succeeded_explicit_parent_and_explicit_failure_reports_to_user()
    {
        let dir = std::env::temp_dir()
            .join(format!("ha-finalize-notify-{}", uuid::Uuid::new_v4().simple()));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        // 1) Parent Explicit task is Succeeded (waiting after dispatching child); child fails.
        let parent = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "主会话任务".into(),
                    directive: "推进交付".into(),
                    project_id: Some("proj-demo".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some("proj-demo:explicit".into()),
                    agent_key: Some("proj-demo:explicit".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let parent_id = parent.task_id.clone();
        let mut child = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "子执行任务".into(),
                    directive: "执行编译".into(),
                    project_id: Some("proj-demo".into()),
                    parent_task_id: Some(parent_id.clone()),
                    creator_id: Some("proj-demo:explicit".into()),
                    initial_owner: Some("proj-demo:implicit".into()),
                    agent_key: Some("proj-demo:implicit".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        // Parent yields to Succeeded after dispatching child; then child fails.
        {
            let mut st = rt.write_state();
            st.tasks.get_mut(&parent_id).unwrap().status = ha_types::TaskStatus::Succeeded;
        }
        child.status = ha_types::TaskStatus::Failed;
        child.error = Some(ha_types::TaskErrorInfo {
            code: "build.failed".into(),
            message: "编译失败：缺少依赖".into(),
            retryable: false,
        });

        rt.dispatch_table_driven_outcome_notification(&child);

        let woken_parent = rt.read_state().tasks.get(&parent_id).cloned().unwrap();
        assert!(
            matches!(
                woken_parent.status,
                ha_types::TaskStatus::Queued | ha_types::TaskStatus::Running
            ),
            "failed delegated child must immediately wake Succeeded Explicit parent, got {:?}",
            woken_parent.status
        );

        // 2) Explicit agent itself stops on Failed -> must post visible user accounting in chat.
        let mut failed_explicit = woken_parent;
        failed_explicit.status = ha_types::TaskStatus::Failed;
        failed_explicit.error = Some(ha_types::TaskErrorInfo {
            code: "provider.timeout".into(),
            message: "上游模型超时".into(),
            retryable: false,
        });
        rt.dispatch_table_driven_outcome_notification(&failed_explicit);

        let chat = rt.read_chat_history(Some("proj-demo:explicit"));
        assert!(
            chat.iter().any(|e| {
                e.data.get("role").and_then(|v| v.as_str()) == Some("assistant")
                    && e.data
                        .get("content")
                        .and_then(|v| v.as_str())
                        .is_some_and(|c| c.contains("【任务失败交代】") && c.contains("上游模型超时"))
            }),
            "failed Explicit session must post a user-facing accounting summary in chat"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
