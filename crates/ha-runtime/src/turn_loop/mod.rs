//! Owns execution of an admitted task from lease acquisition through turn finalization.
//! `run_task` composes `context`, `stream`, `tool_exec`, and `finalize`.
//! Coordinates model and tool effects through operators and journal storage;
//! queue admission remains in `task_lifecycle` and protocol codecs in `ha-operators`.
use crate::KernelRuntime;
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::invoke_model_codec;
use ha_operators::retry_op::{run_with_retry_budget, RetryBudget, RetryError};
use ha_operators::fsm::task_fsm_op::StartFailure;
use ha_operators::fsm::{evaluate_task_transition, resolve_execution_holder_authority, TaskOp, TaskOpContext};
use ha_operators::task_ops::{task_start_op, task_close_op};
use ha_operators::tool_ops::{
    parse_shell_tool_call, ToolContext,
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

pub(crate) mod context;
mod finalize;
mod stream;
pub(crate) mod tool_exec;

pub use context::AgentDebugContextProjection;
pub(crate) use context::task_input_spec;
pub use ha_operators::fsm::{
    check_anti_spin_breaker, ANTI_SPIN_MAX_STARTS, ANTI_SPIN_WINDOW_MS,
};

impl KernelRuntime {
    pub(crate) async fn run_task(self: &Arc<Self>, task_id: &str) {
        match self.reserve_direct_turn(task_id) {
            Ok((guard, epoch, rx)) => {
                self.run_task_with_abort(task_id, epoch, rx).await;
                drop(guard);
                self.drain_queue();
            }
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
        self: &Arc<Self>,
        id: &str,
        epoch: u64,
        abort: &watch::Receiver<bool>,
    ) -> Result<Option<(TaskSnapshot, String)>, (StartFailure, KernelError)> {
        let has_new_input = self.has_unconsumed_midturn_input(id);
        let live = self.config.provider_mode != "fake";

        // Step 1: Short write-lock pre-check and active reservation/validation
        let (cached_approved_paths, cached_owner) = {
            let st = self.write_scheduler();
            if *abort.borrow() || !st.abort_txs.contains_key(id) || self.is_restarting_freeze() {
                return Ok(None);
            }
            let cached = st.tasks.get(id)
                .ok_or_else(|| (StartFailure::Admission, KernelError::UnknownTask(id.into())))?;
            (cached.approved_extra_paths.clone(), cached.current_owner.clone())
        };

        let mut history = {
            let st = self.read_scheduler();
            st.recent_turn_starts.get(id).cloned().unwrap_or_default()
        };

        // Step 2: Unlocked task journal I/O, rebuild snapshot, anti-spin check, and start op
        let journal_result = self.store.with_task_journal(id, |journal| {
            let current = journal.rebuild_task_snapshot(id)
                .ok_or_else(|| (StartFailure::Admission, KernelError::UnknownTask(id.into())))?;
            if current.owner_epoch != epoch {
                let same_owner = current.current_owner == cached_owner;
                if same_owner && current.status == ha_types::TaskStatus::Running {
                    return Ok(None);
                }
                if !(same_owner && current.status == ha_types::TaskStatus::Queued) {
                    return Err((StartFailure::Conflict, KernelError::CasConflict {
                        task_id: id.into(), expected: epoch, actual: current.owner_epoch,
                    }));
                }
            }
            if live {
                if let Some(count) = check_anti_spin_breaker(
                    &mut history, chrono::Utc::now().timestamp_millis(),
                    ANTI_SPIN_WINDOW_MS, ANTI_SPIN_MAX_STARTS, has_new_input,
                ) {
                    return Err((StartFailure::Spin, KernelError::Invalid(format!(
                        "任务 {id} 在 {} 秒内连续启动 {count} 次，已触发防空转熔断。",
                        ANTI_SPIN_WINDOW_MS / 1000
                    ))));
                }
            }
            let is_paused_val = {
                let st = self.read_scheduler();
                Self::is_task_inference_paused_in_state(&st, &current)
            };
            let ctx = TaskOpContext {
                is_paused: is_paused_val,
                ..Default::default()
            };
            let plan = evaluate_task_transition(&current, TaskOp::StartExecution, &ctx)
                .map_err(|reason| (StartFailure::Admission, KernelError::Invalid(reason)))?;
            let holder = resolve_execution_holder_authority(&current)
                .map_err(|reason| (StartFailure::Authority, KernelError::Invalid(reason)))?
                .holder.to_owned();
            if *abort.borrow() {
                return Ok(None);
            }
            let mut started = task_start_op(journal, &current, &holder, &plan)?;
            started.approved_extra_paths = cached_approved_paths;
            Ok(Some((holder, started)))
        }).map_err(|err| (StartFailure::Started, err))?;

        // Step 3: Short write-lock state commit and error handling
        let mut st = self.write_scheduler();
        if *abort.borrow() || !st.abort_txs.contains_key(id) || self.is_restarting_freeze() {
            return Ok(None);
        }

        match journal_result {
            Ok(Some((holder, started))) => {
                st.tasks.insert(id.into(), Arc::new(started.clone()));
                if live {
                    st.recent_turn_starts.insert(id.into(), history);
                }
                drop(st);
                self.broadcast_update("task.started", json!({ "taskId": id }));
                Ok(Some((started, holder)))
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
                    // Release state write lock while doing the failure CAS transition on store
                    drop(st);
                    let fail_res = self.store.cas_task_transition(id, epoch, "task.failed", |_, _| data);
                    let mut st = self.write_scheduler();
                    let failed_snap = match fail_res {
                        Ok((_, failed)) => {
                            st.tasks.insert(id.into(), Arc::new(failed.clone()));
                            st.recent_turn_starts.remove(id);
                            failed
                        }
                        Err(write) => {
                            return Err((failure, KernelError::Invalid(format!("{err}; {write}"))));
                        }
                    };
                    drop(st);
                    self.broadcast_update("task.updated", json!({
                        "taskId": id, "status": "failed", "reason": code,
                    }));
                    self.cascade_stop_live_descendants_on_parent_death(
                        id,
                        ha_types::TaskStatus::Failed,
                        false,
                        &err.to_string(),
                    );
                    self.dispatch_table_driven_outcome_notification(&failed_snap);
                } else if let Some(latest) = self.store.rebuild_task_snapshot(id) {
                    st.tasks.insert(id.into(), Arc::new(latest));
                    if live && has_new_input {
                        st.recent_turn_starts.insert(id.into(), history);
                    }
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
        {
            let mut st = self.write_scheduler();
            st.pending_context_resets.remove(task_id);
            st.checkpoint_loads_by_task.remove(task_id);
        }
        let (snap, holder) = match self.admit_turn(task_id, epoch, &abort_rx) {
            Ok(Some(started)) => started,
            Ok(None) => return,
            Err((failure, err)) => {
                self.report_admission_error(task_id, failure, &err);
                if failure == StartFailure::Spin {
                    let spin_target = self
                        .get_task(task_id)
                        .and_then(|t| t.snapshot.project_id)
                        .map(|p| p.trim().to_string())
                        .filter(|p| !p.is_empty() && !ha_types::is_global_project(p))
                        .map(|p| ha_types::default_explicit_agent_for_project(&p))
                        .unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.to_string());
                    if let Err(send) = self.send_agent_comm(
                        "framework-monitor", &spin_target,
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
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                snap.project_id
                    .as_deref()
                    .and_then(|pid| self.find_project_cwd(pid))
                    .map(PathBuf::from)
            })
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

