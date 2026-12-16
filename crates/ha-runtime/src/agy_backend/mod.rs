//! Owns AGY CLI turn execution, conversation reuse, and streamed result collection.
//! `run_agy_turn` coordinates `cli_args` construction and `stream_parse` decoding.
//! Adapts the external process to runtime task and journal semantics; AGY conversation
//! identifiers remain backend details rather than HumanAgent task identities.
use crate::KernelRuntime;
use ha_types::{
    KernelError, SandboxMode, TaskSnapshot,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

/// Creates an unlinked temporary file pre-populated with `line\n` and rewound to offset 0,
/// returning it as `Stdio` for child `stdin`.
///
/// Why not `Stdio::piped()` + `tokio::io::AsyncWriteExt::write_all`?
/// On macOS, POSIX pipes have a 16KB buffer and `tokio::process::ChildStdin` (`O_NONBLOCK` +
/// `kqueue` `EVFILT_WRITE`) enters a 100% CPU `write()` -> `EAGAIN` busy-spin whenever a large
/// (>16KB) prompt payload is written before `agy` drains stdin, and writing stdin before spawning
/// stdout/stderr readers can also deadlock the child process. Passing a pre-populated unlinked
/// file as `stdin` gives zero CPU overhead, arbitrary payload size, clean EOF, and zero leftover
/// temp files on disk.
pub(super) fn create_stdin_stdio_for_line(line: &str) -> Result<Stdio, String> {
    let fname = format!("ha-agy-stdin-{}.jsonl", uuid::Uuid::new_v4().simple());
    let path = std::env::temp_dir().join(fname);
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| format!("创建 agy stdin 临时文件失败：{e}"))?;
    #[cfg(unix)]
    let _ = std::fs::remove_file(&path);
    file.write_all(line.as_bytes())
        .and_then(|_| file.write_all(b"\n"))
        .and_then(|_| file.flush())
        .and_then(|_| file.seek(SeekFrom::Start(0)))
        .map_err(|e| format!("写入 agy stdin 临时文件失败：{e}"))?;
    Ok(Stdio::from(file))
}

mod cli_args;
mod stream_parse;
pub use cli_args::*;
pub use stream_parse::*;
/// The single failure exit for any turn whose directory bytes cannot be proven settled.
/// The reason keeps the original error; the note always states that the observed
/// differences were deliberately left out of this turn's delivery source.
fn unsettled_difference_error(reason: &str, note: &str) -> KernelError {
    KernelError::Invalid(format!("{reason}；文件差异不确定，未登记（{note}）"))
}

fn unregistered_changes_note(observed: &Result<Vec<ha_types::FileChangeRecord>, String>) -> String {
    match observed {
        Ok(changes) => format!("{} changed path(s) left unregistered", changes.len()),
        Err(e) => format!("observation failed: {e}"),
    }
}

/// The one cancellation reason. Classification and delivery both key off this text.
const CANCELLED_REASON: &str = "AGY 任务已被用户取消";

/// Stopping the CLI is a failure exit too: the original reason must survive, together with the
/// fact that the turn's file differences were never registered.
fn stop_failure_error(reason: &str, err: &std::io::Error) -> KernelError {
    unsettled_difference_error(
        &format!("{reason}；停止 AGY 失败: {err}"),
        "过程已被杀死，无法观测最后一次快照",
    )
}

/// One admitted CLI invocation. Retries keep the same payload and conversation.
pub(crate) struct AgyRequest {
    pub cwd: PathBuf,
    pub readonly: bool,
    pub payload: String,
    pub session_path: Option<PathBuf>,
    pub resume: Option<AgySessionRecord>,
}

fn take_flushed_agy_text(
    buf: &mut String,
    pending_model_timing: &mut Option<Value>,
) -> Option<BTreeMap<String, Value>> {
    if buf.trim().is_empty() {
        buf.clear();
        return None;
    }
    let text = std::mem::take(buf);
    let mut m = BTreeMap::new();
    m.insert("text".into(), Value::String(text));
    if let Some(mt) = pending_model_timing.take() {
        m.insert("modelTiming".into(), mt);
    }
    Some(m)
}

impl KernelRuntime {
    fn flush_agy_step_text(
        &self,
        task_id: &str,
        buf: &mut String,
        pending_model_timing: &mut Option<Value>,
    ) {
        if let Some(entry) = take_flushed_agy_text(buf, pending_model_timing) {
            if let Err(err) = self
                .store
                .append(&self.store.journal_path(task_id), "model.text", entry)
            {
                eprintln!("[ha-runtime][agy] failed to append model.text for {task_id}: {err}");
            }
            self.broadcast_update("model.text", json!({ "taskId": task_id }));
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn run_agy_turn(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        provider_id: &str,
        model: &str,
        prompt_mode: &str,
        effort: Option<&str>,
        request: &AgyRequest,
        abort_rx: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<AgyTurnOutput, KernelError> {
        let bin = resolve_agy_binary().map_err(KernelError::Invalid)?;
        let is_turbo = self.read_state().sandbox_mode == SandboxMode::Turbo;
        let conversation = request.resume.as_ref().map(|r| r.conversation_id.as_str());
        let (out, context_tokens) = self.run_agy_turn_once(
            &bin, &request.cwd, task_id, snap, holder, provider_id, model, effort,
            request.readonly, is_turbo, prompt_mode, conversation, &request.payload, abort_rx,
        ).await?;
        if let (Some(path), Some(cid)) = (
            &request.session_path,
            out.conversation_id.as_ref().filter(|id| !id.trim().is_empty()),
        ) {
            ha_store::write_json_document(path, &AgySessionRecord {
                conversation_id: cid.clone(),
                model: out.effective_model.clone(),
                prompt_mode: prompt_mode.to_string(),
                cwd: request.cwd.display().to_string(),
                cumulative_tokens: context_tokens,
                turn_count: request.resume.as_ref().map_or(0, |r| r.turn_count).saturating_add(1),
                updated_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                last_task_id: Some(task_id.to_string()),
                provider_id: provider_id.to_owned(),
                readonly: request.readonly,
            }).unwrap_or_else(|err| {
                // The CLI has already completed. Replaying it could duplicate tool effects.
                eprintln!("保存 AGY 会话失败 ({task_id}): {err}");
            });
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_agy_turn_once(
        self: &Arc<Self>,
        bin: &std::path::Path,
        cwd: &std::path::Path,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        provider_id: &str,
        model: &str,
        effort: Option<&str>,
        is_readonly_role: bool,
        is_turbo: bool,
        prompt_mode: &str,
        resume_conversation_id: Option<&str>,
        prompt_payload: &str,
        abort_rx: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<(AgyTurnOutput, u64), KernelError> {
        let started = std::time::Instant::now();
        let (agy_agent_cat, agy_work_role) = crate::stats::classify_task_agent_and_role(holder, snap);
        let holder_proj = ha_types::project_id_from_agent_key(holder);
        let agy_project_id = if !holder_proj.is_empty()
            && !ha_types::is_global_project(holder_proj)
            && holder_proj != "framework-monitor"
        {
            holder_proj.to_string()
        } else {
            snap.project_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| ha_types::canonical_project_id(s).to_string())
                .unwrap_or_else(|| holder_proj.to_string())
        };
        let emit_usage_record = |eff_model: &str, u: &AgyUsage, latency_ms: u64| {
            let now_utc = chrono::Utc::now();
            self.record_model_usage(&ha_operators::stats_op::UsageLedgerRecord {
                ts: now_utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                ts_ms: now_utc.timestamp_millis(),
                provider_id: provider_id.to_string(),
                key_id: "agy-cli".to_string(),
                model: eff_model.to_string(),
                project_id: agy_project_id.clone(),
                agent_key: holder.to_string(),
                agent_category: agy_agent_cat.to_string(),
                work_role: agy_work_role.to_string(),
                task_id: Some(task_id.to_string()),
                ok: true,
                error_code: None,
                input_tokens: u.input_tokens,
                output_tokens: u.output_tokens,
                cached_input_tokens: u.cached_input_tokens,
                total_tokens: u.total_tokens,
                latency_ms,
            });
        };
        let line = json!({
            "event": "user",
            "message": { "role": "user", "content": prompt_payload }
        })
        .to_string();
        let stdin_stdio = create_stdin_stdio_for_line(&line).map_err(KernelError::Invalid)?;
        // Real delivery sources come from observed filesystem state around the subprocess run,
        // through the same snapshot operator the shell tools use. AGY's own `file_change_path`
        // report is never used as evidence: a path hint is not a proven change.
        let effective_sandbox = self
            .resolve_effective_permission_view(
                snap.agent_key.as_deref().or(Some(holder)),
                snap.project_id.as_deref(),
                Some(cwd),
                snap.subagent_role,
                snap.is_design_member(),
                &snap.write_scope,
                &snap.approved_extra_paths,
            )
            .effective_sandbox;
        let before_snapshot =
            ha_operators::tool_ops::snapshot_workspace(cwd, &effective_sandbox).map_err(KernelError::Invalid)?;

        let mut cmd = Command::new(bin);
        cmd.current_dir(cwd)
            .args(build_agy_turn_args(
                model,
                effort,
                is_readonly_role,
                is_turbo,
                prompt_mode,
                resume_conversation_id,
            ))
            .stdin(stdin_stdio)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd
            .spawn()
            .map_err(|e| KernelError::Invalid(format!("启动 agy CLI 失败：{e}")))?;

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| KernelError::Invalid("agy stdout pipe 不可用".into()))?;
        let stderr = child.stderr.take();
        let stderr_handle = tokio::spawn(async move {
            let mut buf = String::new();
            if let Some(mut err_pipe) = stderr {
                use tokio::io::AsyncReadExt;
                let _ = err_pipe.read_to_string(&mut buf).await;
            }
            buf
        });

        let mut reader = BufReader::new(stdout).lines();
        let mut conversation_id: Option<String> = resume_conversation_id.map(ToString::to_string);
        let mut effective_model = model.to_string();
        let mut final_response = None;
        let mut streamed_text = String::new();
        let mut step_text_buf = String::new();
        let mut usage_acc = AgyUsageAccumulator::default();
        let mut result_error: Option<String> = None;
        let mut seen_tool_calls: HashSet<String> = HashSet::new();
        let mut pending_model_timing: Option<Value> = None;

        loop {
            tokio::select! {
                _ = abort_rx.changed() => {
                    if *abort_rx.borrow() {
                        // Streamed text stays in the journal; the cancellation reason and the
                        // fact that this turn registered no delivery source survive the exit.
                        self.flush_agy_step_text(task_id, &mut step_text_buf, &mut pending_model_timing);
                        result_error = Some(CANCELLED_REASON.into());
                        child.kill().await.map_err(|e| stop_failure_error(CANCELLED_REASON, &e))?;
                        break;
                    }
                }
                next_line = reader.next_line() => {
                    match next_line {
                        Ok(Some(line)) => {
                            let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
                                continue;
                            };
                            if let Some(cid) = v.get("conversation_id").and_then(|x| x.as_str()) {
                                conversation_id = Some(cid.to_string());
                            }
                            match classify_agy_jsonl_event(&v) {
                                Some(AgyJsonlEventKind::Init) => {
                                    if let Some(m) = v.get("init").and_then(|o| o.get("model")).and_then(|x| x.as_str()) {
                                        effective_model = m.to_string();
                                        if !effective_model.eq_ignore_ascii_case(model) {
                                            let reason = format!("AGY init.model 不一致：请求={model}，实际={effective_model}");
                                            child.kill().await.map_err(|e| stop_failure_error(&reason, &e))?;
                                            result_error = Some(reason);
                                            break;
                                        }
                                    }
                                }
                                Some(AgyJsonlEventKind::StepUpdate) => {
                                    if let Some(su) = v.get("step_update") {
                                        if let Some(tool_ev) = extract_agy_tool_step_event(su) {
                                            if seen_tool_calls.insert(tool_ev.call_id.clone()) {
                                                self.flush_agy_step_text(task_id, &mut step_text_buf, &mut pending_model_timing);
                                                let mut cm = BTreeMap::new();
                                                cm.insert("callId".into(), Value::String(tool_ev.call_id.clone()));
                                                cm.insert("name".into(), Value::String(tool_ev.tool_name.clone()));
                                                cm.insert("arguments".into(), tool_ev.parameters.clone());
                                                cm.insert("backend".into(), Value::String("agy".into()));
                                                if let Err(err) = self.store.append(
                                                    &self.store.journal_path(task_id),
                                                    "tool.call",
                                                    cm,
                                                ) {
                                                    eprintln!(
                                                        "[ha-runtime][agy] failed to append tool.call ({}) for {task_id}: {err}",
                                                        tool_ev.tool_name
                                                    );
                                                }
                                                self.broadcast_update(
                                                    "tool.started",
                                                    json!({ "taskId": task_id, "name": tool_ev.tool_name }),
                                                );
                                            }
                                            if matches!(
                                                tool_ev.state,
                                                AgyToolStepState::Done | AgyToolStepState::Error
                                            ) {
                                                let ok = tool_ev.state == AgyToolStepState::Done;
                                                let output_preview = if ok {
                                                    if let Some(ref p) = tool_ev.file_change_path {
                                                        format!("AGY 工具 `{}` 已完成（{}）", tool_ev.tool_name, p)
                                                    } else {
                                                        format!("AGY 工具 `{}` 已完成", tool_ev.tool_name)
                                                    }
                                                } else {
                                                    tool_ev
                                                        .error_message
                                                        .clone()
                                                        .unwrap_or_else(|| format!("AGY 工具 `{}` 执行失败", tool_ev.tool_name))
                                                };
                                                let mut rm = BTreeMap::new();
                                                rm.insert("callId".into(), Value::String(tool_ev.call_id.clone()));
                                                rm.insert("name".into(), Value::String(tool_ev.tool_name.clone()));
                                                rm.insert("ok".into(), Value::Bool(ok));
                                                rm.insert("durationMs".into(), Value::from(tool_ev.duration_ms));
                                                rm.insert("output".into(), Value::String(output_preview));
                                                rm.insert("backend".into(), Value::String("agy".into()));
                                                if let Some(mt) = pending_model_timing.take() {
                                                    rm.insert("modelTiming".into(), mt);
                                                }
                                                if let Err(err) = self.store.append(
                                                    &self.store.journal_path(task_id),
                                                    "tool.result",
                                                    rm,
                                                ) {
                                                    eprintln!(
                                                        "[ha-runtime][agy] failed to append tool.result ({}) for {task_id}: {err}",
                                                        tool_ev.tool_name
                                                    );
                                                }
                                                self.broadcast_update(
                                                    "tool.completed",
                                                    json!({ "taskId": task_id, "name": tool_ev.tool_name }),
                                                );
                                            }
                                        }
                                        if let Some(delta) = su.get("text_delta").and_then(|x| x.as_str()) {
                                            if !delta.is_empty() {
                                                streamed_text.push_str(delta);
                                                step_text_buf.push_str(delta);
                                            }
                                        }
                                        let step_state_str = su
                                            .get("state")
                                            .and_then(|x| x.as_str())
                                            .unwrap_or("");
                                        if let Some(u) = su.get("usage") {
                                            let step_idx = su.get("step_index").and_then(|x| x.as_u64());
                                            if let Some(step_key) = usage_acc.record_step_usage(step_idx, u) {
                                                if step_state_str.is_empty()
                                                    || step_state_str.eq_ignore_ascii_case("DONE")
                                                    || step_state_str.eq_ignore_ascii_case("ERROR")
                                                {
                                                    if let Some(step_usage) =
                                                        usage_acc.take_step_usage_for_ledger(step_key)
                                                    {
                                                        let step_latency_ms = su
                                                            .get("duration_seconds")
                                                            .and_then(|v| v.as_f64())
                                                            .map(|s| (s.max(0.0) * 1000.0).round() as u64)
                                                            .unwrap_or(0);
                                                        let cache_hit_rate = if step_usage.input_tokens > 0 {
                                                            Some(
                                                                ((step_usage.cached_input_tokens as f64
                                                                    / step_usage.input_tokens as f64)
                                                                    * 1000.0)
                                                                    .round()
                                                                    / 10.0,
                                                            )
                                                        } else {
                                                            None
                                                        };
                                                        let tokens_per_sec = if step_latency_ms > 0
                                                            && step_usage.output_tokens > 0
                                                        {
                                                            Some(
                                                                ((step_usage.output_tokens as f64
                                                                    / (step_latency_ms as f64 / 1000.0))
                                                                    * 10.0)
                                                                    .round()
                                                                    / 10.0,
                                                            )
                                                        } else {
                                                            None
                                                        };
                                                        pending_model_timing = Some(json!({
                                                            "durationMs": step_latency_ms,
                                                            "outputTokens": step_usage.output_tokens,
                                                            "tokensPerSec": tokens_per_sec,
                                                            "cacheHitRate": cache_hit_rate,
                                                            "model": effective_model,
                                                        }));
                                                        emit_usage_record(
                                                            &effective_model,
                                                            &step_usage,
                                                            step_latency_ms,
                                                        );
                                                    }
                                                }
                                            }
                                        }
                                        if step_state_str.eq_ignore_ascii_case("DONE")
                                            || step_state_str.eq_ignore_ascii_case("ERROR")
                                        {
                                            self.flush_agy_step_text(task_id, &mut step_text_buf, &mut pending_model_timing);
                                        }
                                    }
                                }
                                Some(AgyJsonlEventKind::Result) => {
                                    self.flush_agy_step_text(task_id, &mut step_text_buf, &mut pending_model_timing);
                                    if let Some(res) = v.get("result") {
                                        if let Some(u) = res.get("usage") {
                                            usage_acc.record_result_usage(u);
                                        }
                                        let st = res.get("status").and_then(|s| s.as_str()).unwrap_or("");
                                        if st.eq_ignore_ascii_case("SUCCESS") {
                                            final_response = Some(res.get("response").and_then(|r| r.as_str())
                                                .unwrap_or_default().to_owned());
                                        } else {
                                            result_error = res
                                                .get("error")
                                                .and_then(|e| e.as_str())
                                                .or_else(|| res.get("response").and_then(|r| r.as_str()))
                                                .map(ToString::to_string)
                                                .or_else(|| Some(format!("AGY 返回状态 {st}")));
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        Ok(None) => break,
                        Err(e) => {
                            result_error = Some(format!("读取 AGY 输出流失败：{e}"));
                            break;
                        }
                    }
                }
            }
        }
        self.flush_agy_step_text(task_id, &mut step_text_buf, &mut pending_model_timing);

        let observe = || {
            ha_operators::tool_ops::snapshot_workspace(cwd, &effective_sandbox)
                .and_then(|after| ha_operators::tool_ops::diff_snapshots(&before_snapshot, &after))
        };
        let status = match child.wait().await {
            Ok(status) => status,
            Err(e) => {
                let observed = observe();
                return Err(unsettled_difference_error(
                    &format!("等待 AGY 退出失败 {e}"),
                    &unregistered_changes_note(&observed),
                ));
            }
        };
        let stderr_text = stderr_handle.await.unwrap_or_default();
        let fallback_latency_ms = started.elapsed().as_millis() as u64;
        for rem_usage in usage_acc.drain_unemitted_usage() {
            emit_usage_record(&effective_model, &rem_usage, fallback_latency_ms);
        }
        let process_error = result_error.or_else(|| (!status.success()).then(||
            format!("AGY 进程异常退出（{status}）{}", stderr_text.trim())));
        let observed = observe();
        // Every failure exit keeps its original reason and states that the observed
        // differences were left unregistered. The bytes only become this turn's delivery
        // source on the single success exit below.
        let changes = match (process_error, observed) {
            (Some(reason), observed) => return Err(unsettled_difference_error(
                &reason, &unregistered_changes_note(&observed))),
            (None, Err(e)) => return Err(unsettled_difference_error(
                "AGY 单轮执行已完成，但差异采集失败", &format!("observation failed: {e}"))),
            (None, Ok(changes)) => changes,
        };
        let unregistered = format!("{} changed path(s) left unregistered", changes.len());
        let final_response = final_response.ok_or_else(||
            unsettled_difference_error("AGY 输出流缺少成功结束事件", &unregistered))?;
        let response_text = if !final_response.trim().is_empty() { final_response } else { streamed_text };
        if response_text.trim().is_empty() {
            return Err(unsettled_difference_error("AGY 未返回有效正文结果", &unregistered));
        }

        let ctx_tokens = usage_acc.context_window_tokens();
        Ok((
            AgyTurnOutput {
                response_text,
                conversation_id,
                effective_model,
                file_changes: changes,
            },
            ctx_tokens,
        ))
    }
}

#[cfg(test)]
mod tests {
    use crate::CreateTrustLevel;
    use super::*;
    use super::cli_args::build_agy_probe_args;
    use ha_operators::retry_op::RetryError;
    use ha_types::{SubagentRole, TaskStatus};
    use ha_config::{resolve_kernel_config, ConfigOverrides, ProviderPoolEntry};
    use ha_operators::task_ops::TaskCreateInput;

    /// Creates an isolated directory holding one fixture CLI script. The runtime resolves the
    /// binary from this explicit path, so a developer machine's real `agy` is never invoked.
    #[cfg(unix)]
    fn fixture_cli(tag: &str, body: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("ha-agy-once-{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(root.join("ws")).unwrap();
        let cli = root.join("agy");
        std::fs::write(&cli, body).unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
        (root, cli)
    }

    /// `resolve_agy_binary` reads one process-wide variable, so each scenario re-executes this
    /// test binary on its own instead of mutating the state of a shared test process.
    #[cfg(unix)]
    fn in_isolated_process(test_name: &str) -> bool {
        if std::env::var_os("HA_AGY_ONCE_CHILD").is_some() {
            return true;
        }
        assert!(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &format!("agy_backend::tests::{test_name}"), "--nocapture"])
                .env("HA_AGY_ONCE_CHILD", "1")
                .status()
                .unwrap()
                .success(),
            "the isolated single-turn scenario must pass"
        );
        false
    }

    /// Runs exactly one turn of `run_agy_turn` and returns both its result and the delivery
    /// source vector the turn loop would hand to a failed checkpoint.
    #[cfg(unix)]
    async fn run_one_turn(root: &std::path::Path, cli: &std::path::Path, cancel_after: Option<std::time::Duration>)
        -> (Result<AgyTurnOutput, KernelError>, Vec<ha_types::FileChangeRecord>) {
        std::env::set_var("HUMANAGENT_AGY_BIN", cli);
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(root.join("data")),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let task = rt.create_task(TaskCreateInput {
            title: "AGY single turn".into(),
            directive: "Report the outcome".into(),
            agent_key: Some("test:implicit".into()),
            initial_owner: Some("test:implicit".into()),
            workspace_cwd: Some(root.join("ws").display().to_string()),
            ..Default::default()
        }, false, CreateTrustLevel::Internal).unwrap().snapshot;
        let request = AgyRequest {
            cwd: root.join("ws"),
            readonly: false,
            payload: "do it".into(),
            session_path: None,
            resume: None,
        };
        let (tx, mut abort_rx) = tokio::sync::watch::channel(false);
        let runner = rt.run_agy_turn(
            &task.task_id, &task, "test:implicit", "fixture", "fixture", "native", None,
            &request, &mut abort_rx,
        );
        let cancel = async move {
            if let Some(after) = cancel_after {
                tokio::time::sleep(after).await;
                let _ = tx.send(true);
            }
        };
        let (out, ()) = tokio::join!(runner, cancel);
        // Nothing else may register the source: an error must leave this vector empty.
        let changes = out.as_ref().map(|ok| ok.file_changes.clone()).unwrap_or_default();
        (out, changes)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn agy_turn_without_success_event_registers_no_delivery_source() {
        if !in_isolated_process("agy_turn_without_success_event_registers_no_delivery_source") {
            return;
        }
        let (root, cli) = fixture_cli("no-result", r#"#!/bin/sh
cat >/dev/null
mkdir -p src
printf 'changed\n' > src/change.rs
echo '{"event":"step_update","step_update":{"step_index":2,"state":"DONE","step_type":"tool","tool_name":"write_file","tool_info":{"name":"write_file","parameters":{"Path":"src/change.rs"}}}}'
exit 0
"#);
        let (out, changes) = run_one_turn(&root, &cli, None).await;
        assert_eq!(std::fs::read(root.join("ws/src/change.rs")).unwrap(), b"changed\n");
        let err = out.expect_err("a run without a result event must fail");
        assert!(err.to_string().contains("缺少成功结束事件"), "{err}");
        assert!(err.to_string().contains("文件差异不确定，未登记"), "{err}");
        assert!(changes.is_empty(), "no source may be registered: {changes:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn agy_turn_with_empty_success_text_registers_no_delivery_source() {
        if !in_isolated_process("agy_turn_with_empty_success_text_registers_no_delivery_source") {
            return;
        }
        let (root, cli) = fixture_cli("empty", r#"#!/bin/sh
cat >/dev/null
mkdir -p src
printf 'changed\n' > src/change.rs
echo '{"event":"result","result":{"status":"SUCCESS","response":""}}'
"#);
        let (out, changes) = run_one_turn(&root, &cli, None).await;
        assert_eq!(std::fs::read(root.join("ws/src/change.rs")).unwrap(), b"changed\n");
        let err = out.expect_err("a SUCCESS result without body must fail");
        assert!(err.to_string().contains("未返回有效正文结果"), "{err}");
        assert!(err.to_string().contains("文件差异不确定，未登记"), "{err}");
        assert!(changes.is_empty(), "no source may be registered: {changes:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn agy_cancelled_turn_keeps_reason_and_registers_no_delivery_source() {
        if !in_isolated_process("agy_cancelled_turn_keeps_reason_and_registers_no_delivery_source") {
            return;
        }
        let (root, cli) = fixture_cli("cancel", r#"#!/bin/sh
cat >/dev/null
mkdir -p src
printf 'cancelled\n' > src/change.rs
exec sleep 60
"#);
        let (out, changes) = run_one_turn(&root, &cli, Some(std::time::Duration::from_millis(300))).await;
        let err = out.expect_err("a cancelled turn must fail");
        assert!(err.to_string().contains(CANCELLED_REASON), "{err}");
        assert!(err.to_string().contains("文件差异不确定，未登记"), "{err}");
        let classified = classify_agy_error(&err, true);
        assert_eq!((classified.code.as_str(), classified.retryable), ("task.aborted", false));
        assert!(classified.message.contains(CANCELLED_REASON), "{}", classified.message);
        assert!(changes.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn build_agy_probe_args_uses_duration_unit_for_print_timeout() {
        let args = build_agy_probe_args("gemini-4-neon", Some("medium"));
        let idx = args
            .iter()
            .position(|a| a == "--print-timeout")
            .expect("missing --print-timeout flag");
        assert_eq!(args.get(idx + 1).map(String::as_str), Some("30s"));
        assert!(args.iter().any(|a| a == "--effort"));
        assert!(args.iter().any(|a| a == "medium"));

        let embedded = build_agy_probe_args("gemini-4-neon-medium", Some("medium"));
        assert!(!embedded.iter().any(|a| a == "--effort"));
    }

    #[test]
    fn parse_agy_endpoint_marker_distinguishes_modes_and_effort() {
        assert_eq!(
            parse_agy_endpoint_marker("agy://native?effort=high"),
            Some(("native".to_string(), Some("high".to_string())))
        );
        assert_eq!(
            parse_agy_endpoint_marker("agy://humanagent?effort=medium"),
            Some(("humanagent".to_string(), Some("medium".to_string())))
        );
        assert_eq!(
            parse_agy_endpoint_marker("agy://other"),
            Some(("humanagent".to_string(), None))
        );
        assert_eq!(parse_agy_endpoint_marker("http://127.0.0.1:4444"), None);
    }

    #[test]
    fn should_auto_close_respects_kernel_tool_transitions_and_live_children() {
        use ha_operators::fsm::object_coupling_table::{output_disposition, OutputDisposition};
        let dir = std::env::temp_dir().join(format!(
            "ha-agy-close-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let created = rt
            .create_task(
                TaskCreateInput {
                    title: "AGY close check".into(),
                    directive: "Check auto close rules".into(),
                    ..Default::default()
                },
                false,
            CreateTrustLevel::Internal,
            )
            .unwrap();
        let mut snap = created.snapshot;
        snap.status = TaskStatus::Running;
        snap.current_owner = Some("gp-mvp:ceo".to_string());

        assert_eq!(output_disposition(&snap, "gp-mvp:ceo", false), OutputDisposition::CheckAuthority);
        assert_eq!(output_disposition(&snap, "gp-mvp:ceo", true), OutputDisposition::FinishDelegated);

        let mut handed_off = snap.clone();
        handed_off.current_owner = Some("proj-a:explicit".to_string());
        assert_eq!(output_disposition(&handed_off, "gp-mvp:ceo", false), OutputDisposition::Preserve);

        for non_closing_status in [
            TaskStatus::Waiting,
            TaskStatus::Blocked,
            TaskStatus::ReadyForReview,
            TaskStatus::Succeeded,
            TaskStatus::Stopped,
            TaskStatus::Failed,
        ] {
            let mut s = snap.clone();
            s.status = non_closing_status;
            assert_eq!(output_disposition(&s, "gp-mvp:ceo", false), OutputDisposition::Preserve);
            assert_eq!(output_disposition(&s, "gp-mvp:ceo", true), OutputDisposition::Preserve);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn provider_pool_config_exposes_agy_prompt_mode() {
        let dir = std::env::temp_dir().join(format!(
            "ha-agy-pool-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let view = rt
            .upsert_provider_pool_entry(ProviderPoolEntry {
                id: "agy-native-test".into(),
                kind: "agy".into(),
                label: Some("AGY Native".into()),
                enabled: true,
                protocol: None,
                base_url: None,
                api_key: None,
                profile: None,
                model: Some("gemini-4-neon-medium".into()),
                models: vec!["gemini-4-neon-medium".into()],
                headers: BTreeMap::new(),
                effort: Some("medium".into()),
                prompt_mode: Some("native".into()),
                custom_system_prompt: None,
                timeout_ms: None,
                first_response_timeout_ms: 45_000,
            })
            .unwrap();
        let pool = view
            .get("pool")
            .and_then(|v| v.as_array())
            .expect("pool array");
        let entry = pool
            .iter()
            .find(|e| e.get("id").and_then(|v| v.as_str()) == Some("agy-native-test"))
            .expect("agy-native-test entry");
        assert_eq!(
            entry.get("promptMode").and_then(|v| v.as_str()),
            Some("native")
        );
        assert_eq!(
            entry.get("firstResponseTimeoutMs").and_then(|v| v.as_u64()),
            Some(45_000)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_agy_turn_args_enforces_hard_readonly_deny_settings() {
        let ro_args = build_agy_turn_args(
            "gemini-4-neon-medium",
            Some("medium"),
            true,
            true,
            "humanagent",
            None,
        );
        assert!(ro_args.iter().any(|a| a == "--settings"));
        assert!(ro_args.iter().any(|a| a == AGY_READONLY_SETTINGS_JSON));
        assert!(!ro_args.iter().any(|a| a == "--dangerously-skip-permissions"));
        assert!(!ro_args.iter().any(|a| a == "plan"));
        assert!(ro_args.iter().any(|a| a == "--disable-slash-commands"));
        assert!(!ro_args.iter().any(|a| a == "--conversation"));

        let worker_turbo = build_agy_turn_args(
            "gemini-4-neon-medium",
            None,
            false,
            true,
            "native",
            Some("cid-123"),
        );
        assert!(worker_turbo.iter().any(|a| a == "auto"));
        assert!(worker_turbo.iter().any(|a| a == "--dangerously-skip-permissions"));
        assert!(!worker_turbo.iter().any(|a| a == "--disable-slash-commands"));
        assert!(!worker_turbo.iter().any(|a| a == "--settings"));
        let cid_idx = worker_turbo
            .iter()
            .position(|a| a == "--conversation")
            .expect("missing --conversation flag");
        assert_eq!(worker_turbo.get(cid_idx + 1).map(String::as_str), Some("cid-123"));
    }

    #[test]
    fn agy_usage_accumulator_sums_per_step_and_includes_cache_read_in_input() {
        let mut acc = AgyUsageAccumulator::default();
        // Simulated resumed turn (Turn 2): step_update reports per-step uncached + cached,
        // while result.usage reports cumulative totals across Turn 1 + Turn 2.
        acc.record_step_usage(
            Some(1),
            &json!({ "input_tokens": 2286, "output_tokens": 22, "cache_read_tokens": 24201 }),
        );
        // Repeated update for same step_index must not double-count.
        acc.record_step_usage(
            Some(1),
            &json!({ "input_tokens": 2286, "output_tokens": 22, "cache_read_tokens": 24201 }),
        );
        acc.record_result_usage(&json!({
            "input_tokens": 28536,
            "output_tokens": 49,
            "cache_read_tokens": 24201,
            "total_tokens": 28585
        }));

        let drained = acc.drain_unemitted_usage();
        assert_eq!(drained.len(), 1);
        let usage = &drained[0];
        assert_eq!(usage.input_tokens, 26_487);
        assert_eq!(usage.cached_input_tokens, 24_201);
        assert_eq!(usage.output_tokens, 22);
        assert_eq!(usage.total_tokens, 26_509);
        assert!(usage.cached_input_tokens <= usage.input_tokens);
        assert_eq!(acc.context_window_tokens(), 26_509);
    }

    #[test]
    fn agy_usage_accumulator_emits_each_step_once_and_flushes_remainder_without_double_counting() {
        let mut acc = AgyUsageAccumulator::default();
        let k1 = acc
            .record_step_usage(
                Some(1),
                &json!({ "input_tokens": 23000, "output_tokens": 120, "cache_read_tokens": 0 }),
            )
            .expect("step 1 key");
        let u1 = acc.take_step_usage_for_ledger(k1).expect("emit step 1");
        assert_eq!(u1.input_tokens, 23_000);
        assert_eq!(u1.cached_input_tokens, 0);
        // Duplicate DONE for step 1 must not double-emit.
        assert!(acc.take_step_usage_for_ledger(k1).is_none());

        // Step 2 recorded while ACTIVE (not yet emitted), then result.usage arrives.
        let _k2 = acc
            .record_step_usage(
                Some(2),
                &json!({ "input_tokens": 1500, "output_tokens": 80, "cache_read_tokens": 22500 }),
            )
            .expect("step 2 key");
        acc.record_result_usage(&json!({
            "input_tokens": 24500,
            "output_tokens": 200,
            "cache_read_tokens": 22500
        }));

        let remaining = acc.drain_unemitted_usage();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].input_tokens, 24_000);
        assert_eq!(remaining[0].cached_input_tokens, 22_500);
        assert_eq!(remaining[0].output_tokens, 80);
        // Subsequent drain must be empty.
        assert!(acc.drain_unemitted_usage().is_empty());

        // Fallback when only result.usage is present.
        let mut fallback = AgyUsageAccumulator::default();
        fallback.record_result_usage(&json!({
            "input_tokens": 2000,
            "output_tokens": 50,
            "cache_read_tokens": 18000
        }));
        let fb = fallback.drain_unemitted_usage();
        assert_eq!(fb.len(), 1);
        assert_eq!(fb[0].input_tokens, 20_000);
        assert_eq!(fb[0].cached_input_tokens, 18_000);
    }

    #[test]
    fn agy_session_record_reuses_matching_session_and_rotates_on_drift_or_limit() {
        let dir = std::env::temp_dir().join(format!(
            "ha-agy-session-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ceo_scope = resolve_agy_session_scope("global:ceo", "task-1", false, None);
        assert_eq!(ceo_scope, AgySessionScope::Agent("global:ceo"));
        assert_eq!(
            resolve_agy_session_scope("proj-a:explicit", "task-2", false, None),
            AgySessionScope::Agent("proj-a:explicit")
        );
        assert_eq!(
            resolve_agy_session_scope("proj-a:implicit", "task-3", false, None),
            AgySessionScope::Task("task-3")
        );
        assert_eq!(
            resolve_agy_session_scope("proj-a:explicit", "task-4", true, Some(SubagentRole::Worker)),
            AgySessionScope::Task("task-4")
        );

        let rec = AgySessionRecord {
            provider_id: "test-agy".into(),
            readonly: true,
            conversation_id: "cid-abc".into(),
            model: "gemini-4-hydrogen-medium".into(),
            prompt_mode: "native".into(),
            cwd: "/tmp/repo".into(),
            cumulative_tokens: 42_000,
            turn_count: 2,
            updated_at: "2026-12-06T00:00:00Z".into(),
            last_task_id: Some("task-1".into()),
        };
        let path = agy_session_path(&dir, ceo_scope);
        ha_store::write_json_document(&path, &rec).unwrap();

        // Next task on the same CEO agent resolves to the same persistent Agent scope and reuses cid-abc.
        let ceo_next_task_scope = resolve_agy_session_scope("global:ceo", "task-2", false, None);
        let loaded = load_reusable_agy_session(
            &agy_session_path(&dir, ceo_next_task_scope),
            "gemini-4-hydrogen-medium",
            "native",
            "/tmp/repo",
            "test-agy",
            true,
        ).unwrap();
        assert_eq!(loaded, Some(rec.clone()));

        for (model, mode, cwd, provider, readonly) in [
            ("claude-opus-5-5-medium", "native", "/tmp/repo", "test-agy", true),
            (rec.model.as_str(), "humanagent", "/tmp/repo", "test-agy", true),
            (&rec.model, "native", "/tmp/other", "test-agy", true),
            (&rec.model, "native", "/tmp/repo", "other", true),
            (&rec.model, "native", "/tmp/repo", "test-agy", false),
        ] {
            assert_eq!(load_reusable_agy_session(&path, model, mode, cwd, provider, readonly).unwrap(), None);
        }
        assert!(matches!(agy_session_policy(true), AgySessionPolicy::Isolated));
        assert!(matches!(agy_session_policy(false), AgySessionPolicy::Reusable));

        // Capacity is a request property, not a fixed session expiry.
        let budget = ha_operators::context_op::budget::Budget::for_window(64_000, 0, &[]);
        assert!(budget.admits_resume(rec.cumulative_tokens, "next"));
        assert!(!budget.admits_resume(budget.trigger as u64, "next"));

        clear_agy_session(&dir, ceo_scope);
        assert!(!agy_session_path(&dir, ceo_scope).exists());
        assert!(load_reusable_agy_session(&path, &rec.model, "native", &rec.cwd, "test-agy", true).unwrap().is_none());
        std::fs::write(&path, b"{").unwrap();
        assert!(load_reusable_agy_session(&path, &rec.model, "native", &rec.cwd, "test-agy", true).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_agy_tool_step_event_parses_active_done_error_and_file_changes() {
        let active = json!({
            "step_index": 2,
            "state": "ACTIVE",
            "step_type": "tool",
            "tool_name": "write_file",
            "tool_info": {
                "name": "write_file",
                "parameters": { "Path": "/tmp/demo.rs" }
            }
        });
        let ev_active = extract_agy_tool_step_event(&active).expect("active tool");
        assert_eq!(ev_active.call_id, "agy-step-2");
        assert_eq!(ev_active.state, AgyToolStepState::Active);
        assert_eq!(ev_active.file_change_path, None);

        let done = json!({
            "step_index": 2,
            "state": "DONE",
            "step_type": "tool",
            "tool_name": "write_file",
            "duration_seconds": 0.472,
            "tool_info": {
                "name": "write_file",
                "parameters": { "Path": "/tmp/demo.rs" }
            }
        });
        let ev_done = extract_agy_tool_step_event(&done).expect("done tool");
        assert_eq!(ev_done.state, AgyToolStepState::Done);
        assert_eq!(ev_done.duration_ms, 472);
        assert_eq!(ev_done.file_change_path.as_deref(), Some("/tmp/demo.rs"));

        let denied = json!({
            "step_index": 3,
            "state": "ERROR",
            "step_type": "tool",
            "tool_name": "run_command",
            "duration_seconds": 0.545,
            "tool_info": {
                "name": "run_command",
                "parameters": { "CommandLine": "echo hi" },
                "error": {
                    "type": "TOOL_ERROR",
                    "message": "Permission denied for command(echo hi)."
                }
            }
        });
        let ev_err = extract_agy_tool_step_event(&denied).expect("error tool");
        assert_eq!(ev_err.state, AgyToolStepState::Error);
        assert_eq!(ev_err.file_change_path, None);
        assert_eq!(
            ev_err.error_message.as_deref(),
            Some("Permission denied for command(echo hi).")
        );
    }

    #[test]
    fn classify_agy_error_distinguishes_transient_vs_fatal_and_aborted() {
        let aborted = classify_agy_error(&KernelError::Invalid("any".into()), true);
        assert!(!aborted.retryable);
        assert_eq!(aborted.code, "task.aborted");

        let mismatch = classify_agy_error(
            &KernelError::Invalid("AGY init.model 不一致：请求=a，实际=b".into()),
            false,
        );
        assert!(!mismatch.retryable);

        let missing_bin = classify_agy_error(
            &KernelError::Invalid("未找到本机 agy CLI 可执行文件".into()),
            false,
        );
        assert!(!missing_bin.retryable);

        let transient = classify_agy_error(
            &KernelError::Invalid("AGY 进程异常退出（exit status: 1）: HTTP 429 rate limit".into()),
            false,
        );
        assert!(transient.retryable);
        assert_eq!(transient.code, "agy.transient");
    }

    #[tokio::test]
    async fn transient_retry_recovers_after_failures_and_stops_on_non_retryable() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);
        let res = ha_operators::retry_op::run_with_retry_cancelable(
            10,
            1,
            None,
            move |_| {
                let c = Arc::clone(&calls_c);
                async move {
                    let n = c.fetch_add(1, Ordering::SeqCst);
                    if n < 2 {
                        Err(classify_agy_error(
                            &KernelError::Invalid("temporary 503 upstream".into()),
                            false,
                        ))
                    } else {
                        Ok("recovered")
                    }
                }
            },
            |_, _, _| {},
        )
        .await;
        assert_eq!(res.unwrap(), "recovered");
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        let fatal_calls = Arc::new(AtomicUsize::new(0));
        let fc = Arc::clone(&fatal_calls);
        let fatal_res: Result<&str, RetryError> = ha_operators::retry_op::run_with_retry_cancelable(
            10,
            1,
            None,
            move |_| {
                let c = Arc::clone(&fc);
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    Err(classify_agy_error(
                        &KernelError::Invalid("AGY init.model 不一致：请求=a，实际=b".into()),
                        false,
                    ))
                }
            },
            |_, _, _| {},
        )
        .await;
        assert!(fatal_res.is_err());
        assert_eq!(fatal_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn build_agy_prompt_payload_omits_kernel_tool_curl_for_subagents_and_readonly() {
        let auditor = build_agy_prompt_payload(
            "native",
            Some(SubagentRole::Auditor),
            true,
            "t1",
            "proj:implicit",
            "/tmp/repo",
            10086,
            "SYS",
            "Audit feature X",
        );
        assert!(auditor.contains("Auditor 角色交付合同"));
        assert!(!auditor.contains("/kernel-tool"));
        assert!(!auditor.contains("SYS"));

        let reviewer = build_agy_prompt_payload(
            "native",
            Some(SubagentRole::Reviewer),
            true,
            "t2",
            "proj:implicit",
            "/tmp/repo",
            10086,
            "SYS",
            "Review diff",
        );
        assert!(reviewer.contains("Reviewer 角色交付合同"));
        assert!(!reviewer.contains("/kernel-tool"));

        let worker = build_agy_prompt_payload(
            "native",
            Some(SubagentRole::Worker),
            false,
            "t3",
            "proj:implicit",
            "/tmp/repo",
            10086,
            "SYS",
            "Implement fix",
        );
        assert!(worker.contains("Worker 角色交付合同"));
        assert!(!worker.contains("/kernel-tool"));

        let implicit = build_agy_prompt_payload(
            "native",
            None,
            false,
            "t4",
            "proj:implicit",
            "/tmp/repo",
            10086,
            "SYS",
            "Orchestrate",
        );
        assert!(implicit.contains("/api/tasks/t4/kernel-tool"));
    }

    #[test]
    fn parses_agy_usage_quota_output_for_gemini_and_claude_models() {
        let sample = "\r⠋ Fetching usage...\rQuota:\nGemini Models          Weekly Limit Remaining     87%   2026-12-12 14:45 PST\nGemini Models          Five Hour Limit Remaining  94%   2026-12-06 05:45 PST\nClaude and GPT models  Weekly Limit Remaining     100%  1969-12-31 16:00 PST\nClaude and GPT models  Five Hour Limit Remaining  80%   2026-12-06 05:45 PST\n";
        let g = parse_agy_usage_output(sample, Some("gemini-4-neon-medium"));
        assert_eq!(g["supported"], true);
        assert_eq!(g["planType"], "AGY · Gemini");
        assert_eq!(g["primaryWindow"]["usedPercent"], 6.0);
        assert_eq!(g["secondaryWindow"]["usedPercent"], 13.0);
        assert_eq!(g["agyBuckets"].as_array().unwrap().len(), 2);

        let c = parse_agy_usage_output(sample, Some("claude-opus-5-5-medium"));
        assert_eq!(c["supported"], true);
        assert_eq!(c["planType"], "AGY · Claude/GPT");
        assert_eq!(c["primaryWindow"]["usedPercent"], 20.0);
        assert_eq!(c["secondaryWindow"]["usedPercent"], 0.0);
    }

    #[test]
    fn coalesces_agy_step_text_deltas_before_tool_calls_and_on_step_completion() {
        let mut buf = String::new();
        let mut timing = None;
        for part in ["part1 ", "part2 ", "done."] {
            buf.push_str(part);
        }
        let first_flush = take_flushed_agy_text(&mut buf, &mut timing).expect("merged model.text");
        assert_eq!(first_flush.get("text").and_then(Value::as_str), Some("part1 part2 done."));
        assert!(buf.is_empty());

        buf.push_str("next ");
        buf.push_str("block");
        timing = Some(json!({ "durationMs": 1200, "model": "gemini-4-neon-medium" }));
        let second_flush = take_flushed_agy_text(&mut buf, &mut timing).expect("second merged model.text");
        assert_eq!(second_flush.get("text").and_then(Value::as_str), Some("next block"));
        assert!(second_flush.contains_key("modelTiming"));
        assert!(timing.is_none());

        buf.push_str("   \n\t ");
        assert!(take_flushed_agy_text(&mut buf, &mut timing).is_none());
    }
}
