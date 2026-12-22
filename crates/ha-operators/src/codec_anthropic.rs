// @chip:circuit-pure
use crate::codec_transport::{emit_encode_error, execute_encoded_http_sse, SseFrameSignal};
use ha_types::{ModelEvent, ModelRequest, ProviderProtocol};
use pipeline_runtime::operators::cmp;
use reqwest::Client;
use serde_json::Value;

/// Independent Anthropic Messages API (`/v1/messages`) codec with ephemeral cache breakpoints,
/// alternating tool_result merging, and base64 vision image support.
pub(crate) async fn anthropic_codec_op(
    client: &Client,
    req: &ModelRequest,
    first_response: crate::first_response_timeout_op::FirstResponseSignal,
    mut on_event: impl FnMut(ModelEvent),
) {
    let Some(encoded) = crate::wasm_chips::wire_encode::encode_wire_request_wasm(req, None, None)
        .map_err(|err| emit_encode_error(err, &mut on_event))
        .ok()
    else {
        return;
    };
    execute_encoded_http_sse(
        client,
        req,
        encoded,
        ProviderProtocol::Anthropic,
        "Anthropic",
        &first_response,
        classify_anthropic_sse_frame,
        on_event,
    )
    .await;
}

fn classify_anthropic_sse_frame(raw: &str) -> SseFrameSignal {
    crate::codec_transport::classify_json_sse_frame(
        raw,
        |evt| evt.get("type").and_then(Value::as_str) == Some("ping"),
        raw_anthropic_event_is_first_response,
    )
}

fn raw_anthropic_event_is_first_response(event: &Value) -> bool {
    let event_type = event.get("type").and_then(Value::as_str);
    let tool_use_start = cmp::eq(event_type, Some("content_block_start"))
        .then(|| {
            event
                .get("content_block")
                .filter(|block| block.get("type").and_then(Value::as_str) == Some("tool_use"))
                .is_some_and(|block| {
                    block
                        .get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| !id.is_empty())
                        && block
                            .get("name")
                            .and_then(Value::as_str)
                            .is_some_and(|name| !name.is_empty())
                })
        })
        .unwrap_or(false);
    let delta_payload = |delta: &Value| {
        let delta_type = delta.get("type").and_then(Value::as_str);
        let payload_key = cmp::eq(delta_type, Some("text_delta"))
            .then_some("text")
            .or_else(|| cmp::eq(delta_type, Some("thinking_delta")).then_some("thinking"))
            .or_else(|| cmp::eq(delta_type, Some("input_json_delta")).then_some("partial_json"));
        payload_key
            .and_then(|key| delta.get(key))
            .and_then(Value::as_str)
            .is_some_and(|text| !text.trim().is_empty())
    };
    let content_delta = cmp::eq(event_type, Some("content_block_delta"))
        .then(|| event.get("delta").is_some_and(delta_payload))
        .unwrap_or(false);
    tool_use_start || content_delta
}

#[cfg(test)]
mod codec_anthropic_http_error_tests {
    use super::*;
    use ha_types::{ModelEndpointConfig, ProviderProtocol};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn http_error_event(body: &'static str) -> ModelEvent {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0; 4096];
            loop {
                let n = socket.read(&mut chunk).await.unwrap();
                assert_ne!(n, 0, "request ended before body");
                request.extend_from_slice(&chunk[..n]);
                if let Some(end) = request.windows(4).position(|p| p == b"\r\n\r\n") {
                    let header = std::str::from_utf8(&request[..end])
                        .unwrap()
                        .to_ascii_lowercase();
                    let size: usize = header
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .unwrap()
                        .trim()
                        .parse()
                        .unwrap();
                    if request.len() >= end + 4 + size {
                        break;
                    }
                }
            }
            let response = format!(
                "HTTP/1.1 429 Too Many Requests\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        let req = ModelRequest {
            endpoint: ModelEndpointConfig {
                protocol: ProviderProtocol::Anthropic,
                base_url: format!("http://{address}"),
                api_key: None,
                model: "fixture".into(),
                timeout_ms: Some(5_000),
                first_response_timeout_ms: 5_000,
                max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
                extra_headers: Default::default(),
                reasoning_effort: None,
            },
            messages: vec![],
            tools: vec![],
            stream: false,
            cache_key: None,
            session_id: None,
        };
        let client = Client::builder().no_proxy().build().unwrap();
        let mut events = Vec::new();
        crate::invoke_model_codec(&client, &req, |event| events.push(event)).await;
        tokio::time::timeout(std::time::Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(events.len(), 1);
        events.pop().unwrap()
    }

    #[tokio::test]
    async fn public_codec_preserves_nonempty_http_error_body() {
        assert_eq!(
            http_error_event(" {\"error\":\"provider error body\"}\n").await,
            ModelEvent::Error {
                code: "provider.429".into(),
                message: " {\"error\":\"provider error body\"}\n".into(),
                retryable: true,
            }
        );
    }

    #[tokio::test]
    async fn public_codec_formats_empty_http_error_body() {
        assert_eq!(
            http_error_event("").await,
            ModelEvent::Error {
                code: "provider.429".into(),
                message: "Anthropic HTTP 429".into(),
                retryable: true,
            }
        );
    }
}
