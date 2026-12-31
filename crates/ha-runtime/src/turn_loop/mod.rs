// @evolution:slow-bedrock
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
pub(crate) mod terminal_compaction;
pub(crate) mod tool_exec;
pub(super) mod tool_fold;

pub use context::AgentDebugContextProjection;
pub(crate) use context::task_input_spec;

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
        let mut st = self.write_scheduler();
        self.report_admission_error_locked(&mut st, id, failure, err);
    }

    pub(crate) fn report_admission_error_locked(
        &self,
        st: &mut crate::TaskSchedulerState,
        id: &str,
        failure: StartFailure,
        err: &KernelError,
    ) {
        let (code, terminal) = failure.policy();
        let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
        let turn_loop_tunables = self.bedrock_tunables().turn_loop;
        let outcome = self
            .error_storm_tracker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .record_error_with_tunables(
                ha_operators::fsm::ErrorStormDomain::TaskAdmission,
                id,
                now_ms,
                turn_loop_tunables.error_storm_max_keys,
                turn_loop_tunables.error_storm_breaker_streak,
                turn_loop_tunables.error_storm_heartbeat_ms,
            );
        if !terminal {
            let prev_count = st.task_error_backoff.get(id).map(|(c, _)| *c).unwrap_or(0);
            let (next_count, delay) = ha_operators::retry_op::compute_task_error_backoff(prev_count);
            st.task_error_backoff
                .insert(id.to_string(), (next_count, std::time::Instant::now() + delay));
        }
        if outcome.log_disposition == ha_operators::fsm::ErrorStormLogDisposition::Emit {
            if outcome.suppressed_since_last_emit > 0 {
                eprintln!(
                    "task {id}: {code} (streak={}, suppressed={}): {err}",
                    outcome.streak, outcome.suppressed_since_last_emit
                );
            } else {
                eprintln!("task {id}: {code} (streak={}): {err}", outcome.streak);
            }
            self.broadcast_update(
                "task.state_anomaly",
                json!({
                    "taskId": id,
                    "reason": code,
                    "message": err.to_string(),
                    "streak": outcome.streak,
                    "suppressed": outcome.suppressed_since_last_emit,
                }),
            );
        }
        if !terminal
            && outcome.admission_disposition
                == ha_operators::fsm::ErrorStormAdmissionDisposition::TripCircuitBreaker
        {
            // Soft storm relief: pause queue retries to stop CPU spin, without permanently
            // writing `task.failed` over the task's durable state.
            st.queue.retain(|q| q != id);
            st.pending_requeue.remove(id);
            self.broadcast_update(
                "task.state_anomaly",
                json!({
                    "taskId": id,
                    "reason": "admission_paused_backoff",
                    "message": format!(
                        "连续准入失败 {} 次，已暂停自动重试（未判任务失败）：{err}",
                        outcome.streak
                    ),
                    "streak": outcome.streak,
                }),
            );
        }
    }

    fn admit_turn(
        self: &Arc<Self>,
        id: &str,
        epoch: u64,
        abort: &watch::Receiver<bool>,
    ) -> Result<Option<(TaskSnapshot, String)>, (StartFailure, KernelError)> {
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

        // Step 2: Unlocked task journal I/O, rebuild snapshot, and start op
        let journal_result = self.store.with_task_journal(id, |journal| {
            let current = journal.rebuild_task_snapshot(id)
                .ok_or_else(|| (StartFailure::Admission, KernelError::UnknownTask(id.into())))?;
            if current.owner_epoch != epoch {
                let same_owner = current.current_owner == cached_owner;
                match ha_operators::fsm::evaluate_admit_epoch_mismatch(
                    same_owner,
                    current.status,
                    current.stage,
                ) {
                    ha_operators::fsm::AdmitEpochMismatchDisposition::ProceedWithCurrentEpoch => {}
                    ha_operators::fsm::AdmitEpochMismatchDisposition::AbsorbStaleWakeup => {
                        return Ok(None);
                    }
                    ha_operators::fsm::AdmitEpochMismatchDisposition::RejectCasConflict => {
                        return Err((
                            StartFailure::Conflict,
                            KernelError::CasConflict {
                                task_id: id.into(),
                                expected: epoch,
                                actual: current.owner_epoch,
                            },
                        ));
                    }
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
        let freezing = self.is_restarting_freeze();
        if freezing {
            // Planned OTA freeze must keep the task Running in WAL so the next boot's
            // planned-restart recovery resumes it; writing task.stopped here would turn it
            // into a terminal Stopped record and break seamless restart recovery.
            if let Ok(Some((_, started))) = journal_result {
                st.tasks.insert(id.into(), Arc::new(started));
            }
            drop(st);
            self.finalize_turn(id, None);
            return Ok(None);
        }
        if *abort.borrow() || !st.abort_txs.contains_key(id) {
            if let Ok(Some((_, started))) = journal_result {
                st.tasks.insert(id.into(), Arc::new(started.clone()));
                drop(st);
                let (reason, msg) = (
                    "aborted_after_start",
                    "Task aborted immediately after start before entering turn loop",
                );
                match self.store.cas_task_transition(id, started.owner_epoch, "task.stopped", |_, _| {
                    BTreeMap::from([
                        ("reason".into(), json!(reason)),
                        ("message".into(), json!(msg)),
                    ])
                }) {
                    Ok((_, stopped)) => {
                        self.write_scheduler().tasks.insert(id.into(), Arc::new(stopped));
                        self.broadcast_update("task.stopped", json!({ "taskId": id, "reason": reason }));
                    }
                    Err(err) => {
                        eprintln!("task {id}: failed to stop task after post-start abort ({reason}): {err}");
                        self.broadcast_update("task.state_anomaly", json!({
                            "taskId": id,
                            "reason": "post_start_stop_failed",
                            "message": err.to_string(),
                        }));
                    }
                }
                self.finalize_turn(id, None);
            }
            return Ok(None);
        }

        match journal_result {
            Ok(Some((holder, started))) => {
                st.tasks.insert(id.into(), Arc::new(started.clone()));
                drop(st);
                self.error_storm_tracker
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clear(ha_operators::fsm::ErrorStormDomain::TaskAdmission, id);
                self.broadcast_update("task.started", json!({ "taskId": id }));
                Ok(Some((started, holder)))
            }
            Ok(None) => {
                drop(st);
                if let Some(latest) = self.store.rebuild_task_snapshot(id) {
                    self.write_scheduler()
                        .tasks
                        .insert(id.into(), Arc::new(latest));
                }
                Ok(None)
            }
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
                    self.dispatch_table_driven_outcome_notification(&failed_snap);
                } else if let Some(latest) = self.store.rebuild_task_snapshot(id) {
                    st.tasks.insert(id.into(), Arc::new(latest));
                }
                Err((failure, err))
            }
        }
    }

    pub(crate) fn isolate_task_panic_failure(&self, task_id: &str, panic_msg: &str) {
        let message = format!(
            "任务执行触发内部异常并已被单任务隔离（未影响其他并发任务）：{panic_msg}"
        );
        eprintln!("[ha-runtime][panic-guard] task {task_id} panicked during turn: {panic_msg}");
        let should_append_failed = self
            .store
            .rebuild_task_snapshot(task_id)
            .is_some_and(|s| {
                s.stage != Some(ha_types::TaskStage::Closed) && !s.status.is_terminal()
            });
        if should_append_failed {
            let failure = BTreeMap::from([
                ("code".into(), json!("runtime.task_panicked")),
                ("message".into(), json!(message)),
                ("reason".into(), json!("runtime.task_panicked")),
                ("retryable".into(), json!(false)),
            ]);
            if let Err(write_err) =
                self.store
                    .append(&self.store.journal_path(task_id), "task.failed", failure)
            {
                eprintln!(
                    "[ha-runtime][panic-guard] failed to persist task.failed for panicked task {task_id}: {write_err}"
                );
            }
        }
        self.broadcast_update(
            "task.state_anomaly",
            json!({
                "taskId": task_id,
                "reason": "runtime.task_panicked",
                "message": message,
            }),
        );
    }

    pub(crate) async fn run_task_with_abort(
        self: &Arc<Self>,
        task_id: &str,
        epoch: u64,
        abort_rx: watch::Receiver<bool>,
    ) {
        let guarded = std::panic::AssertUnwindSafe(
            self.run_task_with_abort_inner(task_id, epoch, abort_rx),
        );
        let outcome = futures_util::FutureExt::catch_unwind(guarded).await;
        if let Err(payload) = outcome {
            let panic_msg = crate::runtime_fault::format_panic_payload(payload.as_ref());
            eprintln!(
                "[ha-runtime][turn_loop] uncaught task panic task={task_id} panic={panic_msg}"
            );
            self.record_task_runtime_fault(
                task_id,
                "turn_loop",
                "run_task_with_abort",
                &panic_msg,
                None,
            );
            if self.store.has_task_quarantine(task_id).is_none() {
                let needs_failure = self
                    .store
                    .rebuild_task_snapshot(task_id)
                    .map_or(true, |snap| {
                        !(snap.status.is_terminal() && snap.stage == Some(ha_types::TaskStage::Closed))
                    });
                if needs_failure {
                    let mut failure = BTreeMap::new();
                    failure.insert("code".into(), json!("runtime_panic"));
                    failure.insert("message".into(), json!(panic_msg));
                    failure.insert("retryable".into(), json!(false));
                    failure.insert("recoveryClass".into(), json!("terminal_logic"));
                    if let Err(err) = self.store.append(
                        &self.store.journal_path(task_id),
                        "task.failed",
                        failure,
                    ) {
                        eprintln!(
                            "[ha-runtime][turn_loop] failed to persist runtime_panic task.failed for {task_id}: {err}"
                        );
                    }
                }
            }
            self.broadcast_update(
                "task.state_anomaly",
                json!({
                    "taskId": task_id,
                    "reason": "runtime_panic",
                    "message": panic_msg,
                }),
            );
            self.finalize_turn(task_id, None);
        }
    }

    async fn run_task_with_abort_inner(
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
                return;
            }
        };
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
                if let Err(write_err) = self.store.append(
                    &self.store.journal_path(task_id),
                    "task.failed",
                    failure,
                ) {
                    eprintln!(
                        "fake turn {task_id} failed: {err}; failure journal: {write_err}"
                    );
                }
            }
            None
        } else {
            self.run_live_turn(
                task_id,
                &snap,
                &holder,
                &ws_root,
                &mut abort_rx,
            )
            .await
        };

        // Single unified exit funnel: ALWAYS rebuilds snapshot, persists/clears LiveTurnContext,
        // removes `active`/`abort_txs`, and broadcasts `task.updated`.
        self.finalize_turn(task_id, live_turn_out);
    }
}

#[cfg(test)]
mod storm_tests {
    use super::*;
    use ha_operators::task_ops::TaskCreateInput;

    #[tokio::test]
    async fn carried_save_survives_aborted_admission_and_failed_barrier_until_matching_publish() {
        let tmp = tempfile::tempdir_in(ha_types::test_tmp_root()).unwrap();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(tmp.path().to_path_buf()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace_with_machine("WS", tmp.path().to_str().unwrap(), None, None);
        let proj = rt.create_project(&ws.id, "Carry").unwrap();
        let owner = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Explicit);
        let snap = rt
            .create_task(
                TaskCreateInput {
                    title: "Carry test".into(),
                    directive: "Preserve pending save on failed reopen".into(),
                    project_id: Some(proj.id),
                    creator_id: Some("user".into()),
                    initial_owner: Some(owner.clone()),
                    agent_key: Some(owner),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        // Simulate a turn whose WAL snapshot is no longer available on refresh.
        let mut snap = TaskSnapshot::clone(&snap);
        snap.task_id = "task-aborted".into();
        let tid = snap.task_id.as_str();
        let stage = || {
            let request = Arc::new(crate::PendingAtomicCheckpointSave::default());
            rt.write_scheduler()
                .pending_atomic_checkpoint_saves
                .insert(tid.into(), request.clone());
            request
        };
        let first = stage();
        let (_tx, rx) = watch::channel(true);
        rt.run_task_with_abort_inner(tid, 0, rx).await;
        assert!(rt.has_pending_atomic_checkpoint_save(tid));
        rt.write_scheduler()
            .pending_compaction_notifies
            .insert(tid.into(), Arc::new(tokio::sync::Notify::new()));
        let (_tx, mut rx) = watch::channel(true);
        let error = rt
            .ensure_pre_reopen_compaction_barrier(tid, &snap, &mut rx)
            .await
            .unwrap_err();
        assert_eq!(error.code, "compaction.aborted");
        assert!(rt.has_pending_atomic_checkpoint_save(tid));
        rt.write_scheduler().pending_compaction_notifies.remove(tid);
        let (_tx, mut rx) = watch::channel(false);
        let error = rt
            .ensure_pre_reopen_compaction_barrier(tid, &snap, &mut rx)
            .await
            .unwrap_err();
        assert_eq!(error.code, "compaction.snapshot");
        assert!(Arc::ptr_eq(
            &first,
            &rt.peek_pending_atomic_checkpoint_save(tid).unwrap()
        ));
        let replacement = stage();
        rt.ack_pending_atomic_checkpoint_save(tid, &first);
        assert!(rt.has_pending_atomic_checkpoint_save(tid));
        rt.ack_pending_atomic_checkpoint_save(tid, &replacement);
        assert!(!rt.has_pending_atomic_checkpoint_save(tid));
    }

    #[tokio::test]
    async fn admission_error_storm_throttles_applies_backoff_and_trips_circuit_breaker() {
        let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            std::path::PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir()
        };
        let tmp = tempfile::Builder::new()
            .prefix("ha-storm-breaker-")
            .tempdir_in(temp_root)
            .expect("create storm test tempdir");
        let dir = tmp.path().to_path_buf();
        let ws_dir = dir.join("ws");
        std::fs::create_dir(&ws_dir).expect("create ws dir");
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
        let proj = rt.create_project(&ws.id, "Proj").unwrap();
        let explicit_key = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Explicit);

        let task = rt
            .create_task(
                TaskCreateInput {
                    title: "Storm Test Task".into(),
                    directive: "Test backoff and breaker".into(),
                    project_id: Some(proj.id.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(explicit_key.clone()),
                    agent_key: Some(explicit_key.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let tid = task.snapshot.task_id.clone();

        let mut events = rt.subscribe_events();
        let mut anomaly_count = 0usize;
        let mut paused_backoff_count = 0usize;
        for _ in 0..8 {
            rt.report_admission_error(
                &tid,
                StartFailure::Conflict,
                &KernelError::CasConflict {
                    task_id: tid.clone(),
                    expected: 1,
                    actual: 2,
                },
            );
        }
        while let Ok(frame) = events.try_recv() {
            if frame.kind == "task.state_anomaly" {
                let is_paused = std::str::from_utf8(&frame.json_bytes)
                    .unwrap_or("")
                    .contains("\"admission_paused_backoff\"");
                if is_paused {
                    paused_backoff_count += 1;
                } else {
                    anomaly_count += 1;
                }
            }
        }
        assert_eq!(
            anomaly_count, 2,
            "8 rapid errors must throttle task.state_anomaly broadcasts to streak 1 and 3"
        );
        assert_eq!(
            paused_backoff_count, 1,
            "8 consecutive admission failures must emit one admission_paused_backoff notice"
        );
        assert!(
            rt.remaining_task_error_backoff(&tid).is_some(),
            "non-terminal admission errors must record task error backoff"
        );
        let rebuilt = rt.store.rebuild_task_snapshot(&tid).unwrap();
        assert_ne!(
            rebuilt.status,
            ha_types::TaskStatus::Failed,
            "soft storm relief must pause retries without permanently failing task"
        );

    }

    #[tokio::test]
    async fn drain_queue_defers_task_under_active_backoff() {
        let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            std::path::PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir()
        };
        let tmp = tempfile::Builder::new()
            .prefix("ha-backoff-defer-")
            .tempdir_in(temp_root)
            .expect("create storm test tempdir");
        let dir = tmp.path().to_path_buf();
        let ws_dir = dir.join("ws");
        std::fs::create_dir(&ws_dir).expect("create ws dir");
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
        let proj = rt.create_project(&ws.id, "Proj").unwrap();
        let explicit_key = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Explicit);

        let task = rt
            .create_task(
                TaskCreateInput {
                    title: "Backoff Defer Task".into(),
                    directive: "Wait for backoff".into(),
                    project_id: Some(proj.id.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(explicit_key.clone()),
                    agent_key: Some(explicit_key.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let tid = task.snapshot.task_id.clone();

        drop(rt.record_task_error_backoff(&tid));
        rt.write_scheduler().queue.push_back(tid.clone());
        rt.drain_queue();

        let st = rt.read_scheduler();
        assert!(
            st.queue.contains(&tid),
            "task under active backoff must stay queued"
        );
        assert!(
            !st.active.contains(&tid),
            "task under active backoff must not be picked into active"
        );
        assert!(
            st.backoff_wake_scheduled.contains(&tid),
            "drain_queue must schedule one coalesced backoff wake"
        );
        drop(st);
    }

    #[tokio::test]
    async fn per_task_panic_isolation_marks_only_panicked_task_failed_and_clears_active() {
        use futures_util::FutureExt;

        let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            std::path::PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir()
        };
        let tmp = tempfile::Builder::new()
            .prefix("ha-panic-isolation-")
            .tempdir_in(temp_root)
            .expect("create panic isolation tempdir");
        let dir = tmp.path().to_path_buf();
        let ws_dir = dir.join("ws");
        std::fs::create_dir(&ws_dir).expect("create ws dir");
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
        let proj = rt.create_project(&ws.id, "Proj").unwrap();
        let explicit_key = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Explicit);

        let panicked_task = rt
            .create_task(
                TaskCreateInput {
                    title: "Panicking Task".into(),
                    directive: "Trigger isolated panic".into(),
                    project_id: Some(proj.id.clone()),
                    session_id: Some("sess-panic".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(explicit_key.clone()),
                    agent_key: Some(explicit_key.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let sibling_task = rt
            .create_task(
                TaskCreateInput {
                    title: "Healthy Sibling".into(),
                    directive: "Remain healthy".into(),
                    project_id: Some(proj.id.clone()),
                    session_id: Some("sess-healthy".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(explicit_key.clone()),
                    agent_key: Some(explicit_key.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let panic_tid = panicked_task.snapshot.task_id.clone();
        let sibling_tid = sibling_task.snapshot.task_id.clone();

        rt.store
            .append(&rt.store.journal_path(&panic_tid), "task.started", BTreeMap::new())
            .unwrap();
        rt.write_scheduler().active.insert(panic_tid.clone());

        let caught = std::panic::AssertUnwindSafe(async {
            panic!("synthetic UTF-8 slice bug");
        })
        .catch_unwind()
        .await;
        let Err(payload) = caught else {
            panic!("expected catch_unwind Err");
        };
        let msg = crate::runtime_fault::format_panic_payload(payload.as_ref());
        assert_eq!(msg, "synthetic UTF-8 slice bug");
        rt.isolate_task_panic_failure(&panic_tid, &msg);
        rt.finalize_turn(&panic_tid, None);

        assert!(
            !rt.read_scheduler().active.contains(&panic_tid),
            "panicked task must be removed from scheduler.active"
        );
        let failed_snap = rt.get_task(&panic_tid).unwrap().snapshot;
        assert_eq!(failed_snap.status, ha_types::TaskStatus::Failed);
        assert_eq!(
            failed_snap.error.as_ref().map(|e| e.code.as_str()),
            Some("runtime.task_panicked")
        );

        // Sibling task stays completely unaffected and can run cleanly.
        let sibling_snap = rt.get_task(&sibling_tid).unwrap().snapshot;
        assert_eq!(sibling_snap.status, ha_types::TaskStatus::Created);
    }
}

pub use stream::{SingleTurnCancellableInput, SingleTurnOptionsInput};
