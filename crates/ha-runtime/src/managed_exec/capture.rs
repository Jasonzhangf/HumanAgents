use std::sync::Arc;
use super::*;
use super::exec_types::*;

pub(crate) const MAX_RETAINED_TERMINAL_JOBS: usize = 200;
pub(crate) const MAX_MANAGED_LOG_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const MAX_PREVIEW_BYTES: usize = 8 * 1024;

pub(crate) fn append_tail_preview(buf: &mut Vec<u8>, chunk: &[u8], limit: usize) {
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

pub(crate) struct InlineCaptureState {
    stdout: Vec<u8>,
    stdout_discarded: usize,
    stderr: Vec<u8>,
    stderr_discarded: usize,
    combined_log_seed: Vec<u8>,
}

impl InlineCaptureState {
    pub(crate) fn new() -> Self {
        Self { stdout: Vec::new(), stdout_discarded: 0, stderr: Vec::new(), stderr_discarded: 0, combined_log_seed: Vec::new(), }
    }

    pub(crate) fn push_bounded(dst: &mut Vec<u8>, discarded: &mut usize, bytes: &[u8], limit: usize) {
        if dst.len() < limit {
            let take = (limit - dst.len()).min(bytes.len());
            dst.extend_from_slice(&bytes[..take]);
            *discarded = discarded.saturating_add(bytes.len() - take);
        } else {
            *discarded = discarded.saturating_add(bytes.len());
        }
    }

    pub(crate) fn finalize_stream(mut buf: Vec<u8>, discarded: usize, limit: usize) -> String {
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

pub(crate) struct AttachedLogFile {
    file: tokio::fs::File,
    written_bytes: usize,
    truncated_noted: bool,
}

impl AttachedLogFile {
    pub(crate) async fn write_bounded(&mut self, bytes: &[u8]) {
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

pub(crate) struct LiveOutputCapture {
    inline: Mutex<Option<InlineCaptureState>>,
    log_file: Mutex<Option<AttachedLogFile>>,
    preview: Mutex<Vec<u8>>,
    secrets: Vec<String>,
}

impl LiveOutputCapture {
    pub(crate) fn new_in_memory(secrets: Vec<String>) -> Arc<Self> {
        Arc::new(Self {
            inline: Mutex::new(Some(InlineCaptureState::new())),
            log_file: Mutex::new(None),
            preview: Mutex::new(Vec::new()),
            secrets,
        })
    }

    pub(crate) async fn create_with_log_file(
        path: &std::path::Path,
        secrets: Vec<String>,
    ) -> Result<Arc<Self>, String> {
        let cap = Self::new_in_memory(secrets);
        cap.attach_log_file(path).await?;
        Ok(cap)
    }

    pub(crate) async fn attach_log_file(&self, path: &std::path::Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            ha_types::atomic_fs::ensure_dir(parent)
                .map_err(|e| format!("创建托管命令日志目录失败（{}）：{e}", parent.display()))?;
        }
        let file = tokio::fs::File::from_std(
            ha_types::atomic_fs::create_file(path)
                .map_err(|e| format!("创建托管命令日志文件失败（{}）：{e}", path.display()))?,
        );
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

    pub(crate) async fn append_chunk(&self, raw_text: &str, is_stderr: bool) {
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

    pub(crate) async fn append_note(&self, note: &str) {
        self.append_chunk(note, false).await;
    }

    pub(crate) async fn take_sync_streams(&self) -> (String, String) {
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

    pub(crate) async fn current_preview(&self) -> Option<String> {
        let prev = self.preview.lock().await;
        let text = String::from_utf8_lossy(&prev).trim().to_string();
        (!text.is_empty()).then_some(text)
    }

    pub(crate) async fn finish_preview(&self) -> Option<String> {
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

pub(crate) async fn pump_pipe_to_capture<R: tokio::io::AsyncRead + Unpin>(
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

pub(crate) async fn wait_for_abort_watch(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow() {
            return;
        }
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

pub(crate) const PIPE_DRAIN_AFTER_EXIT_MS: u64 = 500;

pub(crate) async fn drain_pipe_pump(pump: &mut tokio::task::JoinHandle<()>, max_wait_ms: u64) {
    if tokio::time::timeout(Duration::from_millis(max_wait_ms), &mut *pump)
        .await
        .is_err()
    {
        pump.abort();
    }
}

pub(crate) async fn wait_for_opt_abort_watch(rx: Option<&mut watch::Receiver<bool>>) {
    match rx {
        Some(r) => wait_for_abort_watch(r).await,
        None => std::future::pending::<()>().await,
    }
}

pub(crate) async fn await_child_phase1(
    child: &mut tokio::process::Child,
    wait_mode: ExecWaitMode,
    total_timeout_ms: u64,
    grace_ms: u64,
    turn_abort_rx: Option<&mut watch::Receiver<bool>>,
    wait_err_prefix: &str,
) -> Phase1WaitOutcome {
    match wait_mode {
        ExecWaitMode::ImmediateAsyncDetach => {
            let fast_grace = grace_ms.min(ha_operators::fsm::EXPLICIT_MANAGED_FAST_FAIL_GRACE_MS);
            if fast_grace == 0 {
                Phase1WaitOutcome::GraceElapsed
            } else {
                tokio::select! {
                    biased;
                    _ = wait_for_opt_abort_watch(turn_abort_rx) => Phase1WaitOutcome::TurnAborted,
                    _ = tokio::time::sleep(Duration::from_millis(fast_grace)) => Phase1WaitOutcome::GraceElapsed,
                    st = child.wait() => match st {
                        Ok(s) => Phase1WaitOutcome::Exited(s),
                        Err(e) => Phase1WaitOutcome::WaitError(format!("{wait_err_prefix}: {e}")),
                    },
                }
            }
        }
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

pub(crate) fn failed_local_tool_result(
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
