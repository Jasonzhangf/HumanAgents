//! Owns Pi CLI turn execution in dual mode:
//! - Mode 1 (`prompt_mode = "humanagent"`): Long-running RPC subagent with HumanAgent per-step
//!   checkpoint rotation, context folding, safety guards, and kernel tools.
//! - Mode 2 (`prompt_mode = "native"`): Direct native Pi execution (`--mode json -p`) with
//!   HumanAgent delivery contract and kernel HTTP bridge.

use crate::turn_loop::context::TurnLayout;
use crate::KernelRuntime;
use ha_operators::retry_op::RetryError;
use ha_types::{
    KernelError, MessageRole, ModelEndpointConfig, ModelMessage, ModelRequest, ModelUsage,
    TaskSnapshot, ToolDefinition,
};
use crate::ext_cli_common::{
    create_unlinked_stdin_stdio, ext_cli_stop_failure_error, spawn_stderr_collector, TempPathGuard,
};
pub(super) use crate::ext_cli_common::{unregistered_changes_note, unsettled_difference_error};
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

pub use cli_args::*;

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

impl KernelRuntime {
    pub(super) fn flush_pi_step_text(
        &self,
        task_id: &str,
        buf: &mut String,
        pending_model_timing: &mut Option<Value>,
    ) {
        self.flush_ext_cli_step_text("pi", task_id, buf, pending_model_timing);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn run_pi_turn(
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

    pub(crate) async fn invoke_pi_single_turn(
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
            match msg.role {
                MessageRole::System => sys_parts.push(msg.content.as_str()),
                MessageRole::User => parts.push(format!("[USER]\n{}", msg.content)),
                MessageRole::Assistant => parts.push(format!("[ASSISTANT]\n{}", msg.content)),
                MessageRole::Tool => parts.push(format!("[TOOL]\n{}", msg.content)),
            }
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
}

impl KernelRuntime {
    pub(super) fn record_pi_tool_start(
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

    pub(super) fn record_pi_tool_end(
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
