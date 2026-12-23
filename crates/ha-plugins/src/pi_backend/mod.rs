//! Owns Pi CLI turn execution in dual mode:
//! - Mode 1 (`prompt_mode = "humanagent"`): Long-running RPC subagent with HumanAgent per-step
//!   checkpoint rotation, context folding, safety guards, and kernel tools.
//! - Mode 2 (`prompt_mode = "native"`): Direct native Pi execution (`--mode json -p`) with
//!   HumanAgent delivery contract and kernel HTTP bridge.

use ha_runtime::plugins::TurnLayout;
use ha_runtime::KernelRuntime;
use ha_operators::retry_op::RetryError;
use ha_types::{
    KernelError, MessageRole, ModelEndpointConfig, ModelMessage, ModelRequest, ModelUsage,
    TaskSnapshot, ToolDefinition,
};
use crate::ext_cli_common::{
    create_unlinked_stdin_stdio, ext_cli_stop_failure_error, spawn_stderr_collector, TempPathGuard,
};
pub(super) use crate::ext_cli_common::{ExtCliHostExt, unsettled_difference_error, SNAPSHOT_DISABLED_NOTE};
use serde_json::Value;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

mod checkpoint_rpc;
mod cli_args;
mod controller_ext;
mod native_json;

use checkpoint_rpc::PiCheckpointRpcHostExt;
pub use cli_args::*;
use native_json::PiNativeJsonHostExt;

pub(super) fn create_stdin_stdio_for_text(text: &str) -> Result<Stdio, String> {
    create_unlinked_stdin_stdio("ha-pi-stdin", "txt", "pi", text)
}

pub(super) fn extract_pi_tool_result_preview(result: Option<&Value>) -> String {
    let Some(res) = result else {
        return String::new();
    };
    if let Some(arr) = res.get("content").and_then(Value::as_array) {
        let mut parts = Vec::new();
        for item in arr {
            if let Some(t) = item.get("text").and_then(Value::as_str) {
                if !t.is_empty() {
                    parts.push(t);
                }
            }
        }
        if !parts.is_empty() {
            let joined = parts.join("\n");
            return joined.chars().take(4000).collect();
        }
    }
    res.to_string().chars().take(1000).collect()
}

pub(super) const CANCELLED_REASON: &str = "Pi 任务已被用户取消";

pub(super) fn stop_failure_error(reason: &str, err: &std::io::Error) -> KernelError {
    ext_cli_stop_failure_error("Pi", reason, err)
}

pub(crate) struct PiRequest {
    pub cwd: PathBuf,
    pub readonly: bool,
    pub system_prompt: String,
    pub user_prompt: String,
    pub native_payload: String,
    pub tools: Vec<ToolDefinition>,
    pub mirrored_messages: Vec<ModelMessage>,
    pub layout: TurnLayout,
    pub meta_path: Option<PathBuf>,
    pub session_dir: Option<PathBuf>,
    pub session_id: Option<String>,
    pub resume: Option<PiSessionRecord>,
}

pub fn classify_pi_error(err: &KernelError, aborted: bool) -> RetryError {
    ha_operators::pi_cli_op::classify_pi_error_message(&err.to_string(), aborted)
}

pub(crate) trait PiHostExt {
    fn flush_pi_step_text(
        &self,
        task_id: &str,
        buf: &mut String,
        pending_model_timing: &mut Option<Value>,
    );
    #[allow(clippy::too_many_arguments)]
    async fn run_pi_turn(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        provider_id: &str,
        endpoint: &ModelEndpointConfig,
        prompt_mode: &str,
        effort: Option<&str>,
        request: &PiRequest,
        abort_rx: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<PiTurnOutput, KernelError>;
    async fn invoke_pi_single_turn(
        &self,
        req: &ModelRequest,
        abort_rx: Option<&mut tokio::sync::watch::Receiver<bool>>,
        on_text_delta: &mut (dyn FnMut(&str) + Send),
    ) -> Result<(String, Option<ModelUsage>), RetryError>;
    fn record_pi_tool_start(
        &self,
        task_id: &str,
        backend: &str,
        v: &Value,
    ) -> Result<String, String>;
    fn record_pi_tool_end(
        &self,
        task_id: &str,
        backend: &str,
        v: &Value,
        model_timing: Option<Value>,
    ) -> Result<String, String>;
}

impl PiHostExt for KernelRuntime {
    fn flush_pi_step_text(
        &self,
        task_id: &str,
        buf: &mut String,
        pending_model_timing: &mut Option<Value>,
    ) {
        self.flush_ext_cli_step_text("pi", task_id, buf, pending_model_timing);
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_pi_turn(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        provider_id: &str,
        endpoint: &ModelEndpointConfig,
        prompt_mode: &str,
        effort: Option<&str>,
        request: &PiRequest,
        abort_rx: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<PiTurnOutput, KernelError> {
        let bin = resolve_pi_binary().map_err(KernelError::Invalid)?;
        let (out, context_tokens) = if prompt_mode.eq_ignore_ascii_case("native") {
            self.run_pi_native_json_turn(
                &bin,
                task_id,
                snap,
                holder,
                provider_id,
                &endpoint.model,
                effort,
                request,
                abort_rx,
            )
            .await?
        } else {
            self.run_pi_checkpoint_rpc_turn(
                &bin,
                task_id,
                snap,
                holder,
                provider_id,
                endpoint,
                effort,
                request,
                abort_rx,
            )
            .await?
        };

        if let (Some(meta_path), Some(sdir), Some(sid)) = (
            &request.meta_path,
            &request.session_dir,
            out.session_id.as_ref().filter(|id| !id.trim().is_empty()),
        ) {
            ha_store::write_json_document(
                meta_path,
                &PiSessionRecord {
                    provider_id: provider_id.to_owned(),
                    readonly: request.readonly,
                    session_id: sid.clone(),
                    session_dir: sdir.display().to_string(),
                    model: out.effective_model.clone(),
                    prompt_mode: prompt_mode.to_string(),
                    cwd: request.cwd.display().to_string(),
                    cumulative_tokens: context_tokens,
                    turn_count: request
                        .resume
                        .as_ref()
                        .map_or(0, |r| r.turn_count)
                        .saturating_add(1),
                    updated_at: chrono::Utc::now()
                        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                    last_task_id: Some(task_id.to_string()),
                },
            )
            .unwrap_or_else(|err| {
                eprintln!("保存 Pi 会话元数据失败 ({task_id}): {err}");
            });
        }
        Ok(out)
    }

    async fn invoke_pi_single_turn(
        &self,
        req: &ModelRequest,
        abort_rx: Option<&mut tokio::sync::watch::Receiver<bool>>,
        on_text_delta: &mut (dyn FnMut(&str) + Send),
    ) -> Result<(String, Option<ModelUsage>), RetryError> {
        let bin = resolve_pi_binary().map_err(|msg| RetryError {
            code: "pi.non_retryable".into(),
            message: msg,
            retryable: false,
        })?;
        let mut sys_parts = Vec::new();
        let mut parts = Vec::new();
        for msg in &req.messages {
            if msg.content.trim().is_empty() {
                continue;
            }
            if msg.role == MessageRole::System {
                sys_parts.push(msg.content.as_str());
                continue;
            }
            let tag = ha_operators::runtime_policy_tables::message_role_prompt_tag(msg.role);
            parts.push(format!("{tag}\n{}", msg.content));
        }
        let sys_guard = if sys_parts.is_empty() {
            TempPathGuard::none()
        } else {
            let sys_path = std::env::temp_dir().join(format!(
                "ha-pi-single-sys-{}.md",
                uuid::Uuid::new_v4().simple()
            ));
            std::fs::write(&sys_path, sys_parts.join("\n\n")).map_err(|e| RetryError {
                code: "pi.non_retryable".into(),
                message: format!("写入 Pi 单轮 system prompt 失败：{e}"),
                retryable: false,
            })?;
            TempPathGuard::file(sys_path)
        };
        let prompt_text = if parts.is_empty() {
            "请按系统要求输出结果。".to_string()
        } else {
            parts.join("\n\n")
        };
        let stdin_stdio = create_stdin_stdio_for_text(&prompt_text).map_err(|msg| RetryError {
            code: "pi.non_retryable".into(),
            message: msg,
            retryable: false,
        })?;
        let sys_path_str = sys_guard.path.as_ref().map(|p| p.to_string_lossy().to_string());
        let args = build_pi_single_turn_args(
            &req.endpoint.model,
            req.endpoint.reasoning_effort.as_deref(),
            sys_path_str.as_deref(),
        );

        let mut cmd = Command::new(&bin);
        cmd.args(&args)
            .stdin(stdin_stdio)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().map_err(|e| RetryError {
            code: "pi.transient".into(),
            message: format!("启动 Pi 单轮调用失败：{e}"),
            retryable: true,
        })?;

        let stdout = child.stdout.take().ok_or_else(|| RetryError {
            code: "pi.transient".into(),
            message: "Pi 单轮 stdout 不可用".into(),
            retryable: true,
        })?;
        let stderr_handle = spawn_stderr_collector(child.stderr.take());

        let mut reader = BufReader::new(stdout).lines();
        let mut streamed_text = String::new();
        let mut last_text = String::new();
        let mut usage: Option<ModelUsage> = None;
        let mut err_detail: Option<String> = None;
        let mut saw_settled = false;

        async fn wait_abort(rx: Option<&mut tokio::sync::watch::Receiver<bool>>) {
            if let Some(r) = rx {
                let _ = r.wait_for(|v| *v).await;
            } else {
                std::future::pending::<()>().await;
            }
        }

        let mut abort_fut = Box::pin(wait_abort(abort_rx));
        loop {
            tokio::select! {
                _ = &mut abort_fut => {
                    let _ = child.kill().await;
                    return Err(RetryError {
                        code: "task.aborted".into(),
                        message: "请求已取消".into(),
                        retryable: false,
                    });
                }
                line_res = reader.next_line() => {
                    match line_res {
                        Ok(Some(line)) => {
                            let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
                                continue;
                            };
                            match v.get("type").and_then(Value::as_str) {
                                Some("message_update") => {
                                    if let Some(ame) = v.get("assistantMessageEvent") {
                                        if ame.get("type").and_then(Value::as_str) == Some("text_delta") {
                                            if let Some(delta) = ame.get("delta").and_then(Value::as_str) {
                                                if !delta.is_empty() {
                                                    streamed_text.push_str(delta);
                                                    on_text_delta(delta);
                                                }
                                            }
                                        }
                                    }
                                }
                                Some("message_end") => {
                                    if let Some(msg) = v.get("message") {
                                        if msg.get("role").and_then(Value::as_str) == Some("assistant") {
                                            let stop = msg.get("stopReason").and_then(Value::as_str).unwrap_or("");
                                            if stop == "error" || stop == "aborted" {
                                                err_detail = msg.get("errorMessage").and_then(Value::as_str).map(ToString::to_string)
                                                    .or_else(|| Some(format!("Pi stopReason={stop}")));
                                            }
                                            let text = extract_pi_message_text(msg);
                                            if !text.trim().is_empty() {
                                                last_text = text;
                                            }
                                            if let Some(u) = msg.get("usage").and_then(normalize_pi_usage) {
                                                usage = Some(ModelUsage {
                                                    input_tokens: Some(u.input_tokens),
                                                    output_tokens: Some(u.output_tokens),
                                                    cached_input_tokens: Some(u.cached_input_tokens),
                                                    total_tokens: Some(u.total_tokens),
                                                });
                                            }
                                        }
                                    }
                                }
                                Some("agent_settled") => {
                                    saw_settled = true;
                                    if v.get("aborted").and_then(Value::as_bool).unwrap_or(false) && err_detail.is_none() {
                                        err_detail = Some("Pi 单轮调用被中止".into());
                                    }
                                }
                                _ => {}
                            }
                        }
                        Ok(None) => break,
                        Err(e) => {
                            err_detail = Some(format!("读取 Pi 输出失败：{e}"));
                            break;
                        }
                    }
                }
            }
        }

        let status = child.wait().await.map_err(|e| RetryError {
            code: "pi.transient".into(),
            message: format!("等待 Pi 单轮进程退出失败：{e}"),
            retryable: true,
        })?;
        let stderr_text = stderr_handle.await.unwrap_or_default();
        if let Some(err) = err_detail {
            return Err(ha_operators::pi_cli_op::classify_pi_error_message(&err, false));
        }
        if !status.success() || !saw_settled {
            let msg = if !stderr_text.trim().is_empty() {
                stderr_text.trim().to_string()
            } else {
                format!("Pi 单轮调用未正常结束（status={status}, settled={saw_settled}）")
            };
            return Err(ha_operators::pi_cli_op::classify_pi_error_message(&msg, false));
        }
        let final_text = if !last_text.trim().is_empty() {
            last_text
        } else {
            streamed_text
        };
        Ok((final_text, usage))
    }
    fn record_pi_tool_start(
        &self,
        task_id: &str,
        backend: &str,
        v: &Value,
    ) -> Result<String, String> {
        let call_id = v.get("toolCallId").and_then(Value::as_str).unwrap_or("").to_string();
        let tool_name = v.get("toolName").and_then(Value::as_str).unwrap_or("tool").to_string();
        let args_val = v.get("args").cloned().unwrap_or(Value::Object(Default::default()));
        let mut cm = std::collections::BTreeMap::new();
        cm.insert("callId".into(), Value::String(call_id));
        cm.insert("name".into(), Value::String(tool_name.clone()));
        cm.insert("arguments".into(), args_val);
        cm.insert("backend".into(), Value::String(backend.into()));
        self.store
            .append(&self.store.journal_path(task_id), "tool.call", cm)
            .map_err(|e| format!("写入 tool.call 日志失败：{e}"))?;
        self.broadcast_update("tool.started", serde_json::json!({ "taskId": task_id, "name": tool_name }));
        Ok(tool_name)
    }

    fn record_pi_tool_end(
        &self,
        task_id: &str,
        backend: &str,
        v: &Value,
        model_timing: Option<Value>,
    ) -> Result<String, String> {
        let call_id = v.get("toolCallId").and_then(Value::as_str).unwrap_or("").to_string();
        let tool_name = v.get("toolName").and_then(Value::as_str).unwrap_or("tool").to_string();
        let ok = !v.get("isError").and_then(Value::as_bool).unwrap_or(false);
        let duration_ms = v.get("durationMs").and_then(Value::as_u64).unwrap_or(0);
        let output_preview = extract_pi_tool_result_preview(v.get("result"));
        let mut rm = std::collections::BTreeMap::new();
        rm.insert("callId".into(), Value::String(call_id));
        rm.insert("name".into(), Value::String(tool_name.clone()));
        rm.insert("ok".into(), Value::Bool(ok));
        rm.insert("durationMs".into(), Value::from(duration_ms));
        rm.insert("output".into(), Value::String(output_preview));
        rm.insert("backend".into(), Value::String(backend.into()));
        if let Some(mt) = model_timing {
            rm.insert("modelTiming".into(), mt);
        }
        self.store
            .append(&self.store.journal_path(task_id), "tool.result", rm)
            .map_err(|e| format!("写入 tool.result 日志失败：{e}"))?;
        self.broadcast_update("tool.completed", serde_json::json!({ "taskId": task_id, "name": tool_name }));
        Ok(tool_name)
    }
}


pub struct PiCliBackendPlugin;

impl ha_runtime::plugins::CliInferenceBackendPlugin for PiCliBackendPlugin {
    fn id(&self) -> &'static str {
        "pi"
    }

    fn parse_endpoint_marker(&self, base_url: &str) -> Option<(String, Option<String>)> {
        parse_pi_endpoint_marker(base_url)
    }

    fn resolve_binary_path(&self) -> Result<PathBuf, String> {
        resolve_pi_binary()
    }

    fn clear_session(
        &self,
        data_root: &std::path::Path,
        scope: ha_runtime::plugins::CliSessionClearScope<'_>,
    ) {
        let mapped = match scope {
            ha_runtime::plugins::CliSessionClearScope::Agent(a) => PiSessionScope::Agent(a),
            ha_runtime::plugins::CliSessionClearScope::Task(t) => PiSessionScope::Task(t),
        };
        clear_pi_session(data_root, mapped);
    }

    fn list_models(&self) -> ha_runtime::plugins::PluginFuture<'_, Result<Vec<String>, String>> {
        Box::pin(list_pi_models())
    }

    fn fetch_usage<'a>(
        &'a self,
        _target_model: Option<&'a str>,
    ) -> ha_runtime::plugins::PluginFuture<'a, Result<Value, String>> {
        Box::pin(async { Err("Pi CLI 暂不支持实时额度查询".to_string()) })
    }

    fn probe_model<'a>(
        &'a self,
        model: &'a str,
        effort: Option<&'a str>,
    ) -> ha_runtime::plugins::PluginFuture<'a, Result<(String, u64), String>> {
        Box::pin(probe_pi_model(model, effort))
    }

    fn invoke_single_turn<'a>(
        &'a self,
        rt: &'a KernelRuntime,
        req: &'a ModelRequest,
        _prompt_mode: &'a str,
        _effort: Option<&'a str>,
        abort_rx: Option<&'a mut tokio::sync::watch::Receiver<bool>>,
        on_text_delta: &'a mut (dyn FnMut(&str) + Send),
    ) -> ha_runtime::plugins::PluginFuture<'a, Result<(String, Option<ModelUsage>), RetryError>> {
        Box::pin(rt.invoke_pi_single_turn(req, abort_rx, on_text_delta))
    }

    fn prepare_turn_context<'a>(
        &'a self,
        rt: &'a KernelRuntime,
        args: ha_runtime::plugins::CliContextPrepArgs<'a>,
    ) -> Result<ha_runtime::plugins::PreparedCliRequest, RetryError> {
        use ha_operators::context_op::budget::Budget;
        use ha_operators::subjects::s5_turn_context_plan::{
            context_retry_error as context_error, resolve_agy_role_readonly_pure,
            s5_agy_context_preparation_plan, AdmittedAgyContextOutcome, AgyContextPrepContext,
            AgyContextPrepRequest,
        };
        use ha_types::ReusableAgySessionSnapshot;
        use pipeline_runtime::ontology::CompositeChip;
        use pipeline_runtime::operators::parse_gate;

        let ha_runtime::plugins::CliContextPrepArgs {
            task_id,
            snap,
            holder,
            provider,
            endpoint,
            mode,
            tools,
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

        let (meta_path, session_dir) =
            match pi_session_policy(prompt.is_some() || layout.resume_message().is_some()) {
                PiSessionPolicy::Reusable => {
                    let scope = resolve_pi_session_scope(
                        holder,
                        task_id,
                        snap.parent_task_id.is_some(),
                        snap.subagent_role,
                    );
                    (
                        Some(pi_session_meta_path(&rt.config.data_root, scope)),
                        Some(pi_session_dir(&rt.config.data_root, scope)),
                    )
                }
                PiSessionPolicy::Isolated => (None, None),
            };

        let reusable = meta_path
            .as_deref()
            .map(|p| {
                load_reusable_pi_session(p, &endpoint.model, mode, &cwd_name, provider, readonly)
            })
            .transpose()
            .map_err(|err| {
                context_error("context.pi_session", format!("无法读取 Pi 会话记录：{err}"))
            })?
            .flatten();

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
        let budget = Budget::new_with_threshold(
            rt.config.context_window_tokens,
            rt.config.compact_threshold_percent,
            endpoint,
            tools,
        );

        let reusable_snapshot = reusable.as_ref().map(|rec| ReusableAgySessionSnapshot {
            conversation_id: rec.session_id.clone(),
            model: rec.model.clone(),
            prompt_mode: rec.prompt_mode.clone(),
            cwd: rec.cwd.clone(),
            cumulative_tokens: rec.cumulative_tokens,
            turn_count: rec.turn_count,
            updated_at: rec.updated_at.clone(),
            last_task_id: rec.last_task_id.clone(),
            provider_id: rec.provider_id.clone(),
            readonly: rec.readonly,
        });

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
            reusable_session: reusable_snapshot,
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
                payload: agy_payload,
                resume_session,
                fold_receipt,
            } => {
                *layout = next_layout.clone();
                *messages = next_messages.clone();
                if let Some(receipt) = fold_receipt {
                    rt.persist_fold_receipt_for_plugin(task_id, receipt)?;
                }

                let join_role = |is_system: bool| -> String {
                    let resume_msg = if is_system { None } else { next_layout.resume_message() };
                    let role_msgs: Vec<_> = next_messages
                        .iter()
                        .enumerate()
                        .map(|(i, m)| (m, initial_image_notes.get(i).and_then(Option::as_deref)))
                        .chain(resume_msg.into_iter().map(|m| (m, None)))
                        .chain(reminder.as_ref().into_iter().map(|m| (m, None)))
                        .filter(|(m, _)| (m.role == MessageRole::System) == is_system)
                        .collect();
                    let include_role_tag = !is_system && role_msgs.len() > 1;
                    role_msgs
                        .into_iter()
                        .filter_map(|(m, note)| {
                            let body = match note {
                                Some(n) if !m.content.trim().is_empty() => {
                                    format!("{}\n\n{n}", m.content)
                                }
                                Some(n) => n.to_string(),
                                None => m.content.clone(),
                            };
                            if body.trim().is_empty() {
                                return None;
                            }
                            if include_role_tag {
                                let tag =
                                    ha_operators::runtime_policy_tables::message_role_prompt_tag(
                                        m.role,
                                    );
                                Some(format!("{tag}\n{body}"))
                            } else {
                                Some(body)
                            }
                        })
                        .collect::<Vec<_>>()
                        .join("\n\n")
                };

                let mut system_prompt = join_role(true);
                let mut user_prompt = if resume_session.is_some() {
                    agy_payload.clone()
                } else {
                    join_role(false)
                };
                if let Some(extra) = parse_gate::first_non_empty(&[custom.as_deref()]) {
                    if mode == "native" && resume_session.is_none() {
                        user_prompt = format!("[深度客制化提示词]\n{extra}\n\n{user_prompt}");
                    } else if resume_session.is_none() {
                        system_prompt = format!("{system_prompt}\n\n[深度客制化提示词]\n{extra}");
                    }
                }
                if user_prompt.trim().is_empty() {
                    user_prompt = next_layout.latest_instruction.clone();
                }

                let native_payload = if resume_session.is_some() {
                    agy_payload
                } else {
                    build_pi_prompt_payload(
                        mode,
                        snap.subagent_role,
                        readonly,
                        task_id,
                        holder,
                        &cwd_name,
                        rt.config.port,
                        &system_prompt,
                        &user_prompt,
                    )
                };

                let session_id = reusable
                    .as_ref()
                    .filter(|_| resume_session.is_some())
                    .map(|r| r.session_id.clone())
                    .or_else(|| session_dir.as_ref().map(|_| task_id.to_string()));
                let effective_resume = if resume_session.is_some() {
                    reusable
                } else {
                    None
                };

                Ok(Box::new(PiRequest {
                    cwd,
                    readonly,
                    system_prompt,
                    user_prompt,
                    native_payload,
                    tools: tools.to_vec(),
                    mirrored_messages: next_messages,
                    layout: next_layout,
                    meta_path,
                    session_dir,
                    session_id,
                    resume: effective_resume,
                }))
            }
        }
    }

    fn run_stream_branch<'a>(
        &'a self,
        rt: &'a Arc<KernelRuntime>,
        args: ha_runtime::plugins::CliStreamBranchArgs<'a>,
    ) -> ha_runtime::plugins::PluginFuture<'a, std::ops::ControlFlow<(), RetryError>> {
        Box::pin(async move {
            use serde_json::json;
            use std::ops::ControlFlow;
            let ha_runtime::plugins::CliStreamBranchArgs {
                task_id,
                snap,
                holder,
                endpoint,
                resolved_provider_id,
                turn_file_changes,
                prepared_request,
                prompt_mode: pi_prompt_mode,
                effort: pi_effort,
                abort_rx,
            } = args;
            let Some(request) = prepared_request.downcast_ref::<PiRequest>() else {
                return ControlFlow::Continue(RetryError {
                    code: "pi.invalid_request".into(),
                    message: "Pi prepared request type mismatch".into(),
                    retryable: false,
                });
            };
            let pi_started = std::time::Instant::now();
            let pi_exec_res = rt
                .run_pi_turn(
                    task_id,
                    snap,
                    holder,
                    resolved_provider_id,
                    endpoint,
                    &pi_prompt_mode,
                    pi_effort.as_deref(),
                    request,
                    abort_rx,
                )
                .await
                .map_err(|err| classify_pi_error(&err, *abort_rx.borrow()));
            let file_changes = match pi_exec_res {
                Ok(ref pi_out) if !*abort_rx.borrow() => pi_out.file_changes.clone(),
                _ => Vec::new(),
            };
            if *abort_rx.borrow() {
                let mut cancelled = pi_exec_res.err().unwrap_or_else(|| RetryError {
                    code: "task.aborted".into(),
                    message: "任务已取消".into(),
                    retryable: false,
                });
                cancelled.retryable = false;
                cancelled.code = "task.aborted".into();
                rt.broadcast_update(
                    "task.state_anomaly",
                    json!({
                        "taskId": task_id,
                        "reason": cancelled.code,
                        "message": cancelled.message,
                        "retryable": false,
                    }),
                );
                return ControlFlow::Continue(cancelled);
            }
            ha_runtime::plugins::merge_bounded_turn_file_changes(turn_file_changes, &file_changes);
            match pi_exec_res {
                Ok(pi_out) => {
                    rt.record_provider_outcome(
                        resolved_provider_id,
                        true,
                        pi_started.elapsed().as_millis() as u64,
                        Some(&endpoint.model),
                        None,
                    );
                    if pi_out.terminal_outcome_committed {
                        return ControlFlow::Break(());
                    }
                    let Some(latest_snap) = rt.store.rebuild_task_snapshot(task_id) else {
                        rt.report_cli_turn_failure(
                            task_id,
                            "pi.turn_failed",
                            &ha_types::KernelError::UnknownTask(task_id.into()).to_string(),
                        );
                        return ControlFlow::Break(());
                    };
                    rt.settle_completed_cli_turn_output(
                        task_id,
                        snap,
                        &latest_snap,
                        holder,
                        &pi_out.response_text,
                        &format!("Pi ({pi_prompt_mode}) 执行完成"),
                        turn_file_changes,
                    );
                    ControlFlow::Break(())
                }
                Err(err) => ControlFlow::Continue(err),
            }
        })
    }
}
