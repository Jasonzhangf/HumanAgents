//! Owns focused domain operators, effectful execution helpers, and provider codecs.
//! Exposes individual operator modules plus pure/effects views and invoke_model_codec.
//! Builds on types, configuration, and code intelligence beneath runtime orchestration.
//! Responses and Anthropic remain separate protocol implementations behind the dispatcher.
pub mod code_intel;
pub mod context_op;
pub mod context_op_workspace_instructions;
pub mod context_op_browser_probe;
pub mod acp_op;
pub mod browser_bridge_op;
pub mod bug_op;
pub mod checkpoint_op;
pub mod chrome_cdp_op;
pub mod cli_backend_op;
pub mod cluster_op;
pub mod codec_anthropic;
pub mod codec_openai_chat;
pub mod codec_responses;
mod codec_transport;
pub mod codex_oauth_op;
pub mod daemon_permission_op;
pub mod dispatch_log_op;
pub mod error_sample_op;
pub mod fsm;
pub mod image_gen_op;
pub mod inbox_op;
pub mod mcp_op;
pub mod media_op;
pub mod shared_chips;
pub mod model_sample_op;
pub mod ota_op;
pub mod runtime_policy_tables;
pub mod patrol_op;
pub mod patrol_pool_op;
pub mod pi_cli_op;
pub mod qqbot_op;
pub mod subjects;
pub use crate::subjects::s7_telemetry::stats_op;
pub use crate::subjects::s5_tool_sandbox::tool_action_tables;
pub use crate::subjects::s8_knowledge_design::{design_op, memory_lifecycle_op};
pub use crate::subjects::s5_turn_settlement::stream_fold_op;
pub use crate::subjects::s10_provider_routing::{provider_health_op, provider_routing_op, retry_op};
pub(crate) use crate::subjects::s10_provider_routing::first_response_timeout_op;
pub use crate::subjects::s4_execution::dag_sched_op;
pub use crate::subjects::s5_turn_verification::review_op;
#[cfg(test)]
mod review_op_z3k_whitebox;
pub use crate::subjects::s6_escalation_intake::{escalation_op, intake_op, user_reply_op};
pub use crate::subjects::s5_turn_context_plan::checkpoint_tree_op;
pub use crate::subjects::s11_project_center::project_center_op;
pub use crate::subjects::s11_projection::{projection_op, status_projection_op};
pub mod system_metrics_op;
pub mod task_ops;
pub mod tool_ops;
pub mod vault_op;
pub mod wasm_chips;
pub mod zterm_bridge_op;

/// Pure deterministic operators with zero filesystem or network side effects.
pub mod pure {
    pub use crate::acp_op;
    pub use crate::bug_op;
    pub use crate::checkpoint_tree_op;
    pub use crate::context_op;
    pub use crate::design_op;
    pub use crate::escalation_op;
    pub use crate::fsm;
    pub use crate::image_gen_op;
    pub use crate::inbox_op;
    pub use crate::intake_op;
    pub use crate::memory_lifecycle_op;
    pub use crate::ota_op;
    pub use crate::patrol_op;
    pub use crate::patrol_pool_op;
    pub use crate::pi_cli_op;
    pub use crate::project_center_op;
    pub use crate::projection_op;
    pub use crate::provider_health_op;
    pub use crate::provider_routing_op;
    pub use crate::qqbot_op;
    pub use crate::retry_op;
    pub use crate::review_op;
    pub use crate::stream_fold_op;
    pub use crate::system_metrics_op;
    pub use crate::user_reply_op;
}

/// Effectful execution operators (storage journal, shell/fs tools, and HTTP model codecs).
pub mod effects {
    pub use crate::checkpoint_op;
    pub use crate::codec_anthropic;
    pub use crate::codec_openai_chat;
    pub use crate::codec_responses;
    pub use crate::task_ops;
    pub use crate::tool_ops;
}

use futures_util::StreamExt;
use ha_types::{ModelEvent, ModelRequest, ProviderProtocol};
use reqwest::Client;
use retry_op::RetryError;

/// A single logical inference turn owns its sticky headers. Drop at turn end.
/// Keep this value across tool steps and retries, never across accounts.
#[derive(Default)]
pub struct ModelCodecSession {
    sticky: Option<codec_responses::TurnState>,
}

impl ModelCodecSession {
    pub async fn invoke(
        &mut self,
        client: &Client,
        req: &ModelRequest,
        on_event: impl FnMut(ModelEvent),
    ) {
        if req.endpoint.first_response_timeout_ms == 0 {
            invoke_model_codec_inner(self, client, req, crate::first_response_timeout_op::first_response_signal().0, on_event).await;
            return;
        }
        // Ensure one-time WASM chip JIT compilation does not consume the HTTP
        // first-response deadline before the outbound request is even sent.
        let _ = wasm_chips::hygiene::HYGIENE_CHIP_HOST.module();
        let _ = wasm_chips::wire_encode::WIRE_ENCODE_CHIP_HOST.module();
        let _ = wasm_chips::sse_decode::SSE_DECODE_CHIP_HOST.module();
        let (signal, receiver) = crate::first_response_timeout_op::first_response_signal();
        let mut on_event = on_event;
        let request = invoke_model_codec_inner(self, client, req, signal.clone(), |event| {
            if crate::first_response_timeout_op::is_valid_first_response(&event) {
                signal.notify();
            }
            on_event(event);
        });
        let timed_out = crate::first_response_timeout_op::wait_until_first_response(
            std::time::Duration::from_millis(req.endpoint.first_response_timeout_ms),
            receiver,
            request,
        ).await;
        if timed_out {
            on_event(ModelEvent::Error {
                code: "provider.first_response_timeout".into(),
                message: format!("model produced no valid response within {}ms", req.endpoint.first_response_timeout_ms),
                retryable: true,
            });
        }
    }
}

async fn invoke_model_codec_inner(
    session: &mut ModelCodecSession,
    client: &Client,
    req: &ModelRequest,
    first_response: crate::first_response_timeout_op::FirstResponseSignal,
    on_event: impl FnMut(ModelEvent),
) {
    match req.endpoint.protocol {
            ProviderProtocol::Responses | ProviderProtocol::CodexResponses => {
                codec_responses::invoke(
                    session,
                    client,
                    req,
                    first_response,
                    on_event,
                )
                .await
            }
            ProviderProtocol::Anthropic => {
                codec_anthropic::anthropic_codec_op(
                    client,
                    req,
                    first_response,
                    on_event,
                )
                .await
            }
            ProviderProtocol::OpenAiChat => {
                codec_openai_chat::openai_chat_codec_op(
                    client,
                    req,
                    first_response,
                    on_event,
                )
                .await
            }
        }
}

/// One-shot dispatcher. Use ModelCodecSession::invoke for a multi-step turn.
pub async fn invoke_model_codec(
    client: &Client,
    req: &ModelRequest,
    on_event: impl FnMut(ModelEvent),
) {
    ModelCodecSession::default()
        .invoke(client, req, on_event)
        .await
}

fn emit_error(err: RetryError, mut on_event: impl FnMut(ModelEvent)) {
    on_event(ModelEvent::Error {
        code: err.code,
        message: err.message,
        retryable: err.retryable,
    });
}

pub(crate) struct SseStreamReadOutcome {
    pub stream_read_error: Option<String>,
    pub raw_non_sse_body: Option<String>,
    pub frame_count: usize,
    pub heartbeat_count: usize,
    pub bytes_read: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SseEofTailAction {
    HeartbeatAndAccept,
    IgnoreControl,
    FlushData,
    BufferRawNonSse,
    RejectUnterminated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SseEofTailPolicyRow {
    pub is_comment: Option<bool>,
    pub is_sse_control: Option<bool>,
    pub is_data_done: Option<bool>,
    pub is_data_complete_json: Option<bool>,
    pub is_raw_json_no_sse: Option<bool>,
    pub action: SseEofTailAction,
}

// @table:decisions object=SseEofTailPolicy module=ha_operators_sse
pub const SSE_EOF_TAIL_POLICY_TABLE: &[SseEofTailPolicyRow] = &[
    SseEofTailPolicyRow {
        is_comment: Some(true),
        is_sse_control: None,
        is_data_done: None,
        is_data_complete_json: None,
        is_raw_json_no_sse: None,
        action: SseEofTailAction::HeartbeatAndAccept,
    },
    SseEofTailPolicyRow {
        is_comment: Some(false),
        is_sse_control: Some(true),
        is_data_done: None,
        is_data_complete_json: None,
        is_raw_json_no_sse: None,
        action: SseEofTailAction::IgnoreControl,
    },
    SseEofTailPolicyRow {
        is_comment: Some(false),
        is_sse_control: Some(false),
        is_data_done: Some(true),
        is_data_complete_json: None,
        is_raw_json_no_sse: None,
        action: SseEofTailAction::FlushData,
    },
    SseEofTailPolicyRow {
        is_comment: Some(false),
        is_sse_control: Some(false),
        is_data_done: Some(false),
        is_data_complete_json: Some(true),
        is_raw_json_no_sse: None,
        action: SseEofTailAction::FlushData,
    },
    SseEofTailPolicyRow {
        is_comment: Some(false),
        is_sse_control: Some(false),
        is_data_done: Some(false),
        is_data_complete_json: Some(false),
        is_raw_json_no_sse: Some(true),
        action: SseEofTailAction::BufferRawNonSse,
    },
    SseEofTailPolicyRow {
        is_comment: Some(false),
        is_sse_control: Some(false),
        is_data_done: Some(false),
        is_data_complete_json: Some(false),
        is_raw_json_no_sse: Some(false),
        action: SseEofTailAction::RejectUnterminated,
    },
];

pub(crate) fn format_error_source_chain(err: &(dyn std::error::Error + 'static)) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(e) = cur {
        let s = e.to_string().trim().to_string();
        if !s.is_empty() && !parts.iter().any(|p| p == &s) {
            parts.push(s);
        }
        cur = e.source();
    }
    parts.join(": ")
}

/// HTTP framing is shared. Protocol-specific events stay provisional until EOF
/// and terminal validation. Only TTFT can be observed on a rejected attempt.
async fn read_sse(
    response: reqwest::Response,
    _req: &ModelRequest,
    first_response: &crate::first_response_timeout_op::FirstResponseSignal,
    mut fold: impl FnMut(&str) -> Result<Vec<ModelEvent>, RetryError>,
    mut on_event: impl FnMut(ModelEvent),
) -> Result<SseStreamReadOutcome, RetryError> {
    let mut stream = response.bytes_stream();
    let mut line = Vec::new();
    let mut data = String::new();
    let mut frame_count = 0usize;
    let mut heartbeat_count = 0usize;
    let mut bytes_read = 0usize;
    let mut raw_non_sse_lines = String::new();
    let mut stream_read_error: Option<String> = None;

    let mut dispatch = |data: &mut String, frame_count: &mut usize| -> Result<(), RetryError> {
        let raw = data.trim();
        if !raw.is_empty() && raw != "[DONE]" {
            *frame_count += 1;
            for event in fold(raw)? {
                if matches!(event, ModelEvent::FirstToken) {
                    on_event(event);
                }
            }
        }
        data.clear();
        Ok(())
    };
    while let Some(chunk) = stream.next().await {
        let bytes = match chunk {
            Ok(b) => {
                bytes_read += b.len();
                b
            }
            Err(err) => {
                stream_read_error = Some(format_error_source_chain(&err));
                break;
            }
        };
        for part in bytes.split_inclusive(|b| *b == b'\n') {
            line.extend_from_slice(part);
            if !line.ends_with(b"\n") {
                continue;
            }
            let text = std::str::from_utf8(&line)
                .map_err(|e| wasm_chips::sse_decode::invalid(e.to_string()))?
                .trim_end_matches(['\r', '\n']);
            if text.is_empty() {
                dispatch(&mut data, &mut frame_count)?;
            } else if text.starts_with(':') {
                heartbeat_count += 1;
                first_response.heartbeat();
            } else if let Some(raw) = text.strip_prefix("data:") {
                data.push_str(raw.strip_prefix(' ').unwrap_or(raw));
                data.push('\n');
            } else if text.starts_with("event:") || text.starts_with("id:") || text.starts_with("retry:") {
                // Standard SSE framing metadata handled cleanly without failing stream framing.
            } else if frame_count == 0 && heartbeat_count == 0 && raw_non_sse_lines.len() < 64 * 1024 {
                raw_non_sse_lines.push_str(text);
                raw_non_sse_lines.push('\n');
            }
            line.clear();
        }
    }
    if !line.is_empty() {
        if let Ok(tail_raw) = std::str::from_utf8(&line) {
            let tail = tail_raw.trim_end_matches('\r');
            let is_comment = tail.starts_with(':');
            let is_sse_control =
                tail.starts_with("event:") || tail.starts_with("id:") || tail.starts_with("retry:");
            let raw_data_payload = tail
                .strip_prefix("data:")
                .map(|r| r.strip_prefix(' ').unwrap_or(r).trim());
            let is_data_done = raw_data_payload == Some("[DONE]");
            let is_data_complete_json = raw_data_payload
                .is_some_and(|p| !p.is_empty() && serde_json::from_str::<serde_json::Value>(p).is_ok());
            let candidate_raw = if raw_data_payload.is_none()
                && !is_comment
                && !is_sse_control
                && frame_count == 0
                && heartbeat_count == 0
                && raw_non_sse_lines.len() < 64 * 1024
            {
                Some(format!("{raw_non_sse_lines}{tail}"))
            } else {
                None
            };
            let is_raw_json_no_sse = candidate_raw
                .as_deref()
                .is_some_and(|c| serde_json::from_str::<serde_json::Value>(c.trim()).is_ok());
            let row = appsdk_table_engine::find_rule(SSE_EOF_TAIL_POLICY_TABLE, |r| {
                r.is_comment.is_none_or(|v| v == is_comment)
                    && r.is_sse_control.is_none_or(|v| v == is_sse_control)
                    && r.is_data_done.is_none_or(|v| v == is_data_done)
                    && r.is_data_complete_json.is_none_or(|v| v == is_data_complete_json)
                    && r.is_raw_json_no_sse.is_none_or(|v| v == is_raw_json_no_sse)
            })
            .map_err(|code| wasm_chips::sse_decode::invalid(code.to_string()))?
            .ok_or_else(|| wasm_chips::sse_decode::invalid("missing SSE EOF tail rule"))?;
            match row.action {
                SseEofTailAction::HeartbeatAndAccept => {
                    heartbeat_count += 1;
                    first_response.heartbeat();
                }
                SseEofTailAction::IgnoreControl => {}
                SseEofTailAction::FlushData => {
                    if let Some(payload) = raw_data_payload {
                        data.push_str(payload);
                        data.push('\n');
                    }
                }
                SseEofTailAction::BufferRawNonSse => {
                    if let Some(c) = candidate_raw {
                        raw_non_sse_lines = c;
                    }
                }
                SseEofTailAction::RejectUnterminated => {
                    if stream_read_error.is_none() {
                        return Err(wasm_chips::sse_decode::invalid("unterminated SSE line"));
                    }
                }
            }
        } else if stream_read_error.is_none() {
            let err = std::str::from_utf8(&line).unwrap_err();
            return Err(wasm_chips::sse_decode::invalid(err.to_string()));
        }
    }
    dispatch(&mut data, &mut frame_count)?;
    let raw_non_sse_body = (frame_count == 0
        && heartbeat_count == 0
        && !raw_non_sse_lines.trim().is_empty())
    .then_some(raw_non_sse_lines);
    Ok(SseStreamReadOutcome {
        stream_read_error,
        raw_non_sse_body,
        frame_count,
        heartbeat_count,
        bytes_read,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::{MessageRole, ModelEndpointConfig, ModelMessage};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_mock_sse(expected_path: &'static str, sse_body: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req_str = String::from_utf8_lossy(&buf[..n]);
                assert!(
                    req_str.contains(expected_path),
                    "Expected path {expected_path}, got:\n{req_str}"
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{sse_body}"
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn gate_codec_protocol_isolation() {
        let client = Client::new();

        // 1. Responses SSE replay (/v1/responses)
        let resp_sse = concat!(
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi \"}\n\n",
            "data: {\"type\":\"response.function_call_arguments.done\",\"call_id\":\"c1\",\"name\":\"file.read\",\"arguments\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":5,\"total_tokens\":15}}}\n\n"
        );
        let resp_url = spawn_mock_sse("POST /v1/responses", resp_sse).await;
        let mut resp_events = Vec::new();
        invoke_model_codec(
            &client,
            &ModelRequest {
                endpoint: ModelEndpointConfig {
                    protocol: ProviderProtocol::Responses,
                    base_url: resp_url,
                    api_key: None,
                    model: "gpt-5.4".into(),
                    timeout_ms: Some(5_000),
                    first_response_timeout_ms: ha_config::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
                    max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
                    extra_headers: std::collections::BTreeMap::new(),
                    reasoning_effort: None,
                },
                messages: vec![ModelMessage {
                    role: MessageRole::User,
                    content: "hello".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                }],
                tools: vec![],
                stream: true,
                cache_key: Some("k1".into()),
                session_id: None,
            },
            |ev| resp_events.push(ev),
        )
        .await;
        assert!(resp_events.iter().any(|e| matches!(e, ModelEvent::TextDelta { delta } if delta == "hi ")));
        assert!(resp_events.iter().any(|e| matches!(e, ModelEvent::ToolCall { call } if call.name == "file.read")));
        assert!(resp_events.iter().any(|e| matches!(e, ModelEvent::Completed { .. })));

        // 2. Anthropic SSE replay (/v1/messages)
        let ant_sse = concat!(
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu1\",\"name\":\"code.search\"}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"q\\\":\\\"x\\\"}\"}}\n\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"done\"}}\n\n",
            "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":4}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        );
        let ant_url = spawn_mock_sse("POST /v1/messages", ant_sse).await;
        let mut ant_events = Vec::new();
        invoke_model_codec(
            &client,
            &ModelRequest {
                endpoint: ModelEndpointConfig {
                    protocol: ProviderProtocol::Anthropic,
                    base_url: ant_url,
                    api_key: Some("sk-test".into()),
                    model: "claude-sonnet-4-6".into(),
                    timeout_ms: Some(5_000),
                    first_response_timeout_ms: ha_config::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
                    max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
                    extra_headers: std::collections::BTreeMap::new(),
                    reasoning_effort: None,
                },
                messages: vec![ModelMessage {
                    role: MessageRole::User,
                    content: "hello".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                }],
                tools: vec![],
                stream: true,
                cache_key: None,
                session_id: None,
            },
            |ev| ant_events.push(ev),
        )
        .await;
        assert!(ant_events.iter().any(|e| matches!(e, ModelEvent::TextDelta { delta } if delta == "done")));
        assert!(ant_events.iter().any(|e| matches!(e, ModelEvent::ToolCall { call } if call.name == "code.search")));
        assert!(ant_events.iter().any(|e| matches!(e, ModelEvent::Completed { .. })));

        // 3. Codex OAuth Responses SSE replay (/codex/responses with chatgpt-account-id, store:false,
        // dotted tool-name encoding, AND official OpenAI `item_id` + `response.output_item.done` tool calls)
        let codex_sse = concat!(
            "data: {\"type\":\"response.output_item.added\",\"item\":{\"id\":\"fc_01\",\"call_id\":\"call_codex_1\",\"type\":\"function_call\",\"name\":\"file__read\",\"arguments\":\"\"}}\n\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc_01\",\"delta\":\"{\\\"path\\\":\\\"Cargo.toml\\\"}\"}\n\n",
            "data: {\"type\":\"response.function_call_arguments.done\",\"item_id\":\"fc_01\",\"arguments\":\"{\\\"path\\\":\\\"Cargo.toml\\\"}\"}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"item\":{\"id\":\"fc_01\",\"call_id\":\"call_codex_1\",\"type\":\"function_call\",\"name\":\"file__read\",\"arguments\":\"{\\\"path\\\":\\\"Cargo.toml\\\"}\"}}\n\n",
            "data: {\"type\":\"response.done\",\"response\":{\"usage\":{\"input_tokens\":8,\"output_tokens\":2,\"total_tokens\":10}}}\n\n"
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel::<String>();
        let (tx2, rx2) = tokio::sync::oneshot::channel::<String>();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req_str = String::from_utf8_lossy(&buf[..n]).to_string();
                let _ = tx.send(req_str);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nx-codex-turn-state: sticky-tok-42\r\nConnection: close\r\n\r\n{codex_sse}"
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req_str = String::from_utf8_lossy(&buf[..n]).to_string();
                let _ = tx2.send(req_str);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{codex_sse}"
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        let mut extra_headers = std::collections::BTreeMap::new();
        extra_headers.insert("chatgpt-account-id".into(), "acct_codex_99".into());
        let mut codex_events = Vec::new();
        let mut session = ModelCodecSession::default();
        session.invoke(
            &client,
            &ModelRequest {
                endpoint: ModelEndpointConfig {
                    protocol: ProviderProtocol::CodexResponses,
                    base_url: format!("http://{addr}"),
                    api_key: Some("oauth-jwt-token".into()),
                    model: "gpt-6.2-sol".into(),
                    timeout_ms: Some(5_000),
                    first_response_timeout_ms: ha_config::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
                    max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
                    extra_headers,
                    reasoning_effort: Some("medium".into()),
                },
                messages: vec![
                    ModelMessage {
                        role: MessageRole::System,
                        content: "You are Codex.".into(),
                        images: vec![],
                        tool_calls: vec![],
                        tool_call_id: None,
                    },
                    ModelMessage {
                        role: MessageRole::User,
                        content: "ping".into(),
                        images: vec![],
                        tool_calls: vec![],
                        tool_call_id: None,
                    },
                ],
                tools: vec![ha_types::ToolDefinition {
                    name: "file.read".into(),
                    description: "Read a file".into(),
                    parameters: serde_json::json!({"type":"object","properties":{"path":{"type":"string"}}}),
                }],
                stream: true,
                cache_key: Some("ha-proj-shared-planner".into()),
                session_id: Some("sess-1".into()),
            },
            |ev| codex_events.push(ev),
        )
        .await;
        let captured = rx.await.unwrap();
        assert!(captured.contains("POST /codex/responses"), "got:\n{captured}");
        assert!(captured.to_ascii_lowercase().contains("chatgpt-account-id: acct_codex_99"));
        assert!(captured.to_ascii_lowercase().contains("openai-beta: responses=experimental"));
        assert!(captured.to_ascii_lowercase().contains("session-id: sess-1"));
        assert!(captured.to_ascii_lowercase().contains("thread-id: sess-1"));
        assert!(captured.to_ascii_lowercase().contains("x-client-request-id: sess-1"));
        assert!(captured.contains("\"prompt_cache_key\":\"ha-proj-shared-planner\""));
        assert!(captured.contains("\"reasoning\":{\"effort\":\"medium\"}"));
        assert!(captured.contains("\"store\":false"));
        assert!(captured.contains("\"instructions\":\"You are HumanAgent.\""));
        assert!(
            captured.contains("\"role\":\"developer\"") && captured.contains("\"content\":\"You are Codex.\""),
            "system prompt must be sent as developer input message for Codex KV caching, got:\n{captured}"
        );
        assert!(captured.contains("\"name\":\"file__read\""), "expected sanitized tool name, got:\n{captured}");
        assert!(!captured.contains("\"name\":\"file.read\""), "dotted tool name must not be sent to Codex");

        // Second request with the same cache_key must echo the sticky `x-codex-turn-state` header
        let mut codex_events_2 = Vec::new();
        session.invoke(
            &client,
            &ModelRequest {
                endpoint: ModelEndpointConfig {
                    protocol: ProviderProtocol::CodexResponses,
                    base_url: format!("http://{addr}"),
                    api_key: Some("oauth-jwt-token".into()),
                    model: "gpt-6.2-sol".into(),
                    timeout_ms: Some(5_000),
                    first_response_timeout_ms: ha_config::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
                    max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
                    extra_headers: std::collections::BTreeMap::new(),
                    reasoning_effort: None,
                },
                messages: vec![ModelMessage {
                    role: MessageRole::User,
                    content: "pong".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                }],
                tools: vec![],
                stream: true,
                cache_key: Some("ha-proj-shared-planner".into()),
                session_id: Some("sess-1".into()),
            },
            |ev| codex_events_2.push(ev),
        )
        .await;
        let captured2 = rx2.await.unwrap();
        assert!(
            captured2.to_ascii_lowercase().contains("x-codex-turn-state: sticky-tok-42"),
            "second Codex request with same session_id must echo sticky x-codex-turn-state, got:\n{captured2}"
        );
        assert!(captured2.contains("\"prompt_cache_key\":\"ha-proj-shared-planner\""));

        // Third request with SAME shared cache_key but DIFFERENT session_id must NOT inherit sess-1's turn_state
        let listener3 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr3 = listener3.local_addr().unwrap();
        let (tx3, rx3) = tokio::sync::oneshot::channel::<String>();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener3.accept().await {
                let mut buf = [0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let _ = tx3.send(String::from_utf8_lossy(&buf[..n]).to_string());
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{codex_sse}"
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        let mut codex_events_3 = Vec::new();
        session.invoke(
            &client,
            &ModelRequest {
                endpoint: ModelEndpointConfig {
                    protocol: ProviderProtocol::CodexResponses,
                    base_url: format!("http://{addr3}"),
                    api_key: Some("oauth-jwt-token".into()),
                    model: "gpt-6.2-sol".into(),
                    timeout_ms: Some(5_000),
                    first_response_timeout_ms: ha_config::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
                    max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
                    extra_headers: std::collections::BTreeMap::new(),
                    reasoning_effort: None,
                },
                messages: vec![ModelMessage {
                    role: MessageRole::User,
                    content: "sibling task".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                }],
                tools: vec![],
                stream: true,
                cache_key: Some("ha-proj-shared-planner".into()),
                session_id: Some("sess-2".into()),
            },
            |ev| codex_events_3.push(ev),
        )
        .await;
        let captured3 = rx3.await.unwrap();
        assert!(captured3.to_ascii_lowercase().contains("session-id: sess-2"));
        assert!(captured3.contains("\"prompt_cache_key\":\"ha-proj-shared-planner\""));
        assert!(
            !captured3.to_ascii_lowercase().contains("x-codex-turn-state: sticky-tok-42"),
            "distinct concurrent session_id must NOT inherit sibling's x-codex-turn-state, got:\n{captured3}"
        );
        let codex_calls: Vec<_> = codex_events
            .iter()
            .filter_map(|e| match e {
                ModelEvent::ToolCall { call } => Some(call),
                _ => None,
            })
            .collect();
        assert_eq!(codex_calls.len(), 1, "expected exactly 1 deduplicated tool call, got {codex_calls:?}");
        assert_eq!(codex_calls[0].call_id, "call_codex_1");
        assert_eq!(codex_calls[0].name, "file.read");
        assert!(codex_events.iter().any(|e| matches!(e, ModelEvent::Completed { .. })));
    }
}
