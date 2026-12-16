use super::cli_args::{
    build_pi_native_turn_args, extract_pi_message_text, normalize_pi_usage, PiStepUsage,
    PiTurnOutput,
};
use super::{
    create_stdin_stdio_for_text, stop_failure_error, unregistered_changes_note,
    unsettled_difference_error, PiRequest, CANCELLED_REASON,
};
use crate::KernelRuntime;
use ha_types::{KernelError, TaskSnapshot};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

impl KernelRuntime {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_pi_native_json_turn(
        self: &Arc<Self>,
        bin: &std::path::Path,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        provider_id: &str,
        model: &str,
        effort: Option<&str>,
        request: &PiRequest,
        abort_rx: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<(PiTurnOutput, u64), KernelError> {
        let started = std::time::Instant::now();
        let cwd = &request.cwd;
        let (pi_agent_cat, pi_work_role) =
            crate::stats::classify_task_agent_and_role(holder, snap);
        let holder_proj = ha_types::project_id_from_agent_key(holder);
        let pi_project_id = if !holder_proj.is_empty()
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

        let emit_usage_record = |eff_model: &str, u: &PiStepUsage, latency_ms: u64| {
            let now_utc = chrono::Utc::now();
            self.record_model_usage(&ha_operators::stats_op::UsageLedgerRecord {
                ts: now_utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                ts_ms: now_utc.timestamp_millis(),
                provider_id: provider_id.to_string(),
                key_id: "pi-cli-native".to_string(),
                model: eff_model.to_string(),
                project_id: pi_project_id.clone(),
                agent_key: holder.to_string(),
                agent_category: pi_agent_cat.to_string(),
                work_role: pi_work_role.to_string(),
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
            ha_operators::tool_ops::snapshot_workspace(cwd, &effective_sandbox)
                .map_err(KernelError::Invalid)?;

        let stdin_stdio =
            create_stdin_stdio_for_text(&request.native_payload).map_err(KernelError::Invalid)?;
        if let Some(dir) = &request.session_dir {
            std::fs::create_dir_all(dir)
                .map_err(|e| KernelError::Invalid(format!("创建 Pi 会话目录失败：{e}")))?;
        }
        let session_dir_str = request
            .session_dir
            .as_ref()
            .map(|p| p.to_string_lossy().to_string());
        let args = build_pi_native_turn_args(
            model,
            effort,
            request.readonly,
            request.session_id.as_deref(),
            session_dir_str.as_deref(),
        );

        let mut cmd = Command::new(bin);
        cmd.current_dir(cwd)
            .args(&args)
            .stdin(stdin_stdio)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd
            .spawn()
            .map_err(|e| KernelError::Invalid(format!("启动 pi CLI 失败：{e}")))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| KernelError::Invalid("pi stdout pipe 不可用".into()))?;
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
        let mut session_id = request.session_id.clone();
        let mut effective_model = model.to_string();
        let mut streamed_text = String::new();
        let mut step_text_buf = String::new();
        let mut last_assistant_text = String::new();
        let mut pending_model_timing: Option<Value> = None;
        let mut last_context_tokens = 0u64;
        let mut result_error: Option<String> = None;
        let mut saw_settled = false;
        let mut step_started = std::time::Instant::now();

        if *abort_rx.borrow() {
            child
                .kill()
                .await
                .map_err(|e| stop_failure_error(CANCELLED_REASON, &e))?;
            let status_res = child.wait().await;
            let _ = stderr_handle.await;
            let observed = ha_operators::tool_ops::snapshot_workspace(cwd, &effective_sandbox)
                .and_then(|after| ha_operators::tool_ops::diff_snapshots(&before_snapshot, &after));
            let _ = status_res;
            return Err(unsettled_difference_error(
                CANCELLED_REASON,
                &unregistered_changes_note(&observed),
            ));
        }

        loop {
            tokio::select! {
                _ = abort_rx.changed() => {
                    if *abort_rx.borrow() {
                        self.flush_pi_step_text(task_id, &mut step_text_buf, &mut pending_model_timing);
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
                            match v.get("type").and_then(Value::as_str) {
                                Some("session") => {
                                    if let Some(id) = v.get("id").and_then(Value::as_str) {
                                        if !id.trim().is_empty() {
                                            session_id = Some(id.to_string());
                                        }
                                    }
                                }
                                Some("turn_start") => {
                                    step_started = std::time::Instant::now();
                                }
                                Some("message_update") => {
                                    if let Some(ame) = v.get("assistantMessageEvent") {
                                        if ame.get("type").and_then(Value::as_str) == Some("text_delta") {
                                            if let Some(delta) = ame.get("delta").and_then(Value::as_str) {
                                                if !delta.is_empty() {
                                                    streamed_text.push_str(delta);
                                                    step_text_buf.push_str(delta);
                                                }
                                            }
                                        }
                                    }
                                }
                                Some("tool_execution_start") => {
                                    self.flush_pi_step_text(task_id, &mut step_text_buf, &mut pending_model_timing);
                                    let call_id = v.get("toolCallId").and_then(Value::as_str).unwrap_or("").to_string();
                                    let tool_name = v.get("toolName").and_then(Value::as_str).unwrap_or("tool").to_string();
                                    let args_val = v.get("args").cloned().unwrap_or(Value::Object(Default::default()));
                                    let mut cm = BTreeMap::new();
                                    cm.insert("callId".into(), Value::String(call_id));
                                    cm.insert("name".into(), Value::String(tool_name.clone()));
                                    cm.insert("arguments".into(), args_val);
                                    cm.insert("backend".into(), Value::String("pi".into()));
                                    if let Err(e) = self.store.append(&self.store.journal_path(task_id), "tool.call", cm) {
                                        result_error = Some(format!("写入 tool.call 日志失败：{e}"));
                                        let _ = child.kill().await;
                                        break;
                                    }
                                    self.broadcast_update("tool.started", json!({ "taskId": task_id, "name": tool_name }));
                                }
                                Some("tool_execution_end") => {
                                    let call_id = v.get("toolCallId").and_then(Value::as_str).unwrap_or("").to_string();
                                    let tool_name = v.get("toolName").and_then(Value::as_str).unwrap_or("tool").to_string();
                                    let ok = !v.get("isError").and_then(Value::as_bool).unwrap_or(false);
                                    let duration_ms = v.get("durationMs").and_then(Value::as_u64).unwrap_or(0);
                                    let output_preview = super::extract_pi_tool_result_preview(v.get("result"));
                                    let mut rm = BTreeMap::new();
                                    rm.insert("callId".into(), Value::String(call_id));
                                    rm.insert("name".into(), Value::String(tool_name.clone()));
                                    rm.insert("ok".into(), Value::Bool(ok));
                                    rm.insert("durationMs".into(), Value::from(duration_ms));
                                    rm.insert("output".into(), Value::String(output_preview));
                                    rm.insert("backend".into(), Value::String("pi".into()));
                                    if let Some(mt) = pending_model_timing.take() {
                                        rm.insert("modelTiming".into(), mt);
                                    }
                                    if let Err(e) = self.store.append(&self.store.journal_path(task_id), "tool.result", rm) {
                                        result_error = Some(format!("写入 tool.result 日志失败：{e}"));
                                        let _ = child.kill().await;
                                        break;
                                    }
                                    self.broadcast_update("tool.completed", json!({ "taskId": task_id, "name": tool_name }));
                                }
                                Some("message_end") => {
                                    if let Some(msg) = v.get("message") {
                                        if msg.get("role").and_then(Value::as_str) == Some("assistant") {
                                            if let (Some(prov), Some(mid)) = (
                                                msg.get("provider").and_then(Value::as_str),
                                                msg.get("model").and_then(Value::as_str),
                                            ) {
                                                if !prov.is_empty() && !mid.is_empty() {
                                                    effective_model = format!("{prov}/{mid}");
                                                }
                                            }
                                            let stop = msg.get("stopReason").and_then(Value::as_str).unwrap_or("");
                                            if stop == "error" || stop == "aborted" {
                                                result_error = msg
                                                    .get("errorMessage")
                                                    .and_then(Value::as_str)
                                                    .map(ToString::to_string)
                                                    .or_else(|| Some(format!("Pi 返回错误状态 {stop}")));
                                            }
                                            let text = extract_pi_message_text(msg);
                                            if !text.trim().is_empty() {
                                                last_assistant_text = text;
                                            }
                                            if !matches!(stop, "error" | "aborted") {
                                                let step_ms = step_started.elapsed().as_millis() as u64;
                                                let step_usage = msg.get("usage").and_then(normalize_pi_usage);
                                                if let Some(u) = step_usage {
                                                    last_context_tokens = u.total_tokens;
                                                    let tps = (step_ms > 0 && u.output_tokens > 0).then(|| {
                                                        ((u.output_tokens as f64 / (step_ms as f64 / 1000.0)) * 10.0).round() / 10.0
                                                    });
                                                    pending_model_timing = Some(json!({
                                                        "durationMs": step_ms,
                                                        "outputTokens": u.output_tokens,
                                                        "tokensPerSec": tps,
                                                        "cacheHitRate": u.cache_hit_rate,
                                                        "model": effective_model,
                                                    }));
                                                    emit_usage_record(&effective_model, &u, step_ms);
                                                } else {
                                                    let zero_usage = PiStepUsage {
                                                        uncached_input_tokens: 0,
                                                        cache_read_tokens: 0,
                                                        cache_write_tokens: 0,
                                                        input_tokens: 0,
                                                        output_tokens: 0,
                                                        cached_input_tokens: 0,
                                                        total_tokens: 0,
                                                        cache_hit_rate: None,
                                                    };
                                                    emit_usage_record(&effective_model, &zero_usage, step_ms);
                                                }
                                            }
                                            self.flush_pi_step_text(task_id, &mut step_text_buf, &mut pending_model_timing);
                                        }
                                    }
                                }
                                Some("agent_settled") => {
                                    saw_settled = true;
                                    if v.get("aborted").and_then(Value::as_bool).unwrap_or(false) && result_error.is_none() {
                                        result_error = Some(CANCELLED_REASON.into());
                                    }
                                }
                                _ => {}
                            }
                        }
                        Ok(None) => break,
                        Err(e) => {
                            result_error = Some(format!("读取 Pi 输出流失败：{e}"));
                            break;
                        }
                    }
                }
            }
        }
        self.flush_pi_step_text(task_id, &mut step_text_buf, &mut pending_model_timing);

        let observe = || {
            ha_operators::tool_ops::snapshot_workspace(cwd, &effective_sandbox)
                .and_then(|after| ha_operators::tool_ops::diff_snapshots(&before_snapshot, &after))
        };
        let status = match child.wait().await {
            Ok(status) => status,
            Err(e) => {
                let observed = observe();
                return Err(unsettled_difference_error(
                    &format!("等待 Pi 退出失败 {e}"),
                    &unregistered_changes_note(&observed),
                ));
            }
        };
        let stderr_text = stderr_handle.await.unwrap_or_default();
        let process_error = result_error.or_else(|| {
            (!status.success()).then(|| {
                format!(
                    "Pi 进程异常退出（{}）{}",
                    status,
                    stderr_text.trim()
                )
            })
        });
        let observed = observe();
        let changes = match (process_error, observed) {
            (Some(reason), observed) => {
                return Err(unsettled_difference_error(
                    &reason,
                    &unregistered_changes_note(&observed),
                ))
            }
            (None, Err(e)) => {
                return Err(unsettled_difference_error(
                    "Pi 单轮执行已完成，但差异采集失败",
                    &format!("observation failed: {e}"),
                ))
            }
            (None, Ok(changes)) => changes,
        };
        let unregistered = format!("{} changed path(s) left unregistered", changes.len());
        if !saw_settled {
            return Err(unsettled_difference_error(
                "Pi 输出流缺少 agent_settled 结束事件",
                &unregistered,
            ));
        }
        let response_text = if !last_assistant_text.trim().is_empty() {
            last_assistant_text
        } else {
            streamed_text
        };
        if response_text.trim().is_empty() {
            return Err(unsettled_difference_error(
                "Pi 未返回有效正文结果",
                &unregistered,
            ));
        }
        let _ = started;
        Ok((
            PiTurnOutput {
                response_text,
                session_id,
                effective_model,
                file_changes: changes,
                terminal_outcome_committed: false,
            },
            last_context_tokens,
        ))
    }
}
