//! Owns execution of an admitted task from lease acquisition through turn finalization.
//! `run_task` composes `context`, `stream`, `tool_exec`, and `finalize`.
//! Coordinates model and tool effects through operators and journal storage;
//! queue admission remains in `task_lifecycle` and protocol codecs in `ha-operators`.
use crate::KernelRuntime;
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::invoke_model_codec;
use ha_operators::retry_op::{run_with_retry_budget, RetryBudget, RetryError};
use ha_operators::fsm::task_fsm_op::StartFailure;
use ha_operators::fsm::{evaluate_task_transition, resolve_and_validate_execution_lease, TaskOp, TaskOpContext};
use ha_operators::task_ops::{task_start_op, task_close_op};
use ha_operators::tool_ops::{
    parse_shell_tool_call, run_tool_operator, ToolContext,
};
use ha_types::{KernelError, TaskSnapshot};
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
        match self.reserve_direct_turn(task_id) {
            Ok((_guard, epoch, rx)) => self.run_task_with_abort(task_id, epoch, rx).await,
            Err(err) => self.report_admission_error(task_id, StartFailure::Admission, &err),
        }
    }

    pub(crate) fn report_admission_error(&self, id: &str, failure: StartFailure, err: &KernelError) {
        let (code, _) = failure.policy();
        eprintln!("task {id}: {code}: {err}");
        self.broadcast_update("task.state_anomaly", json!({
            "taskId": id, "reason": code, "message": err.to_string(),
        }));
    }

    fn admit_turn(
        &self,
        id: &str,
        epoch: u64,
        abort: &watch::Receiver<bool>,
    ) -> Result<Option<(TaskSnapshot, String)>, (StartFailure, KernelError)> {
        let mut st = self.write_state();
        if *abort.borrow() || !st.abort_txs.contains_key(id) || self.is_restarting_freeze() {
            return Ok(None);
        }
        let cached = st.tasks.get(id)
            .ok_or_else(|| (StartFailure::Admission, KernelError::UnknownTask(id.into())))?;
        let mut history = st.recent_turn_starts.get(id).cloned().unwrap_or_default();
        let live = self.config.provider_mode != "fake";
        let result = self.store.with_task_journal(id, |journal| {
            let mut current = journal.rebuild_task_snapshot(id)
                .ok_or_else(|| (StartFailure::Admission, KernelError::UnknownTask(id.into())))?;
            if current.owner_epoch != epoch {
                return Err((StartFailure::Conflict, KernelError::CasConflict {
                    task_id: id.into(), expected: epoch, actual: current.owner_epoch,
                }));
            }
            let ctx = TaskOpContext {
                is_paused: Self::is_task_inference_paused_in_state(&st, &current),
                ..Default::default()
            };
            let plan = evaluate_task_transition(&current, TaskOp::StartExecution, &ctx)
                .map_err(|reason| (StartFailure::Admission, KernelError::Invalid(reason)))?;
            let holder = resolve_and_validate_execution_lease(&current)
                .map_err(|reason| (StartFailure::Authority, KernelError::Invalid(reason)))?
                .holder.to_owned();
            if live {
                if let Some(count) = check_anti_spin_breaker(
                    &mut history, chrono::Utc::now().timestamp_millis(),
                    ANTI_SPIN_WINDOW_MS, ANTI_SPIN_MAX_STARTS,
                ) {
                    return Err((StartFailure::Spin, KernelError::Invalid(format!(
                        "任务 {id} 在 {} 秒内连续启动 {count} 次，已触发防空转熔断。",
                        ANTI_SPIN_WINDOW_MS / 1000
                    ))));
                }
            }
            if *abort.borrow() {
                return Ok(None);
            }
            // Design additional paths are scoped to the in-memory task. The
            // stream clock consumes the pre-start ordinal, the cache the receipt.
            current.approved_extra_paths.clone_from(&cached.approved_extra_paths);
            let started = task_start_op(journal, &current, &holder, &plan)?;
            Ok(Some((current, holder, started)))
        }).map_err(|err| (StartFailure::Lease, err))?;
        match result {
            Ok(Some((current, holder, started))) => {
                st.tasks.insert(id.into(), started);
                if live {
                    st.recent_turn_starts.insert(id.into(), history);
                }
                self.broadcast_update("task.started", json!({ "taskId": id }));
                Ok(Some((current, holder)))
            }
            Ok(None) => Ok(None),
            Err((failure, err)) => {
                let (code, terminal) = failure.policy();
                if terminal {
                    let data = BTreeMap::from([
                        ("code".into(), json!(code)),
                        ("message".into(), json!(err.to_string())),
                        ("reason".into(), json!(err.to_string())),
                    ]);
                    let (_, failed) = self.store.cas_task_transition(id, epoch, "task.failed", |_, _| data)
                        .map_err(|write| (failure, KernelError::Invalid(format!("{err}; {write}"))))?;
                    st.tasks.insert(id.into(), failed);
                    st.recent_turn_starts.remove(id);
                    self.broadcast_update("task.updated", json!({
                        "taskId": id, "status": "failed", "reason": code,
                    }));
                } else if let Some(latest) = self.store.rebuild_task_snapshot(id) {
                    st.tasks.insert(id.into(), latest);
                }
                Err((failure, err))
            }
        }
    }

    pub(crate) async fn run_task_with_abort(
        self: &Arc<Self>,
        task_id: &str,
        epoch: u64,
        mut abort_rx: watch::Receiver<bool>,
    ) {
        let (snap, holder) = match self.admit_turn(task_id, epoch, &abort_rx) {
            Ok(Some(started)) => started,
            Ok(None) => return,
            Err((failure, err)) => {
                self.report_admission_error(task_id, failure, &err);
                if failure == StartFailure::Spin {
                    if let Err(send) = self.send_agent_comm(
                        "framework-monitor", DEFAULT_CEO_AGENT_KEY,
                        "防空转熔断终止通知", &err.to_string(),
                    ) {
                        self.report_admission_error(task_id, failure, &send);
                    }
                }
                return;
            }
        };

        if let Err(err) = self.store.ensure_hierarchical_checkpoint_index(
            task_id, 0, self.config.context_window_tokens,
        ) {
            eprintln!("task {task_id} checkpoint index: {err}");
        }
        if *abort_rx.borrow() {
            self.finalize_turn(task_id, None);
            return;
        }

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
