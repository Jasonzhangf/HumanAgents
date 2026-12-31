//! Owns focused domain operators, effectful execution helpers, and provider codecs.
//! Exposes individual operator modules plus pure/effects views and invoke_model_codec.
//! Builds on types, configuration, and code intelligence beneath runtime orchestration.
//! Responses and Anthropic remain separate protocol implementations behind the dispatcher.
pub mod code_intel;
pub mod context_op;
pub mod context_op_workspace_instruction_policy;
pub mod context_op_workspace_instructions;
pub mod context_op_browser_probe;
pub mod acp_op;
pub mod android_storage_policy_op;
pub mod bedrock_tunables_op;
pub mod browser_bridge_op;
pub mod bug_op;
pub mod charter_op;
pub mod cache_slot_op;
pub mod checkpoint_op;
pub mod closeout_checklist_op;
pub mod chrome_cdp_op;
pub mod cli_backend_op;
pub mod cluster_op;
pub mod codec_anthropic;
pub mod codec_openai_chat;
pub mod codec_responses;
mod codec_transport;
pub use codec_transport::extract_finish_reason_from_frames;
pub mod codex_oauth_op;
pub mod daemon_permission_op;
pub mod dispatch_log_op;
pub mod error_sample_op;
pub mod fsm;
pub mod goal_patch_op;
pub mod guardian_op;
pub mod image_gen_op;
pub mod inbox_op;
pub mod mcp_op;
pub mod media_op;
pub mod mobile_device_op;
pub mod node_registry_op;
pub mod shared_chips;
pub mod model_sample_op;
pub mod ota_op;
pub mod runtime_policy_tables;
pub mod patrol_op;
pub mod patrol_pool_op;
pub mod pi_cli_op;
pub mod qqbot_op;
pub mod runtime_wire_op;
pub mod server_wire_op;
pub mod storage_pool_op;
pub mod subjects;
pub use crate::subjects::s7_telemetry::stats_op;
pub use crate::subjects::s5_tool_sandbox::tool_action_tables;
pub use crate::subjects::s8_knowledge_design::{design_op, memory_lifecycle_op};
pub use crate::subjects::s5_turn_settlement::stream_fold_op;
pub use crate::subjects::s10_provider_routing::{provider_health_op, provider_routing_op, retry_op};
pub(crate) use crate::subjects::s10_provider_routing::first_response_timeout_op;
pub use crate::subjects::s4_execution::dag_sched_op;
pub use crate::subjects::s5_turn_verification::review_op;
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
pub mod zterm_shell_wrap_policy_op;

/// Pure deterministic operators with zero filesystem or network side effects.
pub mod pure {
    pub use crate::acp_op;
    pub use crate::bedrock_tunables_op;
    pub use crate::bug_op;
    pub use crate::charter_op;
    pub use crate::checkpoint_tree_op;
    pub use crate::closeout_checklist_op;
    pub use crate::context_op;
    pub use crate::design_op;
    pub use crate::escalation_op;
    pub use crate::fsm;
    pub use crate::goal_patch_op;
    pub use crate::guardian_op;
    pub use crate::image_gen_op;
    pub use crate::inbox_op;
    pub use crate::intake_op;
    pub use crate::memory_lifecycle_op;
    pub use crate::node_registry_op;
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
    pub use crate::storage_pool_op;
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
    seeded_turn_state: Option<String>,
    last_turn_state_action: Option<cache_slot_op::StickyTurnAction>,
    last_turn_state_value: Option<String>,
}

impl ModelCodecSession {
    /// Seeds a codec session with an externally persisted sticky `x-codex-turn-state`.
    pub fn with_turn_state(turn_state: Option<String>) -> Self {
        let seeded_turn_state = turn_state
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        Self {
            sticky: None,
            seeded_turn_state,
            last_turn_state_action: None,
            last_turn_state_value: None,
        }
    }

    /// Returns the currently active sticky `x-codex-turn-state`, if any.
    pub fn turn_state(&self) -> Option<&str> {
        self.sticky
            .as_ref()
            .map(|s| s.value.as_str())
            .or(self.seeded_turn_state.as_deref())
    }

    /// Returns the sticky action recorded on the most recent invocation.
    pub fn last_turn_state_action(&self) -> Option<cache_slot_op::StickyTurnAction> {
        self.last_turn_state_action
    }

    /// Returns the new sticky header value when the most recent invocation returned `Upsert`.
    pub fn turn_state_update(&self) -> Option<&str> {
        self.last_turn_state_value.as_deref()
    }

    /// Returns `true` when the most recent invocation invalidated sticky affinity.
    pub fn was_invalidated(&self) -> bool {
        self.last_turn_state_action == Some(cache_slot_op::StickyTurnAction::Invalidate)
    }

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
fn resolve_sse_chunk_idle_timeout(timeout_ms: Option<u64>) -> Option<std::time::Duration> {
    match timeout_ms {
        Some(0) => None,
        Some(ms) => Some(std::time::Duration::from_millis(ms.clamp(1, 3_600_000))),
        None => Some(std::time::Duration::from_millis(600_000)),
    }
}

async fn read_sse(
    response: reqwest::Response,
    req: &ModelRequest,
    first_response: &crate::first_response_timeout_op::FirstResponseSignal,
    mut fold: impl FnMut(&str) -> Result<Vec<ModelEvent>, RetryError>,
    mut on_event: impl FnMut(ModelEvent),
) -> Result<SseStreamReadOutcome, RetryError> {
    let chunk_idle_timeout = resolve_sse_chunk_idle_timeout(req.endpoint.timeout_ms);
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
    loop {
        // Pre-first-frame stalls use the configured deadline; `Some(0)` disables idle timeout
        // entirely while the TCP socket remains open.
        let effective_chunk_idle_timeout = if frame_count == 0 {
            chunk_idle_timeout
        } else {
            chunk_idle_timeout.and_then(|d| resolve_sse_chunk_idle_timeout(None).map(|def| d.max(def)))
        };
        let next_chunk = match effective_chunk_idle_timeout {
            None => Ok(stream.next().await),
            Some(dur) => tokio::time::timeout(dur, stream.next()).await,
        };
        let chunk = match next_chunk {
            Ok(Some(c)) => c,
            Ok(None) => break,
            Err(_) => {
                let timeout_ms = effective_chunk_idle_timeout.map_or(0, |d| d.as_millis());
                stream_read_error = Some(format!(
                    "SSE stream chunk idle timeout after {timeout_ms}ms (frames={frame_count}, heartbeats={heartbeat_count}, bytes={bytes_read})"
                ));
                break;
            }
        };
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
mod read_sse_timeout_tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[tokio::test]
    async fn read_sse_aborts_with_retryable_idle_timeout_on_stalled_stream() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral listener");
        let addr = listener.local_addr().expect("local addr");
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.expect("accept connection");
            sock.write_all(
                b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-cache\r\n\r\n: keepalive\n\n",
            )
            .await
            .expect("send SSE headers and heartbeat");
            sock.flush().await.expect("flush headers");
            // Keep socket open without sending further bytes to simulate half-open stall.
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        });

        let client = Client::new();
        let resp = client
            .get(format!("http://{addr}/events"))
            .send()
            .await
            .expect("connect to stalled SSE server");
        let req = ModelRequest {
            endpoint: ha_types::ModelEndpointConfig {
                protocol: ProviderProtocol::Responses,
                base_url: format!("http://{addr}"),
                api_key: None,
                model: "test-model".into(),
                timeout_ms: Some(150),
                first_response_timeout_ms: 0,
                max_tokens: 1024,
                extra_headers: std::collections::BTreeMap::new(),
                reasoning_effort: None,
                send_prompt_cache_key: None,
                prompt_cache_retention: None,
                anthropic_cache_ttl: None,
            },
            messages: Vec::new(),
            tools: Vec::new(),
            stream: true,
            cache_key: None,
            session_id: None,
            conversation_id: None,
        };
        let (signal, _rx) = crate::first_response_timeout_op::first_response_signal();
        let started = std::time::Instant::now();
        let outcome = read_sse(resp, &req, &signal, |_| Ok(Vec::new()), |_| {})
            .await
            .expect("idle timeout should surface in outcome.stream_read_error");
        let elapsed = started.elapsed();

        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "expected prompt idle timeout, took {elapsed:?}"
        );
        assert_eq!(outcome.heartbeat_count, 1);
        let err = outcome
            .stream_read_error
            .expect("expected stream_read_error on stalled SSE stream");
        assert!(
            err.contains("SSE stream chunk idle timeout"),
            "unexpected stream_read_error: {err}"
        );
        server.abort();
    }
}

