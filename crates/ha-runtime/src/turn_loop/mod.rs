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
                check_anti_spin_breaker(hist, now_ms, ANTI_SPIN_WINDOW_MS, ANTI_SPIN_MAX_STARTS)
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
                let mut st = self.write_state();
                if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                    st.tasks.insert(task_id.to_string(), rebuilt);
                } else if let Some(cur) = st.tasks.get_mut(task_id) {
                    cur.status = ha_types::TaskStatus::Failed;
                    cur.updated_at = chrono::Utc::now().to_rfc3339();
                }
                st.active.remove(task_id);
                st.abort_txs.remove(task_id);
                drop(st);
                self.broadcast_update(
                    "task.updated",
                    json!({ "taskId": task_id, "status": "failed", "reason": "runtime.lease_write_authority_denied" }),
                );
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
            } else if let Some(cur) = self.write_state().tasks.get_mut(task_id) {
                cur.status = ha_types::TaskStatus::Failed;
                cur.updated_at = chrono::Utc::now().to_rfc3339();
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
            self.run_fake_turn(task_id, &snap, &holder);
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
                check_anti_spin_breaker(&mut hist, 1_000_000 + i * 10_000, ANTI_SPIN_WINDOW_MS, ANTI_SPIN_MAX_STARTS),
                None
            );
        }
        // 6th rapid restart within 120s trips the breaker.
        assert_eq!(
            check_anti_spin_breaker(&mut hist, 1_000_000 + 50_000, ANTI_SPIN_WINDOW_MS, ANTI_SPIN_MAX_STARTS),
            Some(6)
        );
        // After window expires (>120s later), old timestamps are evicted and normal turn passes.
        assert_eq!(
            check_anti_spin_breaker(&mut hist, 1_000_000 + 200_000, ANTI_SPIN_WINDOW_MS, ANTI_SPIN_MAX_STARTS),
            None
        );
    }
}
