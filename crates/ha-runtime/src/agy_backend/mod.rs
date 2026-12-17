//! Owns AGY CLI turn execution, conversation reuse, and streamed result collection.
//! `run_agy_turn` coordinates `cli_args` construction and `stream_parse` decoding.
//! Adapts the external process to runtime task and journal semantics; AGY conversation
//! identifiers remain backend details rather than HumanAgent task identities.
use crate::KernelRuntime;
use ha_types::{
    KernelError, SandboxMode, TaskSnapshot,
};
use serde_json::{json, Value};
use crate::ext_cli_common::{
    create_unlinked_stdin_stdio, ext_cli_stop_failure_error, spawn_stderr_collector,
    unregistered_changes_note, unsettled_difference_error,
};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

pub(super) fn create_stdin_stdio_for_line(line: &str) -> Result<Stdio, String> {
    create_unlinked_stdin_stdio("ha-agy-stdin", "jsonl", "agy", line)
}

mod cli_args;
mod stream_parse;
pub use cli_args::*;
pub use stream_parse::*;

/// The one cancellation reason. Classification and delivery both key off this text.
const CANCELLED_REASON: &str = "AGY 任务已被用户取消";

fn stop_failure_error(reason: &str, err: &std::io::Error) -> KernelError {
    ext_cli_stop_failure_error("AGY", reason, err)
}

/// One admitted CLI invocation. Retries keep the same payload and conversation.
pub(crate) struct AgyRequest {
    pub cwd: PathBuf,
    pub readonly: bool,
    pub payload: String,
    pub session_path: Option<PathBuf>,
    pub resume: Option<AgySessionRecord>,
}


impl KernelRuntime {
    fn flush_agy_step_text(
        &self,
        task_id: &str,
        buf: &mut String,
        pending_model_timing: &mut Option<Value>,
    ) {
        self.flush_ext_cli_step_text("agy", task_id, buf, pending_model_timing);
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
        let emit_usage_record = |eff_model: &str, u: &AgyUsage, latency_ms: u64| {
            self.record_ext_cli_step_usage(
                provider_id,
                "agy-cli",
                eff_model,
                holder,
                snap,
                task_id,
                u.input_tokens,
                u.output_tokens,
                u.cached_input_tokens,
                u.total_tokens,
                latency_ms,
            );
        };
        let line = json!({
            "event": "user",
            "message": { "role": "user", "content": prompt_payload }
        })
        .to_string();
        let stdin_stdio = create_stdin_stdio_for_line(&line).map_err(KernelError::Invalid)?;
        let (effective_sandbox, before_snapshot) =
            self.prepare_ext_cli_workspace_snapshot(snap, holder, cwd)?;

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
        let stderr_handle = spawn_stderr_collector(child.stderr.take());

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

