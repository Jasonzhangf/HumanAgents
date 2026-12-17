//! Single authoritative owner for `ManagedExecJob` (opt-in async local & remote command execution).
//!
//! Spawns approved shell or remote commands in isolated process groups, streams redacted output
//! to `~/.humanagent/logs/managed-exec/<jobId>.log`, persists metadata in
//! `~/.humanagent/managed-exec-jobs.json`, batches sibling completions over a 30-second coalesce
//! window via `MANAGED_EXEC_DELIVERY_TABLE`, and wakes sleeping tasks via `AUTOMATIC_WAKE`.

use crate::dispatch::{ok_json, KernelToolCtx};
use crate::{KernelRuntime, RuntimeState};
use ha_operators::fsm::{
    evaluate_managed_exec_delivery, evaluate_managed_exec_transition,
    format_managed_exec_batch_notice, managed_exec_status_zh, AgentErrorCode,
    ManagedExecDeliveryAction, ManagedExecDeliveryFacts, DEFAULT_MANAGED_EXEC_COALESCE_WINDOW_MS,
};
use ha_operators::subjects::s5_tool_sandbox::AdmittedToolAction;
use ha_operators::tool_ops::shell_snapshot::{self, ShellSnapshotMode};
use ha_operators::tool_ops::{stop_process_group, ToolContext};
use ha_types::{
    file_changes_prove_delivery, DeliveryPolicyVersion, ManagedExecJobRecord, ManagedExecKind,
    ManagedExecStatus, ManagedExecWakePolicy, SandboxConfig, TaskStage, TaskStatus,
    ToolCall, ToolResult,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{watch, Mutex};

const MAX_RETAINED_TERMINAL_JOBS: usize = 200;
const MAX_MANAGED_LOG_BYTES: usize = 16 * 1024 * 1024;
const MAX_PREVIEW_BYTES: usize = 8 * 1024;

fn append_tail_preview(buf: &mut Vec<u8>, chunk: &[u8], limit: usize) {
    if limit == 0 || chunk.is_empty() {
        return;
    }
    if chunk.len() >= limit {
        buf.clear();
        buf.extend_from_slice(&chunk[chunk.len() - limit..]);
        return;
    }
    let excess = buf.len().saturating_add(chunk.len()).saturating_sub(limit);
    if excess > 0 {
        buf.drain(..excess);
    }
    buf.extend_from_slice(chunk);
}

struct SharedLogSink {
    file: Mutex<tokio::fs::File>,
    written_bytes: Mutex<usize>,
    truncated_noted: Mutex<bool>,
    preview: Mutex<Vec<u8>>,
    secrets: Vec<String>,
}

impl SharedLogSink {
    async fn create(path: &std::path::Path, secrets: Vec<String>) -> Result<Arc<Self>, String> {
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| format!("创建托管命令日志目录失败（{}）：{e}", parent.display()))?;
        }
        let file = tokio::fs::File::create(path)
            .await
            .map_err(|e| format!("创建托管命令日志文件失败（{}）：{e}", path.display()))?;
        Ok(Arc::new(Self {
            file: Mutex::new(file),
            written_bytes: Mutex::new(0),
            truncated_noted: Mutex::new(false),
            preview: Mutex::new(Vec::new()),
            secrets,
        }))
    }

    async fn append_text(&self, text: &str) {
        let secret_refs: Vec<&str> = self.secrets.iter().map(String::as_str).collect();
        let redacted = if secret_refs.is_empty() {
            text.to_string()
        } else {
            ha_operators::vault_op::redact_secrets_from_output(text, &secret_refs)
        };
        let bytes = redacted.as_bytes();
        {
            let mut prev = self.preview.lock().await;
            append_tail_preview(&mut prev, bytes, MAX_PREVIEW_BYTES);
        }
        let mut written = self.written_bytes.lock().await;
        if *written < MAX_MANAGED_LOG_BYTES {
            let allow = (MAX_MANAGED_LOG_BYTES - *written).min(bytes.len());
            let mut f = self.file.lock().await;
            let _ = f.write_all(&bytes[..allow]).await;
            *written += allow;
        } else {
            let mut noted = self.truncated_noted.lock().await;
            if !*noted {
                *noted = true;
                let mut f = self.file.lock().await;
                let _ = f
                    .write_all(b"\n... [managed exec log truncated at 16 MiB]\n")
                    .await;
            }
        }
    }

    async fn finish_preview(&self) -> Option<String> {
        let f = self.file.lock().await;
        let _ = f.sync_data().await;
        drop(f);
        let prev = self.preview.lock().await;
        let text = String::from_utf8_lossy(&prev).trim().to_string();
        (!text.is_empty()).then_some(text)
    }
}

async fn pump_pipe_to_log<R: tokio::io::AsyncRead + Unpin>(
    pipe: Option<R>,
    sink: Arc<SharedLogSink>,
    is_stderr: bool,
) {
    let Some(pipe) = pipe else {
        return;
    };
    let mut reader = BufReader::new(pipe);
    let mut buf = Vec::with_capacity(4096);
    loop {
        buf.clear();
        let n = match reader.read_until(b'\n', &mut buf).await {
            Ok(n) => n,
            Err(_) => {
                let mut chunk = vec![0u8; 4096];
                match reader.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(m) => {
                        buf.extend_from_slice(&chunk[..m]);
                        m
                    }
                }
            }
        };
        if n == 0 {
            break;
        }
        let chunk_str = String::from_utf8_lossy(&buf);
        if is_stderr && !chunk_str.trim().is_empty() {
            sink.append_text(&format!("[stderr] {chunk_str}")).await;
        } else {
            sink.append_text(&chunk_str).await;
        }
    }
}

async fn wait_for_abort_watch(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow() {
            return;
        }
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

impl KernelRuntime {
    pub fn set_managed_exec_coalesce_window_ms(&self, ms: u64) {
        self.managed_exec_coalesce_window_ms
            .store(ms, Ordering::Relaxed);
    }

    pub fn managed_exec_coalesce_window_ms(&self) -> u64 {
        self.managed_exec_coalesce_window_ms.load(Ordering::Relaxed)
    }

    fn managed_exec_jobs_path(&self) -> PathBuf {
        self.config.data_root.join("managed-exec-jobs.json")
    }

    fn managed_exec_log_path(&self, job_id: &str) -> PathBuf {
        self.config
            .logs_root
            .join("managed-exec")
            .join(format!("{job_id}.log"))
    }

    pub(crate) fn save_managed_exec_jobs(&self) {
        let items: Vec<ManagedExecJobRecord> = {
            let st = self.read_state();
            let mut active_or_pending: Vec<ManagedExecJobRecord> = st
                .managed_exec_jobs
                .values()
                .filter(|j| !j.status.is_terminal() || !j.delivered)
                .cloned()
                .collect();
            let mut settled: Vec<ManagedExecJobRecord> = st
                .managed_exec_jobs
                .values()
                .filter(|j| j.status.is_terminal() && j.delivered)
                .cloned()
                .collect();
            settled.sort_by(|a, b| b.started_at.cmp(&a.started_at));
            settled.truncate(MAX_RETAINED_TERMINAL_JOBS);
            active_or_pending.extend(settled);
            active_or_pending.sort_by(|a, b| a.started_at.cmp(&b.started_at));
            active_or_pending
        };
        if let Err(e) = ha_store::write_json_document(&self.managed_exec_jobs_path(), &items) {
            eprintln!("[ha-runtime] save_managed_exec_jobs failed: {e}");
        }
    }

    pub fn has_pending_managed_exec(&self, task_id: &str) -> bool {
        self.read_state()
            .managed_exec_jobs
            .values()
            .any(|j| j.task_id == task_id && (j.status == ManagedExecStatus::Running || !j.delivered))
    }

    pub fn list_managed_exec_jobs(&self, task_id: Option<&str>) -> Vec<ManagedExecJobRecord> {
        let mut jobs: Vec<ManagedExecJobRecord> = self
            .read_state()
            .managed_exec_jobs
            .values()
            .filter(|j| task_id.is_none_or(|tid| j.task_id == tid))
            .cloned()
            .collect();
        jobs.sort_by(|a, b| b.started_at.cmp(&a.started_at));
        jobs
    }

    pub(crate) fn pending_managed_exec_task_counts_in_state(
        st: &RuntimeState,
    ) -> BTreeMap<String, usize> {
        let mut counts = BTreeMap::new();
        for job in st.managed_exec_jobs.values() {
            if job.status == ManagedExecStatus::Running || !job.delivered {
                *counts.entry(job.task_id.clone()).or_insert(0) += 1;
            }
        }
        counts
    }

    pub(crate) fn cancel_managed_exec_for_task_in_state(
        st: &mut RuntimeState,
        task_id: &str,
        reason: &str,
    ) -> (Vec<watch::Sender<bool>>, bool) {
        if let Some(handle) = st.managed_exec_coalesce_timers.remove(task_id) {
            handle.abort();
        }
        let now_str = chrono::Utc::now().to_rfc3339();
        let mut txs = Vec::new();
        let mut changed = false;
        let matching_ids: Vec<String> = st
            .managed_exec_jobs
            .iter()
            .filter(|(_, j)| j.task_id == task_id && (j.status == ManagedExecStatus::Running || !j.delivered))
            .map(|(id, _)| id.clone())
            .collect();
        for jid in matching_ids {
            if let Some(tx) = st.managed_exec_abort_txs.remove(&jid) {
                txs.push(tx);
            }
            if let Some(job) = st.managed_exec_jobs.get_mut(&jid) {
                if job.status == ManagedExecStatus::Running {
                    let _ = evaluate_managed_exec_transition(job.status, ManagedExecStatus::Cancelled);
                    job.status = ManagedExecStatus::Cancelled;
                    job.finished_at = Some(now_str.clone());
                    job.error = Some(reason.to_string());
                }
                job.delivered = true;
                changed = true;
            }
        }
        (txs, changed)
    }

    pub(crate) fn cancel_managed_exec_for_task(&self, task_id: &str, reason: &str) {
        let (txs, changed) = {
            let mut st = self.write_state();
            Self::cancel_managed_exec_for_task_in_state(&mut st, task_id, reason)
        };
        for tx in txs {
            let _ = tx.send(true);
        }
        if changed {
            self.save_managed_exec_jobs();
        }
    }

    fn immediate_managed_ack(call: &ToolCall, rec: &ManagedExecJobRecord, coalesce_ms: u64) -> ToolResult {
        let payload = json!({
            "ok": true,
            "managed": true,
            "jobId": rec.job_id,
            "kind": rec.kind,
            "device": rec.device,
            "status": rec.status,
            "timeoutSecs": rec.timeout_secs,
            "wakePolicy": rec.wake_policy,
            "coalesceWindowSecs": coalesce_ms / 1000,
            "logPath": rec.log_path,
            "hint": "已转入后台托管执行。若本轮无其他独立工作，请立即调用 turn.end(outcome=\"succeeded\") 休眠等待结果批量投递唤醒，切勿用 sleep 或循环调 exec.status 轮询。",
        });
        ToolResult {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            ok: true,
            output: serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string()),
            semantic: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spawn_managed_local_exec(
        self: &Arc<Self>,
        task_id: &str,
        holder: &str,
        call: &ToolCall,
        action: AdmittedToolAction,
        ws_root: &std::path::Path,
        sandbox: &SandboxConfig,
        is_runtime_data_root: bool,
        wake_policy: ManagedExecWakePolicy,
        timeout_secs: u64,
    ) -> ToolResult {
        let raw_cmd = call
            .arguments
            .get("command")
            .or_else(|| call.arguments.get("cmd"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let purpose = call
            .arguments
            .get("purpose")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let job_id = format!("exec-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let log_path = self.managed_exec_log_path(&job_id);
        let log_path_str = log_path.display().to_string();
        let started_at = chrono::Utc::now().to_rfc3339();

        let (before_snap, has_concurrent_local_shell) = match &action {
            AdmittedToolAction::ExecBashShell { .. } => {
                let concurrent = self.read_state().managed_exec_jobs.values().any(|j| {
                    j.task_id == task_id
                        && j.kind == ManagedExecKind::LocalShell
                        && j.status == ManagedExecStatus::Running
                });
                let snap_mode = shell_snapshot::evaluate_shell_snapshot_mode(is_runtime_data_root);
                if !concurrent && snap_mode == ShellSnapshotMode::SnapshotBeforeAfter {
                    let tctx = ToolContext {
                        task_id,
                        agent_key: Some(holder),
                        workspace_root: ws_root,
                        logs_root: Some(&self.config.logs_root),
                        sandbox,
                        is_runtime_data_root,
                    };
                    match shell_snapshot::snapshot_ctx(&tctx) {
                        Ok(s) => (Some(s), false),
                        Err(err) => {
                            return ToolResult {
                                call_id: call.call_id.clone(),
                                name: call.name.clone(),
                                ok: false,
                                output: err,
                                semantic: None,
                            };
                        }
                    }
                } else {
                    (None, concurrent)
                }
            }
            _ => (None, false),
        };

        let rec = ManagedExecJobRecord {
            job_id: job_id.clone(),
            task_id: task_id.to_string(),
            holder_agent: holder.to_string(),
            kind: ManagedExecKind::LocalShell,
            command: raw_cmd,
            device: None,
            cwd: ws_root.display().to_string(),
            purpose,
            timeout_secs,
            wake_policy,
            status: ManagedExecStatus::Running,
            started_at,
            finished_at: None,
            duration_ms: None,
            exit_code: None,
            log_path: log_path_str,
            output_preview: None,
            error: None,
            delivered: false,
            delivery_event_id: None,
            file_changes_recorded: 0,
        };
        let (abort_tx, mut abort_rx) = watch::channel(false);
        {
            let mut st = self.write_state();
            st.managed_exec_jobs.insert(job_id.clone(), rec.clone());
            st.managed_exec_abort_txs.insert(job_id.clone(), abort_tx);
        }
        self.save_managed_exec_jobs();
        self.bump_tasks_version();
        self.broadcast_update(
            "task.updated",
            json!({ "taskId": task_id, "managedExecStarted": rec.job_id }),
        );

        let rt = Arc::clone(self);
        let ws_owned = ws_root.to_path_buf();
        let sb_owned = sandbox.clone();
        let task_id_owned = task_id.to_string();
        let holder_owned = holder.to_string();
        let call_id_owned = call.call_id.clone();
        let job_id_owned = job_id.clone();
        tokio::spawn(async move {
            let t0 = std::time::Instant::now();
            let sink = match SharedLogSink::create(&log_path, Vec::new()).await {
                Ok(s) => s,
                Err(err) => {
                    rt.complete_managed_exec_job(
                        &job_id_owned,
                        ManagedExecStatus::Failed,
                        None,
                        t0.elapsed().as_millis() as u64,
                        None,
                        Some(err),
                        0,
                    );
                    return;
                }
            };
            match action {
                AdmittedToolAction::ExecReadonlyPlan { plan, .. } => {
                    let res = ha_operators::tool_ops::run_readonly_plan(
                        &plan,
                        &plan.repo_root,
                        Some(timeout_secs.saturating_mul(1000)),
                        Some(&mut abort_rx),
                    )
                    .await;
                    let duration_ms = t0.elapsed().as_millis() as u64;
                    match res {
                        Ok(out) => {
                            sink.append_text(&out).await;
                            let preview = sink.finish_preview().await;
                            rt.complete_managed_exec_job(
                                &job_id_owned,
                                ManagedExecStatus::Succeeded,
                                Some(0),
                                duration_ms,
                                preview,
                                None,
                                0,
                            );
                        }
                        Err(err) => {
                            sink.append_text(&err).await;
                            let preview = sink.finish_preview().await;
                            let next_status = if *abort_rx.borrow() {
                                ManagedExecStatus::Cancelled
                            } else if err.contains("timed out") {
                                ManagedExecStatus::TimedOut
                            } else {
                                ManagedExecStatus::Failed
                            };
                            rt.complete_managed_exec_job(
                                &job_id_owned,
                                next_status,
                                None,
                                duration_ms,
                                preview,
                                Some(err),
                                0,
                            );
                        }
                    }
                }
                AdmittedToolAction::ExecBashShell {
                    command,
                    seatbelt_profile,
                    ..
                } => {
                    let mut cmd_builder = if let Some(profile) = seatbelt_profile {
                        let mut sb_cmd = Command::new("/usr/bin/sandbox-exec");
                        sb_cmd
                            .arg("-p")
                            .arg(profile)
                            .arg("/bin/bash")
                            .arg("-lc")
                            .arg(&command);
                        sb_cmd
                    } else {
                        let mut bash_cmd = Command::new("/bin/bash");
                        bash_cmd.arg("-lc").arg(&command);
                        bash_cmd
                    };
                    cmd_builder
                        .current_dir(&ws_owned)
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::piped())
                        .stderr(std::process::Stdio::piped())
                        .kill_on_drop(true);
                    #[cfg(unix)]
                    {
                        cmd_builder.process_group(0);
                    }
                    let mut child = match cmd_builder.spawn() {
                        Ok(c) => c,
                        Err(e) => {
                            let err = format!("shell spawn failed: {e}");
                            sink.append_text(&err).await;
                            let preview = sink.finish_preview().await;
                            rt.complete_managed_exec_job(
                                &job_id_owned,
                                ManagedExecStatus::Failed,
                                None,
                                t0.elapsed().as_millis() as u64,
                                preview,
                                Some(err),
                                0,
                            );
                            return;
                        }
                    };
                    let child_pid = child.id();
                    let out_pump = tokio::spawn(pump_pipe_to_log(
                        child.stdout.take(),
                        Arc::clone(&sink),
                        false,
                    ));
                    let err_pump = tokio::spawn(pump_pipe_to_log(
                        child.stderr.take(),
                        Arc::clone(&sink),
                        true,
                    ));
                    let wait_res = tokio::select! {
                        biased;
                        _ = wait_for_abort_watch(&mut abort_rx) => Err((ManagedExecStatus::Cancelled, "托管命令已被取消或随任务停止终止".to_string())),
                        _ = tokio::time::sleep(std::time::Duration::from_secs(timeout_secs)) => Err((
                            ManagedExecStatus::TimedOut,
                            format!("托管命令执行超时（已超过 {timeout_secs}s，可通过 timeoutSecs 参数调整上限，最大 3600s）"),
                        )),
                        status = child.wait() => match status {
                            Ok(st) => Ok(st),
                            Err(e) => Err((ManagedExecStatus::Failed, format!("shell wait failed: {e}"))),
                        },
                    };
                    match wait_res {
                        Ok(status) => {
                            let _ = out_pump.await;
                            let _ = err_pump.await;
                            if has_concurrent_local_shell {
                                sink.append_text("\n[note] 同任务存在并发本地命令，跳过自动文件变更归因；请用 git status 核对工作区。\n").await;
                            }
                            let duration_ms = t0.elapsed().as_millis() as u64;
                            let preview = sink.finish_preview().await;
                            let exit_code = status.code();
                            let file_changes_recorded = if let Some(ref before) = before_snap {
                                let tctx = ToolContext {
                                    task_id: &task_id_owned,
                                    agent_key: Some(&holder_owned),
                                    workspace_root: &ws_owned,
                                    logs_root: Some(&rt.config.logs_root),
                                    sandbox: &sb_owned,
                                    is_runtime_data_root,
                                };
                                match shell_snapshot::snapshot_ctx(&tctx)
                                    .and_then(|after| shell_snapshot::diff_snapshots(before, &after))
                                {
                                    Ok(changes)
                                        if file_changes_prove_delivery(
                                            &changes,
                                            DeliveryPolicyVersion::Current,
                                        ) =>
                                    {
                                        let source = format!("self:managed_exec:{call_id_owned}:{job_id_owned}");
                                        let update = BTreeMap::from([(
                                            "accountedDeliverySources".into(),
                                            Value::Array(vec![Value::String(source)]),
                                        )]);
                                        let jpath = rt.store.journal_path(&task_id_owned);
                                        if rt.store.append(&jpath, "task.updated", update).is_ok() {
                                            if let Some(cur) = rt.store.rebuild_task_snapshot(&task_id_owned) {
                                                rt.cache_task_snapshot(&task_id_owned, cur);
                                            }
                                        }
                                        changes.len()
                                    }
                                    _ => 0,
                                }
                            } else {
                                0
                            };
                            let (next_status, err) = if status.success() {
                                (ManagedExecStatus::Succeeded, None)
                            } else {
                                (
                                    ManagedExecStatus::Failed,
                                    Some(format!(
                                        "Command failed (exit code {})",
                                        exit_code.unwrap_or(-1)
                                    )),
                                )
                            };
                            rt.complete_managed_exec_job(
                                &job_id_owned,
                                next_status,
                                exit_code,
                                duration_ms,
                                preview,
                                err,
                                file_changes_recorded,
                            );
                        }
                        Err((next_status, reason)) => {
                            out_pump.abort();
                            err_pump.abort();
                            let _ = stop_process_group(&mut child, child_pid).await;
                            sink.append_text(&format!("\n[terminated] {reason}\n")).await;
                            let preview = sink.finish_preview().await;
                            rt.complete_managed_exec_job(
                                &job_id_owned,
                                next_status,
                                None,
                                t0.elapsed().as_millis() as u64,
                                preview,
                                Some(reason),
                                0,
                            );
                        }
                    }
                }
                _ => {
                    rt.complete_managed_exec_job(
                        &job_id_owned,
                        ManagedExecStatus::Failed,
                        None,
                        0,
                        None,
                        Some("unsupported action for spawn_managed_local_exec".into()),
                        0,
                    );
                }
            }
        });

        Self::immediate_managed_ack(call, &rec, self.managed_exec_coalesce_window_ms())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spawn_managed_remote_exec(
        self: &Arc<Self>,
        task_id: &str,
        holder: &str,
        call: &ToolCall,
        device: &str,
        raw_cmd: &str,
        effective_cmd: String,
        secrets: Vec<String>,
        used_vault_sudo: bool,
        wake_policy: ManagedExecWakePolicy,
        timeout_secs: u64,
    ) -> Result<String, String> {
        let purpose = call
            .arguments
            .get("purpose")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let job_id = format!("exec-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let log_path = self.managed_exec_log_path(&job_id);
        let log_path_str = log_path.display().to_string();
        let rec = ManagedExecJobRecord {
            job_id: job_id.clone(),
            task_id: task_id.to_string(),
            holder_agent: holder.to_string(),
            kind: ManagedExecKind::RemoteExec,
            command: raw_cmd.trim().to_string(),
            device: Some(device.to_string()),
            cwd: format!("remote:{device}"),
            purpose,
            timeout_secs,
            wake_policy,
            status: ManagedExecStatus::Running,
            started_at: chrono::Utc::now().to_rfc3339(),
            finished_at: None,
            duration_ms: None,
            exit_code: None,
            log_path: log_path_str.clone(),
            output_preview: None,
            error: None,
            delivered: false,
            delivery_event_id: None,
            file_changes_recorded: 0,
        };
        let (abort_tx, mut abort_rx) = watch::channel(false);
        {
            let mut st = self.write_state();
            st.managed_exec_jobs.insert(job_id.clone(), rec.clone());
            st.managed_exec_abort_txs.insert(job_id.clone(), abort_tx);
        }
        self.save_managed_exec_jobs();
        self.bump_tasks_version();
        self.broadcast_update(
            "task.updated",
            json!({ "taskId": task_id, "managedExecStarted": rec.job_id }),
        );

        let rt = Arc::clone(self);
        let device_owned = device.to_string();
        let job_id_owned = job_id.clone();
        tokio::spawn(async move {
            let t0 = std::time::Instant::now();
            let sink = match SharedLogSink::create(&log_path, secrets.clone()).await {
                Ok(s) => s,
                Err(err) => {
                    rt.complete_managed_exec_job(
                        &job_id_owned,
                        ManagedExecStatus::Failed,
                        None,
                        t0.elapsed().as_millis() as u64,
                        None,
                        Some(err),
                        0,
                    );
                    return;
                }
            };
            let mut cmd_builder = Command::new("zterm");
            cmd_builder
                .args([
                    "exec",
                    "--device",
                    &device_owned,
                    "--",
                    "sh",
                    "-lc",
                    &effective_cmd,
                ])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true);
            #[cfg(unix)]
            {
                cmd_builder.process_group(0);
            }
            drop(effective_cmd);
            let mut child = match cmd_builder.spawn() {
                Ok(c) => c,
                Err(e) => {
                    let err = format!("failed to invoke zterm exec on `{device_owned}`: {e}");
                    sink.append_text(&err).await;
                    let preview = sink.finish_preview().await;
                    rt.complete_managed_exec_job(
                        &job_id_owned,
                        ManagedExecStatus::Failed,
                        None,
                        t0.elapsed().as_millis() as u64,
                        preview,
                        Some(err),
                        0,
                    );
                    return;
                }
            };
            let child_pid = child.id();
            let out_pump = tokio::spawn(pump_pipe_to_log(
                child.stdout.take(),
                Arc::clone(&sink),
                false,
            ));
            let err_pump = tokio::spawn(pump_pipe_to_log(
                child.stderr.take(),
                Arc::clone(&sink),
                true,
            ));
            let wait_res = tokio::select! {
                biased;
                _ = wait_for_abort_watch(&mut abort_rx) => Err((ManagedExecStatus::Cancelled, format!("远端托管命令（{device_owned}）已被取消或终止"))),
                _ = tokio::time::sleep(std::time::Duration::from_secs(timeout_secs)) => Err((
                    ManagedExecStatus::TimedOut,
                    format!("remote.exec on `{device_owned}` timed out after {timeout_secs}s"),
                )),
                status = child.wait() => match status {
                    Ok(st) => Ok(st),
                    Err(e) => Err((ManagedExecStatus::Failed, format!("zterm wait failed on `{device_owned}`: {e}"))),
                },
            };
            let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
            match wait_res {
                Ok(status) => {
                    let _ = out_pump.await;
                    let _ = err_pump.await;
                    let preview = sink.finish_preview().await;
                    let exit_code = status.code();
                    let (next_status, err) = if status.success() {
                        (ManagedExecStatus::Succeeded, None)
                    } else {
                        (
                            ManagedExecStatus::Failed,
                            Some(format!(
                                "remote command on `{device_owned}` failed (exit code {})",
                                exit_code.unwrap_or(-1)
                            )),
                        )
                    };
                    rt.complete_managed_exec_job(
                        &job_id_owned,
                        next_status,
                        exit_code,
                        t0.elapsed().as_millis() as u64,
                        preview,
                        err,
                        0,
                    );
                }
                Err((next_status, reason)) => {
                    out_pump.abort();
                    err_pump.abort();
                    let _ = stop_process_group(&mut child, child_pid).await;
                    let safe_reason =
                        ha_operators::vault_op::redact_secrets_from_output(&reason, &secret_refs);
                    sink.append_text(&format!("\n[terminated] {safe_reason}\n"))
                        .await;
                    let preview = sink.finish_preview().await;
                    rt.complete_managed_exec_job(
                        &job_id_owned,
                        next_status,
                        None,
                        t0.elapsed().as_millis() as u64,
                        preview,
                        Some(safe_reason),
                        0,
                    );
                }
            }
        });

        let payload = json!({
            "ok": true,
            "managed": true,
            "jobId": job_id,
            "kind": "remote_exec",
            "device": device,
            "usedVaultSudo": used_vault_sudo,
            "status": "running",
            "timeoutSecs": timeout_secs,
            "wakePolicy": rec.wake_policy,
            "coalesceWindowSecs": self.managed_exec_coalesce_window_ms() / 1000,
            "logPath": log_path_str,
            "hint": "已转入远端后台托管执行。若本轮无其他独立工作，请立即调用 turn.end(outcome=\"succeeded\") 休眠等待结果批量投递唤醒，切勿用 sleep 或循环调 exec.status 轮询。",
        });
        Ok(serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string()))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn complete_managed_exec_job(
        self: &Arc<Self>,
        job_id: &str,
        next_status: ManagedExecStatus,
        exit_code: Option<i32>,
        duration_ms: u64,
        output_preview: Option<String>,
        error: Option<String>,
        file_changes_recorded: usize,
    ) {
        let task_id_opt = {
            let mut st = self.write_state();
            st.managed_exec_abort_txs.remove(job_id);
            let Some(job) = st.managed_exec_jobs.get_mut(job_id) else {
                return;
            };
            if evaluate_managed_exec_transition(job.status, next_status).is_err() {
                return;
            }
            job.status = next_status;
            job.finished_at = Some(chrono::Utc::now().to_rfc3339());
            job.duration_ms = Some(duration_ms);
            job.exit_code = exit_code;
            job.output_preview = output_preview;
            job.error = error;
            job.file_changes_recorded = file_changes_recorded;
            job.delivered = false;
            Some(job.task_id.clone())
        };
        let Some(task_id) = task_id_opt else {
            return;
        };
        self.save_managed_exec_jobs();
        self.bump_tasks_version();
        self.broadcast_update(
            "task.updated",
            json!({
                "taskId": task_id,
                "managedExecCompleted": job_id,
                "status": next_status,
            }),
        );
        self.evaluate_and_dispatch_managed_exec_delivery(&task_id, false, true);
    }

    pub(crate) fn evaluate_and_dispatch_managed_exec_delivery(
        self: &Arc<Self>,
        task_id: &str,
        coalesce_window_elapsed: bool,
        drain_if_queued: bool,
    ) -> bool {
        enum DeliveryCommitPlan {
            None,
            Dropped,
            Queued {
                batch_ids: Vec<String>,
                event_id: String,
                should_drain: bool,
            },
            AppendedOnly {
                batch_ids: Vec<String>,
                event_id: String,
            },
        }

        let _delivery_guard = self
            .managed_exec_delivery_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        let (mut batch, remaining_running, wait_all_policy, task_active_running, cached_snap, has_timer) = {
            let st = self.read_state();
            let batch: Vec<ManagedExecJobRecord> = st
                .managed_exec_jobs
                .values()
                .filter(|j| j.task_id == task_id && j.status.is_terminal() && !j.delivered)
                .cloned()
                .collect();
            let remaining_running = st
                .managed_exec_jobs
                .values()
                .filter(|j| j.task_id == task_id && j.status == ManagedExecStatus::Running)
                .count();
            let wait_all_policy = st.managed_exec_jobs.values().any(|j| {
                j.task_id == task_id
                    && (j.status == ManagedExecStatus::Running || !j.delivered)
                    && j.wake_policy == ManagedExecWakePolicy::All
            });
            let active = st.active.contains(task_id);
            let snap = st.tasks.get(task_id).cloned();
            let has_timer = st.managed_exec_coalesce_timers.contains_key(task_id);
            (batch, remaining_running, wait_all_policy, active, snap, has_timer)
        };

        if batch.is_empty() {
            if has_timer {
                if let Some(h) = self
                    .write_state()
                    .managed_exec_coalesce_timers
                    .remove(task_id)
                {
                    h.abort();
                }
            }
            return false;
        }
        batch.sort_by(|a, b| {
            a.started_at
                .cmp(&b.started_at)
                .then_with(|| a.job_id.cmp(&b.job_id))
        });

        let base_snap = match cached_snap {
            Some(s) => Some(s),
            None => self.store.rebuild_task_snapshot(task_id),
        };
        let task_terminal_or_archived = base_snap.as_ref().is_none_or(|s| {
            s.archived || s.stage == Some(TaskStage::Closed) || s.status.is_terminal()
        });
        let task_paused = base_snap.as_ref().is_some_and(|s| {
            let st = self.read_state();
            Self::is_task_inference_paused_in_state(&st, s)
        });

        let facts = ManagedExecDeliveryFacts {
            task_terminal_or_archived,
            task_active_running,
            task_paused,
            has_other_running_jobs: remaining_running > 0,
            wait_all_policy,
            coalesce_window_elapsed,
        };
        let action = match evaluate_managed_exec_delivery(facts) {
            Ok(a) => a,
            Err(err) => {
                eprintln!("[managed_exec] delivery table error for {task_id}: {err}");
                return false;
            }
        };

        let plan = match action {
            ManagedExecDeliveryAction::BufferWaitAll => DeliveryCommitPlan::None,
            ManagedExecDeliveryAction::DropTaskTerminal => {
                let mut st = self.write_state();
                if let Some(h) = st.managed_exec_coalesce_timers.remove(task_id) {
                    h.abort();
                }
                for rec in &batch {
                    if let Some(j) = st.managed_exec_jobs.get_mut(&rec.job_id) {
                        j.delivered = true;
                    }
                }
                DeliveryCommitPlan::Dropped
            }
            ManagedExecDeliveryAction::BufferCoalesceWindow => {
                let mut st = self.write_state();
                if !st.managed_exec_coalesce_timers.contains_key(task_id) {
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        let delay_ms =
                            self.managed_exec_coalesce_window_ms.load(Ordering::Relaxed);
                        let rt = Arc::clone(self);
                        let tid = task_id.to_string();
                        let timer_handle = handle.spawn(async move {
                            if delay_ms > 0 {
                                tokio::time::sleep(std::time::Duration::from_millis(delay_ms))
                                    .await;
                            }
                            {
                                let mut st = rt.write_state();
                                st.managed_exec_coalesce_timers.remove(&tid);
                            }
                            rt.evaluate_and_dispatch_managed_exec_delivery(&tid, true, true);
                        });
                        st.managed_exec_coalesce_timers
                            .insert(task_id.to_string(), timer_handle.abort_handle());
                    }
                }
                DeliveryCommitPlan::None
            }
            ManagedExecDeliveryAction::DeliverMidturnInput
            | ManagedExecDeliveryAction::DeliverAndHoldPaused
            | ManagedExecDeliveryAction::DeliverAndWakeNow => {
                let (event_id, notice) =
                    format_managed_exec_batch_notice(&batch, remaining_running);
                let batch_ids: Vec<String> =
                    batch.iter().map(|j| j.job_id.clone()).collect();

                // Step 1: Append durable `task.input` outside `RuntimeState` write lock so external-disk
                // journal replay + fsync never blocks unrelated tasks, SSE reads, or UI polling.
                let input_res = self.store.with_task_journal(task_id, |journal| {
                    let task = journal
                        .rebuild_task_snapshot(task_id)
                        .ok_or_else(|| ha_types::KernelError::UnknownTask(task_id.into()))?;
                    if task.archived
                        || task.stage == Some(TaskStage::Closed)
                        || task.status.is_terminal()
                    {
                        return Ok::<Option<ha_types::TaskSnapshot>, ha_types::KernelError>(None);
                    }
                    if !task.consumed_delivery_ids.iter().any(|ev| ev == &event_id) {
                        let (input, _) = crate::task_lifecycle::task_input_fields(
                            &notice,
                            "managed_exec",
                            false,
                            Some(&event_id),
                        )?;
                        journal.append(&journal.journal_path(task_id), "task.input", input)?;
                    }
                    Ok(journal.rebuild_task_snapshot(task_id))
                });

                match input_res {
                    Ok(Ok(None)) => {
                        let mut st = self.write_state();
                        if let Some(h) = st.managed_exec_coalesce_timers.remove(task_id) {
                            h.abort();
                        }
                        for jid in &batch_ids {
                            if let Some(j) = st.managed_exec_jobs.get_mut(jid) {
                                j.delivered = true;
                            }
                        }
                        DeliveryCommitPlan::Dropped
                    }
                    Ok(Ok(Some(fresh_after_input))) => {
                        // Step 2: Commit in-memory state (and atomic queue transition when waking)
                        // in strict scheduler lock order (`write_state` -> `with_task_journal`).
                        let mut st = self.write_state();
                        if let Some(h) = st.managed_exec_coalesce_timers.remove(task_id) {
                            h.abort();
                        }
                        let became_terminal = st.tasks.get(task_id).is_some_and(|s| {
                            s.archived || s.stage == Some(TaskStage::Closed) || s.status.is_terminal()
                        });
                        if became_terminal {
                            for jid in &batch_ids {
                                if let Some(j) = st.managed_exec_jobs.get_mut(jid) {
                                    j.delivered = true;
                                }
                            }
                            DeliveryCommitPlan::Dropped
                        } else {
                            let now_active = st.active.contains(task_id);
                            let now_paused =
                                Self::is_task_inference_paused_in_state(&st, &fresh_after_input);
                            let mut queued_now = false;
                            let mut commit_failed = false;

                            if action == ManagedExecDeliveryAction::DeliverAndWakeNow
                                && !now_active
                                && !now_paused
                            {
                                let already_queued = st.queue.iter().any(|q| q == task_id);
                                if !already_queued {
                                    let is_shared =
                                        Self::is_shared_main_session_task(&fresh_after_input);
                                    match ha_operators::fsm::task_fsm_op::pending_wake_plan(
                                        &fresh_after_input,
                                        is_shared,
                                        true,
                                        false,
                                    ) {
                                        Ok(Some(wake_plan)) => {
                                            match self.store.with_task_journal(task_id, |journal| {
                                                crate::task_lifecycle::append_queue_plan(
                                                    journal,
                                                    task_id,
                                                    wake_plan,
                                                    &event_id,
                                                )
                                            }) {
                                                Ok(Ok(queued_snap)) => {
                                                    crate::task_lifecycle::publish_queued(
                                                        &mut st,
                                                        task_id,
                                                        queued_snap,
                                                    );
                                                    queued_now = true;
                                                }
                                                Ok(Err(err)) | Err(err) => {
                                                    eprintln!(
                                                        "[managed_exec] failed to queue task {task_id}: {err}"
                                                    );
                                                    commit_failed = true;
                                                }
                                            }
                                        }
                                        Ok(None) => {
                                            st.tasks.insert(task_id.to_string(), fresh_after_input);
                                        }
                                        Err(err) => {
                                            eprintln!(
                                                "[managed_exec] wake plan error for {task_id}: {err}"
                                            );
                                            commit_failed = true;
                                        }
                                    }
                                } else {
                                    st.tasks.insert(task_id.to_string(), fresh_after_input);
                                }
                            } else {
                                let prev_waiting = st
                                    .tasks
                                    .get(task_id)
                                    .is_some_and(|s| s.status == TaskStatus::Waiting);
                                st.tasks.insert(task_id.to_string(), fresh_after_input);
                                if now_active
                                    || (action == ManagedExecDeliveryAction::DeliverMidturnInput
                                        && prev_waiting)
                                {
                                    st.pending_requeue.insert(task_id.to_string());
                                }
                            }

                            if commit_failed {
                                DeliveryCommitPlan::None
                            } else {
                                for jid in &batch_ids {
                                    if let Some(j) = st.managed_exec_jobs.get_mut(jid) {
                                        j.delivered = true;
                                        j.delivery_event_id = Some(event_id.clone());
                                    }
                                }
                                if queued_now {
                                    DeliveryCommitPlan::Queued {
                                        batch_ids,
                                        event_id,
                                        should_drain: drain_if_queued,
                                    }
                                } else {
                                    DeliveryCommitPlan::AppendedOnly { batch_ids, event_id }
                                }
                            }
                        }
                    }
                    Ok(Err(err)) | Err(err) => {
                        eprintln!(
                            "[managed_exec] failed to deliver batch for {task_id}: {err}"
                        );
                        DeliveryCommitPlan::None
                    }
                }
            }
        };

        match plan {
            DeliveryCommitPlan::None => false,
            DeliveryCommitPlan::Dropped => {
                self.save_managed_exec_jobs();
                self.bump_tasks_version();
                false
            }
            DeliveryCommitPlan::AppendedOnly { batch_ids, event_id } => {
                self.save_managed_exec_jobs();
                self.bump_tasks_version();
                self.broadcast_update(
                    "task.updated",
                    json!({
                        "taskId": task_id,
                        "managedExecDelivered": batch_ids,
                        "deliveryEventId": event_id,
                    }),
                );
                false
            }
            DeliveryCommitPlan::Queued {
                batch_ids,
                event_id,
                should_drain,
            } => {
                self.save_managed_exec_jobs();
                self.bump_tasks_version();
                self.broadcast_update(
                    "task.updated",
                    json!({
                        "taskId": task_id,
                        "managedExecDelivered": batch_ids,
                        "deliveryEventId": event_id,
                        "woken": true,
                    }),
                );
                if should_drain {
                    self.drain_queue();
                }
                true
            }
        }
    }

    /// Restores `managed-exec-jobs.json` on startup BEFORE `resolve_boot_recovery_plan`.
    /// Marks pre-restart `Running` jobs as `InterruptedByRestart` (process groups died with old daemon)
    /// and returns task IDs that have undelivered managed exec jobs so boot recovery does not treat them
    /// as orphan dying `Waiting` tasks.
    pub(crate) fn restore_managed_exec_jobs_on_boot(&self) -> HashSet<String> {
        let path = self.managed_exec_jobs_path();
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return HashSet::new();
        };
        let Ok(items) = serde_json::from_str::<Vec<ManagedExecJobRecord>>(&raw) else {
            return HashSet::new();
        };
        let now_str = chrono::Utc::now().to_rfc3339();
        let mut mutated = false;
        let mut pending_task_ids = HashSet::new();
        {
            let mut st = self.write_state();
            for mut rec in items {
                if rec.status == ManagedExecStatus::Running {
                    let _ = evaluate_managed_exec_transition(
                        rec.status,
                        ManagedExecStatus::InterruptedByRestart,
                    );
                    rec.status = ManagedExecStatus::InterruptedByRestart;
                    rec.finished_at = Some(now_str.clone());
                    rec.error = Some(
                        "后台托管命令因服务重启中断，子进程已随旧守护进程退出，请核实状态后决定是否重新执行。"
                            .to_string(),
                    );
                    mutated = true;
                }
                if !rec.delivered {
                    pending_task_ids.insert(rec.task_id.clone());
                }
                st.managed_exec_jobs.insert(rec.job_id.clone(), rec);
            }
        }
        if mutated {
            self.save_managed_exec_jobs();
        }
        pending_task_ids
    }

    /// Flushes undelivered / restart-interrupted managed exec batches into their tasks' journals and queues them.
    pub(crate) fn flush_recovered_managed_exec_deliveries(
        self: &Arc<Self>,
        drain_if_queued: bool,
    ) -> bool {
        let task_ids: Vec<String> = {
            let st = self.read_state();
            let mut ids: HashSet<String> = HashSet::new();
            for j in st.managed_exec_jobs.values() {
                if !j.delivered && j.status.is_terminal() {
                    ids.insert(j.task_id.clone());
                }
            }
            let mut sorted: Vec<String> = ids.into_iter().collect();
            sorted.sort();
            sorted
        };
        let mut any_queued = false;
        for tid in task_ids {
            if self.evaluate_and_dispatch_managed_exec_delivery(&tid, true, drain_if_queued) {
                any_queued = true;
            }
        }
        any_queued
    }
}

fn read_tail_lines(path: &str, tail_lines: usize) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    let lines: Vec<&str> = raw.lines().collect();
    let start = lines.len().saturating_sub(tail_lines);
    Some(lines[start..].join("\n"))
}

pub(crate) fn op_exec_status(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let job_id_opt = ctx.args.trimmed("jobId");
    let tail_lines = ctx.args.u64_or("tailLines", 40).clamp(1, 200) as usize;
    let jobs = ctx.rt.list_managed_exec_jobs(Some(ctx.task_id));
    if let Some(jid) = job_id_opt {
        let Some(job) = jobs.into_iter().find(|j| j.job_id == jid) else {
            return Err(ha_operators::fsm::format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!("当前任务 {} 下未找到托管作业 `{jid}`", ctx.task_id),
            ));
        };
        let tail = read_tail_lines(&job.log_path, tail_lines);
        return ok_json(json!({
            "ok": true,
            "job": job,
            "statusZh": managed_exec_status_zh(job.status),
            "logTail": tail,
        }));
    }
    let now = chrono::Utc::now();
    let items: Vec<Value> = jobs
        .into_iter()
        .map(|job| {
            let elapsed_secs = if job.status == ManagedExecStatus::Running {
                chrono::DateTime::parse_from_rfc3339(&job.started_at)
                    .ok()
                    .map(|dt| {
                        now.signed_duration_since(dt.with_timezone(&chrono::Utc))
                            .num_seconds()
                            .max(0)
                    })
            } else {
                job.duration_ms.map(|ms| (ms / 1000) as i64)
            };
            let tail = read_tail_lines(&job.log_path, tail_lines);
            json!({
                "jobId": job.job_id,
                "kind": job.kind,
                "device": job.device,
                "command": job.command,
                "status": job.status,
                "statusZh": managed_exec_status_zh(job.status),
                "wakePolicy": job.wake_policy,
                "elapsedSecs": elapsed_secs,
                "exitCode": job.exit_code,
                "delivered": job.delivered,
                "logPath": job.log_path,
                "error": job.error,
                "logTail": tail,
            })
        })
        .collect();
    ok_json(json!({
        "ok": true,
        "taskId": ctx.task_id,
        "jobs": items,
        "coalesceWindowSecs": DEFAULT_MANAGED_EXEC_COALESCE_WINDOW_MS / 1000,
    }))
}

pub(crate) fn op_exec_cancel(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let jid = ctx.args.trimmed("jobId").ok_or_else(|| {
        ha_operators::fsm::format_agent_error(
            AgentErrorCode::InvalidInput,
            "exec.cancel requires `jobId`",
        )
    })?;
    let reason = ctx.args.str_or("reason", "caller cancelled via exec.cancel");
    let abort_tx = {
        let st = ctx.rt.read_state();
        let Some(job) = st.managed_exec_jobs.get(jid) else {
            return Err(ha_operators::fsm::format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!("未找到托管作业 `{jid}`"),
            ));
        };
        if job.task_id != ctx.task_id {
            return Err(ha_operators::fsm::format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!("托管作业 `{jid}` 不属于当前任务 {}", ctx.task_id),
            ));
        }
        if job.status.is_terminal() {
            return ok_json(json!({
                "ok": true,
                "jobId": jid,
                "status": job.status,
                "alreadyTerminal": true,
            }));
        }
        st.managed_exec_abort_txs.get(jid).cloned()
    };
    if let Some(tx) = abort_tx {
        let _ = tx.send(true);
    } else {
        ctx.rt.complete_managed_exec_job(
            jid,
            ManagedExecStatus::Cancelled,
            None,
            0,
            None,
            Some(reason.to_string()),
            0,
        );
    }
    ok_json(json!({
        "ok": true,
        "jobId": jid,
        "cancelling": true,
        "reason": reason,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::task_lifecycle::CreateTrustLevel;
    use crate::turn_loop::tool_exec::TurnToolState;
    use ha_operators::fsm::{
        resolve_turn_tool_policy, TurnToolPolicyInput, DEFAULT_MANAGED_EXEC_COALESCE_WINDOW_MS,
    };
    use ha_operators::task_ops::TaskCreateInput;
    use ha_types::{
        default_explicit_agent_for_project, default_implicit_agent_for_project, ConsoleAgentRole,
        SubagentRole,
    };
    use tokio::sync::watch;

    struct TempExtDir {
        path: PathBuf,
    }

    impl TempExtDir {
        fn new(prefix: &str) -> Self {
            let suffix = format!(
                "{prefix}-{}",
                &uuid::Uuid::new_v4().simple().to_string()[..10]
            );
            let preferred = PathBuf::from("/Volumes/extension/tmp/humanagent").join(&suffix);
            let _ = std::fs::remove_dir_all(&preferred);
            let path = if std::fs::create_dir_all(&preferred).is_ok() {
                preferred
            } else {
                let fallback = std::env::temp_dir()
                    .join("humanagent-managed-exec-tests")
                    .join(&suffix);
                let _ = std::fs::remove_dir_all(&fallback);
                std::fs::create_dir_all(&fallback).expect("create temp test dir");
                fallback
            };
            Self { path }
        }
    }

    impl Drop for TempExtDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn setup_runtime_and_task(
        name: &str,
        subagent_role: Option<SubagentRole>,
    ) -> (TempExtDir, TempExtDir, Arc<KernelRuntime>, String, String, String) {
        let data_tmp = TempExtDir::new(&format!("managed-exec-data-{name}"));
        let ws_tmp = TempExtDir::new(&format!("managed-exec-ws-{name}"));
        std::fs::create_dir_all(ws_tmp.path.join(".git")).expect("create .git marker");

        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(data_tmp.path.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace_with_machine(
            "ws-m",
            &ws_tmp.path.display().to_string(),
            None,
            None,
        );
        let project_id = ws.projects[0].id.clone();
        let explicit_key = default_explicit_agent_for_project(&project_id);
        let agent_key = default_implicit_agent_for_project(&project_id);

        let proj = rt
            .create_task(
                TaskCreateInput {
                    title: format!("Managed exec test {name}"),
                    directive: "Run managed command".into(),
                    project_id: Some(project_id),
                    creator_id: Some(explicit_key.clone()),
                    initial_owner: Some(agent_key.clone()),
                    agent_key: Some(agent_key.clone()),
                    workspace_cwd: Some(ws_tmp.path.display().to_string()),
                    subagent_role,
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create task");
        let tid = proj.snapshot.task_id;
        rt.store
            .append(
                &rt.store.journal_path(&tid),
                "task.started",
                BTreeMap::from([("note".into(), json!("test start"))]),
            )
            .expect("append task.started");
        if let Some(rebuilt) = rt.store.rebuild_task_snapshot(&tid) {
            rt.write_state().tasks.insert(tid.clone(), rebuilt);
        }
        (data_tmp, ws_tmp, rt, tid, explicit_key, agent_key)
    }

    fn worker_policy() -> ha_operators::fsm::TurnToolPolicy {
        resolve_turn_tool_policy(&TurnToolPolicyInput {
            role: ConsoleAgentRole::Implicit,
            subagent_role: Some(SubagentRole::Worker),
            is_design_agent: false,
            write_scope: &[],
            is_active_ceo_node: true,
            project_has_inflight_execution: false,
        })
    }

    fn mk_turn_state() -> TurnToolState {
        TurnToolState {
            inbox: Default::default(),
            messages: Vec::new(),
            turn_file_changes: Vec::new(),
            turn_tool_trace: Vec::new(),
            progress: Vec::new(),
            last_failed_tool: None,
            consecutive_tool_failures: 0,
            consumed_journal_len: 0,
            checkpoint_count: 1,
        }
    }

    fn mk_call(id: &str, name: &str, arguments: BTreeMap<String, Value>) -> ToolCall {
        ToolCall {
            call_id: id.into(),
            name: name.into(),
            arguments,
        }
    }

    async fn wait_until<F>(mut pred: F) -> bool
    where
        F: FnMut() -> bool,
    {
        for _ in 0..80 {
            if pred() {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        false
    }

    #[tokio::test]
    async fn managed_exec_local_shell_sleeps_then_wakes_immediately_when_single_job_finishes() {
        let (_data_tmp, ws_tmp, rt, tid, _explicit_key, agent_key) =
            setup_runtime_and_task("single", Some(SubagentRole::Worker));
        assert_eq!(
            rt.managed_exec_coalesce_window_ms(),
            DEFAULT_MANAGED_EXEC_COALESCE_WINDOW_MS
        );
        // Pause agent inference so fake drain_queue never clears state before assertions,
        // wait: if paused, DeliverAndHoldPaused does not enqueue! Instead let drain_queue run
        // and verify durable journal events (`task.waiting` -> `task.input(managed_exec)` -> `task.queued`).
        let snap = rt.get_task(&tid).unwrap().snapshot;
        let (_abort_tx, mut abort_rx) = watch::channel(false);
        let calls = vec![
            mk_call(
                "c-exec-1",
                "exec_command",
                BTreeMap::from([
                    ("command".into(), json!("sleep 0.25 && echo managed-single-ok")),
                    ("managed".into(), json!(true)),
                    ("purpose".into(), json!("test single async shell")),
                ]),
            ),
            mk_call(
                "c-end-1",
                "turn.end",
                BTreeMap::from([
                    ("outcome".into(), json!("succeeded")),
                    ("summary".into(), json!("已托管执行，休眠等待结果投递")),
                ]),
            ),
        ];
        let out = rt
            .execute_turn_tools(
                &tid,
                &snap,
                &agent_key,
                ConsoleAgentRole::Implicit,
                &ws_tmp.path,
                &worker_policy(),
                calls,
                &json!({}),
                &mut abort_rx,
                mk_turn_state(),
            )
            .await;
        assert!(out.turn_ended, "turn.end must close current turn into sleep");
        let exec_msg = out
            .state
            .messages
            .iter()
            .find(|m| m.tool_call_id.as_deref() == Some("c-exec-1"))
            .expect("exec tool result");
        assert!(exec_msg.content.contains("\"managed\": true"));
        assert!(exec_msg.content.contains("\"status\": \"running\""));
        let jobs = rt.list_managed_exec_jobs(Some(&tid));
        assert_eq!(jobs.len(), 1);
        let job_id = jobs[0].job_id.clone();

        // While sleeping on managed command: task is Waiting, waiting_on_managed_exec == true,
        // NOT busy, NOT stalled.
        let proj = rt.get_task(&tid).unwrap();
        assert_eq!(proj.snapshot.status, TaskStatus::Waiting);
        assert!(proj.waiting_on_managed_exec);
        assert_eq!(proj.running_managed_exec_count, 1);
        assert_eq!(proj.semantic_stage, "等待后台命令完成");
        assert!(!rt.is_agent_busy(&agent_key));
        let future_now = chrono::Utc::now() + chrono::Duration::seconds(900);
        assert!(!rt.detect_stalled_active_tasks_at(300, future_now).contains(&tid));

        // Single job finishes cleanly and immediately delivers + wakes without waiting 30s!
        let woke = wait_until(|| {
            rt.store
                .replay(&rt.store.journal_path(&tid))
                .iter()
                .any(|e| {
                    e.kind == "task.input"
                        && e.data.get("source").and_then(Value::as_str) == Some("managed_exec")
                })
        })
        .await;
        assert!(woke, "single managed job must deliver task.input immediately on completion");

        let events = rt.store.replay(&rt.store.journal_path(&tid));
        let input_ev = events
            .iter()
            .find(|e| {
                e.kind == "task.input"
                    && e.data.get("source").and_then(Value::as_str) == Some("managed_exec")
            })
            .unwrap();
        assert_eq!(
            input_ev.data.get("deliveryEventId").and_then(Value::as_str),
            Some(format!("exec-batch:{job_id}").as_str())
        );
        assert!(input_ev.data["text"]
            .as_str()
            .unwrap()
            .contains("managed-single-ok"));
        assert!(
            events.iter().any(|e| e.kind == "task.queued"),
            "task must transition out of Waiting via task.queued"
        );
    }

    #[tokio::test]
    async fn managed_exec_30s_coalesce_batches_close_completions_and_flushes_on_window() {
        let (_data_tmp, ws_tmp, rt, tid, _explicit_key, agent_key) =
            setup_runtime_and_task("batch", Some(SubagentRole::Worker));
        // Hold queue execution so fake provider does not settle/close the task between Wave 1 and Wave 2.
        rt.restarting_freeze.store(true, Ordering::Relaxed);
        // Use fast deterministic 350ms coalesce window for integration test
        rt.set_managed_exec_coalesce_window_ms(350);

        let snap = rt.get_task(&tid).unwrap().snapshot;
        let (_abort_tx, mut abort_rx) = watch::channel(false);
        let calls = vec![
            mk_call(
                "c-j1",
                "exec_command",
                BTreeMap::from([
                    ("command".into(), json!("sleep 0.08 && echo batch-item-1")),
                    ("managed".into(), json!(true)),
                ]),
            ),
            mk_call(
                "c-j2",
                "exec_command",
                BTreeMap::from([
                    ("command".into(), json!("sleep 0.16 && echo batch-item-2")),
                    ("managed".into(), json!(true)),
                ]),
            ),
            mk_call(
                "c-j3",
                "exec_command",
                BTreeMap::from([
                    ("command".into(), json!("sleep 0.70 && echo batch-item-late")),
                    ("managed".into(), json!(true)),
                ]),
            ),
            mk_call(
                "c-end",
                "turn.end",
                BTreeMap::from([
                    ("outcome".into(), json!("succeeded")),
                    ("summary".into(), json!("休眠等待 3 个托管命令")),
                ]),
            ),
        ];
        let out = rt
            .execute_turn_tools(
                &tid,
                &snap,
                &agent_key,
                ConsoleAgentRole::Implicit,
                &ws_tmp.path,
                &worker_policy(),
                calls,
                &json!({}),
                &mut abort_rx,
                mk_turn_state(),
            )
            .await;
        assert!(out.turn_ended);
        let proj = rt.get_task(&tid).unwrap();
        assert_eq!(proj.running_managed_exec_count, 3);
        assert_eq!(proj.semantic_stage, "等待 3 个后台命令完成");

        // All 3 finish: j1+j2 merge inside the 350ms coalesce window while j3 is still running,
        // flushing once at ~430ms with 2 items, and then j3 flushes on its own once it finishes!
        let done = wait_until(|| {
            rt.list_managed_exec_jobs(Some(&tid))
                .into_iter()
                .filter(|j| j.delivered)
                .count()
                == 3
        })
        .await;
        assert!(done, "all 3 jobs must complete and be delivered");

        let inputs: Vec<_> = rt
            .store
            .replay(&rt.store.journal_path(&tid))
            .into_iter()
            .filter(|e| {
                e.kind == "task.input"
                    && e.data.get("source").and_then(Value::as_str) == Some("managed_exec")
            })
            .collect();
        assert_eq!(
            inputs.len(),
            2,
            "j1+j2 should coalesce into 1 batch delivery, then j3 arrives as the 2nd; got: {inputs:?}"
        );
        let first_text = inputs[0].data["text"].as_str().unwrap();
        assert!(first_text.contains("共 2 项"));
        assert!(first_text.contains("batch-item-1"));
        assert!(first_text.contains("batch-item-2"));
        assert!(first_text.contains("仍有 1 个后台托管命令正在运行"));
        let second_text = inputs[1].data["text"].as_str().unwrap();
        assert!(second_text.contains("batch-item-late"));
        assert_eq!(rt.get_task(&tid).unwrap().snapshot.status, TaskStatus::Queued);
    }

    #[tokio::test]
    async fn managed_exec_wake_policy_all_waits_for_slow_sibling_past_coalesce_window() {
        let (_data_tmp, ws_tmp, rt, tid, _explicit_key, agent_key) =
            setup_runtime_and_task("wait-all", Some(SubagentRole::Worker));
        rt.set_managed_exec_coalesce_window_ms(120);

        let snap = rt.get_task(&tid).unwrap().snapshot;
        let (_abort_tx, mut abort_rx) = watch::channel(false);
        let calls = vec![
            mk_call(
                "c-a1",
                "exec_command",
                BTreeMap::from([
                    ("command".into(), json!("sleep 0.05 && echo all-fast")),
                    ("managed".into(), json!(true)),
                    ("wakePolicy".into(), json!("all")),
                ]),
            ),
            mk_call(
                "c-a2",
                "exec_command",
                BTreeMap::from([
                    ("command".into(), json!("sleep 0.45 && echo all-slow")),
                    ("managed".into(), json!(true)),
                    ("wakePolicy".into(), json!("all")),
                ]),
            ),
            mk_call(
                "c-end",
                "turn.end",
                BTreeMap::from([
                    ("outcome".into(), json!("succeeded")),
                    ("summary".into(), json!("wait all")),
                ]),
            ),
        ];
        let _ = rt
            .execute_turn_tools(
                &tid,
                &snap,
                &agent_key,
                ConsoleAgentRole::Implicit,
                &ws_tmp.path,
                &worker_policy(),
                calls,
                &json!({}),
                &mut abort_rx,
                mk_turn_state(),
            )
            .await;

        // Wait past the 120ms coalesce window while a2 (450ms) is still running: must NOT wake yet.
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let early_inputs = rt
            .store
            .replay(&rt.store.journal_path(&tid))
            .into_iter()
            .filter(|e| {
                e.kind == "task.input"
                    && e.data.get("source").and_then(Value::as_str) == Some("managed_exec")
            })
            .count();
        assert_eq!(early_inputs, 0, "wakePolicy=all must buffer even past coalesce window");

        let done = wait_until(|| {
            rt.list_managed_exec_jobs(Some(&tid))
                .into_iter()
                .filter(|j| j.delivered)
                .count()
                == 2
        })
        .await;
        assert!(done);
        let inputs: Vec<_> = rt
            .store
            .replay(&rt.store.journal_path(&tid))
            .into_iter()
            .filter(|e| {
                e.kind == "task.input"
                    && e.data.get("source").and_then(Value::as_str) == Some("managed_exec")
            })
            .collect();
        assert_eq!(inputs.len(), 1, "both jobs delivered in a single batch");
        let body = inputs[0].data["text"].as_str().unwrap();
        assert!(body.contains("all-fast") && body.contains("all-slow"));
    }

    #[tokio::test]
    async fn managed_exec_stop_and_cancel_kill_process_group_without_waking() {
        let (_data_tmp, ws_tmp, rt, tid, _explicit_key, agent_key) =
            setup_runtime_and_task("cancel-stop", Some(SubagentRole::Worker));
        let marker = ws_tmp.path.join("should-not-exist.txt");
        let marker_str = marker.display().to_string();

        let snap = rt.get_task(&tid).unwrap().snapshot;
        let (_abort_tx, mut abort_rx) = watch::channel(false);
        let calls = vec![
            mk_call(
                "c-kill",
                "exec_command",
                BTreeMap::from([(
                    "command".into(),
                    json!(format!("sleep 30 && touch '{marker_str}'")),
                ), ("managed".into(), json!(true))]),
            ),
            mk_call(
                "c-end",
                "turn.end",
                BTreeMap::from([
                    ("outcome".into(), json!("succeeded")),
                    ("summary".into(), json!("sleep on long cmd")),
                ]),
            ),
        ];
        let _ = rt
            .execute_turn_tools(
                &tid,
                &snap,
                &agent_key,
                ConsoleAgentRole::Implicit,
                &ws_tmp.path,
                &worker_policy(),
                calls,
                &json!({}),
                &mut abort_rx,
                mk_turn_state(),
            )
            .await;

        assert!(rt.has_pending_managed_exec(&tid));
        let status_res = rt
            .handle_kernel_tool(
                &tid,
                &rt.get_task(&tid).unwrap().snapshot,
                &agent_key,
                &mk_call("st-1", "exec.status", BTreeMap::new()),
                &[],
            )
            .await
            .unwrap();
        assert!(status_res.ok);
        let st_json: Value = serde_json::from_str(&status_res.output).unwrap();
        assert_eq!(st_json["jobs"].as_array().unwrap().len(), 1);
        let job_id = st_json["jobs"][0]["jobId"].as_str().unwrap().to_string();

        rt.stop_task(&tid, "user stopped").await.expect("stop_task");
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;

        assert!(!rt.has_pending_managed_exec(&tid));
        let job = rt
            .list_managed_exec_jobs(Some(&tid))
            .into_iter()
            .find(|j| j.job_id == job_id)
            .unwrap();
        assert_eq!(job.status, ManagedExecStatus::Cancelled);
        assert!(job.delivered);
        assert!(!marker.exists(), "process group must be terminated before timer expires");
        let managed_inputs = rt
            .store
            .replay(&rt.store.journal_path(&tid))
            .into_iter()
            .filter(|e| {
                e.kind == "task.input"
                    && e.data.get("source").and_then(Value::as_str) == Some("managed_exec")
            })
            .count();
        assert_eq!(managed_inputs, 0, "stopped task must not receive managed_exec wakeup");
    }

    #[tokio::test]
    async fn managed_exec_boot_recovery_marks_running_interrupted_and_wakes_task() {
        let (data_tmp, ws_tmp, rt, tid, _explicit_key, agent_key) =
            setup_runtime_and_task("boot", Some(SubagentRole::Worker));
        // Park the task cleanly into Waiting first via turn.end.
        let snap = rt.get_task(&tid).unwrap().snapshot;
        let (_abort_tx, mut abort_rx) = watch::channel(false);
        let calls = vec![
            mk_call(
                "c-b1",
                "exec_command",
                BTreeMap::from([
                    ("command".into(), json!("sleep 30")),
                    ("managed".into(), json!(true)),
                ]),
            ),
            mk_call(
                "c-end",
                "turn.end",
                BTreeMap::from([
                    ("outcome".into(), json!("succeeded")),
                    ("summary".into(), json!("sleep before crash")),
                ]),
            ),
        ];
        let _ = rt
            .execute_turn_tools(
                &tid,
                &snap,
                &agent_key,
                ConsoleAgentRole::Implicit,
                &ws_tmp.path,
                &worker_policy(),
                calls,
                &json!({}),
                &mut abort_rx,
                mk_turn_state(),
            )
            .await;
        assert!(data_tmp.path.join("managed-exec-jobs.json").exists());
        // Simulate daemon process disappearance without cancelling the persisted Running record.
        let job_id = rt.list_managed_exec_jobs(Some(&tid))[0].job_id.clone();
        drop(rt);

        let cfg2 = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(data_tmp.path.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt2 = KernelRuntime::new(cfg2, false);

        let recovered_job = rt2
            .list_managed_exec_jobs(Some(&tid))
            .into_iter()
            .find(|j| j.job_id == job_id)
            .expect("job loaded on boot");
        assert_eq!(recovered_job.status, ManagedExecStatus::InterruptedByRestart);
        assert!(recovered_job.delivered);

        let evs = rt2.store.replay(&rt2.store.journal_path(&tid));
        let interruption_input = evs
            .iter()
            .find(|e| {
                e.kind == "task.input"
                    && e.data.get("source").and_then(Value::as_str) == Some("managed_exec")
            })
            .expect("interrupted job must deliver task.input on boot");
        assert!(interruption_input.data["text"]
            .as_str()
            .unwrap()
            .contains("因服务重启中断"));
    }

    #[tokio::test]
    async fn managed_remote_exec_validates_synchronously_and_redacts_secrets() {
        let (_data_tmp, _ws_tmp, rt, tid, explicit_key, _) = setup_runtime_and_task("remote", None);
        let snap = rt.get_task(&tid).unwrap().snapshot;

        // 1. Dangerous command is rejected synchronously even when managed=true
        let danger = rt
            .handle_kernel_tool(
                &tid,
                &snap,
                &explicit_key,
                &mk_call(
                    "r-danger",
                    "remote.exec",
                    BTreeMap::from([
                        ("device".into(), json!("node-1")),
                        ("command".into(), json!("rm -rf /")),
                        ("managed".into(), json!(true)),
                    ]),
                ),
                &[],
            )
            .await
            .unwrap();
        assert!(!danger.ok);
        assert!(rt.list_managed_exec_jobs(Some(&tid)).is_empty());

        // 2. Missing vault credential fails synchronously without spawning a managed job
        let no_vault = rt
            .handle_kernel_tool(
                &tid,
                &snap,
                &explicit_key,
                &mk_call(
                    "r-vault",
                    "remote.exec",
                    BTreeMap::from([
                        ("device".into(), json!("node-1")),
                        ("command".into(), json!("whoami")),
                        ("useSudo".into(), json!(true)),
                        ("managed".into(), json!(true)),
                    ]),
                ),
                &[],
            )
            .await
            .unwrap();
        assert!(!no_vault.ok);
        assert!(no_vault.output.contains("no sudo password found"));
        assert!(rt.list_managed_exec_jobs(Some(&tid)).is_empty());

        // 3. Direct spawn_managed_remote_exec never persists `effective_cmd` or secret to disk/logs
        let secret = "SUpErSeCrEtVault99";
        let ack_str = rt
            .spawn_managed_remote_exec(
                &tid,
                &explicit_key,
                &mk_call(
                    "r-secret",
                    "remote.exec",
                    BTreeMap::from([
                        ("device".into(), json!("missing-zterm-device")),
                        ("command".into(), json!("echo ok")),
                        ("managed".into(), json!(true)),
                    ]),
                ),
                "missing-zterm-device",
                "echo ok",
                format!("printf '%s\\n' '{secret}' | sudo -S echo ok"),
                vec![secret.to_string()],
                true,
                ManagedExecWakePolicy::Each,
                60,
            )
            .expect("spawn remote ack");
        let ack: Value = serde_json::from_str(&ack_str).unwrap();
        let job_id = ack["jobId"].as_str().unwrap().to_string();
        let log_path = ack["logPath"].as_str().unwrap().to_string();

        let settled = wait_until(|| {
            rt.list_managed_exec_jobs(Some(&tid))
                .into_iter()
                .any(|j| j.job_id == job_id && j.status.is_terminal())
        })
        .await;
        assert!(settled);

        let jobs_json = std::fs::read_to_string(rt.managed_exec_jobs_path()).unwrap();
        assert!(!jobs_json.contains(secret), "managed-exec-jobs.json must never contain secret");
        if let Ok(log_txt) = std::fs::read_to_string(&log_path) {
            assert!(!log_txt.contains(secret), "log file must redact secret");
        }
    }
}

