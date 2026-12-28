//! Owns AGY CLI turn execution, conversation reuse, and streamed result collection.
//! `run_agy_turn` coordinates `cli_args` construction and `stream_parse` decoding.
//! Adapts the external process to runtime task and journal semantics; AGY conversation
//! identifiers remain backend details rather than HumanAgent task identities.
use crate::ext_cli_common::ExtCliStepUsageInput;
use crate::ext_cli_common::{
    create_unlinked_stdin_stdio, ext_cli_stop_failure_error, spawn_stderr_collector,
    unsettled_difference_error, ExtCliHostExt, SNAPSHOT_DISABLED_NOTE,
};
use ha_runtime::KernelRuntime;
use ha_types::{KernelError, SandboxMode, TaskSnapshot};
use serde_json::{json, Value};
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


#[derive(Clone, Copy)]
pub(crate) struct AgyTurnMeta<'a> {
    task_id: &'a str,
    snap: &'a TaskSnapshot,
    holder: &'a str,
    provider_id: &'a str,
    model: &'a str,
    prompt_mode: &'a str,
    effort: Option<&'a str>,
}

#[derive(Clone, Copy)]
pub(crate) struct AgyOnceSpec<'a> {
    bin: &'a std::path::Path,
    cwd: &'a std::path::Path,
    is_readonly_role: bool,
    is_turbo: bool,
    resume_conversation_id: Option<&'a str>,
    prompt_payload: &'a str,
}

pub(crate) trait AgyHostExt {
    fn flush_agy_step_text(
        &self,
        task_id: &str,
        buf: &mut String,
        pending_model_timing: &mut Option<Value>,
    );
    async fn run_agy_turn(
        self: &Arc<Self>,
        meta: AgyTurnMeta<'_>,
        request: &AgyRequest,
        abort_rx: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<AgyTurnOutput, KernelError>;
    async fn run_agy_turn_once(
        self: &Arc<Self>,
        meta: AgyTurnMeta<'_>,
        spec: AgyOnceSpec<'_>,
        abort_rx: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<(AgyTurnOutput, u64), KernelError>;
}

impl AgyHostExt for KernelRuntime {
    fn flush_agy_step_text(
        &self,
        task_id: &str,
        buf: &mut String,
        pending_model_timing: &mut Option<Value>,
    ) {
        self.flush_ext_cli_step_text("agy", task_id, buf, pending_model_timing);
    }

    async fn run_agy_turn(
        self: &Arc<Self>,
        meta: AgyTurnMeta<'_>,
        request: &AgyRequest,
        abort_rx: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<AgyTurnOutput, KernelError> {
        let AgyTurnMeta {
            task_id,
            provider_id,
            prompt_mode,
            ..
        } = meta;
        let bin = resolve_agy_binary().map_err(KernelError::Invalid)?;
        let is_turbo = self.current_sandbox_mode() == SandboxMode::Turbo;
        let conversation = request.resume.as_ref().map(|r| r.conversation_id.as_str());
        let (out, context_tokens) = self
            .run_agy_turn_once(
                meta,
                AgyOnceSpec {
                    bin: &bin,
                    cwd: &request.cwd,
                    is_readonly_role: request.readonly,
                    is_turbo,
                    resume_conversation_id: conversation,
                    prompt_payload: &request.payload,
                },
                abort_rx,
            )
            .await?;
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

    async fn run_agy_turn_once(
        self: &Arc<Self>,
        meta: AgyTurnMeta<'_>,
        spec: AgyOnceSpec<'_>,
        abort_rx: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<(AgyTurnOutput, u64), KernelError> {
        let AgyTurnMeta {
            task_id,
            snap,
            holder,
            provider_id,
            model,
            prompt_mode,
            effort,
        } = meta;
        let AgyOnceSpec {
            bin,
            cwd,
            is_readonly_role,
            is_turbo,
            resume_conversation_id,
            prompt_payload,
        } = spec;
        let started = std::time::Instant::now();
        let emit_usage_record = |eff_model: &str, u: &AgyUsage, latency_ms: u64| {
            self.record_ext_cli_step_usage(ExtCliStepUsageInput {
                provider_id: provider_id,
                key_id: "agy-cli",
                effective_model: eff_model,
                holder: holder,
                snap: snap,
                task_id: task_id,
                input_tokens: u.input_tokens,
                output_tokens: u.output_tokens,
                cached_input_tokens: u.cached_input_tokens,
                total_tokens: u.total_tokens,
                latency_ms: latency_ms,
            });
        };
        let line = json!({
            "event": "user",
            "message": { "role": "user", "content": prompt_payload }
        })
        .to_string();
        let stdin_stdio = create_stdin_stdio_for_line(&line).map_err(KernelError::Invalid)?;
        let _effective_sandbox = self.prepare_ext_cli_sandbox(snap, holder, cwd)?;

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
                                                if ok {
                                                    if let Some(steps) =
                                                        ha_operators::stream_fold_op::extract_agy_plan_steps(
                                                            &tool_ev.tool_name,
                                                            &tool_ev.parameters,
                                                        )
                                                    {
                                                        if let Err(err) =
                                                            self.update_task_plan_steps(task_id, steps)
                                                        {
                                                            eprintln!(
                                                                "[ha-runtime][agy] failed to sync update_steps plan for {task_id}: {err}"
                                                            );
                                                        }
                                                    }
                                                }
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

        let status = match child.wait().await {
            Ok(status) => status,
            Err(e) => {
                return Err(unsettled_difference_error(
                    &format!("等待 AGY 退出失败 {e}"),
                    SNAPSHOT_DISABLED_NOTE,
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
        if let Some(reason) = process_error {
            return Err(unsettled_difference_error(&reason, SNAPSHOT_DISABLED_NOTE));
        }
        let final_response = final_response.ok_or_else(||
            unsettled_difference_error("AGY 输出流缺少成功结束事件", SNAPSHOT_DISABLED_NOTE))?;
        let response_text = if !final_response.trim().is_empty() { final_response } else { streamed_text };
        if response_text.trim().is_empty() {
            return Err(unsettled_difference_error("AGY 未返回有效正文结果", SNAPSHOT_DISABLED_NOTE));
        }

        let ctx_tokens = usage_acc.context_window_tokens();
        Ok((
            AgyTurnOutput {
                response_text,
                conversation_id,
                effective_model,
                file_changes: Vec::new(),
            },
            ctx_tokens,
        ))
    }
}



pub struct AgyCliBackendPlugin;

impl ha_runtime::plugins::ExecutionBackend for AgyCliBackendPlugin {
    fn id(&self) -> &'static str {
        "agy"
    }

    fn parse_endpoint_marker(&self, base_url: &str) -> Option<(String, Option<String>)> {
        parse_agy_endpoint_marker(base_url)
    }

    fn resolve_binary_path(&self) -> Result<PathBuf, String> {
        resolve_agy_binary()
    }

    fn clear_session(
        &self,
        data_root: &std::path::Path,
        scope: ha_runtime::plugins::ExecutionSessionClearScope<'_>,
    ) {
        let mapped = match scope {
            ha_runtime::plugins::ExecutionSessionClearScope::Agent(a) => AgySessionScope::Agent(a),
            ha_runtime::plugins::ExecutionSessionClearScope::Task(t) => AgySessionScope::Task(t),
        };
        clear_agy_session(data_root, mapped);
    }

    fn list_models(&self) -> ha_runtime::plugins::PluginFuture<'_, Result<Vec<String>, String>> {
        Box::pin(list_agy_models())
    }

    fn fetch_usage<'a>(
        &'a self,
        target_model: Option<&'a str>,
    ) -> ha_runtime::plugins::PluginFuture<'a, Result<Value, String>> {
        Box::pin(fetch_agy_usage(target_model))
    }

    fn probe_model<'a>(
        &'a self,
        model: &'a str,
        effort: Option<&'a str>,
    ) -> ha_runtime::plugins::PluginFuture<'a, Result<(String, u64), String>> {
        Box::pin(probe_agy_model(model, effort))
    }

    fn invoke_single_turn<'a>(
        &'a self,
        rt: &'a KernelRuntime,
        req: &'a ha_types::ModelRequest,
        prompt_mode: &'a str,
        effort: Option<&'a str>,
        abort_rx: Option<&'a mut tokio::sync::watch::Receiver<bool>>,
        on_text_delta: &'a mut (dyn FnMut(&str) + Send),
    ) -> ha_runtime::plugins::PluginFuture<
        'a,
        Result<(String, Option<ha_types::ModelUsage>), ha_operators::retry_op::RetryError>,
    > {
        Box::pin(rt.invoke_agy_single_turn(req, prompt_mode, effort, abort_rx, on_text_delta))
    }

    fn prepare_turn<'a>(
        &'a self,
        rt: &'a KernelRuntime,
        args: ha_runtime::plugins::ExecutionContextPrepArgs<'a>,
    ) -> Result<ha_runtime::plugins::PreparedExecutionRequest, ha_operators::retry_op::RetryError> {
        use ha_operators::context_op::budget::Budget;
        use ha_operators::subjects::s5_turn_context_plan::{
            context_retry_error as context_error, resolve_agy_role_readonly_pure,
            s5_agy_context_preparation_plan, AdmittedAgyContextOutcome, AgyContextPrepContext,
            AgyContextPrepRequest,
        };
        use ha_types::ReusableAgySessionSnapshot;
        use pipeline_runtime::ontology::CompositeChip;

        let ha_runtime::plugins::ExecutionContextPrepArgs {
            task_id,
            snap,
            holder,
            provider,
            endpoint,
            mode,
            layout,
            messages,
            prompt,
            ..
        } = args;

        let cwd = snap
            .workspace_cwd
            .as_ref()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| rt.config.agent_cwd.clone());
        let cwd_name = cwd.display().to_string();
        let readonly = resolve_agy_role_readonly_pure(
            holder,
            snap.subagent_role,
            snap.is_design_member(),
            !snap.write_scope.is_empty(),
        );
        let custom = rt.provider_custom_system_prompt(provider);
        let session_path =
            match agy_session_policy(prompt.is_some() || layout.resume_message().is_some()) {
                AgySessionPolicy::Reusable => {
                    let scope = resolve_agy_session_scope(
                        holder,
                        task_id,
                        snap.parent_task_id.is_some(),
                        snap.subagent_role,
                    );
                    Some(agy_session_path(&rt.config.data_root, scope))
                }
                AgySessionPolicy::Isolated => None,
            };
        let budget = Budget::new_with_threshold(
            rt.config.context_window_tokens,
            rt.config.compact_threshold_percent,
            endpoint,
            &[],
        );
        let session = session_path
            .as_deref()
            .map(|path| {
                load_reusable_agy_session(path, &endpoint.model, mode, &cwd_name, provider, readonly)
            })
            .transpose()
            .map_err(|err| {
                context_error("context.agy_session", format!("无法读取 AGY 会话记录：{err}"))
            })?
            .flatten()
            .map(|rec| ReusableAgySessionSnapshot {
                conversation_id: rec.conversation_id,
                model: rec.model,
                prompt_mode: rec.prompt_mode,
                cwd: rec.cwd,
                cumulative_tokens: rec.cumulative_tokens,
                turn_count: rec.turn_count,
                updated_at: rec.updated_at,
                last_task_id: rec.last_task_id,
                provider_id: rec.provider_id,
                readonly: rec.readonly,
            });
        let (preloaded_inputs, tail_last_seq) = rt
            .preload_pending_swarm_inputs_for_plugin(task_id, layout)
            .map_err(|err| context_error("context.input_source", err.to_string()))?;
        let initial_image_notes: Vec<Option<String>> = messages
            .iter()
            .enumerate()
            .map(|(idx, m)| {
                ha_runtime::plugins::stage_agy_message_images(
                    &rt.config.data_root,
                    task_id,
                    idx,
                    &m.images,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let reminder = prompt.map(|p| p.message());

        let agy_ctx = AgyContextPrepContext {
            task_id,
            snap,
            holder,
            mode,
            cwd_name: &cwd_name,
            custom_system_prompt: custom.as_deref(),
            budget: &budget,
            initial_layout: layout,
            initial_messages: messages,
            initial_image_notes: &initial_image_notes,
            reminder: reminder.as_ref(),
            reusable_session: session,
            preloaded_inputs: &preloaded_inputs,
            tail_last_seq,
        };
        let outcome = s5_agy_context_preparation_plan()
            .run(
                &agy_ctx,
                AgyContextPrepRequest {
                    port: rt.config.port,
                    is_native_mode: mode == "native",
                    readonly,
                },
            )
            .map_err(|err| context_error("context.budget", err))?;

        match outcome {
            AdmittedAgyContextOutcome::Rejected { code, message } => {
                Err(context_error(code, message))
            }
            AdmittedAgyContextOutcome::Admitted {
                layout: next_layout,
                messages: next_messages,
                payload,
                resume_session,
                fold_receipt,
            } => {
                *layout = next_layout;
                *messages = next_messages;
                if let Some(receipt) = fold_receipt {
                    rt.persist_fold_receipt_for_plugin(task_id, receipt)?;
                }
                let resume = resume_session.map(|rec| AgySessionRecord {
                    conversation_id: rec.conversation_id,
                    model: rec.model,
                    prompt_mode: rec.prompt_mode,
                    cwd: rec.cwd,
                    cumulative_tokens: rec.cumulative_tokens,
                    turn_count: rec.turn_count,
                    updated_at: rec.updated_at,
                    last_task_id: rec.last_task_id,
                    provider_id: rec.provider_id,
                    readonly: rec.readonly,
                });
                let payload = if resume.is_none() && !payload.contains("[HumanAgent 定时回调能力提示]") {
                    format!(
                        "{}\n\n{payload}",
                        crate::ext_cli_common::format_ext_cli_timer_hint(
                            rt.config.port,
                            task_id,
                            false,
                        )
                    )
                } else {
                    payload
                };
                Ok(Box::new(AgyRequest {
                    cwd,
                    readonly,
                    payload,
                    session_path,
                    resume,
                }))
            }
        }
    }

    fn stream_step<'a>(
        &'a self,
        rt: &'a Arc<KernelRuntime>,
        args: ha_runtime::plugins::ExecutionStreamStepArgs<'a>,
    ) -> ha_runtime::plugins::PluginFuture<
        'a,
        std::ops::ControlFlow<(), ha_operators::retry_op::RetryError>,
    > {
        Box::pin(async move {
            use ha_operators::retry_op::RetryError;
            use std::ops::ControlFlow;
            let ha_runtime::plugins::ExecutionStreamStepArgs {
                task_id,
                snap,
                holder,
                endpoint,
                resolved_provider_id,
                turn_file_changes,
                prepared_request,
                prompt_mode: agy_prompt_mode,
                effort: agy_effort,
                abort_rx,
            } = args;
            let Some(request) = prepared_request.downcast_ref::<AgyRequest>() else {
                return ControlFlow::Continue(RetryError {
                    code: "agy.invalid_request".into(),
                    message: "AGY prepared request type mismatch".into(),
                    retryable: false,
                });
            };
            let agy_started = std::time::Instant::now();
            let agy_exec_res = rt
                .run_agy_turn(
                    AgyTurnMeta {
                        task_id,
                        snap,
                        holder,
                        provider_id: resolved_provider_id,
                        model: &endpoint.model,
                        prompt_mode: &agy_prompt_mode,
                        effort: agy_effort.as_deref(),
                    },
                    request,
                    abort_rx,
                )
                .await
                .map_err(|err| classify_agy_error(&err, *abort_rx.borrow()));
            let outcome = agy_exec_res.map(|out| (out.response_text, out.file_changes, false));
            crate::ext_cli_common::finish_ext_cli_stream_result(
                rt,
                task_id,
                snap,
                holder,
                turn_file_changes,
                resolved_provider_id,
                &endpoint.model,
                agy_started,
                abort_rx,
                outcome,
                &format!("AGY ({agy_prompt_mode}) 单轮执行完成"),
                "agy.turn_failed",
                "AGY",
                Some(|rt: &KernelRuntime, latest_snap: &ha_types::TaskSnapshot| {
                    let scope = resolve_agy_session_scope(
                        holder,
                        task_id,
                        latest_snap.parent_task_id.is_some(),
                        latest_snap.subagent_role,
                    );
                    clear_agy_session(&rt.config.data_root, scope);
                }),
            )
        })
    }
}
