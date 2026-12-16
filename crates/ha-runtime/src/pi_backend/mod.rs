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
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Seek, SeekFrom, Write};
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
    let fname = format!("ha-pi-stdin-{}.txt", uuid::Uuid::new_v4().simple());
    let path = std::env::temp_dir().join(fname);
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| format!("创建 pi stdin 临时文件失败：{e}"))?;
    #[cfg(unix)]
    let _ = std::fs::remove_file(&path);
    file.write_all(text.as_bytes())
        .and_then(|_| file.write_all(b"\n"))
        .and_then(|_| file.flush())
        .and_then(|_| file.seek(SeekFrom::Start(0)))
        .map_err(|e| format!("写入 pi stdin 临时文件失败：{e}"))?;
    Ok(Stdio::from(file))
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

pub(super) fn unsettled_difference_error(reason: &str, note: &str) -> KernelError {
    KernelError::Invalid(format!("{reason}；文件差异不确定，未登记（{note}）"))
}

pub(super) fn unregistered_changes_note(
    observed: &Result<Vec<ha_types::FileChangeRecord>, String>,
) -> String {
    match observed {
        Ok(changes) => format!("{} changed path(s) left unregistered", changes.len()),
        Err(e) => format!("observation failed: {e}"),
    }
}

pub(super) const CANCELLED_REASON: &str = "Pi 任务已被用户取消";

pub(super) fn stop_failure_error(reason: &str, err: &std::io::Error) -> KernelError {
    unsettled_difference_error(
        &format!("{reason}；停止 Pi 失败: {err}"),
        "过程已被杀死，无法观测最后一次快照",
    )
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
        if buf.trim().is_empty() {
            buf.clear();
            return;
        }
        let text = std::mem::take(buf);
        let mut entry = BTreeMap::new();
        entry.insert("text".into(), Value::String(text));
        if let Some(mt) = pending_model_timing.take() {
            entry.insert("modelTiming".into(), mt);
        }
        if let Err(err) = self
            .store
            .append(&self.store.journal_path(task_id), "model.text", entry)
        {
            eprintln!("[ha-runtime][pi] failed to append model.text for {task_id}: {err}");
        }
        self.broadcast_update("model.text", json!({ "taskId": task_id }));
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
        struct TempFileGuard(Option<PathBuf>);
        impl Drop for TempFileGuard {
            fn drop(&mut self) {
                if let Some(p) = self.0.take() {
                    let _ = std::fs::remove_file(p);
                }
            }
        }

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
            TempFileGuard(None)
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
            TempFileGuard(Some(sys_path))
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
        let sys_path_str = sys_guard.0.as_ref().map(|p| p.to_string_lossy().to_string());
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
        let stderr = child.stderr.take();
        let stderr_handle = tokio::spawn(async move {
            let mut buf = String::new();
            if let Some(mut err) = stderr {
                use tokio::io::AsyncReadExt;
                let _ = err.read_to_string(&mut buf).await;
            }
            buf
        });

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
