pub mod checkpoint_op;
pub mod cluster_op;
pub mod codec_anthropic;
pub mod codec_responses;
pub mod context_op;
pub mod dag_sched_op;
pub mod intake_op;
pub mod projection_op;
pub mod retry_op;
pub mod status_projection_op;
pub mod subagent_codex_op;
pub mod task_ops;
pub mod tool_ops;
pub mod zterm_bridge_op;

use ha_types::{ModelEvent, ModelRequest, ProviderProtocol};
use reqwest::Client;

/// Unified protocol dispatcher preserving independent Responses and Anthropic codec implementations.
pub async fn invoke_model_codec(
    client: &Client,
    req: &ModelRequest,
    on_event: impl FnMut(ModelEvent),
) {
    match req.endpoint.protocol {
        ProviderProtocol::Responses => codec_responses::responses_codec_op(client, req, on_event).await,
        ProviderProtocol::Anthropic => codec_anthropic::anthropic_codec_op(client, req, on_event).await,
    }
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
            },
            |ev| ant_events.push(ev),
        )
        .await;
        assert!(ant_events.iter().any(|e| matches!(e, ModelEvent::TextDelta { delta } if delta == "done")));
        assert!(ant_events.iter().any(|e| matches!(e, ModelEvent::ToolCall { call } if call.name == "code.search")));
        assert!(ant_events.iter().any(|e| matches!(e, ModelEvent::Completed { .. })));
    }
}
