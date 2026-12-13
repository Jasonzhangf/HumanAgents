use super::*;

impl KernelRuntime {
    /// Streaming callbacks have no Result channel. End the step with a durable
    /// failure and surface a separate journal error even if storage is down.
    pub(crate) fn report_checkpoint_failure(&self, task_id: &str, err: &ha_types::KernelError) {
        let message = format!("checkpoint 写入失败：{err}");
        let failure = BTreeMap::from([
            ("code".into(), json!("checkpoint.write_failed")),
            ("message".into(), json!(message)),
        ]);
        if let Err(write_err) = self.store.append(&self.store.journal_path(task_id), "task.failed", failure) {
            eprintln!("task {task_id}: {message}, failure journal: {write_err}");
        }
        self.broadcast_update("task.state_anomaly", json!({
            "taskId": task_id, "reason": "checkpoint.write_failed", "message": message,
        }));
    }

    pub(super) fn run_fake_turn(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
    ) -> Result<(), ha_types::KernelError> {
        let path = self.store.journal_path(task_id);
        let input = self.store.replay_fold(&path, None, |latest, entry| {
            if entry.kind == "task.input" {
                *latest = entry.data.get("rawUserText").or_else(|| entry.data.get("text"))
                    .or_else(|| entry.data.get("directive")).and_then(Value::as_str).map(str::to_owned);
            }
        });
        let directive = input.as_deref().unwrap_or(&snap.directive);
        let record_response = |text: &str| {
            self.store.append(&path, "model.text", BTreeMap::from([("text".into(), json!(text))]))
        };
        if directive.contains("[block]") {
            let reason = "需要权限审批：执行受限操作需上级或发起人批准";
            record_response(reason)?;
            self.escalate_task_blocked(
                task_id,
                ha_types::ApprovalKind::Permission,
                reason,
                holder,
            )?;
        } else if directive.contains("[ask]") {
            let reason = "请确认输出格式";
            record_response(reason)?;
            self.escalate_task_blocked(
                task_id,
                ha_types::ApprovalKind::Feedback,
                reason,
                holder,
            )?;
        } else {
            let retry = directive.contains("[retry]");
            if retry {
                for attempt in 1..=2u64 {
                    let mut rm = BTreeMap::new();
                    rm.insert("attempt".into(), Value::from(attempt));
                    rm.insert("delayMs".into(), Value::from(10u64));
                    rm.insert("error".into(), Value::String("transient 429".into()));
                    self.store.append(&path, "task.retry", rm)?;
                }
            }
            let summary = format!("已完成指令：{directive}");
            record_response(&summary)?;
            commit_checkpoint(
                &self.store,
                task_id,
                CommitCheckpointInput {
                    outcome: "succeeded".into(),
                    summary: summary.clone(),
                    turn_count: snap.turn_count,
                    compressed: Some(CompressedCheckpoint {
                        summary: summary.clone(),
                        purpose: Some(snap.title.clone()),
                        process: Some(if retry {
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
            )?;
            if self.live_child_ids(task_id).is_empty() {
                let closed = task_close_op(
                    &self.store,
                    task_id,
                    "admin",
                    &[],
                    "succeeded",
                    Some(&summary),
                )?;
                self.write_state().tasks.insert(task_id.into(), closed);
            }
        }
        Ok(())
    }

    pub(crate) fn finalize_turn(
        self: &Arc<Self>,
        task_id: &str,
        live_turn_out: Option<crate::LiveTurnContext>,
    ) {
        let mut final_snap_for_notify: Option<TaskSnapshot> = None;
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            let status_row = ha_operators::status_projection_op::classify_task_status(rebuilt.status);
            let ended_terminally = rebuilt.stage == Some(ha_types::TaskStage::Closed)
                || status_row.ended_terminally_by_status;
            let is_shared_main = Self::is_shared_main_session_task(&rebuilt);
            let retain_warm_main_ctx = is_shared_main
                && !rebuilt.archived
                && rebuilt.status != ha_types::TaskStatus::Failed;
            // Result producers own the commit. Cleanup must never manufacture
            // a result for a wait, rollback, interrupted or already closed turn.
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
            if ended_terminally && !retain_warm_main_ctx {
                // Dedicated task ended terminally (or shared main session archived/Failed):
                // clear live turn context so disk never retains cold task histories.
                self.clear_live_turn_context(task_id);
            } else if let Some(mut ctx) = live_turn_out {
                // Non-terminal pause OR shared Explicit/CEO Main Session completing a turn
                // (`turn.end` / `task.close` -> reopened on next chat/ticket): persist warm
                // prefix so subsequent turns resume byte-identically (`can_resume_live = true`),
                // clamping `seen_journal_len` before any mid-turn external `task.input` arrival.
                ctx.checkpoint_count = rebuilt_ckpt_count;
                ctx.seen_journal_len =
                    self.compute_next_seen_journal_len(task_id, ctx.seen_journal_len);
                self.save_live_turn_context(task_id, ctx);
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
        let is_user_facing_role = ha_operators::status_projection_op::is_user_facing_role(role);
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
                snap.checkpoint
                    .as_ref()
                    .filter(|c| c.turn_count == snap.turn_count)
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
                if bucket == ha_operators::fsm::TaskOutcomeStatusBucket::SucceededOrClosed {
                    self.append_task_conclusion_chat(&report, holder, &snap.task_id);
                    return;
                }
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
                    self.append_chat("assistant", &report, Some(holder), Some(&snap.task_id), &[]);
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

    #[tokio::test]
    async fn shared_explicit_main_session_retains_live_turn_context_across_succeeded_and_closed_reopen() {
        let dir = std::env::temp_dir()
            .join(format!("ha-main-kv-retain-{}", uuid::Uuid::new_v4().simple()));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        let explicit_key = "proj-kv:explicit".to_string();
        let main_snap = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "显式主会话".into(),
                    directive: "初始用户请求".into(),
                    project_id: Some("proj-kv".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(explicit_key.clone()),
                    agent_key: Some(explicit_key.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let tid = main_snap.task_id.clone();

        // Exercise the result producer. Finalization must not manufacture a checkpoint.
        rt.store.append(&rt.store.journal_path(&tid), "task.started", BTreeMap::new()).unwrap();
        let closed = rt.handle_kernel_tool(&tid, &main_snap, &explicit_key, &ToolCall {
            call_id: "finish-turn".into(),
            name: "task.close".into(),
            arguments: BTreeMap::from([("summary".into(), json!("第一轮完成"))]),
        }, &[]).await.unwrap();
        assert!(closed.ok, "{}", closed.output);
        assert_eq!(rt.store.rebuild_task_snapshot(&tid).unwrap().checkpoints.len(), 1);
        let frozen_system = KernelRuntime::assemble_static_prompt_for_role(
            ConsoleAgentRole::Explicit, None, main_snap.workspace_cwd.as_deref(),
        );
        let warm_ctx = crate::LiveTurnContext {
            holder: explicit_key.clone(),
            role: ConsoleAgentRole::Explicit,
            workspace_cwd: main_snap.workspace_cwd.clone(),
            checkpoint_count: 1,
            seen_journal_len: 2,
            messages: vec![
                ModelMessage {
                    role: MessageRole::System,
                    content: frozen_system.clone(),
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                },
                ModelMessage {
                    role: MessageRole::User,
                    content: "初始用户请求".into(),
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                },
                ModelMessage {
                    role: MessageRole::Assistant,
                    content: "第一轮回复".into(),
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                },
            ],
        };
        rt.finalize_turn(&tid, Some(warm_ctx));
        assert!(
            rt.live_turn_context_path(&tid).is_file(),
            "shared Explicit Main Session MUST retain live-turn-context.json across succeeded close"
        );

        // Now user sends follow-up message #2 -> reopens the shared Main Session and appends task.input
        let reused = rt
            .reuse_or_reopen_session(
                &tid,
                ha_types::TaskStatus::Succeeded,
                true,
                "第二轮追问",
                "继续分析缓存命中率",
                None,
                &[],
                "复用唯一显式主 Session",
                "chat_reuse",
            )
            .unwrap()
            .snapshot;
        assert!(reused.last_input_is_human_origin);

        let (assembled, _) = rt.assemble_turn_context(
            &tid,
            &reused,
            &explicit_key,
            ConsoleAgentRole::Explicit,
        ).unwrap();
        assert_eq!(
            assembled[0].content,
            frozen_system,
            "reopened Explicit Main Session MUST resume warm KV-cache prefix instead of rebuilding cold"
        );
        assert!(
            assembled
                .iter()
                .any(|m| m.content.contains("继续分析缓存命中率")),
            "follow-up user input must be appended cleanly at the tail of the warm prefix"
        );

        assert!(!assembled.iter().any(|m| m.role == MessageRole::Assistant && m.content == "第一轮回复"));
        assert!(assembled.iter().any(|m| m.content.contains(&reused.checkpoints.last().unwrap().checkpoint_id)));

        // By contrast, a dedicated `:implicit` worker task ending in Succeeded MUST still clear disk context
        let imp_snap = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "专用隐式任务".into(),
                    directive: "执行单次构建".into(),
                    project_id: Some("proj-kv".into()),
                    creator_id: Some(explicit_key.clone()),
                    initial_owner: Some("proj-kv:implicit".into()),
                    agent_key: Some("proj-kv:implicit".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let imp_tid = imp_snap.task_id.clone();
        let _ = task_close_op(&rt.store, &imp_tid, "admin", &[], "succeeded", Some("构建完成")).unwrap();
        rt.finalize_turn(
            &imp_tid,
            Some(crate::LiveTurnContext {
                holder: "proj-kv:implicit".into(),
                role: ConsoleAgentRole::Implicit,
                workspace_cwd: None,
                checkpoint_count: 1,
                seen_journal_len: 2,
                messages: vec![ModelMessage {
                    role: MessageRole::System,
                    content: "IMP_SYS".into(),
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                }],
            }),
        );
        assert!(
            !rt.live_turn_context_path(&imp_tid).exists(),
            "dedicated non-shared worker task must clear live-turn-context.json on terminal close"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
