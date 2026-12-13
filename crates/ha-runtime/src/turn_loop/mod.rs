//! Owns execution of an admitted task from lease acquisition through turn finalization.
//! `run_task` composes `context`, `stream`, `tool_exec`, and `finalize`.
//! Coordinates model and tool effects through operators and journal storage;
//! queue admission remains in `task_lifecycle` and protocol codecs in `ha-operators`.
use crate::KernelRuntime;
use ha_config::role_system_prompt;
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::invoke_model_codec;
use ha_operators::retry_op::{run_with_retry, RetryError};
use ha_operators::task_ops::{task_acquire_lease_op, task_close_op};
use ha_operators::tool_ops::{
    parse_shell_tool_call, run_tool_operator, ToolContext,
};
use ha_types::TaskSnapshot;
use ha_types::{
    CompressedCheckpoint, ConsoleAgentRole, FileChangeRecord, MessageRole, ModelEvent,
    ModelMessage, ModelRequest, ModelUsage, ToolCall, ToolDefinition, DEFAULT_CEO_AGENT_KEY,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::watch;

mod context;
mod finalize;
mod stream;
mod tool_exec;

pub use context::AgentDebugContextProjection;
pub use ha_operators::fsm::{
    check_anti_spin_breaker, ANTI_SPIN_MAX_STARTS, ANTI_SPIN_WINDOW_MS,
};

impl KernelRuntime {
    pub(crate) async fn run_task(self: &Arc<Self>, task_id: &str) {
        let (abort_tx, abort_rx) = watch::channel(false);
        self.write_state()
            .abort_txs
            .insert(task_id.to_string(), abort_tx);
        self.run_task_with_abort(task_id, abort_rx).await;
    }

    pub(crate) async fn run_task_with_abort(
        self: &Arc<Self>,
        task_id: &str,
        mut abort_rx: watch::Receiver<bool>,
    ) {
        let (snap, spin_tripped) = {
            let mut st = self.write_state();
            if *abort_rx.borrow() {
                st.active.remove(task_id);
                st.abort_txs.remove(task_id);
                return;
            }
            let Some(s) = st.tasks.get(task_id).cloned() else {
                st.active.remove(task_id);
                st.abort_txs.remove(task_id);
                return;
            };
            // Hard Terminal Gate: a Closed / Succeeded / Failed / Stopped / Archived task MUST NEVER
            // acquire a new lease or re-enter the model turn loop without an explicit reopen.
            if s.archived
                || s.stage == Some(ha_types::TaskStage::Closed)
                || s.status.is_terminal()
            {
                st.pending_requeue.remove(task_id);
                st.queue.retain(|id| id != task_id);
                st.active.remove(task_id);
                st.abort_txs.remove(task_id);
                return;
            }
            let now_ms = chrono::Utc::now().timestamp_millis();
            let tripped = if self.config.provider_mode != "fake" {
                let hist = st.recent_turn_starts.entry(task_id.to_string()).or_default();
                check_anti_spin_breaker(
                    hist,
                    now_ms,
                    ANTI_SPIN_WINDOW_MS,
                    ANTI_SPIN_MAX_STARTS,
                    self.has_unconsumed_midturn_input(task_id),
                )
            } else {
                None
            };
            if tripped.is_some() {
                st.pending_requeue.remove(task_id);
                st.queue.retain(|id| id != task_id);
                st.recent_turn_starts.remove(task_id);
                st.active.remove(task_id);
                st.abort_txs.remove(task_id);
            }
            (s, tripped)
        };

        // Single authoritative FSM execution gate (`TaskOp::StartExecution`):
        // a Waiting/Blocked/Closed/Archived/Paused task can NEVER acquire a lease or overwrite state.
        let is_paused = {
            let st = self.read_state();
            Self::is_task_inference_paused_in_state(&st, &snap)
        };
        if ha_operators::fsm::evaluate_task_transition(
            &snap,
            ha_operators::fsm::TaskOp::StartExecution,
            &ha_operators::fsm::TaskOpContext {
                is_paused,
                ..Default::default()
            },
        )
        .is_err()
        {
            let mut st = self.write_state();
            st.active.remove(task_id);
            st.abort_txs.remove(task_id);
            return;
        }

        let holder = match ha_operators::fsm::resolve_and_validate_execution_lease(&snap) {
            Ok(auth) => auth.holder.to_string(),
            Err(reason) => {
                let mut em = BTreeMap::new();
                em.insert("code".into(), Value::String("runtime.lease_write_authority_denied".into()));
                em.insert("message".into(), Value::String(reason.clone()));
                let _ = self
                    .store
                    .append(&self.store.journal_path(task_id), "task.error", em);
                let mut fm = BTreeMap::new();
                fm.insert("code".into(), Value::String("runtime.lease_write_authority_denied".into()));
                fm.insert("message".into(), Value::String(reason.clone()));
                fm.insert("reason".into(), Value::String(reason));
                let _ = self
                    .store
                    .append(&self.store.journal_path(task_id), "task.failed", fm);
                if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                    self.write_state().tasks.insert(task_id.to_string(), rebuilt);
                }
                self.broadcast_update(
                    "task.updated",
                    json!({ "taskId": task_id, "status": "failed", "reason": "runtime.lease_write_authority_denied" }),
                );
                self.finalize_turn(task_id, None);
                return;
            }
        };

        if let Some(restart_count) = spin_tripped {
            let reason = format!(
                "[框架防空转熔断] 任务 {} 在 {} 秒内连续重启 {} 次，疑似陷入调度/唤醒死循环。框架已自动终止该任务（Failed）以避免空烧 Token，请由 CEO/项目负责人排查触发源后按需重开。",
                task_id,
                ANTI_SPIN_WINDOW_MS / 1000,
                restart_count
            );
            let mut em = BTreeMap::new();
            em.insert("code".into(), Value::String("runtime.anti_spin_breaker".into()));
            em.insert("message".into(), Value::String(reason.clone()));
            em.insert("restartCount".into(), Value::from(restart_count as u64));
            let _ = self
                .store
                .append(&self.store.journal_path(task_id), "task.error", em);
            let mut fm = BTreeMap::new();
            fm.insert("code".into(), Value::String("runtime.anti_spin_breaker".into()));
            fm.insert("message".into(), Value::String(reason.clone()));
            fm.insert("reason".into(), Value::String(reason.clone()));
            let _ = self
                .store
                .append(&self.store.journal_path(task_id), "task.failed", fm);
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                self.write_state().tasks.insert(task_id.to_string(), rebuilt);
            } else {
                self.mark_task_failed_in_memory_fallback(task_id);
            }
            let _ = self.send_agent_comm(
                "framework-monitor",
                DEFAULT_CEO_AGENT_KEY,
                "防空转熔断终止通知",
                &reason,
            );
            self.broadcast_update(
                "task.updated",
                json!({ "taskId": task_id, "status": "failed", "reason": "runtime.anti_spin_breaker" }),
            );
            self.finalize_turn(task_id, None);
            return;
        }
        if let Ok(leased) =
            task_acquire_lease_op(&self.store, task_id, &holder, snap.owner_epoch, false)
        {
            self.write_state().tasks.insert(task_id.to_string(), leased);
        }
        let _ = self
            .store
            .append(&self.store.journal_path(task_id), "task.started", {
                let mut m = BTreeMap::new();
                m.insert("holder".into(), Value::String(holder.clone()));
                m
            });
        if let Some(r) = self.store.rebuild_task_snapshot(task_id) {
            self.write_state().tasks.insert(task_id.to_string(), r);
        }
        self.broadcast_update("task.started", json!({ "taskId": task_id }));

        let _ = self.store.ensure_hierarchical_checkpoint_index(
            task_id,
            0,
            self.config.context_window_tokens,
        );

        let ws_root = snap
            .workspace_cwd
            .as_ref()
            .map(PathBuf::from)
            .unwrap_or_else(|| self.config.agent_cwd.clone());

        let live_turn_out = if self.config.provider_mode == "fake" {
            if let Err(err) = self.run_fake_turn(task_id, &snap, &holder) {
                let failure = BTreeMap::from([("message".into(), json!(err.to_string()))]);
                if let Err(write_err) = self.store.append(&self.store.journal_path(task_id), "task.failed", failure) {
                    eprintln!("fake turn {task_id} failed: {err}; failure journal: {write_err}");
                }
            }
            None
        } else {
            self.run_live_turn(task_id, &snap, &holder, &ws_root, &mut abort_rx)
                .await
        };
        // Single unified exit funnel: ALWAYS rebuilds snapshot, persists/clears LiveTurnContext,
        // removes `active`/`abort_txs`, and broadcasts `task.updated`.
        self.finalize_turn(task_id, live_turn_out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[test]
    fn anti_spin_breaker_allows_spaced_turns_and_trips_on_rapid_restart_loop() {
        let mut hist = VecDeque::new();
        // 5 rapid restarts within 50s: still below threshold (6).
        for i in 0..5 {
            assert_eq!(
                check_anti_spin_breaker(&mut hist, 1_000_000 + i * 10_000, ANTI_SPIN_WINDOW_MS, ANTI_SPIN_MAX_STARTS, false),
                None
            );
        }
        // 6th rapid restart within 120s trips the breaker.
        assert_eq!(
            check_anti_spin_breaker(&mut hist, 1_000_000 + 50_000, ANTI_SPIN_WINDOW_MS, ANTI_SPIN_MAX_STARTS, false),
            Some(6)
        );
        // After window expires (>120s later), old timestamps are evicted and normal turn passes.
        assert_eq!(
            check_anti_spin_breaker(&mut hist, 1_000_000 + 200_000, ANTI_SPIN_WINDOW_MS, ANTI_SPIN_MAX_STARTS, false),
            None
        );
    }

    #[test]
    fn anti_spin_breaker_resets_restart_streak_when_new_input_arrives() {
        let mut hist = VecDeque::from([1_000_000, 1_010_000, 1_020_000, 1_030_000, 1_040_000]);
        assert_eq!(
            check_anti_spin_breaker(
                &mut hist,
                1_050_000,
                ANTI_SPIN_WINDOW_MS,
                ANTI_SPIN_MAX_STARTS,
                true,
            ),
            None,
            "a new task input must not be failed because earlier turns started quickly"
        );
        assert_eq!(hist, VecDeque::from([1_050_000]));
        assert_eq!(
            check_anti_spin_breaker(
                &mut hist,
                1_060_000,
                ANTI_SPIN_WINDOW_MS,
                ANTI_SPIN_MAX_STARTS,
                false,
            ),
            None,
            "the accepted new input becomes the baseline for the existing final stop"
        );
    }

    #[tokio::test]
    async fn new_task_input_reaches_runtime_start_without_frequency_failure() {
        use crate::{CreateTrustLevel, KernelRuntime};
        use ha_config::{resolve_kernel_config, ConfigOverrides};
        use ha_operators::task_ops::TaskCreateInput;

        struct TestDataDir(PathBuf);
        impl Drop for TestDataDir {
            fn drop(&mut self) {
                std::fs::remove_dir_all(&self.0).unwrap();
            }
        }

        let data_dir = TestDataDir(std::env::temp_dir().join(format!(
            "ha-anti-spin-input-{}",
            uuid::Uuid::new_v4().simple()
        )));
        let dir = data_dir.0.clone();
        let rt = KernelRuntime::new(
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("anthropic".into()),
                ..Default::default()
            })),
            false,
        );
        let task = rt
            .create_task(
                TaskCreateInput {
                    title: "new input survives restart history".into(),
                    directive: "continue the task".into(),
                    project_id: Some("p-spin".into()),
                    agent_key: Some("p-spin:implicit".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        let task_id = task.snapshot.task_id;
        rt.enqueue_without_drain(&task_id).unwrap();
        let journal = rt.store.journal_path(&task_id);
        rt.store
            .append(&journal, "task.started", BTreeMap::new())
            .unwrap();
        rt.store
            .append(
                &journal,
                "task.input",
                BTreeMap::from([("rawUserText".into(), Value::String("new instruction".into()))]),
            )
            .unwrap();
        {
            let mut state = rt.write_state();
            let now_ms = chrono::Utc::now().timestamp_millis();
            state.recent_turn_starts.insert(
                task_id.clone(),
                VecDeque::from([
                    now_ms - 50_000,
                    now_ms - 40_000,
                    now_ms - 30_000,
                    now_ms - 20_000,
                    now_ms - 10_000,
                ]),
            );
            state
                .inference_pause
                .paused_agents
                .insert("p-spin:implicit".into(), vec![task_id.clone()]);
        }

        let (_tx, abort_rx) = watch::channel(false);
        rt.run_task_with_abort(&task_id, abort_rx).await;

        let entries = rt.store.replay(&journal);
        assert!(
            !entries.iter().any(|entry| {
                entry.kind == "task.failed"
                    && entry.data.get("code").and_then(Value::as_str)
                        == Some("runtime.anti_spin_breaker")
            }),
            "a real new input must pass the restart breaker before the paused admission gate"
        );
        assert_eq!(
            rt.read_state()
                .recent_turn_starts
                .get(&task_id)
                .map(VecDeque::len),
            Some(1),
            "the runtime entry must reset old restart history after consuming a new fact"
        );
        assert_eq!(
            rt.get_task(&task_id).unwrap().snapshot.status,
            ha_types::TaskStatus::Queued,
            "the existing pause gate must remain authoritative after the breaker"
        );
    }
}
