use super::cli_args::{
    build_pi_checkpoint_rpc_args, extract_pi_message_text, map_pi_tool_for_sandbox_guard,
    normalize_pi_usage, PiCheckpointRpcArgsInput, PiTurnOutput,
};
use super::controller_ext::{
    build_pi_kernel_tool_descriptors, ensure_pi_step_controller_extension,
};
use super::PiHostExt;
use super::{
    extract_pi_tool_result_preview, stop_failure_error, unsettled_difference_error, PiRequest,
    CANCELLED_REASON, SNAPSHOT_DISABLED_NOTE,
};
use ha_operators::pi_cli_op::{
    is_pi_failed_stop_reason, parse_pi_ctrl_http_header, parse_pi_ctrl_http_route,
    PiCtrlHttpHeader, PiCtrlHttpRoute,
};
use ha_operators::subjects::s5_tool_sandbox::{
    s5_tool_sandbox_plan, AdmittedToolExecution, ToolSandboxContext, ToolSandboxRequest,
};
use ha_runtime::plugins::{RotationResult, StepBudgetPlan, TurnLayout};
use ha_runtime::KernelRuntime;
use ha_runtime::PluginCheckpointRotationInput;
use ha_types::{
    ConsoleAgentRole, FileChangeRecord, KernelError, MessageRole, ModelEndpointConfig,
    ModelMessage, ModelRequest, SandboxConfig, SandboxMode, TaskSnapshot, ToolCall, ToolDefinition,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;
use tokio::sync::{watch, Mutex};

use crate::ext_cli_common::{spawn_stderr_collector, ExtCliHostExt, TempPathGuard};

#[derive(Debug, Clone)]
struct StepEntryAnchor {
    message_entry_id: String,
    tool_result_entry_ids: Vec<String>,
}

pub(super) struct RpcControllerState {
    task_id: String,
    holder: String,
    cwd: PathBuf,
    readonly: bool,
    role: ConsoleAgentRole,
    endpoint: ModelEndpointConfig,
    provider_id: String,
    effective_model: String,
    effective_sandbox: SandboxConfig,
    tools: Vec<ToolDefinition>,
    messages: Vec<ModelMessage>,
    layout: TurnLayout,
    step_anchors: Vec<StepEntryAnchor>,
    folded_entry_ids: HashSet<String>,
    wire_to_kernel_tool: BTreeMap<String, String>,
    terminal_outcome_committed: bool,
    controller_abort_reason: Option<String>,
    last_context_tokens: u64,
    last_assistant_text: String,
    turn_file_changes: Vec<FileChangeRecord>,
    last_step_started: std::time::Instant,
    step_count: usize,
}

fn evaluate_pi_tool_guard(
    cwd: &Path,
    readonly: bool,
    effective_sandbox: &SandboxConfig,
    tool_name: &str,
    input: &Value,
) -> Result<(), (String, bool)> {
    let Some(ha_wire) = map_pi_tool_for_sandbox_guard(tool_name) else {
        return Ok(());
    };
    let mut sandbox = effective_sandbox.clone();
    if readonly {
        sandbox.mode = SandboxMode::ReadOnly;
    }
    let arguments: BTreeMap<String, Value> = input
        .as_object()
        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    let call = ToolCall {
        call_id: String::new(),
        name: ha_wire.to_string(),
        arguments,
    };
    let canonical_workspace_repo = std::fs::canonicalize(cwd)
        .unwrap_or_else(|_| cwd.to_path_buf())
        .display()
        .to_string();
    let ctx = ToolSandboxContext::from_runtime_with_canonical_repo(
        cwd,
        canonical_workspace_repo,
        &sandbox,
        None,
        &call,
    );
    match s5_tool_sandbox_plan().run(&ctx, ToolSandboxRequest::default()) {
        Ok(AdmittedToolExecution::Execute { .. }) => Ok(()),
        Ok(AdmittedToolExecution::ImmediateResult(tr)) => Err((tr.output, false)),
        Err(reason) => Err((reason, false)),
    }
}

fn pi_message_to_model_messages(
    msg: &Value,
    tool_results: &[Value],
) -> (ModelMessage, Vec<ModelMessage>, Vec<ToolCall>, String) {
    let text = extract_pi_message_text(msg);
    let mut tool_calls = Vec::new();
    if let Some(arr) = msg.get("content").and_then(Value::as_array) {
        for block in arr {
            if block.get("type").and_then(Value::as_str) == Some("toolCall") {
                let call_id = block
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let name = block
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_string();
                let arguments = block
                    .get("arguments")
                    .and_then(Value::as_object)
                    .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                    .unwrap_or_default();
                tool_calls.push(ToolCall {
                    call_id,
                    name,
                    arguments,
                });
            }
        }
    }
    let assistant_msg = ModelMessage {
        role: MessageRole::Assistant,
        content: text.clone(),
        images: Vec::new(),
        tool_calls: tool_calls.clone(),
        tool_call_id: None,
    };
    let mut result_msgs = Vec::with_capacity(tool_results.len());
    for tr in tool_results {
        let call_id = tr
            .get("toolCallId")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let content = extract_pi_tool_result_preview(Some(tr));
        result_msgs.push(ModelMessage {
            role: MessageRole::Tool,
            content,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: call_id,
        });
    }
    (assistant_msg, result_msgs, tool_calls, text)
}

async fn send_http_json_response(stream: &mut TcpStream, status_line: &str, body: &Value) {
    if let Err(err) = write_http_json_response(stream, status_line, body).await {
        eprintln!("[pi-rpc] controller HTTP response ({status_line}) send notice: {err}");
    }
}

async fn send_pi_abort_command(stdin: &mut tokio::process::ChildStdin) {
    const ABORT_CMD: &[u8] = b"{\"id\":\"ha-abort\",\"type\":\"abort\"}\n";
    if let Err(err) = stdin.write_all(ABORT_CMD).await {
        eprintln!("[pi-rpc] abort command write notice: {err}");
        return;
    }
    if let Err(err) = stdin.flush().await {
        eprintln!("[pi-rpc] abort command flush notice: {err}");
    }
}

fn signal_pi_ctrl_stop(tx: &tokio::sync::watch::Sender<bool>) {
    if tx.send(true).is_err() {
        // Receiver already dropped because controller loop exited cleanly.
    }
}

async fn write_http_json_response(
    stream: &mut TcpStream,
    status_line: &str,
    body: &Value,
) -> std::io::Result<()> {
    let payload = body.to_string();
    let header = format!(
        "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(payload.as_bytes()).await?;
    stream.flush().await
}

async fn read_http_post_json(
    stream: &mut TcpStream,
) -> Result<(String, Option<String>, Value), String> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    let n = reader
        .read_line(&mut request_line)
        .await
        .map_err(|e| format!("读取控制请求行失败：{e}"))?;
    if n == 0 {
        return Err("空 HTTP 控制连接".into());
    }
    let mut parts = request_line.split_whitespace();
    let _method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("/").to_string();

    let mut content_length: usize = 0;
    let mut token: Option<String> = None;
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .await
            .map_err(|e| format!("读取控制请求头失败：{e}"))?;
        if read == 0 || line.trim_matches(['\r', '\n']).is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            match parse_pi_ctrl_http_header(k) {
                Some(PiCtrlHttpHeader::ContentLength) => {
                    content_length = v.trim().parse::<usize>().unwrap_or(0);
                }
                Some(PiCtrlHttpHeader::CtrlToken) => {
                    token = Some(v.trim().to_string());
                }
                None => {}
            }
        }
    }
    let mut buf = vec![0u8; content_length];
    if content_length > 0 {
        reader
            .read_exact(&mut buf)
            .await
            .map_err(|e| format!("读取控制请求体失败：{e}"))?;
    }
    let body = if buf.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&buf).map_err(|e| format!("控制请求体 JSON 解析失败：{e}"))?
    };
    Ok((path, token, body))
}

/// Owned inputs for serving one loopback Pi controller HTTP request.
pub(super) struct PiCtrlHttpInput {
    pub stream: TcpStream,
    pub expected_token: String,
    pub state: Arc<Mutex<RpcControllerState>>,
    pub abort_rx: watch::Receiver<bool>,
}

/// Inputs for executing one Pi checkpoint RPC turn.
pub(super) struct PiCheckpointRpcTurnInput<'a> {
    pub bin: &'a Path,
    pub task_id: &'a str,
    pub snap: &'a TaskSnapshot,
    pub holder: &'a str,
    pub provider_id: &'a str,
    pub endpoint: &'a ModelEndpointConfig,
    pub effort: Option<&'a str>,
    pub request: &'a PiRequest,
    pub abort_rx: &'a mut watch::Receiver<bool>,
}

pub(super) trait PiCheckpointRpcHostExt {
    async fn handle_pi_ctrl_http(self: Arc<Self>, input: PiCtrlHttpInput);
    async fn execute_pi_workspace_tool(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        cwd: &Path,
        sandbox: &SandboxConfig,
        call: &ToolCall,
    ) -> Option<ha_types::ToolResult>;
    async fn handle_pi_step_end(
        self: &Arc<Self>,
        state: &Arc<Mutex<RpcControllerState>>,
        abort_rx: &watch::Receiver<bool>,
        body: &Value,
    ) -> Value;
    async fn run_pi_checkpoint_rpc_turn(
        self: &Arc<Self>,
        input: PiCheckpointRpcTurnInput<'_>,
    ) -> Result<(PiTurnOutput, u64), KernelError>;
}

impl PiCheckpointRpcHostExt for KernelRuntime {
    async fn handle_pi_ctrl_http(self: Arc<Self>, input: PiCtrlHttpInput) {
        let PiCtrlHttpInput {
            stream,
            expected_token,
            state,
            abort_rx,
        } = input;
        let mut stream = stream;
        let (path, token, body) = match read_http_post_json(&mut stream).await {
            Ok(req) => req,
            Err(err) => {
                send_http_json_response(&mut stream, "400 Bad Request", &json!({ "error": err }))
                    .await;
                return;
            }
        };
        if token.as_deref() != Some(expected_token.as_str()) {
            send_http_json_response(
                &mut stream,
                "403 Forbidden",
                &json!({ "error": "invalid controller token" }),
            )
            .await;
            return;
        }

        let (status_line, reply) = match parse_pi_ctrl_http_route(&path) {
            Some(PiCtrlHttpRoute::ToolGuard) => {
                let tool_name = body.get("toolName").and_then(Value::as_str).unwrap_or("");
                let input = body.get("input").unwrap_or(&Value::Null);
                let st = state.lock().await;
                let resp = match evaluate_pi_tool_guard(
                    &st.cwd,
                    st.readonly,
                    &st.effective_sandbox,
                    tool_name,
                    input,
                ) {
                    Ok(()) => json!({ "allow": true }),
                    Err((reason, terminate)) => json!({
                        "allow": false,
                        "reason": reason,
                        "terminate": terminate,
                    }),
                };
                ("200 OK", resp)
            }
            Some(PiCtrlHttpRoute::KernelTool) => {
                let call_id = body
                    .get("callId")
                    .and_then(Value::as_str)
                    .unwrap_or("pi-kcall")
                    .to_string();
                let wire_name = body
                    .get("wireName")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let requested_kernel_name = body
                    .get("kernelName")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let arguments: BTreeMap<String, Value> = body
                    .get("arguments")
                    .and_then(Value::as_object)
                    .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                    .unwrap_or_default();

                let (task_id, holder, role, cwd, effective_sandbox, kernel_name_opt) = {
                    let st = state.lock().await;
                    let resolved_opt = st.wire_to_kernel_tool.get(&wire_name).cloned();
                    (
                        st.task_id.clone(),
                        st.holder.clone(),
                        st.role,
                        st.cwd.clone(),
                        st.effective_sandbox.clone(),
                        resolved_opt,
                    )
                };

                let Some(kernel_name) = kernel_name_opt else {
                    let resp = json!({
                        "ok": false,
                        "output": format!("未注册的 Pi 内核工具：{wire_name} ({requested_kernel_name})"),
                        "shouldStop": false,
                    });
                    send_http_json_response(&mut stream, "200 OK", &resp).await;
                    return;
                };

                let Some(latest_snap) = self.store.rebuild_task_snapshot(&task_id) else {
                    send_http_json_response(
                        &mut stream,
                        "200 OK",
                        &json!({ "ok": false, "output": format!("找不到任务快照：{task_id}"), "shouldStop": false }),
                    )
                    .await;
                    return;
                };

                let raw_call = ToolCall {
                    call_id,
                    name: kernel_name,
                    arguments,
                };
                let call = match ha_operators::fsm::turn_tool_policy_op::unwrap_meta_tool_call(&raw_call) {
                    Ok(c) => c,
                    Err(denied) => {
                        let resp = json!({
                            "ok": false,
                            "output": denied.output,
                            "shouldStop": false,
                        });
                        send_http_json_response(&mut stream, "200 OK", &resp).await;
                        return;
                    }
                };
                let tool_policy = self.turn_tool_policy_for_plugin(role, Some(&latest_snap));
                let auth = ha_operators::fsm::turn_tool_policy_op::authorize_turn_tool_calls(
                    std::slice::from_ref(&call),
                    &tool_policy,
                    &latest_snap.write_scope,
                );
                if let Some((_, ha_operators::fsm::turn_tool_policy_op::TurnToolAuthDecision::Denied(denied))) = auth.into_iter().next() {
                    let resp = json!({
                        "ok": false,
                        "output": denied.output,
                        "shouldStop": false,
                    });
                    send_http_json_response(&mut stream, "200 OK", &resp).await;
                    return;
                }
                let effective_kernel_name = call.name.clone();
                let changes: Vec<FileChangeRecord> = Vec::new();
                let target_is_self = call
                    .arguments
                    .get("taskId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .is_none_or(|tid| tid == task_id);
                let resp = match self
                    .handle_kernel_tool(&task_id, &latest_snap, &holder, &call, &changes)
                    .await
                {
                    Some(res) => {
                        let is_terminal_tool = res.ok
                            && ha_config::should_tool_end_turn(
                                &effective_kernel_name,
                                target_is_self,
                            );
                        if is_terminal_tool {
                            let mut st = state.lock().await;
                            st.terminal_outcome_committed = true;
                            if !changes.is_empty() {
                                st.turn_file_changes = changes;
                            }
                        }
                        json!({
                            "ok": res.ok,
                            "output": res.output,
                            "shouldStop": is_terminal_tool,
                        })
                    }
                    None => {
                        if let Some(ws_res) = self
                            .execute_pi_workspace_tool(
                                &task_id,
                                &latest_snap,
                                &cwd,
                                &effective_sandbox,
                                &call,
                            )
                            .await
                        {
                            if let Some(sem) = ws_res.semantic.as_ref() {
                                let mut st = state.lock().await;
                                ha_runtime::plugins::merge_bounded_turn_file_changes(
                                    &mut st.turn_file_changes,
                                    &sem.file_changes,
                                );
                            }
                            json!({
                                "ok": ws_res.ok,
                                "output": ws_res.output,
                                "shouldStop": false,
                            })
                        } else {
                            json!({
                                "ok": false,
                                "output": format!("未知内核工具：{effective_kernel_name}"),
                                "shouldStop": false,
                            })
                        }
                    }
                };
                ("200 OK", resp)
            }
            Some(PiCtrlHttpRoute::StepEnd) => (
                "200 OK",
                self.handle_pi_step_end(&state, &abort_rx, &body).await,
            ),
            None => (
                "404 Not Found",
                json!({ "error": format!("unknown controller route: {path}") }),
            ),
        };

        send_http_json_response(&mut stream, status_line, &reply).await;
    }

    async fn execute_pi_workspace_tool(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        cwd: &Path,
        sandbox: &SandboxConfig,
        call: &ToolCall,
    ) -> Option<ha_types::ToolResult> {
        let contract = ha_config::lookup_op_contract(&call.name)?;
        if contract.backend != ha_config::OpBackend::WorkspaceToolOp {
            return None;
        }
        let ws_root = snap
            .workspace_cwd
            .as_deref()
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| cwd.to_path_buf());
        let data_canon = std::fs::canonicalize(&self.config.data_root)
            .unwrap_or_else(|_| self.config.data_root.clone());
        let is_runtime_data_root = std::fs::canonicalize(&ws_root)
            .unwrap_or_else(|_| ws_root.clone())
            == data_canon;
        let android_storage_policy_owned =
            match ha_operators::tool_ops::load_android_storage_policy_if_active(
                &self.config.data_root,
            ) {
                Ok(p) => p,
                Err(err) => {
                    eprintln!(
                        "[pi-backend][checkpoint_rpc] android storage policy load failed; enforcing Fail-Closed default: {err}"
                    );
                    Some(ha_operators::android_storage_policy_op::AndroidStoragePolicyConfig::default())
                }
            };
        let tctx = ha_operators::tool_ops::ToolContext {
            task_id,
            agent_key: snap.agent_key.as_deref(),
            workspace_root: &ws_root,
            logs_root: None,
            sandbox,
            is_runtime_data_root,
            android_storage_policy: android_storage_policy_owned
                .as_ref()
                .map(|p| (self.config.data_root.as_path(), p)),
        };
        if ha_operators::fsm::is_read_image_tool(&call.name) {
            return Some(ha_runtime::plugins::exec_read_image_tool(&tctx, call).0);
        }
        Some(ha_operators::tool_ops::run_tool_operator_with_cancel(&tctx, call, None, None).await)
    }

    async fn handle_pi_step_end(
        self: &Arc<Self>,
        state: &Arc<Mutex<RpcControllerState>>,
        abort_rx: &watch::Receiver<bool>,
        body: &Value,
    ) -> Value {
        let mut st = state.lock().await;
        let task_id = st.task_id.clone();
        let holder = st.holder.clone();
        let message = body.get("message").cloned().unwrap_or(Value::Null);
        let message_entry_id = body
            .get("messageEntryId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let tool_results = body
            .get("toolResults")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let tool_result_entry_ids: Vec<String> = body
            .get("toolResultEntryIds")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let stop_requested = body
            .get("stopRequestedByTool")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        if let (Some(prov), Some(mid)) = (
            message.get("provider").and_then(Value::as_str),
            message.get("model").and_then(Value::as_str),
        ) {
            if !prov.is_empty() && !mid.is_empty() {
                st.effective_model = format!("{prov}/{mid}");
            }
        }

        let step_ms = st.last_step_started.elapsed().as_millis() as u64;
        st.last_step_started = std::time::Instant::now();
        st.step_count = st.step_count.saturating_add(1);

        let stop_reason = message
            .get("stopReason")
            .and_then(Value::as_str)
            .unwrap_or("");
        let step_usage = message.get("usage").and_then(normalize_pi_usage);
        let model_timing = step_usage.map(|u| {
            st.last_context_tokens = u.total_tokens;
            let tps = (step_ms > 0 && u.output_tokens > 0).then(|| {
                ((u.output_tokens as f64 / (step_ms as f64 / 1000.0)) * 10.0).round() / 10.0
            });
            json!({
                "durationMs": step_ms,
                "outputTokens": u.output_tokens,
                "tokensPerSec": tps,
                "cacheHitRate": u.cache_hit_rate,
                "model": st.effective_model,
            })
        });

        let (assistant_msg, result_msgs, _tool_calls, text) =
            pi_message_to_model_messages(&message, &tool_results);
        if !text.trim().is_empty() {
            st.last_assistant_text = text.clone();
            let mut entry = BTreeMap::new();
            entry.insert("text".into(), Value::String(text));
            if let Some(ref mt) = model_timing {
                entry.insert("modelTiming".into(), mt.clone());
            }
            if let Err(err) = self
                .store
                .append(&self.store.journal_path(&task_id), "model.text", entry)
            {
                let reason = format!("写入 model.text 日志失败：{err}");
                st.controller_abort_reason = Some(reason.clone());
                return json!({ "abort": true, "reason": reason });
            }
            self.broadcast_update("model.text", json!({ "taskId": task_id }));
        }

        if message.get("role").and_then(Value::as_str) == Some("assistant")
            && !is_pi_failed_stop_reason(stop_reason)
        {
            let Some(snap) = self.store.rebuild_task_snapshot(&task_id) else {
                let reason = format!("找不到任务快照：{task_id}");
                st.controller_abort_reason = Some(reason.clone());
                return json!({ "abort": true, "reason": reason });
            };
            let (cat, work_role) = ha_runtime::stats::classify_task_agent_and_role(&holder, &snap);
            let proj = ha_types::project_id_from_agent_key(&holder);
            let stat_proj = if !proj.is_empty()
                && !ha_types::is_global_project(proj)
                && proj != "framework-monitor"
            {
                proj.to_string()
            } else {
                snap.project_id.clone().unwrap_or_else(|| proj.to_string())
            };
            let now_utc = chrono::Utc::now();
            let (in_tok, out_tok, cached_tok, total_tok) = step_usage.map_or((0, 0, 0, 0), |u| {
                (
                    u.input_tokens,
                    u.output_tokens,
                    u.cached_input_tokens,
                    u.total_tokens,
                )
            });
            self.record_model_usage(&ha_operators::stats_op::UsageLedgerRecord {
                ts: now_utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                ts_ms: now_utc.timestamp_millis(),
                provider_id: st.provider_id.clone(),
                key_id: "pi-cli-checkpoint".to_string(),
                model: st.effective_model.clone(),
                project_id: stat_proj,
                agent_key: holder.clone(),
                agent_category: cat.to_string(),
                work_role: work_role.to_string(),
                task_id: Some(task_id.clone()),
                ok: true,
                error_code: None,
                input_tokens: in_tok,
                output_tokens: out_tok,
                cached_input_tokens: cached_tok,
                total_tokens: total_tok,
                latency_ms: step_ms,
                cache_slot: None,
                sticky_turn_state_hit: None,
            });
        }

        if *abort_rx.borrow() {
            st.controller_abort_reason = Some(CANCELLED_REASON.into());
            return json!({ "abort": true, "reason": CANCELLED_REASON });
        }
        if stop_requested || st.terminal_outcome_committed {
            return json!({ "abort": true, "entries": [], "continue": false });
        }

        let Some(latest_snap) = self.store.rebuild_task_snapshot(&task_id) else {
            let reason = format!("找不到任务快照：{task_id}");
            st.controller_abort_reason = Some(reason.clone());
            return json!({ "abort": true, "reason": reason });
        };
        if self.is_task_inference_paused(&latest_snap) {
            let reason = "任务推理已被暂停".to_string();
            st.controller_abort_reason = Some(reason.clone());
            return json!({ "abort": true, "reason": reason });
        }

        st.messages.push(assistant_msg);
        st.messages.extend(result_msgs);
        if !message_entry_id.is_empty() {
            st.step_anchors.push(StepEntryAnchor {
                message_entry_id,
                tool_result_entry_ids,
            });
        }

        // Only run budget & checkpoint rotation when Pi is actually going to continue into
        // another assistant turn (i.e. this step produced tool results).
        if tool_results.is_empty() {
            return json!({ "abort": false, "entries": [], "continue": false });
        }

        if let Some(reset) = self.take_pending_context_reset_for_plugin(&task_id) {
            let scope = crate::pi_backend::cli_args::resolve_pi_session_scope(
                &holder,
                &task_id,
                latest_snap.parent_task_id.is_some(),
                latest_snap.subagent_role,
            );
            crate::pi_backend::cli_args::clear_pi_session(&self.config.data_root, scope);
            match self.rebuild_context_after_checkpoint_branch_for_plugin(
                &task_id,
                &holder,
                st.role,
                &st.tools,
                &reset,
            ) {
                Ok((new_messages, new_layout)) => {
                    st.step_anchors.clear();
                    st.folded_entry_ids.clear();
                    st.messages = new_messages;
                    st.layout = new_layout;
                    let target_summary = latest_snap
                        .checkpoints
                        .iter()
                        .find(|c| c.checkpoint_id == reset.target_checkpoint_id)
                        .map(|c| c.summary.as_str())
                        .unwrap_or("");
                    let mut summary_parts = Vec::new();
                    if !target_summary.trim().is_empty() {
                        summary_parts.push(format!(
                            "[HumanAgent Checkpoint `{}`]\n{}",
                            reset.target_checkpoint_id,
                            target_summary.trim()
                        ));
                    }
                    if let Some(ref rem) = reset.reminder_message {
                        if !rem.trim().is_empty() {
                            summary_parts.push(rem.clone());
                        }
                    }
                    if summary_parts.is_empty() {
                        summary_parts.push(format!(
                            "[HumanAgent Checkpoint Branch Reset -> `{}`]",
                            reset.target_checkpoint_id
                        ));
                    }
                    return json!({
                        "abort": false,
                        "entries": [{
                            "type": "compaction",
                            "summary": summary_parts.join("\n\n"),
                            "firstKeptEntryId": Value::Null,
                            "details": {
                                "source": "humanagent",
                                "reason": reset.reason,
                                "targetCheckpointId": reset.target_checkpoint_id,
                            }
                        }],
                        "continue": false,
                    });
                }
                Err(err) => {
                    let reason = format!("{}: {}", err.code, err.message);
                    st.controller_abort_reason = Some(reason.clone());
                    return json!({
                        "abort": true,
                        "reason": reason,
                    });
                }
            }
        }

        let mut req = ModelRequest {
            endpoint: st.endpoint.clone(),
            messages: st.messages.clone(),
            tools: st.tools.clone(),
            stream: true,
            cache_key: None,
            session_id: Some(task_id.clone()),
            conversation_id: None,
        };
        let keep = self.config.compact_keep_recent_steps;
        let mut layout_clone = st.layout.clone();
        let plan = match self.prepare_step_context_budget_for_plugin(
            &task_id,
            &latest_snap,
            &mut layout_clone,
            &mut req,
            None,
            keep,
        ) {
            Ok(plan) => {
                st.layout = layout_clone;
                plan
            }
            Err(err) => {
                let reason = format!("{}: {}", err.code, err.message);
                st.controller_abort_reason = Some(reason.clone());
                return json!({
                    "abort": true,
                    "reason": reason,
                });
            }
        };

        match plan {
            StepBudgetPlan::Normal { folded: false } => {
                st.messages = req.messages;
                json!({ "abort": false, "entries": [], "continue": false })
            }
            StepBudgetPlan::Normal { folded: true } => {
                st.messages = req.messages;
                let keep_steps = keep.max(1);
                let fold_end = st.step_anchors.len().saturating_sub(keep_steps);
                let mut entries = Vec::new();
                let anchors_to_fold: Vec<String> = st.step_anchors[..fold_end]
                    .iter()
                    .flat_map(|a| a.tool_result_entry_ids.iter().cloned())
                    .collect();
                for tid in anchors_to_fold {
                    if st.folded_entry_ids.insert(tid.clone()) {
                        entries.push(json!({
                            "type": "context_edit",
                            "targetId": tid,
                            "replacement": {
                                "content": [{ "type": "text", "text": "[HumanAgent 已折叠历史工具输出]" }]
                            }
                        }));
                    }
                }
                json!({ "abort": false, "entries": entries, "continue": false })
            }
            StepBudgetPlan::RotateCheckpoint(mut rot) => {
                let summary_req = ModelRequest {
                    endpoint: st.endpoint.clone(),
                    messages: req.messages,
                    tools: Vec::new(),
                    stream: true,
                    cache_key: None,
                    session_id: None,
                    conversation_id: None,
                };
                let changes_snapshot: Vec<FileChangeRecord> = Vec::new();
                let role_snapshot = st.role;
                let endpoint_snapshot = st.endpoint.clone();
                let tools_snapshot = st.tools.clone();
                drop(st);

                let mut abort_rx_cloned = abort_rx.clone();
                let summary_res = self
                    .invoke_pi_single_turn(&summary_req, Some(&mut abort_rx_cloned), &mut |_| {})
                    .await;

                let mut st = state.lock().await;
                let summary_text = match summary_res {
                    Ok((text, _)) if !text.trim().is_empty() => text,
                    Ok(_) => {
                        let reason =
                            "context.budget.empty_handoff: Pi Checkpoint 摘要返回空正文".to_string();
                        st.controller_abort_reason = Some(reason.clone());
                        return json!({
                            "abort": true,
                            "reason": reason,
                        });
                    }
                    Err(err) => {
                        let reason = format!("{}: {}", err.code, err.message);
                        st.controller_abort_reason = Some(reason.clone());
                        return json!({
                            "abort": true,
                            "reason": reason,
                        });
                    }
                };

                let mut published = None;
                for _ in 0..4 {
                    match self.commit_rotated_checkpoint_and_rebuild_context_for_plugin(
                        PluginCheckpointRotationInput {
                            task_id: &task_id,
                            snap: &latest_snap,
                            holder: &holder,
                            role: role_snapshot,
                            endpoint: &endpoint_snapshot,
                            tools: &tools_snapshot,
                            turn_file_changes: &changes_snapshot,
                            rot: rot.clone(),
                            summary_text: &summary_text,
                            prompt: None,
                        },
                    ) {
                        Ok(RotationResult::ExpandSummary(next_rot)) => {
                            rot = next_rot;
                        }
                        Ok(RotationResult::Published(new_messages, new_layout)) => {
                            published = Some((new_messages, new_layout, rot.retained_steps));
                            break;
                        }
                        Err(err) => {
                            let reason = format!("{}: {}", err.code, err.message);
                            st.controller_abort_reason = Some(reason.clone());
                            return json!({
                                "abort": true,
                                "reason": reason,
                            });
                        }
                    }
                }

                let Some((new_messages, new_layout, retained_steps)) = published else {
                    let reason = "context.budget: Checkpoint 摘要在最大缩尾次数内仍无法适配窗口".to_string();
                    st.controller_abort_reason = Some(reason.clone());
                    return json!({
                        "abort": true,
                        "reason": reason,
                    });
                };

                let first_kept_entry_id = if retained_steps == 0 || st.step_anchors.is_empty() {
                    st.step_anchors.clear();
                    st.folded_entry_ids.clear();
                    Value::Null
                } else {
                    let keep_idx = st.step_anchors.len().saturating_sub(retained_steps);
                    let kept_id = st
                        .step_anchors
                        .get(keep_idx)
                        .map(|a| json!(a.message_entry_id))
                        .unwrap_or(Value::Null);
                    st.step_anchors.drain(..keep_idx);
                    kept_id
                };
                st.messages = new_messages;
                st.layout = new_layout;
                if !changes_snapshot.is_empty() {
                    st.turn_file_changes = changes_snapshot;
                }

                let compaction_entry = json!({
                    "type": "compaction",
                    "summary": format!("[HumanAgent Checkpoint]\n{summary_text}"),
                    "firstKeptEntryId": first_kept_entry_id,
                    "details": {
                        "source": "humanagent",
                        "reason": format!("{:?}", rot.reason),
                    }
                });
                json!({
                    "abort": false,
                    "entries": [compaction_entry],
                    "continue": false,
                })
            }
        }
    }

    async fn run_pi_checkpoint_rpc_turn(
        self: &Arc<Self>,
        input: PiCheckpointRpcTurnInput<'_>,
    ) -> Result<(PiTurnOutput, u64), KernelError> {
        let PiCheckpointRpcTurnInput {
            bin,
            task_id,
            snap,
            holder,
            provider_id,
            endpoint,
            effort,
            request,
            abort_rx,
        } = input;
        let cwd = &request.cwd;
        let role = ConsoleAgentRole::from_agent_key(holder);
        let effective_sandbox = self.prepare_ext_cli_sandbox(snap, holder, cwd)?;

        let controller_ext_path = ensure_pi_step_controller_extension(&self.config.data_root)
            .map_err(KernelError::Invalid)?;
        let (kernel_tools_json, wire_mapping) =
            build_pi_kernel_tool_descriptors(&request.tools).map_err(KernelError::Invalid)?;

        let mut system_prompt_text = request.system_prompt.clone();
        if !wire_mapping.is_empty() {
            system_prompt_text.push_str("\n\n[Pi 内核工具映射表]\n在本运行环境中，HumanAgent 内核工具已注册为如下 `ha_*` 工具名（请直接调用对应 `ha_*` 工具，底层语义完全一致）：\n");
            for (wire, kernel) in &wire_mapping {
                system_prompt_text.push_str(&format!("- `{wire}` -> `{kernel}`\n"));
            }
        }

        let sys_file_path = std::env::temp_dir()
            .join(format!("ha-pi-sys-{}.md", uuid::Uuid::new_v4().simple()));
        ha_types::atomic_write_str(&sys_file_path, &system_prompt_text).map_err(|e| {
            KernelError::Invalid(format!("写入 Pi 系统提示词临时文件失败：{e}"))
        })?;
        let _sys_guard = TempPathGuard::file(sys_file_path.clone());

        if let Some(dir) = &request.session_dir {
            std::fs::create_dir_all(dir)
                .map_err(|e| KernelError::Invalid(format!("创建 Pi 会话目录失败：{e}")))?;
        }
        let session_dir_str = request
            .session_dir
            .as_ref()
            .map(|p| p.to_string_lossy().to_string());
        let args = build_pi_checkpoint_rpc_args(PiCheckpointRpcArgsInput {
            model: &endpoint.model,
            effort: effort,
            is_readonly_role: request.readonly,
            controller_ext_path: &controller_ext_path.to_string_lossy(),
            system_prompt_file: &sys_file_path.to_string_lossy(),
            session_id: request.session_id.as_deref(),
            session_dir: session_dir_str.as_deref(),
        });

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| KernelError::Invalid(format!("绑定 Pi 控制回环端口失败：{e}")))?;
        let ctrl_addr = listener
            .local_addr()
            .map_err(|e| KernelError::Invalid(format!("读取 Pi 控制端口失败：{e}")))?;
        let ctrl_url = format!("http://{ctrl_addr}");
        let ctrl_token = uuid::Uuid::new_v4().simple().to_string();

        let wire_to_kernel_tool: BTreeMap<String, String> = wire_mapping.into_iter().collect();
        let ctrl_state = Arc::new(Mutex::new(RpcControllerState {
            task_id: task_id.to_string(),
            holder: holder.to_string(),
            cwd: cwd.clone(),
            readonly: request.readonly,
            role,
            endpoint: endpoint.clone(),
            provider_id: provider_id.to_string(),
            effective_model: endpoint.model.clone(),
            effective_sandbox: effective_sandbox.clone(),
            tools: request.tools.clone(),
            messages: request.mirrored_messages.clone(),
            layout: request.layout.clone(),
            step_anchors: Vec::new(),
            folded_entry_ids: HashSet::new(),
            wire_to_kernel_tool,
            terminal_outcome_committed: false,
            controller_abort_reason: None,
            last_context_tokens: 0,
            last_assistant_text: String::new(),
            turn_file_changes: Vec::new(),
            last_step_started: std::time::Instant::now(),
            step_count: 0,
        }));

        let (ctrl_stop_tx, mut ctrl_stop_rx) = watch::channel(false);
        let rt_clone = Arc::clone(self);
        let st_clone = Arc::clone(&ctrl_state);
        let token_clone = ctrl_token.clone();
        let abort_clone = abort_rx.clone();
        let ctrl_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = ctrl_stop_rx.changed() => {
                        if *ctrl_stop_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, _)) => {
                                let rt = Arc::clone(&rt_clone);
                                let st = Arc::clone(&st_clone);
                                let tok = token_clone.clone();
                                let ab = abort_clone.clone();
                                tokio::spawn(async move {
                                    rt.handle_pi_ctrl_http(PiCtrlHttpInput { stream: stream, expected_token: tok, state: st, abort_rx: ab }).await;
                                });
                            }
                            Err(_) => break,
                        }
                    }
                }
            }
        });

        let mut cmd = Command::new(bin);
        cmd.current_dir(cwd)
            .args(&args)
            .env("HA_PI_CTRL_URL", &ctrl_url)
            .env("HA_PI_CTRL_TOKEN", &ctrl_token)
            .env("HA_PI_KERNEL_TOOLS_JSON", &kernel_tools_json)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd
            .spawn()
            .map_err(|e| KernelError::Invalid(format!("启动 Pi RPC 进程失败：{e}")))?;
        let mut child_stdin = child
            .stdin
            .take()
            .ok_or_else(|| KernelError::Invalid("Pi RPC stdin pipe 不可用".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| KernelError::Invalid("Pi RPC stdout pipe 不可用".into()))?;
        let stderr_handle = spawn_stderr_collector(child.stderr.take());

        let init_cmds = [
            json!({ "id": "ha-init-1", "type": "set_auto_compaction", "enabled": false }),
            json!({ "id": "ha-init-2", "type": "set_auto_retry", "enabled": false }),
            json!({ "id": "ha-prompt-1", "type": "prompt", "message": request.user_prompt }),
        ];
        for c in &init_cmds {
            let line = format!("{}\n", c);
            if let Err(e) = child_stdin.write_all(line.as_bytes()).await {
                signal_pi_ctrl_stop(&ctrl_stop_tx);
                if let Err(kill_err) = child.kill().await {
                    eprintln!("[pi-rpc] kill after init write failure: {kill_err}");
                }
                return Err(KernelError::Invalid(format!("写入 Pi RPC 初始化指令失败：{e}")));
            }
        }
        if let Err(e) = child_stdin.flush().await {
            signal_pi_ctrl_stop(&ctrl_stop_tx);
            if let Err(kill_err) = child.kill().await {
                eprintln!("[pi-rpc] kill after init flush failure: {kill_err}");
            }
            return Err(KernelError::Invalid(format!("刷新 Pi RPC 初始化指令失败：{e}")));
        }

        let mut reader = BufReader::new(stdout).lines();
        let mut session_id = request.session_id.clone();
        let mut streamed_text = String::new();
        let mut result_error: Option<String> = None;
        let mut saw_settled = false;
        let mut abort_sent = false;
        if *abort_rx.borrow() {
            abort_sent = true;
            result_error = Some(CANCELLED_REASON.into());
            send_pi_abort_command(&mut child_stdin).await;
        }

        loop {
            tokio::select! {
                _ = abort_rx.changed(), if !abort_sent => {
                    if *abort_rx.borrow() {
                        abort_sent = true;
                        result_error = Some(CANCELLED_REASON.into());
                        send_pi_abort_command(&mut child_stdin).await;
                    }
                }
                next_line = reader.next_line() => {
                    match next_line {
                        Ok(Some(line)) => {
                            let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
                                continue;
                            };
                            match v.get("type").and_then(Value::as_str) {
                                Some("response") => {
                                    let cmd_name = v.get("command").and_then(Value::as_str).unwrap_or("");
                                    let ok = v.get("success").and_then(Value::as_bool).unwrap_or(true);
                                    if !ok && matches!(cmd_name, "prompt" | "set_auto_compaction" | "set_auto_retry") {
                                        let err_msg = v.get("error").and_then(Value::as_str).unwrap_or("Pi RPC command failed");
                                        result_error = Some(format!("Pi RPC `{cmd_name}` 失败：{err_msg}"));
                                        break;
                                    }
                                    if cmd_name == "get_state" {
                                        if let Some(id) = v.get("data").and_then(|d| d.get("sessionId")).and_then(Value::as_str) {
                                            if !id.trim().is_empty() {
                                                session_id = Some(id.to_string());
                                            }
                                        }
                                    }
                                }
                                Some("message_update") => {
                                    if let Some(ame) = v.get("assistantMessageEvent") {
                                        if ame.get("type").and_then(Value::as_str) == Some("text_delta") {
                                            if let Some(delta) = ame.get("delta").and_then(Value::as_str) {
                                                streamed_text.push_str(delta);
                                            }
                                        }
                                    }
                                }
                                Some("tool_execution_start") => {
                                    if let Err(e) = self.record_pi_tool_start(task_id, "pi-rpc", &v) {
                                        result_error = Some(e);
                                        send_pi_abort_command(&mut child_stdin).await;
                                        break;
                                    }
                                }
                                Some("tool_execution_end") => {
                                    if let Err(e) = self.record_pi_tool_end(task_id, "pi-rpc", &v, None) {
                                        result_error = Some(e);
                                        send_pi_abort_command(&mut child_stdin).await;
                                        break;
                                    }
                                }
                                Some("message_end") => {
                                    if let Some(msg) = v.get("message") {
                                        if msg.get("role").and_then(Value::as_str) == Some("assistant") {
                                            let stop = msg.get("stopReason").and_then(Value::as_str).unwrap_or("");
                                            let committed = ctrl_state.lock().await.terminal_outcome_committed;
                                            match ha_operators::subjects::s5_turn_settlement::classify_pi_rpc_stream_failure(
                                                ha_operators::subjects::s5_turn_settlement::PiRpcStreamEventKind::MessageEnd,
                                                stop,
                                                false,
                                                committed,
                                                result_error.is_some(),
                                            ) {
                                                ha_operators::subjects::s5_turn_settlement::PiRpcStreamFailureKind::MessageError => {
                                                    result_error = msg
                                                        .get("errorMessage")
                                                        .and_then(Value::as_str)
                                                        .map(ToString::to_string)
                                                        .or_else(|| Some("Pi RPC 模型返回 error 状态".into()));
                                                }
                                                ha_operators::subjects::s5_turn_settlement::PiRpcStreamFailureKind::Cancelled => {
                                                    result_error = Some(CANCELLED_REASON.into());
                                                }
                                                ha_operators::subjects::s5_turn_settlement::PiRpcStreamFailureKind::None => {}
                                            }
                                        }
                                    }
                                }
                                Some("agent_settled") => {
                                    saw_settled = true;
                                    let aborted = v.get("aborted").and_then(Value::as_bool).unwrap_or(false);
                                    let committed = ctrl_state.lock().await.terminal_outcome_committed;
                                    if matches!(
                                        ha_operators::subjects::s5_turn_settlement::classify_pi_rpc_stream_failure(
                                            ha_operators::subjects::s5_turn_settlement::PiRpcStreamEventKind::AgentSettled,
                                            "",
                                            aborted,
                                            committed,
                                            result_error.is_some(),
                                        ),
                                        ha_operators::subjects::s5_turn_settlement::PiRpcStreamFailureKind::Cancelled
                                    ) {
                                        result_error = Some(CANCELLED_REASON.into());
                                    }
                                    break;
                                }
                                _ => {}
                            }
                        }
                        Ok(None) => break,
                        Err(e) => {
                            result_error = Some(format!("读取 Pi RPC 输出流失败：{e}"));
                            break;
                        }
                    }
                }
            }
        }

        // Orderly shutdown via stdin EOF; kill if Pi doesn't exit within 5s.
        drop(child_stdin);
        let status = match tokio::time::timeout(std::time::Duration::from_secs(5), child.wait()).await
        {
            Ok(Ok(st)) => st,
            Ok(Err(e)) => {
                signal_pi_ctrl_stop(&ctrl_stop_tx);
                ctrl_task.abort();
                return Err(unsettled_difference_error(
                    &format!("等待 Pi RPC 退出失败：{e}"),
                    SNAPSHOT_DISABLED_NOTE,
                ));
            }
            Err(_) => {
                if let Err(e) = child.kill().await {
                    signal_pi_ctrl_stop(&ctrl_stop_tx);
                    ctrl_task.abort();
                    return Err(stop_failure_error(
                        result_error.as_deref().unwrap_or("Pi RPC 超时未退出"),
                        &e,
                    ));
                }
                child
                    .wait()
                    .await
                    .map_err(|e| stop_failure_error("Pi RPC kill 后等待失败", &e))?
            }
        };
        signal_pi_ctrl_stop(&ctrl_stop_tx);
        if let Err(join_err) = ctrl_task.await {
            eprintln!("[pi-rpc] controller server task join notice: {join_err}");
        }

        let stderr_text = stderr_handle.await.unwrap_or_default();
        let st_guard = ctrl_state.lock().await;
        let terminal_outcome_committed = st_guard.terminal_outcome_committed;
        let controller_abort_reason = st_guard.controller_abort_reason.clone();
        let effective_model = st_guard.effective_model.clone();
        let last_context_tokens = st_guard.last_context_tokens;
        let last_assistant_text = st_guard.last_assistant_text.clone();
        drop(st_guard);

        let action = ha_operators::subjects::s5_turn_settlement::s5_pi_rpc_turn_settlement()
            .run(
                &ha_operators::subjects::s5_turn_settlement::S5PiRpcTurnSettlementPolicyTable,
                ha_operators::subjects::s5_turn_settlement::PiRpcTurnSettlementRequest::State {
                    committed: terminal_outcome_committed,
                    has_controller_abort_reason: controller_abort_reason.is_some()
                        || result_error.is_some(),
                    process_failed_exit: !terminal_outcome_committed && !status.success(),
                    diff_ok: true,
                    saw_settled,
                    has_last_text: !last_assistant_text.trim().is_empty(),
                    has_streamed_text: !streamed_text.trim().is_empty(),
                },
            )
            .expect("s5_pi_rpc_turn_settlement must decide every Pi RPC settlement state");
        use ha_operators::subjects::s5_turn_settlement::PiRpcTurnSettlementAction as PiAction;
        match action {
            PiAction::FailAbort => {
                let reason = controller_abort_reason
                    .or(result_error)
                    .unwrap_or_else(|| CANCELLED_REASON.to_string());
                return Err(unsettled_difference_error(
                    &reason,
                    SNAPSHOT_DISABLED_NOTE,
                ));
            }
            PiAction::FailProcess => {
                let reason = if let Some(reason) = result_error {
                    reason
                } else {
                    format!(
                        "Pi RPC 进程异常退出（{}）{}",
                        status,
                        stderr_text.trim()
                    )
                };
                return Err(unsettled_difference_error(
                    &reason,
                    SNAPSHOT_DISABLED_NOTE,
                ));
            }
            PiAction::FailDiff => {
                return Err(unsettled_difference_error(
                    "Pi RPC 轮次已完成，但差异采集失败",
                    SNAPSHOT_DISABLED_NOTE,
                ));
            }
            _ => {}
        }
        if matches!(action, PiAction::FailMissingSettled) {
            return Err(unsettled_difference_error(
                "Pi RPC 输出流缺少 agent_settled 结束事件",
                SNAPSHOT_DISABLED_NOTE,
            ));
        }

        let response_text = match action {
            PiAction::CommittedLastText | PiAction::SuccessLastText => last_assistant_text,
            PiAction::CommittedStreamedText | PiAction::SuccessStreamedText => streamed_text,
            PiAction::CommittedFallback => "任务已通过内核工具完成交付。".to_string(),
            PiAction::FailNoText => {
                return Err(unsettled_difference_error(
                    "Pi RPC 未返回有效正文结果",
                    SNAPSHOT_DISABLED_NOTE,
                ))
            }
            PiAction::FailAbort | PiAction::FailProcess | PiAction::FailDiff | PiAction::FailMissingSettled => {
                return Err(unsettled_difference_error(
                    "Pi RPC 轮次未达成有效收敛终态",
                    SNAPSHOT_DISABLED_NOTE,
                ))
            }
        };

        Ok((
            PiTurnOutput {
                response_text,
                session_id,
                effective_model,
                file_changes: Vec::new(),
                terminal_outcome_committed,
            },
            last_context_tokens,
        ))
    }
}

