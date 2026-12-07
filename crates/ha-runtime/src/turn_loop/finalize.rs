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
            self.write_state()
                .tasks
                .insert(task_id.to_string(), rebuilt);
            if ended_terminally {
                // Task ended terminally (Closed/Succeeded/Failed): clear live turn context so
                // any future turn starts fresh.
                self.clear_live_turn_context(task_id);
            } else if let Some(mut ctx) = live_turn_out {
                // Task NOT ended (Stopped/Paused/Waiting/Blocked/Queued): persist live messages
                // to disk + memory so resume/restart continues in-place without rebuilding live turn.
                // `ctx.seen_journal_len` is the assembly's consumed window upper bound and is the
                // ONLY correct cursor source (`BUG-0040`): re-deriving it from `replay().len()`
                // here would advance past entries that were never folded into `messages`, and the
                // next assembly would skip an already-committed `task.updated` directive forever.
                ctx.checkpoint_count = rebuilt_ckpt_count;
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

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_types::{TaskSnapshot, TaskStatus};
    use std::collections::BTreeMap;

    fn isolated_runtime() -> (Arc<KernelRuntime>, std::path::PathBuf) {
        let dir = std::env::temp_dir()
            .join(format!("ha-bug0040-finalize-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).expect("create temp data root");
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        (KernelRuntime::new(cfg, false), dir)
    }

    fn install(rt: &Arc<KernelRuntime>, tid: &str) {
        let mut cm = BTreeMap::new();
        cm.insert("title".into(), json!(format!("Title {tid}")));
        cm.insert("directive".into(), json!("original directive"));
        cm.insert("projectId".into(), json!("p-bug-0040"));
        cm.insert("agentKey".into(), json!("p-bug-0040:implicit"));
        cm.insert("currentOwner".into(), json!("p-bug-0040:implicit"));
        rt.store
            .append(&rt.store.journal_path(tid), "task.created", cm)
            .expect("fixture created");
        let mut qm = BTreeMap::new();
        qm.insert("queuedBy".into(), json!("p-bug-0040:implicit"));
        rt.store
            .append(&rt.store.journal_path(tid), "task.queued", qm)
            .expect("fixture queued");
        let snap = rt.store.rebuild_task_snapshot(tid).expect("fixture replay");
        rt.cache_task_snapshot(tid, snap);
    }

    fn commit_directive_update(rt: &Arc<KernelRuntime>, tid: &str, directive: &str) {
        let mut upd = BTreeMap::new();
        upd.insert("directive".into(), json!(directive));
        rt.persist_task_update(tid, upd).expect("commit directive update");
    }

    /// B1 (`BUG-0040`): a directive committed while the task holds a live turn must not be lost
    /// when the turn ends and the LiveTurnContext is persisted.
    ///
    /// Real path, no sleeps and no hand-built cursor: the context is assembled for real (which
    /// fixes the consumed window), then a `task.updated` directive is committed into the journal,
    /// then the turn is finalized through the real `finalize_turn`, then the next turn assembles.
    /// Before the fix `finalize_turn` overwrote the cursor with `replay().len()`, so the committed
    /// directive was permanently skipped and this assertion failed.
    #[tokio::test]
    async fn bug_0040_finalize_keeps_unconsumed_directive_for_next_turn() {
        let (rt, dir) = isolated_runtime();
        rt.write_state().startup_inference_gate.paused = true;
        install(&rt, "target-a");
        let snap = rt.get_task("target-a").unwrap().snapshot;
        let holder = "p-bug-0040:implicit".to_string();
        let role = ConsoleAgentRole::Implicit;

        // First turn really assembles: it consumes the journal up to here.
        let (first_messages, consumed_bound) = rt.assemble_turn_context("target-a", &snap, &holder, role);

        // The directive commits AFTER assembly captured its window: it is unconsumed.
        commit_directive_update(&rt, "target-a", "directive committed mid-turn");
        let journal_after_update = rt.store.replay(&rt.store.journal_path("target-a")).len();
        assert!(
            journal_after_update > consumed_bound,
            "the update must land past the assembled window: {journal_after_update} > {consumed_bound}"
        );

        // End the turn through the REAL finalize with the REAL assembled context.
        rt.finalize_turn(
            "target-a",
            Some(crate::LiveTurnContext {
                holder: holder.clone(),
                role,
                workspace_cwd: snap.workspace_cwd.clone(),
                checkpoint_count: snap.checkpoints.len(),
                seen_journal_len: consumed_bound,
                messages: first_messages,
            }),
        );

        let saved = rt
            .read_state()
            .live_turn_contexts
            .get("target-a")
            .map(|c| c.seen_journal_len)
            .expect("finalize must retain the live context for a non-terminal task");
        assert_eq!(
            saved, consumed_bound,
            "the persisted cursor must stay the ASSEMBLED bound, not the journal tail"
        );

        // Next turn: the model must actually receive the directive that was committed.
        let (next_messages, _) = rt.assemble_turn_context(
            "target-a",
            &rt.get_task("target-a").unwrap().snapshot,
            &holder,
            role,
        );
        assert!(
            next_messages
                .iter()
                .any(|m| m.content.contains("directive committed mid-turn")),
            "the next turn must consume the directive committed while the previous turn ran: {next_messages:?}"
        );

        rt.clear_live_turn_context("target-a");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// B1 companion: the same guarantee must hold when the tool round persists the context
    /// (`execute_turn_tools`). Uses the real save path owner `save_live_turn_context` with the
    /// assembled bound, so a journal-tail re-derivation cannot silently win.
    #[tokio::test]
    async fn bug_0040_tool_round_save_keeps_unconsumed_directive_for_next_turn() {
        let (rt, dir) = isolated_runtime();
        rt.write_state().startup_inference_gate.paused = true;
        install(&rt, "target-a");
        let snap = rt.get_task("target-a").unwrap().snapshot;
        let holder = "p-bug-0040:implicit".to_string();
        let role = ConsoleAgentRole::Implicit;

        let (messages, consumed_bound) = rt.assemble_turn_context("target-a", &snap, &holder, role);
        rt.save_live_turn_context(
            "target-a",
            crate::LiveTurnContext {
                holder: holder.clone(),
                role,
                workspace_cwd: snap.workspace_cwd.clone(),
                checkpoint_count: snap.checkpoints.len(),
                seen_journal_len: consumed_bound,
                messages,
            },
        );

        commit_directive_update(&rt, "target-a", "tool-round directive");
        // Tool and other non-consumable entries keep landing after the bound.
        let mut tm = BTreeMap::new();
        tm.insert("name".into(), json!("read_file"));
        rt.store
            .append(&rt.store.journal_path("target-a"), "tool.result", tm)
            .expect("tool entry");

        let (next_messages, _) = rt.assemble_turn_context(
            "target-a",
            &rt.get_task("target-a").unwrap().snapshot,
            &holder,
            role,
        );
        assert!(
            next_messages
                .iter()
                .any(|m| m.content.contains("tool-round directive")),
            "a directive committed between rounds must reach the next turn: {next_messages:?}"
        );
        rt.clear_live_turn_context("target-a");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
