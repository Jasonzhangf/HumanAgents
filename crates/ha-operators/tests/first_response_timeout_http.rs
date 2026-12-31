use ha_operators::invoke_model_codec;
use ha_types::{
    MessageRole, ModelEndpointConfig, ModelEvent, ModelMessage, ModelRequest, ProviderProtocol,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn sse(protocol: ProviderProtocol, text: &str) -> String {
    match protocol {
        ProviderProtocol::Responses | ProviderProtocol::CodexResponses => format!(
            "event: response.output_text.delta\ndata: {{\"type\":\"response.output_text.delta\",\"delta\":\"{text}\"}}\n\n"
        ),
        ProviderProtocol::Anthropic => format!(
            "event: content_block_delta\ndata: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"text_delta\",\"text\":\"{text}\"}}}}\n\n"
        ),
        ProviderProtocol::OpenAiChat => format!(
            "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{text}\"}},\"finish_reason\":null}}]}}\n\n"
        ),
    }
}

fn terminal_sse(protocol: ProviderProtocol, tool_call: bool) -> String {
    match (protocol, tool_call) {
        (ProviderProtocol::Responses | ProviderProtocol::CodexResponses, _) => {
            let response = if tool_call {
                json!({
                    "type": "response.completed",
                    "response": {
                        "status": "completed",
                        "output": [{
                            "type": "function_call",
                            "status": "completed",
                            "id": "fc1",
                            "call_id": "call1",
                            "name": "exec_command",
                            "arguments": "{\"command\":\"pwd\"}"
                        }],
                        "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}
                    }
                })
            } else {
                json!({
                    "type": "response.completed",
                    "response": {
                        "status": "completed",
                        "output": [{
                            "type": "message",
                            "status": "completed",
                            "content": [{"type": "output_text", "text": "answer"}]
                        }],
                        "output_text": "answer",
                        "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}
                    }
                })
            };
            format!("event: response.completed\ndata: {}\n\n", response)
        }
        (ProviderProtocol::Anthropic, tool_call) => format!(
            "event: message_delta\ndata: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"{}\",\"stop_sequence\":null}},\"usage\":{{\"output_tokens\":1}}}}\n\nevent: message_stop\ndata: {{\"type\":\"message_stop\"}}\n\n",
            if tool_call { "tool_use" } else { "end_turn" }
        ),
        (ProviderProtocol::OpenAiChat, tool_call) => format!(
            "data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"{}\"}}],\"usage\":{{\"prompt_tokens\":1,\"completion_tokens\":1,\"total_tokens\":2}}}}\n\ndata: [DONE]\n\n",
            if tool_call { "tool_calls" } else { "stop" }
        ),
    }
}

fn anthropic_message_start() -> &'static str {
    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_test\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"test-model\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":1,\"output_tokens\":0}}}\n\n"
}

async fn run_http_case(
    protocol: ProviderProtocol,
    streaming: bool,
    first_response_timeout_ms: u64,
    prelude: &'static str,
    delay_ms: u64,
    trailing_delay_ms: u64,
    continuation: &'static str,
) -> (Vec<ModelEvent>, bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let tool_stream = prelude.contains("function_call") || prelude.contains("tool_use");
    let response = if streaming {
        if tool_stream {
            String::new()
        } else if protocol == ProviderProtocol::Anthropic {
            format!(
                "{}event: content_block_start\ndata: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"text\",\"text\":\"\"}}}}\n\n{}event: content_block_stop\ndata: {{\"type\":\"content_block_stop\",\"index\":0}}\n\n{}",
                anthropic_message_start(),
                sse(protocol, "answer"),
                terminal_sse(protocol, false),
            )
        } else {
            format!("{}{}", sse(protocol, "answer"), terminal_sse(protocol, false))
        }
    } else {
        match protocol {
            ProviderProtocol::Responses | ProviderProtocol::CodexResponses => {
                r#"{"id":"resp_test","object":"response","status":"completed","output":[{"type":"message","status":"completed","content":[{"type":"output_text","text":"answer"}]}],"output_text":"answer","usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}}"#.into()
            }
            ProviderProtocol::Anthropic => {
                r#"{"id":"msg_test","type":"message","role":"assistant","model":"test-model","content":[{"type":"text","text":"answer"}],"stop_reason":"end_turn","stop_sequence":null,"usage":{"input_tokens":1,"output_tokens":1}}"#.into()
            }
            ProviderProtocol::OpenAiChat => {
                r#"{"id":"chatcmpl_test","choices":[{"message":{"role":"assistant","content":"answer"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#.into()
            }
        }
    };
    let path = match protocol {
        ProviderProtocol::Responses | ProviderProtocol::CodexResponses => "/v1/responses",
        ProviderProtocol::Anthropic => "/v1/messages",
        ProviderProtocol::OpenAiChat => "/v1/chat/completions",
    };
    let expected_path = path.to_string();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        loop {
            let mut chunk = [0_u8; 2048];
            let n = socket.read(&mut chunk).await.unwrap();
            assert!(n > 0, "client closed before sending its HTTP request");
            request.extend_from_slice(&chunk[..n]);
            if let Some(head_end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&request[..head_end]);
                let content_length = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                if request.len() >= head_end + 4 + content_length {
                    break;
                }
            }
        }
        let request_line = String::from_utf8_lossy(&request);
        assert!(
            request_line.contains(&expected_path),
            "unexpected codec request: {request_line}"
        );
        socket
            .write_all(if streaming {
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
                    .as_slice()
            } else {
                b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n"
                    .as_slice()
            })
            .await
            .unwrap();
        if streaming && tool_stream && protocol == ProviderProtocol::Anthropic {
            socket.write_all(anthropic_message_start().as_bytes()).await.unwrap();
        }
        socket.write_all(prelude.as_bytes()).await.unwrap();
        let mut peer_close_probe = [0_u8; 1];
        let cancelled_before_response = tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(delay_ms)) => false,
            result = socket.read(&mut peer_close_probe) => {
                assert_eq!(result.unwrap(), 0, "client sent unexpected bytes after model request");
                true
            }
        };
        if cancelled_before_response {
            return (false, true);
        }
        let response_write_succeeded = socket.write_all(response.as_bytes()).await.is_ok();
        if trailing_delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(trailing_delay_ms)).await;
        }
        if !continuation.is_empty() {
            let _ = socket.write_all(continuation.as_bytes()).await;
        }
        if streaming && tool_stream {
            let _ = socket.write_all(terminal_sse(protocol, true).as_bytes()).await;
        }
        socket.shutdown().await.unwrap();
        (response_write_succeeded, false)
    });

    let endpoint = ModelEndpointConfig {
        protocol,
        base_url: format!("http://{addr}"),
        api_key: None,
        model: "test-model".into(),
        timeout_ms: Some(8_000),
        first_response_timeout_ms,
        max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
        extra_headers: BTreeMap::new(),
        reasoning_effort: None,
        send_prompt_cache_key: None,
        prompt_cache_retention: None,
        anthropic_cache_ttl: None,
    };
    let request = ModelRequest {
        endpoint,
        messages: vec![ModelMessage {
            role: MessageRole::User,
            content: "test".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        }],
        tools: vec![],
        stream: streaming,
        cache_key: None,
        session_id: None,
        conversation_id: None,
    };
    let client = reqwest::Client::new();
    let mut events = Vec::new();
    invoke_model_codec(&client, &request, |event| events.push(event)).await;
    let (response_write_succeeded, cancelled_before_response) = server.await.unwrap();
    (
        events,
        response_write_succeeded && !cancelled_before_response,
    )
}

fn has_first_response(events: &[ModelEvent]) -> bool {
    events.iter().any(|event| match event {
        ModelEvent::TextDelta { delta } | ModelEvent::ReasoningDelta { delta } => {
            !delta.trim().is_empty()
        }
        ModelEvent::ToolCall { .. } => true,
        _ => false,
    })
}

#[tokio::test]
async fn both_protocols_ignore_pre_response_empty_events_and_cancel_at_deadline() {
    for protocol in [
        ProviderProtocol::Responses,
        ProviderProtocol::Anthropic,
        ProviderProtocol::OpenAiChat,
    ] {
        let (events, response_write_succeeded) = run_http_case(
            protocol,
            true,
            320,
            match protocol {
                ProviderProtocol::Responses | ProviderProtocol::CodexResponses => ": keep-alive\n\nevent: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_test\",\"status\":\"in_progress\"}}\n\n",
                ProviderProtocol::Anthropic => ": keep-alive\n\nevent: ping\ndata: {\"type\":\"ping\"}\n\n",
                ProviderProtocol::OpenAiChat => ": keep-alive\n\ndata: {\"choices\":[]}\n\n",
            },
            560,
            0,
            "",
        )
        .await;
        assert!(!has_first_response(&events));
        assert!(events.iter().any(|event| matches!(event, ModelEvent::Error { code, retryable: true, .. } if code == "provider.first_response_timeout")));
        assert!(
            !response_write_succeeded,
            "timed-out HTTP request remained open until the delayed response"
        );
    }
}

#[tokio::test]
async fn both_protocols_allow_long_stream_after_a_valid_first_response() {
    for protocol in [ProviderProtocol::Responses, ProviderProtocol::Anthropic] {
        let (events, response_write_succeeded) =
            run_http_case(protocol, true, 1200, "", 40, 500, "").await;
        assert!(has_first_response(&events));
        assert!(!events.iter().any(|event| matches!(event, ModelEvent::Error { code, .. } if code == "provider.first_response_timeout")));
        assert!(response_write_succeeded);
    }
}

#[tokio::test]
async fn configured_extension_and_zero_disable_are_honored_by_both_protocols() {
    for protocol in [ProviderProtocol::Responses, ProviderProtocol::Anthropic] {
        let (extended, extended_write_succeeded) =
            run_http_case(protocol, true, 960, "", 560, 0, "").await;
        assert!(has_first_response(&extended));
        assert!(!extended.iter().any(|event| matches!(event, ModelEvent::Error { code, .. } if code == "provider.first_response_timeout")));
        assert!(extended_write_succeeded);

        let (disabled, disabled_write_succeeded) =
            run_http_case(protocol, true, 0, "", 560, 0, "").await;
        assert!(has_first_response(&disabled));
        assert!(!disabled.iter().any(|event| matches!(event, ModelEvent::Error { code, .. } if code == "provider.first_response_timeout")));
        assert!(disabled_write_succeeded);
    }
}

#[tokio::test]
async fn both_protocols_apply_the_configured_deadline_to_non_streaming_http_responses() {
    for protocol in [ProviderProtocol::Responses, ProviderProtocol::Anthropic] {
        let (events, response_write_succeeded) =
            run_http_case(protocol, false, 960, "", 560, 0, "").await;
        assert!(has_first_response(&events));
        assert!(response_write_succeeded);
        assert!(!events.iter().any(|event| matches!(event, ModelEvent::Error { code, .. } if code == "provider.first_response_timeout")));
    }
}

#[tokio::test]
async fn first_tool_call_stream_increment_releases_deadline_before_arguments_finish() {
    let responses_tool_start = "event: response.output_item.added\ndata: {\"type\":\"response.output_item.added\",\"item\":{\"type\":\"function_call\",\"id\":\"fc1\",\"call_id\":\"call1\",\"name\":\"exec_command\",\"arguments\":\"\"}}\n\n";
    let responses_tool_finish = "event: response.function_call_arguments.delta\ndata: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc1\",\"delta\":\"{\\\"command\\\":\\\"pwd\\\"}\"}\n\nevent: response.function_call_arguments.done\ndata: {\"type\":\"response.function_call_arguments.done\",\"item_id\":\"fc1\",\"call_id\":\"call1\",\"name\":\"exec_command\",\"arguments\":\"{\\\"command\\\":\\\"pwd\\\"}\"}\n\n";
    let anthropic_tool_start = "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"content_block\":{\"type\":\"tool_use\",\"id\":\"tool1\",\"name\":\"exec_command\",\"input\":{}}}\n\n";
    let anthropic_tool_finish = "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"command\\\":\\\"pwd\\\"}\"}}\n\nevent: content_block_stop\ndata: {\"type\":\"content_block_stop\"}\n\n";

    for (protocol, start, finish) in [
        (ProviderProtocol::Responses, responses_tool_start, responses_tool_finish),
        (ProviderProtocol::Anthropic, anthropic_tool_start, anthropic_tool_finish),
    ] {
        let (events, response_write_succeeded) = run_http_case(
            protocol,
            true,
            320,
            start,
            560,
            0,
            finish,
        )
        .await;
        assert!(response_write_succeeded);
        assert!(events.iter().any(|event| matches!(event, ModelEvent::ToolCall { .. })));
        assert!(!events.iter().any(|event| matches!(event, ModelEvent::Error { code, .. } if code == "provider.first_response_timeout")));
    }
}

#[tokio::test]
async fn keepalive_comments_extend_pre_first_response_wait_past_single_timeout() {
    for protocol in [ProviderProtocol::Responses, ProviderProtocol::Anthropic] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            loop {
                let mut chunk = [0_u8; 2048];
                let n = socket.read(&mut chunk).await.unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..n]);
                if request.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            if protocol == ProviderProtocol::Anthropic {
                socket.write_all(anthropic_message_start().as_bytes()).await.unwrap();
            }
            // Send `: keepalive` every 120ms for 720ms (> 320ms first_response_timeout_ms)
            for _ in 0..6 {
                tokio::time::sleep(Duration::from_millis(120)).await;
                socket.write_all(b": keepalive\n\n").await.unwrap();
            }
            let body = if protocol == ProviderProtocol::Anthropic {
                format!(
                    "event: content_block_start\ndata: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"text\",\"text\":\"\"}}}}\n\n{}event: content_block_stop\ndata: {{\"type\":\"content_block_stop\",\"index\":0}}\n\n{}",
                    sse(protocol, "after-keepalive"),
                    terminal_sse(protocol, false),
                )
            } else {
                format!("{}{}", sse(protocol, "after-keepalive"), terminal_sse(protocol, false))
            };
            socket.write_all(body.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
        });
        let request = ModelRequest {
            endpoint: ModelEndpointConfig {
                protocol,
                base_url: format!("http://{addr}"),
                api_key: None,
                model: "test-model".into(),
                timeout_ms: Some(480),
                first_response_timeout_ms: 320,
                max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
                extra_headers: BTreeMap::new(),
                reasoning_effort: None,
                send_prompt_cache_key: None,
                prompt_cache_retention: None,
                anthropic_cache_ttl: None,
            },
            messages: vec![ModelMessage {
                role: MessageRole::User,
                content: "test".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            }],
            tools: vec![],
            stream: true,
            cache_key: None,
            session_id: None,
            conversation_id: None,
        };
        let client = reqwest::Client::new();
        let mut events = Vec::new();
        invoke_model_codec(&client, &request, |event| events.push(event)).await;
        server.await.unwrap();
        assert!(has_first_response(&events), "expected payload after keepalives, got {events:?}");
        assert!(
            !events.iter().any(|e| matches!(e, ModelEvent::Error { .. })),
            "keepalive stream must not error, got {events:?}"
        );
    }
}

#[tokio::test]
async fn slow_mid_stream_chunks_after_first_response_never_timeout() {
    for protocol in [
        ProviderProtocol::Responses,
        ProviderProtocol::Anthropic,
        ProviderProtocol::OpenAiChat,
    ] {
        let prelude = match protocol {
            ProviderProtocol::Responses | ProviderProtocol::CodexResponses => {
                "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"head-\"}\n\n"
            }
            ProviderProtocol::Anthropic => {
                "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"head-\"}}\n\n"
            }
            ProviderProtocol::OpenAiChat => {
                "data: {\"choices\":[{\"delta\":{\"content\":\"head-\"},\"finish_reason\":null}]}\n\n"
            }
        };
        let continuation = match protocol {
            ProviderProtocol::Responses | ProviderProtocol::CodexResponses => {
                "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"tail\"}\n\nevent: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"status\":\"completed\",\"content\":[{\"type\":\"output_text\",\"text\":\"head-tail\"}]}],\"output_text\":\"head-tail\",\"usage\":{\"input_tokens\":1,\"output_tokens\":2,\"total_tokens\":3}}}\n\n"
            }
            ProviderProtocol::Anthropic => {
                "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"tail\"}}\n\nevent: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"output_tokens\":2}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
            }
            ProviderProtocol::OpenAiChat => {
                "data: {\"choices\":[{\"delta\":{\"content\":\"tail\"},\"finish_reason\":null}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":2,\"total_tokens\":3}}\n\ndata: [DONE]\n\n"
            }
        };

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            loop {
                let mut chunk = [0_u8; 2048];
                let n = socket.read(&mut chunk).await.unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..n]);
                if request.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            if protocol == ProviderProtocol::Anthropic {
                socket.write_all(anthropic_message_start().as_bytes()).await.unwrap();
            }
            socket.write_all(prelude.as_bytes()).await.unwrap();
            // Sleep 880ms (> both 320ms first_response_timeout_ms and 400ms timeout_ms) mid-stream
            tokio::time::sleep(Duration::from_millis(880)).await;
            socket.write_all(continuation.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
        });
        let request = ModelRequest {
            endpoint: ModelEndpointConfig {
                protocol,
                base_url: format!("http://{addr}"),
                api_key: None,
                model: "test-model".into(),
                timeout_ms: Some(400),
                first_response_timeout_ms: 320,
                max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
                extra_headers: BTreeMap::new(),
                reasoning_effort: None,
                send_prompt_cache_key: None,
                prompt_cache_retention: None,
                anthropic_cache_ttl: None,
            },
            messages: vec![ModelMessage {
                role: MessageRole::User,
                content: "test".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            }],
            tools: vec![],
            stream: true,
            cache_key: None,
            session_id: None,
            conversation_id: None,
        };
        let client = reqwest::Client::new();
        let mut events = Vec::new();
        invoke_model_codec(&client, &request, |event| events.push(event)).await;
        server.await.unwrap();
        assert!(
            !events.iter().any(|e| matches!(e, ModelEvent::Error { .. })),
            "slow mid-stream chunks after first response must never error, got {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(e, ModelEvent::Completed { text, .. } if text == "head-tail")),
            "expected completed head-tail, got {events:?}"
        );
    }
}
