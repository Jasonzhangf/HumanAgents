use agent_inference_chips::protocol::{encode_anthropic_request_chip, ModelRequestEncodeInput};
use ha_types::{ModelEvent, ModelRequest};
use pipeline_runtime::ontology::CompositeChip;
use reqwest::Client;
use crate::table_rows::ordered;
use serde_json::Value;
use std::time::Duration;

const ANTHROPIC_HTTP_RETRY: &[(fn(u16) -> bool, bool)] =
    &[(|code| code == 429 || code >= 500, true), (|_| true, false)];

const ANTHROPIC_HTTP_ERROR_TEXT: &[(fn(&str) -> bool, fn(u16, &str) -> String)] = &[
    (
        |text| text.is_empty(),
        |code, _| format!("Anthropic HTTP {code}"),
    ),
    (|_| true, |_, text| text.to_owned()),
];

fn anthropic_http_error_message(
    rules: &[(fn(&str) -> bool, fn(u16, &str) -> String)],
    code: u16,
    text: &str,
) -> String {
    let rule = ordered(rules, |r| (r.0)(text)).expect("Anthropic error text table is total");
    (rule.1)(code, text)
}

/// Independent Anthropic Messages API (`/v1/messages`) codec with ephemeral cache breakpoints,
/// alternating tool_result merging, and base64 vision image support.
pub(crate) async fn anthropic_codec_op(
    client: &Client,
    req: &ModelRequest,
    first_response: crate::first_response_timeout_op::FirstResponseSignal,
    mut on_event: impl FnMut(ModelEvent),
) {
    let chip_ep = crate::inference_bridge::endpoint_to_chip(&req.endpoint);
    let chip_msgs: Vec<_> = req
        .messages
        .iter()
        .map(crate::inference_bridge::message_to_chip)
        .collect();
    let chip_tools: Vec<_> = req
        .tools
        .iter()
        .map(crate::inference_bridge::tool_schema_to_chip)
        .collect();
    let encode_input = ModelRequestEncodeInput {
        endpoint: &chip_ep,
        messages: &chip_msgs,
        tools: &chip_tools,
        stream: req.stream,
        cache_key: req.cache_key.as_deref(),
        session_id: req.session_id.as_deref(),
        sticky_turn_state: None,
        codex_instructions: None,
        anthropic_version: Some("2023-06-01"),
    };
    let encoded = match encode_anthropic_request_chip()
        .run(&crate::inference_bridge::HA_ANTHROPIC_ENCODE_POLICY, encode_input)
    {
        Ok(e) => e,
        Err(msg) => {
            on_event(ModelEvent::Error {
                code: "provider.encode".into(),
                message: msg,
                retryable: false,
            });
            return;
        }
    };
    let wire_to_internal = encoded.wire_to_internal_tools;
    let url = encoded.url;
    let body_bytes = encoded.body_bytes;
    let header_timeout = Duration::from_millis(encoded.timeout_ms);
    let mut builder = client.post(&url);
    for (hk, hv) in &encoded.headers {
        builder = builder.header(hk, hv);
    }
    // Do not set reqwest total-request `.timeout(...)` on SSE streams; guard headers + per-chunk idle separately.
    if !req.stream {
        builder = builder.timeout(header_timeout);
    }

    let resp = match tokio::time::timeout(header_timeout, builder.body(body_bytes).send()).await {
        Ok(Ok(r)) => r,
        Ok(Err(err)) => {
            on_event(ModelEvent::Error {
                code: "provider.network".into(),
                message: err.to_string(),
                retryable: true,
            });
            return;
        }
        Err(_) => {
            on_event(ModelEvent::Error {
                code: "provider.header_timeout".into(),
                message: format!(
                    "Anthropic HTTP header timeout after {}ms before response started",
                    header_timeout.as_millis()
                ),
                retryable: true,
            });
            return;
        }
    };

    let status = resp.status();
    if !status.is_success() {
        let code = status.as_u16();
        let text = resp.text().await.unwrap_or_default();
        on_event(ModelEvent::Error {
            code: format!("provider.{code}"),
            message: anthropic_http_error_message(ANTHROPIC_HTTP_ERROR_TEXT, code, &text),
            retryable: ordered(ANTHROPIC_HTTP_RETRY, |r| (r.0)(code))
                .expect("Anthropic HTTP retry policy is total")
                .1,
        });
        return;
    }

    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    if !content_type.contains("text/event-stream") {
        let result = match resp.json::<Value>().await {
            Ok(data) => {
                crate::stream_fold_op::fold_anthropic_json_response(&data, &wire_to_internal)
            }
            Err(e) => Err(crate::stream_fold_op::invalid(e.to_string())),
        };
        match result {
            Ok(events) => events.into_iter().for_each(on_event),
            Err(err) => crate::emit_error(err, on_event),
        }
        return;
    }

    let mut acc = crate::stream_fold_op::AnthropicStreamAccumulator::new();
    let result = crate::read_sse(
        resp,
        req,
        &first_response,
        |raw| {
            let evt: Value = serde_json::from_str(raw)
                .map_err(|e| crate::stream_fold_op::invalid(e.to_string()))?;
            if evt.get("type").and_then(Value::as_str) == Some("ping") {
                first_response.heartbeat();
            } else if raw_anthropic_event_is_first_response(&evt) {
                first_response.notify();
            }
            let events = acc.fold_sse_event(&evt, &wire_to_internal)?;
            if events
                .iter()
                .any(crate::first_response_timeout_op::is_valid_first_response)
            {
                first_response.notify();
            }
            Ok(events)
        },
        &mut on_event,
    )
    .await;
    match result.and_then(|events| Ok((events, acc.into_completed_event()?))) {
        Ok((events, completed)) => {
            events.into_iter().for_each(&mut on_event);
            on_event(completed);
        }
        Err(err) => crate::emit_error(err, on_event),
    }
}

fn raw_anthropic_event_is_first_response(event: &Value) -> bool {
    match event.get("type").and_then(Value::as_str) {
        Some("content_block_start") => event
            .get("content_block")
            .filter(|block| block.get("type").and_then(Value::as_str) == Some("tool_use"))
            .is_some_and(|block| {
                block.get("id").and_then(Value::as_str).is_some_and(|id| !id.is_empty())
                    && block.get("name").and_then(Value::as_str).is_some_and(|name| !name.is_empty())
            }),
        Some("content_block_delta") => event
            .get("delta")
            .is_some_and(|delta| match delta.get("type").and_then(Value::as_str) {
                Some("text_delta") => delta
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.trim().is_empty()),
                Some("thinking_delta") => delta
                    .get("thinking")
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.trim().is_empty()),
                Some("input_json_delta") => delta
                    .get("partial_json")
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.trim().is_empty()),
                _ => false,
            }),
        _ => false,
    }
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
                    let header = std::str::from_utf8(&request[..end]).unwrap().to_ascii_lowercase();
                    let size: usize = header.lines().find_map(|line| line.strip_prefix("content-length:"))
                        .unwrap().trim().parse().unwrap();
                    if request.len() >= end + 4 + size { break; }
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
        tokio::time::timeout(std::time::Duration::from_secs(5), server).await.unwrap().unwrap();
        assert_eq!(events.len(), 1);
        events.pop().unwrap()
    }

    #[test]
    fn changing_only_the_rule_generator_changes_the_same_input_result() {
        let body = " {\"error\":\"provider error body\"}\n";
        let original = anthropic_http_error_message(ANTHROPIC_HTTP_ERROR_TEXT, 429, body);
        let changed_rules: &[(fn(&str) -> bool, fn(u16, &str) -> String)] = &[(
            |_| true,
            |code, text| format!("rule {code}: {text}"),
        )];
        let changed = anthropic_http_error_message(changed_rules, 429, body);
        assert_eq!(original, body);
        assert_ne!(changed, original);
        assert_eq!(
            changed,
            "rule 429:  {\"error\":\"provider error body\"}\n"
        );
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
