//! HumanAgent `InferenceHost` binding over `KernelRuntime`, bridging the shared
//! `agent_inference_chips::InferenceEngine` to HumanAgent storage, tool sandbox, and telemetry.

use crate::KernelRuntime;
use agent_inference_chips::context::{ContextAssembleInput, HistoryPolicy};
use agent_inference_chips::inference::ExitContractPolicy;
use agent_inference_chips::ports::{
    EncodedHttpRequest, EndpointSpec, ModelEvent as ChipModelEvent, ModelStepOutput, Protocol,
    Role, SlotContent, SlotSpec, StepError, ToolCall as ChipToolCall, ToolResult as ChipToolResult,
    ToolSchema,
};
use agent_inference_chips::protocol::decode::{
    compute_model_timing, decode_anthropic_json_response, decode_responses_json_response,
    AnthropicStreamDecoder, ResponsesStreamDecoder,
};
use agent_inference_chips::{EngineEvent, HostFuture, HostToolAuth, InferenceHost};
use ha_operators::fsm::{authorize_turn_tool_calls, TurnToolAuthDecision, TurnToolPolicy};
use ha_operators::inference_bridge::{
    checkpoint_to_history_item, endpoint_to_chip, image_to_chip, tool_call_from_chip,
    tool_schema_to_chip,
};
use ha_operators::tool_ops::{is_pure_readonly_tool, run_tool_operator_with_cancel, ToolContext};
use ha_types::{ConsoleAgentRole, ModelEndpointConfig, SandboxConfig};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

const KERNEL_HOST_SLOTS: &[SlotSpec] = &[
    SlotSpec {
        slot_id: "system",
        role: Role::System,
        dedup_tail: 0,
        in_frozen_prefix: true,
    },
    SlotSpec {
        slot_id: "memory",
        role: Role::User,
        dedup_tail: 0,
        in_frozen_prefix: true,
    },
    SlotSpec {
        slot_id: "directive",
        role: Role::User,
        dedup_tail: 0,
        in_frozen_prefix: true,
    },
    SlotSpec {
        slot_id: "checkpoints",
        role: Role::User,
        dedup_tail: 0,
        in_frozen_prefix: true,
    },
    SlotSpec {
        slot_id: "active",
        role: Role::User,
        dedup_tail: 0,
        in_frozen_prefix: false,
    },
];

/// Concrete HumanAgent host adapter allowing `agent_inference_chips::InferenceEngine` to run
/// directly over `KernelRuntime`.
pub struct KernelInferenceHost {
    pub rt: Arc<KernelRuntime>,
    pub task_id: String,
    pub holder: String,
    pub role: ConsoleAgentRole,
    pub endpoint: ModelEndpointConfig,
    pub tool_policy: TurnToolPolicy,
    pub sandbox: SandboxConfig,
    pub ws_root: PathBuf,
    pub write_scope: Vec<String>,
    pub exit_policy: ExitContractPolicy,
}

impl InferenceHost for KernelInferenceHost {
    fn load_context(&self) -> HostFuture<'_, ContextAssembleInput> {
        Box::pin(async move {
            let snap = self
                .rt
                .store
                .rebuild_task_snapshot(&self.task_id)
                .ok_or_else(|| {
                    StepError::new("context.task", format!("unknown task {}", self.task_id), false)
                })?;
            let system = KernelRuntime::assemble_static_prompt_for_role(
                self.role,
                snap.subagent_role,
                snap.workspace_cwd.as_deref(),
            );
            let mut prefix_slots = vec![SlotContent {
                slot_id: "system".into(),
                role: Role::System,
                content: system,
                images: vec![],
                dedup_tail: 0,
            }];
            if snap.subagent_role.is_none() {
                let mem = self
                    .rt
                    .build_scoped_core_memory_prompt(self.role, snap.project_id.as_deref());
                if let Some(msg) = ha_operators::context_op::build_memory_reference_message(&mem) {
                    prefix_slots.push(SlotContent {
                        slot_id: "memory".into(),
                        role: Role::User,
                        content: msg,
                        images: vec![],
                        dedup_tail: 0,
                    });
                }
            }
            prefix_slots.push(SlotContent {
                slot_id: "directive".into(),
                role: Role::User,
                content: snap.directive.clone(),
                images: snap.images.iter().map(image_to_chip).collect(),
                dedup_tail: 0,
            });
            let history_items = snap
                .checkpoints
                .iter()
                .map(checkpoint_to_history_item)
                .collect();
            Ok(ContextAssembleInput {
                slot_specs: KERNEL_HOST_SLOTS.to_vec(),
                active_slot_id: "active".into(),
                history_slot_id: "checkpoints".into(),
                prefix_slots,
                tail_slots: vec![],
                history_items,
                folded_boundary: 0,
                active_handoff_id: None,
                history_policy: HistoryPolicy::default(),
                is_terminal_or_closed: snap.status.is_terminal(),
                archived: snap.archived,
                cached_live: None,
                restored_handoff_tail: vec![],
                unconsumed_journal_live_messages: vec![],
                drop_call_ids: vec![],
            })
        })
    }

    fn resolve_endpoint(
        &self,
        _is_failover: bool,
        _tried: &[String],
    ) -> HostFuture<'_, (String, EndpointSpec, Vec<ToolSchema>, bool)> {
        Box::pin(async move {
            let ep = endpoint_to_chip(&self.endpoint);
            let tools = self
                .tool_policy
                .tools
                .iter()
                .map(tool_schema_to_chip)
                .collect();
            Ok(("kernel-primary".into(), ep, tools, false))
        })
    }

    fn invoke_model<'a>(
        &'a self,
        encoded: EncodedHttpRequest,
        abort_rx: &'a mut watch::Receiver<bool>,
    ) -> HostFuture<'a, ModelStepOutput> {
        Box::pin(async move {
            let started = Instant::now();
            let timeout = Duration::from_millis(encoded.timeout_ms);
            let mut builder = self.rt.client.post(&encoded.url);
            for (k, v) in &encoded.headers {
                builder = builder.header(k, v);
            }
            let send_fut = tokio::time::timeout(timeout, builder.json(&encoded.body).send());
            let resp = tokio::select! {
                biased;
                _ = abort_rx.wait_for(|v| *v) => {
                    return Err(StepError::new("task.aborted", "turn aborted before response", false));
                }
                r = send_fut => match r {
                    Ok(Ok(resp)) => resp,
                    Ok(Err(e)) => return Err(StepError::new("provider.network", e.to_string(), true)),
                    Err(_) => return Err(StepError::new("provider.header_timeout", "HTTP header timeout", true)),
                }
            };
            let status = resp.status();
            if !status.is_success() {
                let code = status.as_u16();
                let body = resp.text().await.unwrap_or_default();
                return Err(StepError::new(
                    format!("provider.{code}"),
                    if body.is_empty() {
                        format!("HTTP {code}")
                    } else {
                        body
                    },
                    code == 429 || code >= 500,
                ));
            }
            let content_type = resp
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            let raw_body = resp
                .text()
                .await
                .map_err(|e| StepError::new("provider.network", e.to_string(), true))?;
            let duration_ms = started.elapsed().as_millis() as u64;

            let events: Vec<ChipModelEvent> = if content_type.contains("text/event-stream") {
                let mut collected = Vec::new();
                match encoded.protocol {
                    Protocol::Anthropic => {
                        let mut dec = AnthropicStreamDecoder::new();
                        for line in raw_body.lines() {
                            if let Some(data) = line.strip_prefix("data:").map(str::trim) {
                                if data.is_empty() || data == "[DONE]" {
                                    continue;
                                }
                                let evt: Value = serde_json::from_str(data)
                                    .map_err(|e| StepError::new("provider.parse", e.to_string(), false))?;
                                collected.extend(dec.fold_sse_event(&evt, &encoded.wire_to_internal_tools)?);
                            }
                        }
                        collected.push(dec.into_completed_event()?);
                    }
                    Protocol::Responses | Protocol::CodexResponses => {
                        let mut dec = ResponsesStreamDecoder::new();
                        for line in raw_body.lines() {
                            if let Some(data) = line.strip_prefix("data:").map(str::trim) {
                                if data.is_empty() || data == "[DONE]" {
                                    continue;
                                }
                                collected.extend(dec.fold_sse_raw_line(data, &encoded.wire_to_internal_tools)?);
                            }
                        }
                        collected.push(dec.into_completed_event()?);
                    }
                }
                collected
            } else {
                let data: Value = serde_json::from_str(&raw_body)
                    .map_err(|e| StepError::new("provider.parse", e.to_string(), false))?;
                match encoded.protocol {
                    Protocol::Anthropic => {
                        decode_anthropic_json_response(&data, &encoded.wire_to_internal_tools)?
                    }
                    Protocol::Responses | Protocol::CodexResponses => {
                        decode_responses_json_response(&data, &encoded.wire_to_internal_tools)?
                    }
                }
            };

            let mut reasoning = String::new();
            let mut text = String::new();
            let mut tool_calls = Vec::new();
            let mut usage = None;
            for ev in events {
                match ev {
                    ChipModelEvent::ReasoningDelta { delta } => reasoning.push_str(&delta),
                    ChipModelEvent::Completed {
                        text: t,
                        tool_calls: tc,
                        usage: u,
                    } => {
                        text = t;
                        tool_calls = tc;
                        usage = u;
                    }
                    ChipModelEvent::Error {
                        code,
                        message,
                        retryable,
                    } => return Err(StepError::new(code, message, retryable)),
                    _ => {}
                }
            }
            let timing = compute_model_timing(
                &self.endpoint.model,
                &text,
                &tool_calls,
                usage.as_ref(),
                duration_ms,
                Some(duration_ms),
            );
            Ok(ModelStepOutput {
                text,
                reasoning,
                tool_calls,
                usage,
                timing,
            })
        })
    }

    fn authorize_tool(&self, call: &ChipToolCall) -> HostToolAuth {
        let ha_call = tool_call_from_chip(call);
        let decisions =
            authorize_turn_tool_calls(&[ha_call], &self.tool_policy, &self.write_scope);
        match decisions.into_iter().next().map(|(_, d)| d) {
            Some(TurnToolAuthDecision::Allowed(_)) => HostToolAuth {
                allowed: true,
                readonly: is_pure_readonly_tool(&call.name),
                denial_message: None,
            },
            Some(TurnToolAuthDecision::Denied(tr)) => HostToolAuth {
                allowed: false,
                readonly: false,
                denial_message: Some(tr.output),
            },
            None => HostToolAuth {
                allowed: false,
                readonly: false,
                denial_message: Some(format!("tool `{}` authorization empty", call.name)),
            },
        }
    }

    fn execute_tool<'a>(
        &'a self,
        call: &'a ChipToolCall,
        abort_rx: &'a mut watch::Receiver<bool>,
    ) -> HostFuture<'a, (ChipToolResult, Option<String>)> {
        Box::pin(async move {
            let ha_call = tool_call_from_chip(call);
            let ctx = ToolContext {
                task_id: &self.task_id,
                agent_key: Some(self.holder.as_str()),
                workspace_root: &self.ws_root,
                logs_root: None,
                sandbox: &self.sandbox,
            };
            let res =
                run_tool_operator_with_cancel(&ctx, &ha_call, Some(abort_rx.clone()), None).await;
            Ok((
                ChipToolResult {
                    call_id: res.call_id,
                    name: res.name,
                    ok: res.ok,
                    output: res.output,
                },
                None,
            ))
        })
    }

    fn exit_contract_policy(&self) -> ExitContractPolicy {
        self.exit_policy.clone()
    }

    fn on_event(&self, event: EngineEvent) -> HostFuture<'_, ()> {
        Box::pin(async move {
            let now = chrono::Utc::now().to_rfc3339();
            match event {
                EngineEvent::ModelCompleted { .. } => {
                    self.rt
                        .record_task_real_progress(&self.task_id, "model.text", None, &now, None);
                }
                EngineEvent::ToolBatchCompleted { .. } => {
                    self.rt
                        .record_task_real_progress(&self.task_id, "tool.result", None, &now, None);
                }
                _ => {}
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CreateTrustLevel;
    use agent_inference_chips::inference::FinalDisposition;
    use agent_inference_chips::{InferenceEngine, TurnRunConfig};
    use ha_operators::fsm::{resolve_turn_tool_policy, TurnToolPolicyInput};
    use ha_operators::task_ops::TaskCreateInput;
    use ha_types::{ProviderProtocol, SandboxMode, TaskKind};
    use serde_json::json;
    use std::collections::{BTreeMap, VecDeque};
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_responses_mock(bodies: Vec<Value>) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let queue = Arc::new(Mutex::new(VecDeque::from(bodies)));
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 65536];
                let _ = socket.read(&mut buf).await;
                let next = queue.lock().unwrap().pop_front();
                let Some(payload) = next else { break };
                let body = payload.to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        (format!("http://127.0.0.1:{}", addr.port()), handle)
    }

    #[tokio::test]
    async fn kernel_inference_host_executes_turn_via_shared_inference_engine() {
        let dir = std::env::temp_dir().join(format!(
            "ha-kernel-inference-host-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let sample_file = ws.join("sample.txt");
        std::fs::write(&sample_file, "KERNEL_CHIP_TOKEN_99").unwrap();

        let (base_url, server_handle) = spawn_responses_mock(vec![
            json!({
                "id": "resp-1",
                "status": "completed",
                "output": [{
                    "type": "function_call",
                    "call_id": "call_read_1",
                    "name": "read_file",
                    "arguments": serde_json::to_string(&json!({
                        "path": sample_file.display().to_string()
                    })).unwrap(),
                }],
                "usage": { "input_tokens": 80, "output_tokens": 15, "total_tokens": 95 }
            }),
            json!({
                "id": "resp-2",
                "status": "completed",
                "output": [{
                    "type": "message",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": "Read KERNEL_CHIP_TOKEN_99 successfully." }]
                }],
                "usage": { "input_tokens": 120, "output_tokens": 12, "total_tokens": 132 }
            }),
        ])
        .await;

        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let holder = "chip-proj:implicit".to_string();
        let snap = rt
            .create_task(
                TaskCreateInput {
                    title: "Chip host turn".into(),
                    directive: "Read sample.txt and confirm token".into(),
                    project_id: Some("chip-proj".into()),
                    agent_key: Some(holder.clone()),
                    initial_owner: Some(holder.clone()),
                    workspace_cwd: Some(ws.display().to_string()),
                    task_kind: Some(TaskKind::Fast),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;

        let tool_policy = resolve_turn_tool_policy(&TurnToolPolicyInput {
            role: ConsoleAgentRole::Implicit,
            subagent_role: Some(ha_types::SubagentRole::Worker),
            is_design_agent: false,
            write_scope: &[],
            is_active_ceo_node: true,
        });
        let host = KernelInferenceHost {
            rt: Arc::clone(&rt),
            task_id: snap.task_id.clone(),
            holder,
            role: ConsoleAgentRole::Implicit,
            endpoint: ModelEndpointConfig {
                protocol: ProviderProtocol::Responses,
                base_url,
                api_key: None,
                model: "gpt-5.4".into(),
                timeout_ms: Some(15_000),
                first_response_timeout_ms: 15_000,
                extra_headers: BTreeMap::new(),
                reasoning_effort: None,
            },
            tool_policy,
            sandbox: SandboxConfig {
                mode: SandboxMode::ReadOnly,
                ..Default::default()
            },
            ws_root: ws,
            write_scope: vec![],
            exit_policy: ExitContractPolicy::AllowPlainText,
        };

        let engine = InferenceEngine::new(host);
        let (_tx, mut rx) = watch::channel(false);
        let out = engine
            .run_turn(&TurnRunConfig::default(), &mut rx)
            .await
            .expect("KernelInferenceHost turn via InferenceEngine must succeed");
        assert_eq!(out.plan.disposition, FinalDisposition::Completed);
        assert_eq!(out.counters.step_index, 2);
        assert!(out.plan.summary.contains("KERNEL_CHIP_TOKEN_99"));
        assert!(
            out.messages
                .iter()
                .any(|m| m.role == Role::Tool && m.content.contains("KERNEL_CHIP_TOKEN_99")),
            "tool result from read_file must be paired into engine messages"
        );
        assert!(
            rt.snapshot_task_live_stats(&snap.task_id)
                .and_then(|s| s.last_activity_at)
                .is_some(),
            "host event callback must advance single-source last_activity_at"
        );

        server_handle.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
