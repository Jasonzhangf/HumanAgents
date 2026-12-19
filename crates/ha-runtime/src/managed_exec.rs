//! Single authoritative owner for unified local & remote command execution and `ManagedExecJob`.
//!
//! Converges synchronous short-lived command execution and asynchronous background execution
//! into a single table-driven two-phase engine (`EXEC_WAIT_MODE_TABLE`):
//! 1. **Fast Sync Grace Window** (default `5_000ms`, `0ms` when `managed=true`): commands finishing
//!    within the grace window return standard synchronous tool output with zero `managed-exec-jobs.json`
//!    or disk log overhead.
//! 2. **Lossless Auto-Detach & Interrupt Delivery** (`> 5_000ms`): without killing or restarting the
//!    live subprocess group, attaches `~/.humanagent/logs/managed-exec/<jobId>.log`, registers
//!    `ManagedExecJobRecord(Running)` in `~/.humanagent/managed-exec-jobs.json`, returns captured
//!    `initialPreview` + `jobId` so the caller yields via `turn.end`, and wakes the sleeping task
//!    on completion via `MANAGED_EXEC_DELIVERY_TABLE`.

use crate::dispatch::{ok_json, KernelToolCtx};
use crate::{KernelRuntime, RuntimeState};
use ha_operators::fsm::{
    evaluate_exec_status_poll, evaluate_exec_wait_mode, evaluate_managed_exec_delivery,
    evaluate_managed_exec_transition, format_managed_exec_batch_notice, managed_exec_status_zh,
    AgentErrorCode, ExecStatusPollAction, ExecStatusPollFacts, ExecWaitMode, ExecWaitModeFacts,
    ManagedExecDeliveryAction, ManagedExecDeliveryFacts, DEFAULT_MANAGED_EXEC_COALESCE_WINDOW_MS,
};
use ha_operators::subjects::s5_tool_sandbox::{AdmittedToolAction, AdmittedToolSemanticMeta};
use ha_operators::tool_ops::shell_snapshot::{self, ShellSnapshotMode};
use ha_operators::tool_ops::{
    stop_process_group, ToolContext, DEFAULT_SHELL_TIMEOUT_MS, MAX_SHELL_PIPE_CAPTURE_BYTES,
};
use ha_types::{
    file_changes_prove_delivery, DeliveryPolicyVersion, FileChangeRecord, ManagedExecJobRecord,
    ManagedExecKind, ManagedExecStatus, ManagedExecWakePolicy, SandboxConfig, TaskStage,
    TaskStatus, ToolCall, ToolResult, ToolSemantic,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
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

struct InlineCaptureState {
    stdout: Vec<u8>,
    stdout_discarded: usize,
    stderr: Vec<u8>,
    stderr_discarded: usize,
    combined_log_seed: Vec<u8>,
}

impl InlineCaptureState {
    fn new() -> Self {
        Self {
            stdout: Vec::new(),
            stdout_discarded: 0,
            stderr: Vec::new(),
            stderr_discarded: 0,
            combined_log_seed: Vec::new(),
        }
    }

    fn push_bounded(dst: &mut Vec<u8>, discarded: &mut usize, bytes: &[u8], limit: usize) {
        if dst.len() < limit {
            let take = (limit - dst.len()).min(bytes.len());
            dst.extend_from_slice(&bytes[..take]);
            *discarded = discarded.saturating_add(bytes.len() - take);
        } else {
            *discarded = discarded.saturating_add(bytes.len());
        }
    }

    fn finalize_stream(mut buf: Vec<u8>, discarded: usize, limit: usize) -> String {
        if discarded > 0 {
            let note = format!(
                "\n... [output truncated at {} MiB; {discarded} additional bytes discarded]",
                limit / (1024 * 1024)
            );
            buf.extend_from_slice(note.as_bytes());
        }
        String::from_utf8_lossy(&buf).into_owned()
    }
}

struct AttachedLogFile {
    file: tokio::fs::File,
    written_bytes: usize,
    truncated_noted: bool,
}

impl AttachedLogFile {
    async fn write_bounded(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if self.written_bytes < MAX_MANAGED_LOG_BYTES {
            let allow = (MAX_MANAGED_LOG_BYTES - self.written_bytes).min(bytes.len());
            if let Err(err) = self.file.write_all(&bytes[..allow]).await {
                eprintln!("[ha-runtime][managed_exec] log write_all failed: {err}");
            }
            self.written_bytes += allow;
        } else if !self.truncated_noted {
            self.truncated_noted = true;
            if let Err(err) = self
                .file
                .write_all(b"\n... [managed exec log truncated at 16 MiB]\n")
                .await
            {
                eprintln!("[ha-runtime][managed_exec] log write truncation notice failed: {err}");
            }
        }
    }
}

struct LiveOutputCapture {
    inline: Mutex<Option<InlineCaptureState>>,
    log_file: Mutex<Option<AttachedLogFile>>,
    preview: Mutex<Vec<u8>>,
    secrets: Vec<String>,
}

impl LiveOutputCapture {
    fn new_in_memory(secrets: Vec<String>) -> Arc<Self> {
        Arc::new(Self {
            inline: Mutex::new(Some(InlineCaptureState::new())),
            log_file: Mutex::new(None),
            preview: Mutex::new(Vec::new()),
            secrets,
        })
    }

    async fn create_with_log_file(
        path: &std::path::Path,
        secrets: Vec<String>,
    ) -> Result<Arc<Self>, String> {
        let cap = Self::new_in_memory(secrets);
        cap.attach_log_file(path).await?;
        Ok(cap)
    }

    async fn attach_log_file(&self, path: &std::path::Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| format!("创建托管命令日志目录失败（{}）：{e}", parent.display()))?;
        }
        let file = tokio::fs::File::create(path)
            .await
            .map_err(|e| format!("创建托管命令日志文件失败（{}）：{e}", path.display()))?;
        let mut attached = AttachedLogFile {
            file,
            written_bytes: 0,
            truncated_noted: false,
        };
        let mut inline_guard = self.inline.lock().await;
        let mut log_guard = self.log_file.lock().await;
        if let Some(inline_state) = inline_guard.take() {
            attached
                .write_bounded(&inline_state.combined_log_seed)
                .await;
        }
        *log_guard = Some(attached);
        Ok(())
    }

    async fn append_chunk(&self, raw_text: &str, is_stderr: bool) {
        if raw_text.is_empty() {
            return;
        }
        let secret_refs: Vec<&str> = self.secrets.iter().map(String::as_str).collect();
        let redacted = if secret_refs.is_empty() {
            raw_text.to_string()
        } else {
            ha_operators::vault_op::redact_secrets_from_output(raw_text, &secret_refs)
        };
        let formatted_for_log = if is_stderr && !redacted.trim().is_empty() {
            format!("[stderr] {redacted}")
        } else {
            redacted.clone()
        };
        {
            let mut prev = self.preview.lock().await;
            append_tail_preview(&mut prev, formatted_for_log.as_bytes(), MAX_PREVIEW_BYTES);
        }
        let mut inline_guard = self.inline.lock().await;
        if let Some(ref mut st) = *inline_guard {
            let raw_bytes = redacted.as_bytes();
            if is_stderr {
                InlineCaptureState::push_bounded(
                    &mut st.stderr,
                    &mut st.stderr_discarded,
                    raw_bytes,
                    MAX_SHELL_PIPE_CAPTURE_BYTES,
                );
            } else {
                InlineCaptureState::push_bounded(
                    &mut st.stdout,
                    &mut st.stdout_discarded,
                    raw_bytes,
                    MAX_SHELL_PIPE_CAPTURE_BYTES,
                );
            }
            let mut dummy_discard = 0usize;
            InlineCaptureState::push_bounded(
                &mut st.combined_log_seed,
                &mut dummy_discard,
                formatted_for_log.as_bytes(),
                MAX_MANAGED_LOG_BYTES,
            );
            return;
        }
        drop(inline_guard);
        let mut log_guard = self.log_file.lock().await;
        if let Some(ref mut lf) = *log_guard {
            lf.write_bounded(formatted_for_log.as_bytes()).await;
        }
    }

    async fn append_note(&self, note: &str) {
        self.append_chunk(note, false).await;
    }

    async fn take_sync_streams(&self) -> (String, String) {
        let mut inline_guard = self.inline.lock().await;
        if let Some(st) = inline_guard.take() {
            let out = InlineCaptureState::finalize_stream(
                st.stdout,
                st.stdout_discarded,
                MAX_SHELL_PIPE_CAPTURE_BYTES,
            );
            let err = InlineCaptureState::finalize_stream(
                st.stderr,
                st.stderr_discarded,
                MAX_SHELL_PIPE_CAPTURE_BYTES,
            );
            (out, err)
        } else {
            (String::new(), String::new())
        }
    }

    async fn current_preview(&self) -> Option<String> {
        let prev = self.preview.lock().await;
        let text = String::from_utf8_lossy(&prev).trim().to_string();
        (!text.is_empty()).then_some(text)
    }

    async fn finish_preview(&self) -> Option<String> {
        {
            let log_guard = self.log_file.lock().await;
            if let Some(ref lf) = *log_guard {
                if let Err(err) = lf.file.sync_data().await {
                    eprintln!("[ha-runtime][managed_exec] log sync_data failed: {err}");
                }
            }
        }
        self.current_preview().await
    }
}

async fn pump_pipe_to_capture<R: tokio::io::AsyncRead + Unpin>(
    pipe: Option<R>,
    sink: Arc<LiveOutputCapture>,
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
        sink.append_chunk(&chunk_str, is_stderr).await;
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

const PIPE_DRAIN_AFTER_EXIT_MS: u64 = 500;

async fn drain_pipe_pump(pump: &mut tokio::task::JoinHandle<()>, max_wait_ms: u64) {
    if tokio::time::timeout(Duration::from_millis(max_wait_ms), &mut *pump)
        .await
        .is_err()
    {
        pump.abort();
    }
}

async fn wait_for_opt_abort_watch(rx: Option<&mut watch::Receiver<bool>>) {
    match rx {
        Some(r) => wait_for_abort_watch(r).await,
        None => std::future::pending::<()>().await,
    }
}

async fn await_child_phase1(
    child: &mut tokio::process::Child,
    wait_mode: ExecWaitMode,
    total_timeout_ms: u64,
    grace_ms: u64,
    turn_abort_rx: Option<&mut watch::Receiver<bool>>,
    wait_err_prefix: &str,
) -> Phase1WaitOutcome {
    match wait_mode {
        ExecWaitMode::ImmediateAsyncDetach => Phase1WaitOutcome::GraceElapsed,
        ExecWaitMode::BoundedSyncOnly => tokio::select! {
            biased;
            _ = wait_for_opt_abort_watch(turn_abort_rx) => Phase1WaitOutcome::TurnAborted,
            _ = tokio::time::sleep(Duration::from_millis(total_timeout_ms)) => Phase1WaitOutcome::TimedOut,
            st = child.wait() => match st {
                Ok(s) => Phase1WaitOutcome::Exited(s),
                Err(e) => Phase1WaitOutcome::WaitError(format!("{wait_err_prefix}: {e}")),
            },
        },
        ExecWaitMode::SyncGraceThenAutoDetach => tokio::select! {
            biased;
            _ = wait_for_opt_abort_watch(turn_abort_rx) => Phase1WaitOutcome::TurnAborted,
            _ = tokio::time::sleep(Duration::from_millis(grace_ms)) => Phase1WaitOutcome::GraceElapsed,
            st = child.wait() => match st {
                Ok(s) => Phase1WaitOutcome::Exited(s),
                Err(e) => Phase1WaitOutcome::WaitError(format!("{wait_err_prefix}: {e}")),
            },
        },
    }
}

fn failed_local_tool_result(
    call: &ToolCall,
    semantic_meta: AdmittedToolSemanticMeta,
    msg: String,
    file_changes: Vec<FileChangeRecord>,
) -> ToolResult {
    let diff = file_changes.first().and_then(|fc| fc.diff.clone());
    ToolResult {
        call_id: call.call_id.clone(),
        name: call.name.clone(),
        ok: false,
        output: msg.clone(),
        semantic: Some(ToolSemantic {
            category: semantic_meta.category,
            title: semantic_meta.title,
            action: semantic_meta.action,
            status: "failed".into(),
            summary: Some(msg.chars().take(160).collect()),
            diff,
            file_changes,
            permission_blocked: false,
            blocked_capability: None,
            shell_tool: semantic_meta.parsed_shell,
        }),
    }
}

enum Phase1WaitOutcome {
    Exited(std::process::ExitStatus),
    GraceElapsed,
    TurnAborted,
    TimedOut,
    WaitError(String),
}

struct ManagedJobSeed<'a> {
    task_id: &'a str, holder: &'a str, kind: ManagedExecKind, command: String,
    device: Option<String>, cwd: String, purpose: Option<String>,
    timeout_secs: u64, wake_policy: ManagedExecWakePolicy,
}

impl<'a> ManagedJobSeed<'a> {
    fn local(task_id: &'a str, holder: &'a str, command: String, ws_root: &std::path::Path, purpose: Option<String>, timeout_secs: u64, wake_policy: ManagedExecWakePolicy) -> Self {
        Self { task_id, holder, kind: ManagedExecKind::LocalShell, command, device: None, cwd: ws_root.display().to_string(), purpose, timeout_secs, wake_policy }
    }
    fn remote(task_id: &'a str, holder: &'a str, raw_cmd: &str, device: &str, purpose: Option<String>, timeout_secs: u64, wake_policy: ManagedExecWakePolicy) -> Self {
        Self { task_id, holder, kind: ManagedExecKind::RemoteExec, command: raw_cmd.trim().to_string(), device: Some(device.to_string()), cwd: format!("remote:{device}"), purpose, timeout_secs, wake_policy }
    }
}

impl KernelRuntime {
    pub fn set_exec_sync_grace_ms(&self, ms: u64) {
        self.exec_sync_grace_ms.store(ms, Ordering::Relaxed);
    }

    pub fn exec_sync_grace_ms(&self) -> u64 {
        self.exec_sync_grace_ms.load(Ordering::Relaxed)
    }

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

    fn managed_exec_jobs_table(&self) -> ha_store::TypedStateTable<Vec<ManagedExecJobRecord>> {
        ha_store::TypedStateTable::new(self.managed_exec_jobs_path())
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
        if let Err(e) = self.managed_exec_jobs_table().write(&items) {
            eprintln!("[ha-runtime] save_managed_exec_jobs failed: {e}");
        }
    }

    pub fn has_pending_managed_exec(&self, task_id: &str) -> bool {
        self.read_state().managed_exec_jobs.values().any(|j| {
            j.task_id == task_id && (j.status == ManagedExecStatus::Running || !j.delivered)
        })
    }

    pub fn list_managed_exec_jobs(&self, task_id: Option<&str>) -> Vec<ManagedExecJobRecord> {
        let mut jobs: Vec<ManagedExecJobRecord> = self
            .read_state()
            .managed_exec_jobs
            .values()
            .filter(|j| task_id.is_none_or(|tid| j.task_id == tid))
            .cloned()
            .collect();
        jobs.sort_by(|a, b| a.started_at.cmp(&b.started_at));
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
        st.managed_exec_last_poll_sig.remove(task_id);
        if let Some(handle) = st.managed_exec_coalesce_timers.remove(task_id) {
            handle.abort();
        }
        let now_str = chrono::Utc::now().to_rfc3339();
        let mut txs = Vec::new();
        let mut changed = false;
        let matching_ids: Vec<String> = st
            .managed_exec_jobs
            .iter()
            .filter(|(_, j)| {
                j.task_id == task_id && (j.status == ManagedExecStatus::Running || !j.delivered)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for jid in matching_ids {
            if let Some(tx) = st.managed_exec_abort_txs.remove(&jid) {
                txs.push(tx);
            }
            if let Some(job) = st.managed_exec_jobs.get_mut(&jid) {
                if job.status == ManagedExecStatus::Running {
                    if let Err(err) =
                        evaluate_managed_exec_transition(job.status, ManagedExecStatus::Cancelled)
                    {
                        eprintln!("[ha-runtime][managed_exec] cancel transition failed: {err}");
                    }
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
            if let Err(_err) = tx.send(true) {
                // receiver already dropped
            }
        }
        if changed {
            self.save_managed_exec_jobs();
        }
    }

    fn alloc_managed_job_id_and_log_path(&self) -> (String, PathBuf) {
        let job_id = format!("exec-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let log_path = self.managed_exec_log_path(&job_id);
        (job_id, log_path)
    }

    fn build_and_register_managed_job(
        &self,
        job_id: &str,
        log_path: &std::path::Path,
        seed: ManagedJobSeed<'_>,
        output_preview: Option<String>,
        abort_tx: watch::Sender<bool>,
    ) -> ManagedExecJobRecord {
        let rec = ManagedExecJobRecord {
            job_id: job_id.to_string(),
            task_id: seed.task_id.to_string(),
            holder_agent: seed.holder.to_string(),
            kind: seed.kind,
            command: seed.command,
            device: seed.device,
            cwd: seed.cwd,
            purpose: seed.purpose,
            timeout_secs: seed.timeout_secs,
            wake_policy: seed.wake_policy,
            status: ManagedExecStatus::Running,
            started_at: chrono::Utc::now().to_rfc3339(),
            finished_at: None,
            duration_ms: None,
            exit_code: None,
            log_path: log_path.display().to_string(),
            output_preview,
            error: None,
            delivered: false,
            delivery_event_id: None,
            file_changes_recorded: 0,
        };
        self.register_running_managed_job(&rec, abort_tx);
        rec
    }

    fn register_running_managed_job(
        &self,
        rec: &ManagedExecJobRecord,
        abort_tx: watch::Sender<bool>,
    ) {
        {
            let mut st = self.write_state();
            st.managed_exec_last_poll_sig.remove(&rec.task_id);
            st.managed_exec_jobs
                .insert(rec.job_id.clone(), rec.clone());
            st.managed_exec_abort_txs
                .insert(rec.job_id.clone(), abort_tx);
        }
        self.save_managed_exec_jobs();
        self.bump_tasks_version();
        self.broadcast_update(
            "task.updated",
            json!({ "taskId": rec.task_id, "managedExecStarted": rec.job_id }),
        );
    }

    fn build_managed_detach_payload(
        rec: &ManagedExecJobRecord,
        coalesce_ms: u64,
        auto_detached: bool,
        detached_after_ms: u64,
        initial_preview: Option<String>,
        used_vault_sudo: Option<bool>,
    ) -> Value {
        let mut payload = json!({
            "ok": true,
            "managed": true,
            "autoDetached": auto_detached,
            "autoDetachedAfterMs": detached_after_ms,
            "jobId": rec.job_id,
            "kind": rec.kind,
            "device": rec.device,
            "status": rec.status,
            "timeoutSecs": rec.timeout_secs,
            "wakePolicy": rec.wake_policy,
            "coalesceWindowSecs": coalesce_ms / 1000,
            "logPath": rec.log_path,
            "initialPreview": initial_preview,
            "hint": "命令仍在运行，已无损转入后台托管并绑定终结中断投递。若本轮无其他独立工作，请立即调用 turn.end(outcome=\"succeeded\") 休眠释放运行槽位，命令终结后内核将自动投递结果并唤醒；严禁使用 sleep 或循环调用 exec.status 空转轮询。",
        });
        if let Some(sudo) = used_vault_sudo {
            payload["usedVaultSudo"] = Value::Bool(sudo);
        }
        payload
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn execute_local_shell_unified(
        self: &Arc<Self>,
        task_id: &str,
        holder: &str,
        call: &ToolCall,
        action: AdmittedToolAction,
        semantic_meta: AdmittedToolSemanticMeta,
        ws_root: &std::path::Path,
        sandbox: &SandboxConfig,
        is_runtime_data_root: bool,
        turn_abort_rx: &mut watch::Receiver<bool>,
    ) -> ToolResult {
        let explicit_managed = call
            .arguments
            .get("managed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let wake_policy_raw = call
            .arguments
            .get("wakePolicy")
            .or_else(|| call.arguments.get("wake_policy"))
            .and_then(Value::as_str);
        let wake_policy = match ha_operators::fsm::parse_managed_exec_wake_policy(wake_policy_raw) {
            Ok(p) => p,
            Err(err) => return failed_local_tool_result(call, semantic_meta, err, Vec::new()),
        };
        let explicit_ms = call.arguments.get("timeoutMs").and_then(Value::as_u64);
        let explicit_secs = call
            .arguments
            .get("timeoutSecs")
            .or_else(|| call.arguments.get("timeoutSec"))
            .and_then(Value::as_u64);
        let grace_ms = self.exec_sync_grace_ms();
        let default_timeout_ms = if explicit_managed {
            ha_operators::fsm::DEFAULT_MANAGED_EXEC_TIMEOUT_SECS.saturating_mul(1_000)
        } else {
            ha_operators::fsm::DEFAULT_MANAGED_EXEC_TIMEOUT_SECS
                .saturating_mul(1_000)
                .max(DEFAULT_SHELL_TIMEOUT_MS)
        };
        let total_timeout_ms = ha_operators::fsm::resolve_exec_total_timeout_ms(
            explicit_ms,
            explicit_secs,
            default_timeout_ms,
        );
        let timeout_secs_for_record = ha_operators::fsm::resolve_managed_exec_timeout_secs(
            Some(total_timeout_ms),
            explicit_secs,
        );
        let wait_mode = match evaluate_exec_wait_mode(ExecWaitModeFacts {
            explicit_managed,
            zero_sync_grace: grace_ms == 0,
            total_timeout_within_grace: total_timeout_ms <= grace_ms,
        }) {
            Ok(m) => m,
            Err(err) => return failed_local_tool_result(call, semantic_meta, err, Vec::new()),
        };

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

        match action {
            AdmittedToolAction::ExecReadonlyPlan { plan, .. } => {
                if wait_mode == ExecWaitMode::ImmediateAsyncDetach {
                    let (job_id, log_path) = self.alloc_managed_job_id_and_log_path();
                    let (job_abort_tx, mut job_abort_rx) = watch::channel(false);
                    let rec = self.build_and_register_managed_job(
                        &job_id,
                        &log_path,
                        ManagedJobSeed::local(task_id, holder, raw_cmd, ws_root, purpose, timeout_secs_for_record, wake_policy),
                        None,
                        job_abort_tx,
                    );
                    let rt = Arc::clone(self);
                    tokio::spawn(async move {
                        let t0 = std::time::Instant::now();
                        let sink = match LiveOutputCapture::create_with_log_file(&log_path, Vec::new()).await {
                            Ok(s) => s,
                            Err(err) => {
                                rt.complete_managed_exec_job(
                                    &job_id,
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
                        let res = ha_operators::tool_ops::run_readonly_plan(
                            &plan,
                            &plan.repo_root,
                            Some(total_timeout_ms),
                            Some(&mut job_abort_rx),
                        )
                        .await;
                        let duration_ms = t0.elapsed().as_millis() as u64;
                        match res {
                            Ok(out) => {
                                sink.append_note(&out).await;
                                let preview = sink.finish_preview().await;
                                rt.complete_managed_exec_job(
                                    &job_id,
                                    ManagedExecStatus::Succeeded,
                                    Some(0),
                                    duration_ms,
                                    preview,
                                    None,
                                    0,
                                );
                            }
                            Err(err) => {
                                sink.append_note(&err).await;
                                let preview = sink.finish_preview().await;
                                let next_status = if *job_abort_rx.borrow() {
                                    ManagedExecStatus::Cancelled
                                } else if err.contains("timed out") {
                                    ManagedExecStatus::TimedOut
                                } else {
                                    ManagedExecStatus::Failed
                                };
                                rt.complete_managed_exec_job(
                                    &job_id,
                                    next_status,
                                    None,
                                    duration_ms,
                                    preview,
                                    Some(err),
                                    0,
                                );
                            }
                        }
                    });
                    let payload = Self::build_managed_detach_payload(
                        &rec,
                        self.managed_exec_coalesce_window_ms(),
                        !explicit_managed,
                        0,
                        None,
                        None,
                    );
                    return semantic_meta.into_succeeded_result(
                        call,
                        serde_json::to_string_pretty(&payload)
                            .unwrap_or_else(|_| payload.to_string()),
                        Vec::new(),
                    );
                }

                let (job_abort_tx, mut job_abort_rx) = watch::channel(false);
                let t0 = std::time::Instant::now();
                let mut plan_task = tokio::spawn(async move {
                    let res = ha_operators::tool_ops::run_readonly_plan(
                        &plan,
                        &plan.repo_root,
                        Some(total_timeout_ms),
                        Some(&mut job_abort_rx),
                    )
                    .await;
                    (res, *job_abort_rx.borrow())
                });
                if wait_mode == ExecWaitMode::BoundedSyncOnly {
                    tokio::select! {
                        biased;
                        _ = wait_for_abort_watch(turn_abort_rx) => {
                            if let Err(_err) = job_abort_tx.send(true) {
                                // receiver already dropped
                            }
                            if let Err(err) = plan_task.await {
                                eprintln!("[ha-runtime][managed_exec] aborted readonly plan join failed: {err}");
                            }
                            return failed_local_tool_result(
                                call,
                                semantic_meta,
                                "[tool skipped: task aborted or steered during execution]".into(),
                                Vec::new(),
                            );
                        }
                        joined = &mut plan_task => {
                            return match joined {
                                Ok((Ok(out), _)) => semantic_meta.into_succeeded_result(call, out, Vec::new()),
                                Ok((Err(err), _)) => failed_local_tool_result(call, semantic_meta, err, Vec::new()),
                                Err(e) => failed_local_tool_result(call, semantic_meta, format!("readonly plan join error: {e}"), Vec::new()),
                            };
                        }
                    }
                }
                let phase1 = tokio::select! {
                    biased;
                    _ = wait_for_abort_watch(turn_abort_rx) => Err(true),
                    joined = &mut plan_task => Ok(joined),
                    _ = tokio::time::sleep(Duration::from_millis(grace_ms)) => Err(false),
                };
                match phase1 {
                    Ok(Ok((Ok(out), _))) => {
                        semantic_meta.into_succeeded_result(call, out, Vec::new())
                    }
                    Ok(Ok((Err(err), _))) => {
                        failed_local_tool_result(call, semantic_meta, err, Vec::new())
                    }
                    Ok(Err(e)) => failed_local_tool_result(
                        call,
                        semantic_meta,
                        format!("readonly plan join error: {e}"),
                        Vec::new(),
                    ),
                    Err(true) => {
                        if let Err(_err) = job_abort_tx.send(true) {
                            // receiver already dropped
                        }
                        if let Err(err) = plan_task.await {
                            eprintln!("[ha-runtime][managed_exec] aborted phase1 plan join failed: {err}");
                        }
                        failed_local_tool_result(
                            call,
                            semantic_meta,
                            "[tool skipped: task aborted or steered during execution]".into(),
                            Vec::new(),
                        )
                    }
                    Err(false) => {
                        let elapsed_ms = t0.elapsed().as_millis() as u64;
                        let (job_id, log_path) = self.alloc_managed_job_id_and_log_path();
                        let rec = self.build_and_register_managed_job(
                            &job_id,
                            &log_path,
                            ManagedJobSeed::local(task_id, holder, raw_cmd, ws_root, purpose, timeout_secs_for_record, wake_policy),
                            None,
                            job_abort_tx,
                        );
                        let rt = Arc::clone(self);
                        tokio::spawn(async move {
                            let sink =
                                LiveOutputCapture::create_with_log_file(&log_path, Vec::new())
                                    .await
                                    .ok();
                            match plan_task.await {
                                Ok((Ok(out), _)) => {
                                    let preview = if let Some(ref s) = sink {
                                        s.append_note(&out).await;
                                        s.finish_preview().await
                                    } else {
                                        Some(out.chars().take(1800).collect())
                                    };
                                    rt.complete_managed_exec_job(
                                        &job_id,
                                        ManagedExecStatus::Succeeded,
                                        Some(0),
                                        t0.elapsed().as_millis() as u64,
                                        preview,
                                        None,
                                        0,
                                    );
                                }
                                Ok((Err(err), aborted)) => {
                                    let preview = if let Some(ref s) = sink {
                                        s.append_note(&err).await;
                                        s.finish_preview().await
                                    } else {
                                        None
                                    };
                                    let next_status = if aborted {
                                        ManagedExecStatus::Cancelled
                                    } else if err.contains("timed out") {
                                        ManagedExecStatus::TimedOut
                                    } else {
                                        ManagedExecStatus::Failed
                                    };
                                    rt.complete_managed_exec_job(
                                        &job_id,
                                        next_status,
                                        None,
                                        t0.elapsed().as_millis() as u64,
                                        preview,
                                        Some(err),
                                        0,
                                    );
                                }
                                Err(e) => {
                                    rt.complete_managed_exec_job(
                                        &job_id,
                                        ManagedExecStatus::Failed,
                                        None,
                                        t0.elapsed().as_millis() as u64,
                                        None,
                                        Some(format!("readonly plan join error: {e}")),
                                        0,
                                    );
                                }
                            }
                        });
                        let payload = Self::build_managed_detach_payload(
                            &rec,
                            self.managed_exec_coalesce_window_ms(),
                            true,
                            elapsed_ms,
                            None,
                            None,
                        );
                        semantic_meta.into_succeeded_result(
                            call,
                            serde_json::to_string_pretty(&payload)
                                .unwrap_or_else(|_| payload.to_string()),
                            Vec::new(),
                        )
                    }
                }
            }
            AdmittedToolAction::ExecBashShell {
                command,
                seatbelt_profile,
                ..
            } => {
                let concurrent_local = self.read_state().managed_exec_jobs.values().any(|j| {
                    j.task_id == task_id
                        && j.kind == ManagedExecKind::LocalShell
                        && j.status == ManagedExecStatus::Running
                });
                let snap_mode = shell_snapshot::evaluate_shell_snapshot_mode(is_runtime_data_root);
                let before_snap =
                    if !concurrent_local && snap_mode == ShellSnapshotMode::SnapshotBeforeAfter {
                        let tctx = ToolContext {
                            task_id,
                            agent_key: Some(holder),
                            workspace_root: ws_root,
                            logs_root: Some(&self.config.logs_root),
                            sandbox,
                            is_runtime_data_root,
                        };
                        match shell_snapshot::snapshot_ctx(&tctx) {
                            Ok(s) => Some(s),
                            Err(err) => {
                                return failed_local_tool_result(
                                    call,
                                    semantic_meta,
                                    err,
                                    Vec::new(),
                                );
                            }
                        }
                    } else {
                        None
                    };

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
                    .current_dir(ws_root)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .kill_on_drop(true);
                #[cfg(unix)]
                {
                    cmd_builder.process_group(0);
                }

                let t0 = std::time::Instant::now();
                let mut child = match cmd_builder.spawn() {
                    Ok(c) => c,
                    Err(e) => {
                        return failed_local_tool_result(
                            call,
                            semantic_meta,
                            format!("shell spawn failed: {e}"),
                            Vec::new(),
                        );
                    }
                };
                let child_pid = child.id();
                let sink = LiveOutputCapture::new_in_memory(Vec::new());
                let mut out_pump = tokio::spawn(pump_pipe_to_capture(
                    child.stdout.take(),
                    Arc::clone(&sink),
                    false,
                ));
                let mut err_pump = tokio::spawn(pump_pipe_to_capture(
                    child.stderr.take(),
                    Arc::clone(&sink),
                    true,
                ));

                let phase1 = await_child_phase1(
                    &mut child,
                    wait_mode,
                    total_timeout_ms,
                    grace_ms,
                    Some(turn_abort_rx),
                    "shell wait failed",
                )
                .await;

                match phase1 {
                    Phase1WaitOutcome::Exited(status) => {
                        drain_pipe_pump(&mut out_pump, PIPE_DRAIN_AFTER_EXIT_MS).await;
                        drain_pipe_pump(&mut err_pump, PIPE_DRAIN_AFTER_EXIT_MS).await;
                        let (stdout_str, stderr_str) = sink.take_sync_streams().await;
                        let combined = format!("{stdout_str}{stderr_str}").trim().to_string();
                        let process_error = (!status.success()).then(|| {
                            format!(
                                "Command failed (exit code {}):\n{combined}",
                                status.code().unwrap_or(-1)
                            )
                        });
                        let file_changes = match before_snap.as_ref() {
                            Some(before) => {
                                let tctx = ToolContext {
                                    task_id,
                                    agent_key: Some(holder),
                                    workspace_root: ws_root,
                                    logs_root: Some(&self.config.logs_root),
                                    sandbox,
                                    is_runtime_data_root,
                                };
                                match shell_snapshot::snapshot_ctx(&tctx)
                                    .and_then(|after| shell_snapshot::diff_snapshots(before, &after))
                                {
                                    Ok(changes) => changes,
                                    Err(e) => {
                                        let msg = match process_error {
                                            Some(reason) => {
                                                format!("{reason}\nFile evidence collection failed: {e}")
                                            }
                                            None => format!("File evidence collection failed: {e}"),
                                        };
                                        return failed_local_tool_result(
                                            call,
                                            semantic_meta,
                                            msg,
                                            Vec::new(),
                                        );
                                    }
                                }
                            }
                            None => Vec::new(),
                        };
                        match process_error {
                            Some(reason) => {
                                failed_local_tool_result(call, semantic_meta, reason, file_changes)
                            }
                            None => {
                                let output = if combined.is_empty() {
                                    "(no output)".to_string()
                                } else {
                                    combined
                                };
                                semantic_meta.into_succeeded_result(call, output, file_changes)
                            }
                        }
                    }
                    Phase1WaitOutcome::TurnAborted => {
                        out_pump.abort();
                        err_pump.abort();
                        if let Err(err) = stop_process_group(&mut child, child_pid).await {
                            eprintln!("[ha-runtime][managed_exec] stop_process_group on turn abort failed: {err}");
                        }
                        failed_local_tool_result(
                            call,
                            semantic_meta,
                            "[tool skipped: task aborted or steered during execution]".into(),
                            Vec::new(),
                        )
                    }
                    Phase1WaitOutcome::TimedOut | Phase1WaitOutcome::WaitError(_) => {
                        let reason = match phase1 {
                            Phase1WaitOutcome::TimedOut => format!(
                                "shell timed out after {total_timeout_ms}ms (pass timeoutMs or timeoutSecs if a longer command is genuinely needed)"
                            ),
                            Phase1WaitOutcome::WaitError(e) => e,
                            _ => unreachable!(),
                        };
                        out_pump.abort();
                        err_pump.abort();
                        let stopped = stop_process_group(&mut child, child_pid).await;
                        let detail = match stopped {
                            Ok(()) => "process group confirmed gone; descendant termination not provable".to_string(),
                            Err(e) => format!("process termination not confirmed: {e}"),
                        };
                        failed_local_tool_result(
                            call,
                            semantic_meta,
                            format!("{reason}\nFile changes unregistered (uncertain stop): {detail}"),
                            Vec::new(),
                        )
                    }
                    Phase1WaitOutcome::GraceElapsed => {
                        let elapsed_ms = t0.elapsed().as_millis() as u64;
                        let (job_id, log_path) = self.alloc_managed_job_id_and_log_path();
                        if let Err(err) = sink.attach_log_file(&log_path).await {
                            out_pump.abort();
                            err_pump.abort();
                            if let Err(stop_err) = stop_process_group(&mut child, child_pid).await {
                                eprintln!("[ha-runtime][managed_exec] stop_process_group after attach_log_file error failed: {stop_err}");
                            }
                            return failed_local_tool_result(call, semantic_meta, err, Vec::new());
                        }
                        let initial_preview = sink.current_preview().await;
                        let (job_abort_tx, mut job_abort_rx) = watch::channel(false);
                        let rec = self.build_and_register_managed_job(
                            &job_id,
                            &log_path,
                            ManagedJobSeed::local(task_id, holder, raw_cmd, ws_root, purpose, timeout_secs_for_record, wake_policy),
                            initial_preview.clone(),
                            job_abort_tx,
                        );

                        let remaining_ms = total_timeout_ms.saturating_sub(elapsed_ms).max(1);
                        let rt = Arc::clone(self);
                        let ws_owned = ws_root.to_path_buf();
                        let sb_owned = sandbox.clone();
                        let task_id_owned = task_id.to_string();
                        let holder_owned = holder.to_string();
                        let call_id_owned = call.call_id.clone();
                        let job_id_owned = job_id.clone();

                        tokio::spawn(async move {
                            let wait_res = tokio::select! {
                                biased;
                                _ = wait_for_abort_watch(&mut job_abort_rx) => Err((
                                    ManagedExecStatus::Cancelled,
                                    "托管命令已被取消或随任务停止终止".to_string(),
                                )),
                                _ = tokio::time::sleep(Duration::from_millis(remaining_ms)) => Err((
                                    ManagedExecStatus::TimedOut,
                                    format!("托管命令执行超时（已超过 {timeout_secs_for_record}s，可通过 timeoutSecs 参数调整上限，最大 3600s）"),
                                )),
                                status = child.wait() => match status {
                                    Ok(st) => Ok(st),
                                    Err(e) => Err((ManagedExecStatus::Failed, format!("shell wait failed: {e}"))),
                                },
                            };
                            match wait_res {
                                Ok(status) => {
                                    drain_pipe_pump(&mut out_pump, PIPE_DRAIN_AFTER_EXIT_MS).await;
                                    drain_pipe_pump(&mut err_pump, PIPE_DRAIN_AFTER_EXIT_MS).await;
                                    if concurrent_local {
                                        sink.append_note("\n[note] 同任务存在并发本地命令，跳过自动文件变更归因；请用 git status 核对工作区。\n").await;
                                    }
                                    let duration_ms = t0.elapsed().as_millis() as u64;
                                    let preview = sink.finish_preview().await;
                                    let exit_code = status.code();
                                    let file_changes_recorded = if let Some(ref before) = before_snap
                                    {
                                        let tctx = ToolContext {
                                            task_id: &task_id_owned,
                                            agent_key: Some(&holder_owned),
                                            workspace_root: &ws_owned,
                                            logs_root: Some(&rt.config.logs_root),
                                            sandbox: &sb_owned,
                                            is_runtime_data_root,
                                        };
                                        match shell_snapshot::snapshot_ctx(&tctx).and_then(
                                            |after| shell_snapshot::diff_snapshots(before, &after),
                                        ) {
                                            Ok(changes)
                                                if file_changes_prove_delivery(
                                                    &changes,
                                                    DeliveryPolicyVersion::Current,
                                                ) =>
                                            {
                                                let source = format!(
                                                    "self:managed_exec:{call_id_owned}:{job_id_owned}"
                                                );
                                                let update = BTreeMap::from([(
                                                    "accountedDeliverySources".into(),
                                                    Value::Array(vec![Value::String(source)]),
                                                )]);
                                                let jpath = rt.store.journal_path(&task_id_owned);
                                                if rt
                                                    .store
                                                    .append(&jpath, "task.updated", update)
                                                    .is_ok()
                                                {
                                                    if let Some(cur) = rt
                                                        .store
                                                        .rebuild_task_snapshot(&task_id_owned)
                                                    {
                                                        rt.cache_task_snapshot(
                                                            &task_id_owned,
                                                            cur,
                                                        );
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
                                    if let Err(err) = stop_process_group(&mut child, child_pid).await {
                                        if !err.contains("No such process") {
                                            eprintln!("[ha-runtime][managed_exec] detached local stop_process_group failed: {err}");
                                        }
                                    }
                                    sink.append_note(&format!("\n[terminated] {reason}\n"))
                                        .await;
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
                        });

                        let payload = Self::build_managed_detach_payload(
                            &rec,
                            self.managed_exec_coalesce_window_ms(),
                            !explicit_managed,
                            elapsed_ms,
                            initial_preview,
                            None,
                        );
                        semantic_meta.into_succeeded_result(
                            call,
                            serde_json::to_string_pretty(&payload)
                                .unwrap_or_else(|_| payload.to_string()),
                            Vec::new(),
                        )
                    }
                }
            }
            _ => failed_local_tool_result(
                call,
                semantic_meta,
                "unsupported action for execute_local_shell_unified".into(),
                Vec::new(),
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn execute_remote_exec_unified(
        self: &Arc<Self>,
        task_id: &str,
        holder: &str,
        call: &ToolCall,
        device: &str,
        raw_cmd: &str,
        effective_cmd: String,
        secrets: Vec<String>,
        used_vault_sudo: bool,
        explicit_managed: bool,
        wake_policy: ManagedExecWakePolicy,
        explicit_timeout_secs: Option<u64>,
    ) -> Result<String, String> {
        let grace_ms = self.exec_sync_grace_ms();
        let default_secs = ha_operators::fsm::DEFAULT_MANAGED_EXEC_TIMEOUT_SECS;
        let total_timeout_ms = ha_operators::fsm::resolve_exec_total_timeout_ms(
            None,
            explicit_timeout_secs,
            default_secs.saturating_mul(1_000),
        );
        let timeout_secs_for_record = ha_operators::fsm::resolve_managed_exec_timeout_secs(
            Some(total_timeout_ms),
            explicit_timeout_secs,
        );
        let wait_mode = evaluate_exec_wait_mode(ExecWaitModeFacts {
            explicit_managed,
            zero_sync_grace: grace_ms == 0,
            total_timeout_within_grace: total_timeout_ms <= grace_ms,
        })
        .map_err(|e| ha_operators::fsm::format_agent_error(AgentErrorCode::OperationFailed, &e))?;

        let purpose = call
            .arguments
            .get("purpose")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        let mut cmd_builder = Command::new("zterm");
        cmd_builder
            .args([
                "exec",
                "--device",
                device,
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

        let t0 = std::time::Instant::now();
        let mut child = match cmd_builder.spawn() {
            Ok(c) => c,
            Err(e) => {
                let spawn_failure = ha_operators::subjects::s4_execution::plan_managed_spawn_failure(wait_mode);
                if spawn_failure
                    == ha_operators::subjects::s4_execution::ManagedSpawnFailureAction::RegisterFailedBackgroundJob
                {
                    let (job_id, log_path) = self.alloc_managed_job_id_and_log_path();
                    let (job_abort_tx, _) = watch::channel(false);
                    let rec = self.build_and_register_managed_job(
                        &job_id,
                        &log_path,
                        ManagedJobSeed::remote(task_id, holder, raw_cmd, device, purpose, timeout_secs_for_record, wake_policy),
                        None,
                        job_abort_tx,
                    );
                    let err_msg = format!("failed to invoke zterm exec on `{device}`: {e}");
                    let rt = Arc::clone(self);
                    let jid = job_id.clone();
                    tokio::spawn(async move {
                        if let Ok(sink) =
                            LiveOutputCapture::create_with_log_file(&log_path, secrets).await
                        {
                            sink.append_note(&err_msg).await;
                            let prev = sink.finish_preview().await;
                            rt.complete_managed_exec_job(
                                &jid,
                                ManagedExecStatus::Failed,
                                None,
                                0,
                                prev,
                                Some(err_msg),
                                0,
                            );
                        } else {
                            rt.complete_managed_exec_job(
                                &jid,
                                ManagedExecStatus::Failed,
                                None,
                                0,
                                None,
                                Some(err_msg),
                                0,
                            );
                        }
                    });
                    let payload = Self::build_managed_detach_payload(
                        &rec,
                        self.managed_exec_coalesce_window_ms(),
                        false,
                        0,
                        None,
                        Some(used_vault_sudo),
                    );
                    return ok_json(payload);
                }
                return Err(ha_operators::fsm::format_agent_error(
                    AgentErrorCode::OperationFailed,
                    &format!("failed to invoke zterm exec on `{device}`: {e}"),
                ));
            }
        };

        let child_pid = child.id();
        let sink = LiveOutputCapture::new_in_memory(secrets.clone());
        let mut out_pump = tokio::spawn(pump_pipe_to_capture(
            child.stdout.take(),
            Arc::clone(&sink),
            false,
        ));
        let mut err_pump = tokio::spawn(pump_pipe_to_capture(
            child.stderr.take(),
            Arc::clone(&sink),
            true,
        ));

        let wait_err_prefix = format!("zterm wait failed on `{device}`");
        let phase1 = await_child_phase1(
            &mut child,
            wait_mode,
            total_timeout_ms,
            grace_ms,
            None,
            &wait_err_prefix,
        )
        .await;

        match phase1 {
            Phase1WaitOutcome::Exited(status) => {
                drain_pipe_pump(&mut out_pump, PIPE_DRAIN_AFTER_EXIT_MS).await;
                drain_pipe_pump(&mut err_pump, PIPE_DRAIN_AFTER_EXIT_MS).await;
                let (stdout, stderr) = sink.take_sync_streams().await;
                let payload = json!({
                    "ok": status.success(),
                    "device": device,
                    "usedVaultSudo": used_vault_sudo,
                    "exitCode": status.code(),
                    "durationMs": t0.elapsed().as_millis() as u64,
                    "stdout": stdout,
                    "stderr": stderr,
                });
                if status.success() {
                    ok_json(payload)
                } else {
                    Err(payload.to_string())
                }
            }
            Phase1WaitOutcome::TimedOut | Phase1WaitOutcome::TurnAborted | Phase1WaitOutcome::WaitError(_) => {
                out_pump.abort();
                err_pump.abort();
                if let Err(err) = stop_process_group(&mut child, child_pid).await {
                    eprintln!("[ha-runtime][managed_exec] remote phase1 stop_process_group failed: {err}");
                }
                let msg = match phase1 {
                    Phase1WaitOutcome::TimedOut => {
                        format!("remote.exec on `{device}` timed out after {}s", total_timeout_ms / 1000)
                    }
                    Phase1WaitOutcome::WaitError(e) => e,
                    _ => format!("remote.exec on `{device}` aborted"),
                };
                Err(ha_operators::fsm::format_agent_error(
                    AgentErrorCode::OperationFailed,
                    &msg,
                ))
            }
            Phase1WaitOutcome::GraceElapsed => {
                let elapsed_ms = t0.elapsed().as_millis() as u64;
                let (job_id, log_path) = self.alloc_managed_job_id_and_log_path();
                if let Err(err) = sink.attach_log_file(&log_path).await {
                    out_pump.abort();
                    err_pump.abort();
                    if let Err(stop_err) = stop_process_group(&mut child, child_pid).await {
                        eprintln!("[ha-runtime][managed_exec] remote stop_process_group after attach_log_file error failed: {stop_err}");
                    }
                    return Err(ha_operators::fsm::format_agent_error(
                        AgentErrorCode::OperationFailed,
                        &err,
                    ));
                }
                let initial_preview = sink.current_preview().await;
                let (job_abort_tx, mut job_abort_rx) = watch::channel(false);
                let rec = self.build_and_register_managed_job(
                    &job_id,
                    &log_path,
                    ManagedJobSeed::remote(task_id, holder, raw_cmd, device, purpose, timeout_secs_for_record, wake_policy),
                    initial_preview.clone(),
                    job_abort_tx,
                );

                let remaining_ms = total_timeout_ms.saturating_sub(elapsed_ms).max(1);
                let rt = Arc::clone(self);
                let device_owned = device.to_string();
                let job_id_owned = job_id.clone();

                tokio::spawn(async move {
                    let wait_res = tokio::select! {
                        biased;
                        _ = wait_for_abort_watch(&mut job_abort_rx) => Err((
                            ManagedExecStatus::Cancelled,
                            format!("远端托管命令（{device_owned}）已被取消或终止"),
                        )),
                        _ = tokio::time::sleep(Duration::from_millis(remaining_ms)) => Err((
                            ManagedExecStatus::TimedOut,
                            format!("remote.exec on `{device_owned}` timed out after {timeout_secs_for_record}s"),
                        )),
                        status = child.wait() => match status {
                            Ok(st) => Ok(st),
                            Err(e) => Err((ManagedExecStatus::Failed, format!("zterm wait failed on `{device_owned}`: {e}"))),
                        },
                    };
                    let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
                    match wait_res {
                        Ok(status) => {
                            drain_pipe_pump(&mut out_pump, PIPE_DRAIN_AFTER_EXIT_MS).await;
                            drain_pipe_pump(&mut err_pump, PIPE_DRAIN_AFTER_EXIT_MS).await;
                            let preview = sink.finish_preview().await;
                            let exit_plan = ha_operators::subjects::s4_execution::plan_managed_child_exit(
                                status.success(),
                                status.code(),
                            );
                            let next_status = exit_plan.status;
                            let exit_code = exit_plan.exit_code;
                            let err = exit_plan.failed.then(|| {
                                format!(
                                    "remote command on `{device_owned}` failed (exit code {})",
                                    exit_code.unwrap_or(-1)
                                )
                            });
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
                            if let Err(err) = stop_process_group(&mut child, child_pid).await {
                                if !err.contains("No such process") {
                                    eprintln!("[ha-runtime][managed_exec] detached remote stop_process_group failed: {err}");
                                }
                            }
                            let safe_reason = ha_operators::vault_op::redact_secrets_from_output(
                                &reason,
                                &secret_refs,
                            );
                            sink.append_note(&format!("\n[terminated] {safe_reason}\n"))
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

                let payload = Self::build_managed_detach_payload(
                    &rec,
                    self.managed_exec_coalesce_window_ms(),
                    !explicit_managed,
                    elapsed_ms,
                    initial_preview,
                    Some(used_vault_sudo),
                );
                ok_json(payload)
            }
        }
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
            let tid = job.task_id.clone();
            job.status = next_status;
            job.finished_at = Some(chrono::Utc::now().to_rfc3339());
            job.duration_ms = Some(duration_ms);
            job.exit_code = exit_code;
            job.output_preview = output_preview;
            job.error = error;
            job.file_changes_recorded = file_changes_recorded;
            job.delivered = false;
            st.managed_exec_last_poll_sig.remove(&tid);
            Some(tid)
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

        let (
            mut batch,
            remaining_running,
            wait_all_policy,
            task_active_running,
            cached_snap,
            has_timer,
        ) = {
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
            (
                batch,
                remaining_running,
                wait_all_policy,
                active,
                snap,
                has_timer,
            )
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
                        let delay_ms = self.managed_exec_coalesce_window_ms.load(Ordering::Relaxed);
                        let rt = Arc::clone(self);
                        let tid = task_id.to_string();
                        let timer_handle = handle.spawn(async move {
                            if delay_ms > 0 {
                                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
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
                let batch_ids: Vec<String> = batch.iter().map(|j| j.job_id.clone()).collect();
                let still_live_batch = {
                    let st = self.read_state();
                    batch_ids.iter().any(|jid| {
                        st.managed_exec_jobs
                            .get(jid)
                            .is_some_and(|j| !j.delivered && j.status != ManagedExecStatus::Cancelled)
                    })
                };
                if !still_live_batch {
                    DeliveryCommitPlan::Dropped
                } else {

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
                        let mut st = self.write_state();
                        if let Some(h) = st.managed_exec_coalesce_timers.remove(task_id) {
                            h.abort();
                        }
                        let became_terminal = st.tasks.get(task_id).is_some_and(|s| {
                            s.archived
                                || s.stage == Some(TaskStage::Closed)
                                || s.status.is_terminal()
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
                                    DeliveryCommitPlan::AppendedOnly {
                                        batch_ids,
                                        event_id,
                                    }
                                }
                            }
                        }
                    }
                    Ok(Err(err)) | Err(err) => {
                        eprintln!("[managed_exec] failed to deliver batch for {task_id}: {err}");
                        DeliveryCommitPlan::None
                    }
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
            DeliveryCommitPlan::AppendedOnly {
                batch_ids,
                event_id,
            } => {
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

    pub(crate) fn restore_managed_exec_jobs_on_boot(&self) -> HashSet<String> {
        let Ok(Some(items)) = self.managed_exec_jobs_table().read_optional() else {
            return HashSet::new();
        };
        let now_str = chrono::Utc::now().to_rfc3339();
        let mut mutated = false;
        let mut pending_task_ids = HashSet::new();
        {
            let mut st = self.write_state();
            for mut rec in items {
                if rec.status == ManagedExecStatus::Running {
                    if let Err(err) = evaluate_managed_exec_transition(
                        rec.status,
                        ManagedExecStatus::InterruptedByRestart,
                    ) {
                        eprintln!("[ha-runtime][managed_exec] restart recovery transition failed: {err}");
                    }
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

    let targeted: Vec<&ManagedExecJobRecord> = match job_id_opt {
        Some(jid) => {
            let Some(job) = jobs.iter().find(|j| j.job_id == jid) else {
                return Err(ha_operators::fsm::format_agent_error(
                    AgentErrorCode::InvalidInput,
                    &format!("当前任务 {} 下未找到托管作业 `{jid}`", ctx.task_id),
                ));
            };
            vec![job]
        }
        None => jobs.iter().collect(),
    };

    let has_running_target = targeted
        .iter()
        .any(|j| j.status == ManagedExecStatus::Running);
    let sig = format!(
        "turn={}:target={}:jobs={}",
        ctx.snap.turn_count,
        job_id_opt.unwrap_or("*"),
        targeted
            .iter()
            .map(|j| format!("{}:{:?}", j.job_id, j.status))
            .collect::<Vec<_>>()
            .join(",")
    );
    let repeated_same_turn = {
        let st = ctx.rt.read_state();
        st.managed_exec_last_poll_sig
            .get(ctx.task_id)
            .is_some_and(|prev| prev == &sig)
    };
    let poll_action = evaluate_exec_status_poll(ExecStatusPollFacts {
        has_running_target,
        repeated_same_turn_running_sig: repeated_same_turn,
    })
    .map_err(|e| ha_operators::fsm::format_agent_error(AgentErrorCode::OperationFailed, &e))?;

    if poll_action == ExecStatusPollAction::RejectIdleSpinPoll {
        return Err(ha_operators::fsm::format_agent_error(
            AgentErrorCode::OperationFailed,
            "后台托管命令仍在运行中且状态未发生变化，内核已挂载终结中断自动唤醒；禁止在同一轮重复调用 exec.status 空转轮询，请立即调用 turn.end(outcome=\"succeeded\") 休眠等待结果投递唤醒。",
        ));
    }
    ctx.rt
        .write_state()
        .managed_exec_last_poll_sig
        .insert(ctx.task_id.to_string(), sig);

    if let Some(jid) = job_id_opt {
        let job = jobs.into_iter().find(|j| j.job_id == jid).unwrap();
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
        let mut st = ctx.rt.write_state();
        st.managed_exec_last_poll_sig.remove(ctx.task_id);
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
        if let Err(_err) = tx.send(true) {
            // receiver already dropped
        }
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
        resolve_turn_tool_policy, TurnToolPolicyInput, DEFAULT_EXEC_SYNC_GRACE_MS,
        DEFAULT_MANAGED_EXEC_COALESCE_WINDOW_MS,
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
            if let Err(err) = std::fs::remove_dir_all(&preferred) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("[ha-runtime][managed_exec] remove preferred test dir failed: {err}");
                }
            }
            let path = if std::fs::create_dir_all(&preferred).is_ok() {
                preferred
            } else {
                let fallback = std::env::temp_dir()
                    .join("humanagent-managed-exec-tests")
                    .join(&suffix);
                if let Err(err) = std::fs::remove_dir_all(&fallback) {
                    if err.kind() != std::io::ErrorKind::NotFound {
                        eprintln!("[ha-runtime][managed_exec] remove fallback test dir failed: {err}");
                    }
                }
                std::fs::create_dir_all(&fallback).expect("create temp test dir");
                fallback
            };
            Self { path }
        }
    }

    impl Drop for TempExtDir {
        fn drop(&mut self) {
            if let Err(err) = std::fs::remove_dir_all(&self.path) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("[ha-runtime][managed_exec] cleanup temp dir failed: {err}");
                }
            }
        }
    }

    fn setup_runtime_and_task(
        name: &str,
        subagent_role: Option<SubagentRole>,
    ) -> (
        TempExtDir,
        TempExtDir,
        Arc<KernelRuntime>,
        String,
        String,
        String,
    ) {
        let data_tmp = TempExtDir::new(&format!("managed-exec-data-{name}"));
        let ws_tmp = TempExtDir::new(&format!("managed-exec-ws-{name}"));
        std::fs::create_dir_all(ws_tmp.path.join(".git")).expect("create .git marker");

        let mut cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(data_tmp.path.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let outer_seatbelt_blocks_nested = std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", "(version 1)(allow default)", "/usr/bin/true"])
            .status()
            .is_ok_and(|st| !st.success());
        if outer_seatbelt_blocks_nested {
            cfg.sandbox.mode = ha_types::SandboxMode::Unrestricted;
            cfg.sandbox.restricted_write_dirs.clear();
            cfg.sandbox.readonly_protected_dirs.clear();
        }
        let rt = KernelRuntime::new(cfg, true);
        if outer_seatbelt_blocks_nested {
            rt.write_state().sandbox_mode = ha_types::SandboxMode::Unrestricted;
        }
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
            turn_tool_calls_used: 0,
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
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    #[tokio::test]
    async fn single_track_exec_fast_sync_vs_lossless_auto_detach_and_poll_spin_guard() {
        let (_data_tmp, ws_tmp, rt, tid, _explicit_key, agent_key) =
            setup_runtime_and_task("single-track-auto", Some(SubagentRole::Worker));
        assert_eq!(rt.exec_sync_grace_ms(), DEFAULT_EXEC_SYNC_GRACE_MS);
        rt.set_exec_sync_grace_ms(150);

        let snap = rt.get_task(&tid).unwrap().snapshot;
        let (_abort_tx, mut abort_rx) = watch::channel(false);

        let fast_out = rt
            .execute_turn_tools(
                &tid,
                &snap,
                &agent_key,
                ConsoleAgentRole::Implicit,
                &ws_tmp.path,
                &worker_policy(),
                vec![mk_call(
                    "c-fast",
                    "exec_command",
                    BTreeMap::from([("command".into(), json!("echo fast-inline-ok"))]),
                )],
                &json!({}),
                &mut abort_rx,
                mk_turn_state(),
            )
            .await;
        let fast_msg = fast_out
            .state
            .messages
            .iter()
            .find(|m| m.tool_call_id.as_deref() == Some("c-fast"))
            .expect("fast result");
        assert!(fast_msg.content.contains("fast-inline-ok"));
        assert!(!fast_msg.content.contains("\"managed\": true"));
        assert!(
            rt.list_managed_exec_jobs(Some(&tid)).is_empty(),
            "fast command within grace window must create zero ManagedExecJob records"
        );

        let slow_out = rt
            .execute_turn_tools(
                &tid,
                &snap,
                &agent_key,
                ConsoleAgentRole::Implicit,
                &ws_tmp.path,
                &worker_policy(),
                vec![mk_call(
                    "c-auto-detach",
                    "exec_command",
                    BTreeMap::from([(
                        "command".into(),
                        json!("echo phase1-head && sleep 0.35 && echo phase2-tail-survived"),
                    )]),
                )],
                &json!({}),
                &mut abort_rx,
                mk_turn_state(),
            )
            .await;
        let detach_msg = slow_out
            .state
            .messages
            .iter()
            .find(|m| m.tool_call_id.as_deref() == Some("c-auto-detach"))
            .expect("auto-detach result");
        assert!(detach_msg.content.contains("\"managed\": true"));
        assert!(detach_msg.content.contains("\"autoDetached\": true"));
        assert!(detach_msg.content.contains("phase1-head"));
        assert_eq!(rt.list_managed_exec_jobs(Some(&tid)).len(), 1);

        let cur_snap = rt.get_task(&tid).unwrap().snapshot;
        let poll1 = rt
            .handle_kernel_tool(
                &tid,
                &cur_snap,
                &agent_key,
                &mk_call("p1", "exec.status", BTreeMap::new()),
                &[],
            )
            .await
            .unwrap();
        assert!(poll1.ok, "1st exec.status in turn must succeed: {}", poll1.output);
        let poll2 = rt
            .handle_kernel_tool(
                &tid,
                &cur_snap,
                &agent_key,
                &mk_call("p2", "exec.status", BTreeMap::new()),
                &[],
            )
            .await
            .unwrap();
        assert!(
            !poll2.ok && poll2.output.contains("禁止在同一轮重复调用 exec.status 空转轮询"),
            "2nd redundant exec.status in same turn while Running must be blocked: {}",
            poll2.output
        );

        let end_out = rt
            .execute_turn_tools(
                &tid,
                &cur_snap,
                &agent_key,
                ConsoleAgentRole::Implicit,
                &ws_tmp.path,
                &worker_policy(),
                vec![mk_call(
                    "c-sleep",
                    "turn.end",
                    BTreeMap::from([
                        ("outcome".into(), json!("succeeded")),
                        ("summary".into(), json!("休眠等待自动托管命令终结中断")),
                    ]),
                )],
                &json!({}),
                &mut abort_rx,
                mk_turn_state(),
            )
            .await;
        assert!(end_out.turn_ended);

        let delivered = wait_until(|| {
            rt.store
                .replay(&rt.store.journal_path(&tid))
                .iter()
                .any(|e| {
                    e.kind == "task.input"
                        && e.data.get("source").and_then(Value::as_str) == Some("managed_exec")
                })
        })
        .await;
        assert!(
            delivered,
            "auto-detached child must survive turn.end and deliver interrupt wake"
        );
        let input_text = rt
            .store
            .replay(&rt.store.journal_path(&tid))
            .into_iter()
            .find(|e| {
                e.kind == "task.input"
                    && e.data.get("source").and_then(Value::as_str) == Some("managed_exec")
            })
            .unwrap()
            .data["text"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            input_text.contains("phase1-head") && input_text.contains("phase2-tail-survived"),
            "both pre-detach and post-detach output must be preserved losslessly: {input_text}"
        );
    }

    #[tokio::test]
    async fn managed_exec_local_shell_sleeps_then_wakes_immediately_when_single_job_finishes() {
        let (_data_tmp, ws_tmp, rt, tid, _explicit_key, agent_key) =
            setup_runtime_and_task("single", Some(SubagentRole::Worker));
        assert_eq!(
            rt.managed_exec_coalesce_window_ms(),
            DEFAULT_MANAGED_EXEC_COALESCE_WINDOW_MS
        );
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

        let proj = rt.get_task(&tid).unwrap();
        assert_eq!(proj.snapshot.status, TaskStatus::Waiting);
        assert!(proj.waiting_on_managed_exec);
        assert_eq!(proj.running_managed_exec_count, 1);
        assert_eq!(proj.semantic_stage, "等待后台命令完成");
        assert!(!rt.is_agent_busy(&agent_key));
        let future_now = chrono::Utc::now() + chrono::Duration::seconds(900);
        assert!(!rt.detect_stalled_active_tasks_at(300, future_now).contains(&tid));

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
        rt.restarting_freeze.store(true, Ordering::Relaxed);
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
        drop(
            rt.execute_turn_tools(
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
            .await,
        );

        tokio::time::sleep(Duration::from_millis(250)).await;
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
                BTreeMap::from([
                    (
                        "command".into(),
                        json!(format!("sleep 30 && touch '{marker_str}'")),
                    ),
                    ("managed".into(), json!(true)),
                ]),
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
        drop(
            rt.execute_turn_tools(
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
            .await,
        );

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
        tokio::time::sleep(Duration::from_millis(120)).await;

        assert!(!rt.has_pending_managed_exec(&tid));
        let job = rt
            .list_managed_exec_jobs(Some(&tid))
            .into_iter()
            .find(|j| j.job_id == job_id)
            .unwrap();
        assert_eq!(job.status, ManagedExecStatus::Cancelled);
        assert!(job.delivered);
        assert!(
            !marker.exists(),
            "process group must be terminated before timer expires"
        );
        let managed_inputs = rt
            .store
            .replay(&rt.store.journal_path(&tid))
            .into_iter()
            .filter(|e| {
                e.kind == "task.input"
                    && e.data.get("source").and_then(Value::as_str) == Some("managed_exec")
            })
            .count();
        assert_eq!(
            managed_inputs, 0,
            "stopped task must not receive managed_exec wakeup"
        );
    }

    #[tokio::test]
    async fn managed_exec_boot_recovery_marks_running_interrupted_and_wakes_task() {
        let (data_tmp, ws_tmp, rt, tid, _explicit_key, agent_key) =
            setup_runtime_and_task("boot", Some(SubagentRole::Worker));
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
        drop(
            rt.execute_turn_tools(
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
            .await,
        );
        assert!(data_tmp.path.join("managed-exec-jobs.json").exists());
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

        let secret = "SUpErSeCrEtVault99";
        let ack_str = rt
            .execute_remote_exec_unified(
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
                true,
                ManagedExecWakePolicy::Each,
                Some(60),
            )
            .await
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
        assert!(
            !jobs_json.contains(secret),
            "managed-exec-jobs.json must never contain secret"
        );
        if let Ok(log_txt) = std::fs::read_to_string(&log_path) {
            assert!(!log_txt.contains(secret), "log file must redact secret");
        }
    }

    #[tokio::test]
    async fn drain_pipe_pump_aborts_stuck_background_descendant_pipe() {
        let mut cmd = Command::new("/bin/bash");
        cmd.arg("-c")
            .arg("sleep 30 & echo ready")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd.spawn().unwrap();
        let pid = child.id();
        let sink = LiveOutputCapture::new_in_memory(Vec::new());
        let mut out_pump = tokio::spawn(pump_pipe_to_capture(
            child.stdout.take(),
            Arc::clone(&sink),
            false,
        ));
        let mut err_pump = tokio::spawn(pump_pipe_to_capture(
            child.stderr.take(),
            Arc::clone(&sink),
            true,
        ));
        let _ignored = child.wait().await.unwrap();
        let t0 = std::time::Instant::now();
        drain_pipe_pump(&mut out_pump, 200).await;
        drain_pipe_pump(&mut err_pump, 200).await;
        let elapsed = t0.elapsed();
        if let Err(err) = stop_process_group(&mut child, pid).await {
            eprintln!("[ha-runtime][managed_exec] test cleanup stop_process_group failed: {err}");
        }
        assert!(
            elapsed < Duration::from_secs(1),
            "drain_pipe_pump hung for {elapsed:?} on descendant keeping stdout pipe open"
        );
        let (stdout, _) = sink.take_sync_streams().await;
        assert!(stdout.contains("ready"), "stdout should capture output before abort: {stdout:?}");
    }
}
