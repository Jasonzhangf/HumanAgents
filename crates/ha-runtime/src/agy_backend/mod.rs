//! Owns AGY CLI turn execution, conversation reuse, and streamed result collection.
//! `run_agy_turn` coordinates `cli_args` construction and `stream_parse` decoding.
//! Adapts the external process to runtime task and journal semantics; AGY conversation
//! identifiers remain backend details rather than HumanAgent task identities.
use crate::KernelRuntime;
use ha_types::{
    ConsoleAgentRole, FileChangeRecord, KernelError, SandboxMode, SubagentRole, TaskSnapshot,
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
impl KernelRuntime {
    /// Executes one full Live Run via `agy` CLI, reusing the task's persisted `--conversation` ID
    /// with incremental user input when eligible (with transparent one-shot fallback to a fresh
    /// conversation on resume failure), streaming `model.text` updates to Journal and returning
    /// final response + accurate per-turn token usage.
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
        system_prompt: &str,
        user_context_prompt: &str,
        incremental_prompt: Option<&str>,
        abort_rx: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<AgyTurnOutput, KernelError> {
        let bin = resolve_agy_binary().map_err(KernelError::Invalid)?;
        let cwd = snap
            .workspace_cwd
            .as_deref()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| self.config.agent_cwd.clone());
        let cwd_display = cwd.display().to_string();

        let is_readonly_role = (snap.is_design_member() && snap.write_scope.is_empty())
            || matches!(
                snap.subagent_role,
                Some(SubagentRole::Planner | SubagentRole::Reviewer | SubagentRole::Auditor)
            )
            || matches!(
                ConsoleAgentRole::from_agent_key(holder),
                ConsoleAgentRole::Ceo | ConsoleAgentRole::Memory
            );
        let is_turbo = self.read_state().sandbox_mode == SandboxMode::Turbo;
        let port = self.config.port;

        let full_payload = build_agy_prompt_payload(
            prompt_mode,
            snap.subagent_role,
            is_readonly_role,
            task_id,
            holder,
            &cwd_display,
            port,
            system_prompt,
            user_context_prompt,
        );
        let session_scope = resolve_agy_session_scope(
            holder,
            task_id,
            snap.parent_task_id.is_some(),
            snap.subagent_role,
        );
        let inc_trimmed = incremental_prompt.map(str::trim).filter(|s| !s.is_empty());
        let reusable_session = if inc_trimmed.is_some() {
            load_reusable_agy_session(
                &self.config.data_root,
                session_scope,
                model,
                prompt_mode,
                &cwd_display,
            )
        } else {
            None
        };

        let (out, context_tokens, prior_turns) = if let (Some(rec), Some(inc_msg)) =
            (reusable_session.as_ref(), inc_trimmed)
        {
            let resumed_payload = if rec.last_task_id.as_deref() != Some(task_id) {
                if prompt_mode == "native" && !is_readonly_role && snap.subagent_role.is_none() {
                    format!(
                        "[当前任务 ID: {task_id}，kernel-tool 端点：http://127.0.0.1:{port}/api/tasks/{task_id}/kernel-tool]\n{inc_msg}"
                    )
                } else {
                    format!("[当前任务 ID: {task_id}]\n{inc_msg}")
                }
            } else {
                inc_msg.to_string()
            };
            match self
                .run_agy_turn_once(
                    &bin,
                    &cwd,
                    task_id,
                    snap,
                    holder,
                    provider_id,
                    model,
                    effort,
                    is_readonly_role,
                    is_turbo,
                    prompt_mode,
                    Some(rec.conversation_id.as_str()),
                    &resumed_payload,
                    abort_rx,
                )
                .await
            {
                Ok((out, ctx_tokens)) => (out, ctx_tokens, rec.turn_count),
                Err(err) if *abort_rx.borrow() => return Err(err),
                Err(_) => {
                    clear_agy_session(&self.config.data_root, session_scope);
                    let (out, ctx_tokens) = self
                        .run_agy_turn_once(
                            &bin,
                            &cwd,
                            task_id,
                            snap,
                            holder,
                            provider_id,
                            model,
                            effort,
                            is_readonly_role,
                            is_turbo,
                            prompt_mode,
                            None,
                            &full_payload,
                            abort_rx,
                        )
                        .await?;
                    (out, ctx_tokens, 0)
                }
            }
        } else {
            let (out, ctx_tokens) = self
                .run_agy_turn_once(
                    &bin,
                    &cwd,
                    task_id,
                    snap,
                    holder,
                    provider_id,
                    model,
                    effort,
                    is_readonly_role,
                    is_turbo,
                    prompt_mode,
                    None,
                    &full_payload,
                    abort_rx,
                )
                .await?;
            (out, ctx_tokens, 0)
        };

        if let Some(ref cid) = out.conversation_id {
            if !cid.trim().is_empty() {
                save_agy_session(
                    &self.config.data_root,
                    session_scope,
                    &AgySessionRecord {
                        conversation_id: cid.clone(),
                        model: out.effective_model.clone(),
                        prompt_mode: prompt_mode.to_string(),
                        cwd: cwd_display,
                        cumulative_tokens: context_tokens,
                        turn_count: prior_turns.saturating_add(1),
                        updated_at: chrono::Utc::now()
                            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                        last_task_id: Some(task_id.to_string()),
                    },
                );
            }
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
        let mut final_response = String::new();
        let mut streamed_text = String::new();
        let mut usage_acc = AgyUsageAccumulator::default();
        let mut result_error: Option<String> = None;
        let mut seen_tool_calls: HashSet<String> = HashSet::new();
        let mut seen_file_changes: HashSet<String> = HashSet::new();
        let mut file_changes: Vec<FileChangeRecord> = Vec::new();
        let mut pending_model_timing: Option<Value> = None;

        loop {
            tokio::select! {
                _ = abort_rx.changed() => {
                    if *abort_rx.borrow() {
                        let _ = child.kill().await;
                        return Err(KernelError::Invalid("AGY 任务已被中止".into()));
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
                                            let _ = child.kill().await;
                                            return Err(KernelError::Invalid(format!(
                                                "AGY init.model 不一致：请求={model}，实际={effective_model}"
                                            )));
                                        }
                                    }
                                }
                                Some(AgyJsonlEventKind::StepUpdate) => {
                                    if let Some(su) = v.get("step_update") {
                                        if let Some(tool_ev) = extract_agy_tool_step_event(su) {
                                            if seen_tool_calls.insert(tool_ev.call_id.clone()) {
                                                let mut cm = BTreeMap::new();
                                                cm.insert("callId".into(), Value::String(tool_ev.call_id.clone()));
                                                cm.insert("name".into(), Value::String(tool_ev.tool_name.clone()));
                                                cm.insert("arguments".into(), tool_ev.parameters.clone());
                                                cm.insert("backend".into(), Value::String("agy".into()));
                                                let _ = self.store.append(
                                                    &self.store.journal_path(task_id),
                                                    "tool.call",
                                                    cm,
                                                );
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
                                                let _ = self.store.append(
                                                    &self.store.journal_path(task_id),
                                                    "tool.result",
                                                    rm,
                                                );
                                                self.broadcast_update(
                                                    "tool.completed",
                                                    json!({ "taskId": task_id, "name": tool_ev.tool_name }),
                                                );
                                                if let Some(fc_path) = tool_ev.file_change_path {
                                                    if seen_file_changes.insert(fc_path.clone()) {
                                                        file_changes.push(FileChangeRecord {
                                                            path: fc_path,
                                                            added: 0,
                                                            removed: 0,
                                                            diff: None,
                                                        });
                                                    }
                                                }
                                            }
                                        }
                                        if let Some(delta) = su.get("text_delta").and_then(|x| x.as_str()) {
                                            if !delta.is_empty() {
                                                streamed_text.push_str(delta);
                                                let mut m = BTreeMap::new();
                                                m.insert("text".into(), Value::String(delta.to_string()));
                                                if let Some(mt) = pending_model_timing.take() {
                                                    m.insert("modelTiming".into(), mt);
                                                }
                                                let _ = self.store.append(&self.store.journal_path(task_id), "model.text", m);
                                                self.broadcast_update("model.text", json!({ "taskId": task_id }));
                                            }
                                        }
                                        if let Some(u) = su.get("usage") {
                                            let step_idx = su.get("step_index").and_then(|x| x.as_u64());
                                            if let Some(step_key) = usage_acc.record_step_usage(step_idx, u) {
                                                let state_str = su
                                                    .get("state")
                                                    .and_then(|x| x.as_str())
                                                    .unwrap_or("");
                                                if state_str.is_empty()
                                                    || state_str.eq_ignore_ascii_case("DONE")
                                                    || state_str.eq_ignore_ascii_case("ERROR")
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
                                    }
                                }
                                Some(AgyJsonlEventKind::Result) => {
                                    if let Some(res) = v.get("result") {
                                        if let Some(u) = res.get("usage") {
                                            usage_acc.record_result_usage(u);
                                        }
                                        let st = res.get("status").and_then(|s| s.as_str()).unwrap_or("");
                                        if st.eq_ignore_ascii_case("SUCCESS") {
                                            if let Some(resp) = res.get("response").and_then(|r| r.as_str()) {
                                                final_response = resp.to_string();
                                            }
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

        let status = child.wait().await.ok();
        let stderr_text = stderr_handle.await.unwrap_or_default();
        let fallback_latency_ms = started.elapsed().as_millis() as u64;
        for rem_usage in usage_acc.drain_unemitted_usage() {
            emit_usage_record(&effective_model, &rem_usage, fallback_latency_ms);
        }
        if let Some(err_msg) = result_error {
            return Err(KernelError::Invalid(err_msg));
        }
        if let Some(st) = status {
            if !st.success() && final_response.trim().is_empty() {
                let detail = if stderr_text.trim().is_empty() {
                    format!("AGY 进程异常退出（{st}）")
                } else {
                    stderr_text.trim().to_string()
                };
                return Err(KernelError::Invalid(detail));
            }
        }

        let response_text = if !final_response.trim().is_empty() {
            final_response
        } else {
            streamed_text
        };
        if response_text.trim().is_empty() {
            return Err(KernelError::Invalid("AGY 未返回有效正文结果".into()));
        }

        let usage = usage_acc.finish_turn_usage();
        let ctx_tokens = usage_acc.context_window_tokens();
        Ok((
            AgyTurnOutput {
                response_text,
                conversation_id,
                effective_model,
                usage,
                latency_ms: started.elapsed().as_millis() as u64,
                file_changes,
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
    use ha_types::TaskStatus;
    use ha_config::{resolve_kernel_config, ConfigOverrides, ProviderPoolEntry};
    use ha_operators::task_ops::TaskCreateInput;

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

        assert!(should_auto_close_after_agy_turn(&snap, "gp-mvp:ceo", false));
        assert!(!should_auto_close_after_agy_turn(&snap, "gp-mvp:ceo", true));

        let mut handed_off = snap.clone();
        handed_off.current_owner = Some("proj-a:explicit".to_string());
        assert!(!should_auto_close_after_agy_turn(&handed_off, "gp-mvp:ceo", false));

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
            assert!(!should_auto_close_after_agy_turn(&s, "gp-mvp:ceo", false));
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

        let usage = acc.finish_turn_usage();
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
            conversation_id: "cid-abc".into(),
            model: "gemini-4-hydrogen-medium".into(),
            prompt_mode: "native".into(),
            cwd: "/tmp/repo".into(),
            cumulative_tokens: 42_000,
            turn_count: 2,
            updated_at: "2026-12-06T00:00:00Z".into(),
            last_task_id: Some("task-1".into()),
        };
        save_agy_session(&dir, ceo_scope, &rec);

        // Next task on the same CEO agent resolves to the same persistent Agent scope and reuses cid-abc.
        let ceo_next_task_scope = resolve_agy_session_scope("global:ceo", "task-2", false, None);
        let loaded = load_reusable_agy_session(
            &dir,
            ceo_next_task_scope,
            "gemini-4-hydrogen-medium",
            "native",
            "/tmp/repo",
        );
        assert_eq!(loaded, Some(rec.clone()));

        // Model/mode/cwd drift must rotate (return None).
        assert_eq!(
            load_reusable_agy_session(&dir, ceo_scope, "claude-opus-5-5-medium", "native", "/tmp/repo"),
            None
        );
        assert_eq!(
            load_reusable_agy_session(&dir, ceo_scope, "gemini-4-hydrogen-medium", "humanagent", "/tmp/repo"),
            None
        );
        assert_eq!(
            load_reusable_agy_session(&dir, ceo_scope, "gemini-4-hydrogen-medium", "native", "/tmp/other"),
            None
        );

        // Reaching token limit must rotate.
        let over = AgySessionRecord {
            cumulative_tokens: AGY_SESSION_COMPACT_TOKEN_LIMIT,
            ..rec
        };
        save_agy_session(&dir, ceo_scope, &over);
        assert_eq!(
            load_reusable_agy_session(&dir, ceo_scope, "gemini-4-hydrogen-medium", "native", "/tmp/repo"),
            None
        );

        clear_agy_session(&dir, ceo_scope);
        assert!(!agy_session_path(&dir, ceo_scope).exists());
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
        let planner = build_agy_prompt_payload(
            "native",
            Some(SubagentRole::Planner),
            true,
            "t1",
            "proj:implicit",
            "/tmp/repo",
            10086,
            "SYS",
            "Plan feature X",
        );
        assert!(planner.contains("Planner 角色交付合同"));
        assert!(!planner.contains("/kernel-tool"));
        assert!(!planner.contains("SYS"));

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
}
