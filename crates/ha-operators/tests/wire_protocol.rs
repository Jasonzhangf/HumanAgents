use ha_operators::invoke_model_codec;
use ha_types::{ModelEndpointConfig, ModelEvent, ModelRequest, ProviderProtocol};
use reqwest::Client;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use ProviderProtocol::{Anthropic, OpenAiChat, Responses};

fn request(protocol: ProviderProtocol, listener: &TcpListener) -> ModelRequest {
    ModelRequest {
        endpoint: ModelEndpointConfig {
            protocol,
            base_url: format!("http://{}", listener.local_addr().unwrap()),
            api_key: None,
            model: "fixture".into(),
            timeout_ms: Some(5000),
            first_response_timeout_ms: ha_config::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
            max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
            extra_headers: Default::default(),
            reasoning_effort: None,
            send_prompt_cache_key: None,
            prompt_cache_retention: None,
            anthropic_cache_ttl: None,
        },
        messages: vec![],
        tools: vec![],
        stream: true,
        cache_key: Some("shared".into()),
        session_id: Some("turn".into()),
        conversation_id: None,
    }
}

async fn serve(listener: &TcpListener, body: &str, headers: &str) -> String {
    let (mut socket, _) = tokio::time::timeout(std::time::Duration::from_secs(5), listener.accept())
        .await
        .expect("client did not connect to mock server within 5s")
        .unwrap();
    let mut request = vec![0; 8192];
    let mut n = 0;
    while !request[..n].windows(4).any(|s| s == b"\r\n\r\n") {
        let read = socket.read(&mut request[n..]).await.unwrap();
        assert!(read > 0);
        n += read;
    }
    let mime = if body.starts_with('{') {
        "application/json"
    } else {
        "text/event-stream"
    };
    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\n{headers}Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n");
    let mut reply = head.into_bytes();
    let split = body.find('界').map_or(body.len(), |i| i + 1);
    for bytes in [&body.as_bytes()[..split], &body.as_bytes()[split..]] {
        if !bytes.is_empty() {
            reply.extend(format!("{:x}\r\n", bytes.len()).as_bytes());
            reply.extend(bytes);
            reply.extend(b"\r\n");
        }
    }
    reply.extend(b"0\r\n\r\n");
    socket.write_all(&reply).await.unwrap();
    String::from_utf8(request[..n].to_vec())
        .unwrap()
        .to_lowercase()
}

async fn replay(protocol: ProviderProtocol, body: &str) -> Vec<ModelEvent> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut req = request(protocol, &listener);
    req.stream = !body.starts_with('{');
    let client = Client::builder().no_proxy().build().unwrap();
    let mut events = vec![];
    tokio::join!(
        serve(&listener, body, ""),
        invoke_model_codec(&client, &req, |e| events.push(e))
    );
    events
}

const TEXT: &str = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}\n\n";
const END: &str =
    "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n";
const ANT_TEXT: &str = "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"partial\"}}\n\n";
const STOP: &str = "data: {\"type\":\"message_stop\"}\n\n";
const CHAT_TEXT: &str =
    "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"},\"finish_reason\":null}]}\n\n";
const CHAT_STOP: &str =
    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n";

#[tokio::test]
async fn rejects_partial_or_invalid_messages_atomically() {
    let cases = [
        (Responses, "clean EOF", TEXT.to_owned()),
        (Anthropic, "clean EOF", ANT_TEXT.to_owned()),
        (Responses, "sentinel alone", format!("{TEXT}data: [DONE]\n\n")),
        (Responses, "incomplete", format!("{TEXT}data: {{\"type\":\"response.incomplete\"}}\n\n")),
        (Responses, "conflicting status", format!("{TEXT}data: {{\"type\":\"response.done\",\"response\":{{\"status\":\"incomplete\"}}}}\n\n")),
        (Anthropic, "error", format!("{ANT_TEXT}data: {{\"type\":\"error\",\"error\":{{\"message\":\"overloaded\"}}}}\n\n{STOP}")),
        (Anthropic, "truncation", format!("{ANT_TEXT}data: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"max_tokens\"}}}}\n\n{STOP}")),
        (Responses, "delta shape", format!("{TEXT}data: {{\"type\":\"response.output_text.delta\",\"delta\":7}}\n\n{END}")),
        (Anthropic, "bad delta", format!("{ANT_TEXT}data: {{\"type\":\"content_block_delta\",\"delta\":{{\"type\":\"text_delta\"}}}}\n\n{STOP}")),
        (Responses, "invalid JSON", format!("{TEXT}data: {{\n\n{END}")),
        (Anthropic, "invalid JSON", format!("{ANT_TEXT}data: !\n\n{STOP}")),
        (Responses, "invalid arguments", format!("{TEXT}data: {{\"type\":\"response.function_call_arguments.done\",\"call_id\":\"x\",\"name\":\"read\",\"arguments\":\"[]\"}}\n\n{END}")),
        (Responses, "pending tool", format!("{TEXT}data: {{\"type\":\"response.output_item.added\",\"item\":{{\"type\":\"function_call\",\"call_id\":\"x\",\"name\":\"read\"}}}}\n\n{END}")),
        (Responses, "tool before EOF", "data: {\"type\":\"response.function_call_arguments.done\",\"call_id\":\"x\",\"name\":\"read\",\"arguments\":\"{}\"}\n\n".into()),
        (Anthropic, "invalid input", format!("{ANT_TEXT}data: {{\"type\":\"content_block_start\",\"content_block\":{{\"type\":\"tool_use\",\"id\":\"x\",\"name\":\"read\"}}}}\n\ndata: {{\"type\":\"content_block_delta\",\"delta\":{{\"type\":\"input_json_delta\",\"partial_json\":\"{{\"}}}}\n\ndata: {{\"type\":\"content_block_stop\"}}\n\n{STOP}")),
        (Responses, "late delta", format!("{END}{TEXT}")),
        (Responses, "terminal invalid tool", "data: {\"type\":\"response.completed\",\"response\":{\"output\":[{\"type\":\"function_call\",\"name\":\"read\",\"call_id\":\"x\",\"arguments\":\"false\"}]}}\n\n".into()),
        (Responses, "terminal error", format!("{TEXT}data: {{\"type\":\"response.completed\",\"error\":{{\"message\":\"failed\"}},\"response\":{{}}}}\n\n")),
        (Anthropic, "stop error", format!("{ANT_TEXT}data: {{\"type\":\"message_stop\",\"error\":{{\"message\":\"failed\"}}}}\n\n")),
        (Anthropic, "stop without tool", r#"{"stop_reason":"tool_use","content":[]}"#.into()),
        (Anthropic, "bad message delta", format!("{ANT_TEXT}data: {{\"type\":\"message_delta\",\"delta\":{{}}}}\n\n{STOP}")),
        (Anthropic, "delta for closed block", concat!(
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"partial\"}}\n\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"late\"}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        ).into()),
        (Responses, "JSON incomplete", r#"{"status":"incomplete","output":[]}"#.into()),
        (Responses, "JSON missing terminal", r#"{"output":[]}"#.into()),
        (Responses, "JSON bad arguments", r#"{"status":"completed","output":[{"type":"function_call","name":"read","call_id":"x","arguments":"{"}]}"#.into()),
        (Anthropic, "JSON error", r#"{"type":"error","error":{"message":"failed"}}"#.into()),
        (Anthropic, "JSON bad input", r#"{"stop_reason":"tool_use","content":[{"type":"tool_use","id":"x","name":"read","input":null}]}"#.into()),
        (Anthropic, "JSON max tokens", r#"{"stop_reason":"max_tokens","content":[{"type":"text","text":"partial"}]}"#.into()),
        (OpenAiChat, "clean EOF", CHAT_TEXT.to_owned()),
        (OpenAiChat, "length truncation", format!("{CHAT_TEXT}data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"length\"}}]}}\n\n")),
        (OpenAiChat, "error chunk", format!("{CHAT_TEXT}data: {{\"error\":{{\"message\":\"overloaded\"}}}}\n\n{CHAT_STOP}")),
        (OpenAiChat, "JSON error", r#"{"error":{"message":"failed"}}"#.into()),
        (OpenAiChat, "JSON length", r#"{"choices":[{"message":{"role":"assistant","content":"partial"},"finish_reason":"length"}]}"#.into()),
    ];
    let mut unexpected = vec![];
    for (protocol, label, body) in cases {
        let events = replay(protocol, &body).await;
        if !matches!(
            events.as_slice(),
            [ModelEvent::Error { .. }] | [ModelEvent::FirstToken, ModelEvent::Error { .. }]
        ) {
            unexpected.push(format!("{protocol:?} {label}: {events:?}"));
        }
    }
    assert!(unexpected.is_empty(), "{}", unexpected.join("\n"));
}

const START_CALL: &str = "data: {\"type\":\"response.output_item.added\",\"item\":{\"type\":\"function_call\",\"id\":\"i\",\"call_id\":\"c\",\"name\":\"read\"}}\n\n";
const FINISH_ARGS: &str = "data: {\"type\":\"response.function_call_arguments.done\",\"item_id\":\"i\",\"arguments\":\"{}\"}\n\n";

#[tokio::test]
async fn responses_rejects_conflicting_call_frames_before_emission() {
    use serde_json::json;
    let second = "data: {\"type\":\"response.output_item.added\",\"item\":{\"type\":\"function_call\",\"id\":\"j\",\"call_id\":\"d\",\"name\":\"read\"}}\n\n";
    let crossed = "data: {\"type\":\"response.function_call_arguments.done\",\"item_id\":\"i\",\"call_id\":\"d\",\"arguments\":\"{}\"}\n\n";
    let body = format!("{START_CALL}{second}{FINISH_ARGS}{crossed}{END}");
    let events = replay(Responses, &body).await;
    assert!(matches!(events.as_slice(),
        [ModelEvent::FirstToken, ModelEvent::Error { code, retryable: false, .. }]
            if code == "provider.parse"
    ), "{body}: {events:?}");

    for (id, call_id, name, arguments) in [
        ("i", "d", "read", "{}"),
        ("j", "c", "read", "{}"),
        ("i", "c", "write", "{}"),
        ("i", "c", "read", r#"{"x":1}"#),
    ] {
        let item = json!({"type":"function_call","id":id,"call_id":call_id,
                          "name":name,"arguments":arguments});
        let done = json!({"type":"response.output_item.done","item":item});
        let completed = json!({"type":"response.completed","response":{"output":[item]}});
        for tail in [format!("data: {done}\n\n{END}"), format!("data: {completed}\n\n")] {
            let body = format!("{START_CALL}{FINISH_ARGS}{tail}");
            let events = replay(Responses, &body).await;
            assert!(matches!(events.as_slice(),
                [ModelEvent::FirstToken, ModelEvent::Error { code, retryable: false, .. }]
                    if code == "provider.parse"
            ), "{tail}: {events:?}");
        }
    }
}

#[tokio::test]
async fn responses_emits_one_call_for_repeated_terminals_and_standalone_calls() {
    let item = "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"function_call\",\"id\":\"i\",\"name\":\"read\",\"arguments\":\"{ }\"}}\n\n";
    let standalone = "data: {\"type\":\"response.function_call_arguments.done\",\"call_id\":\"c\",\"name\":\"read\",\"arguments\":\"{}\"}\n\n";
    let paired = "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"function_call\",\"id\":\"i\",\"call_id\":\"c\",\"name\":\"read\",\"arguments\":\"{}\"}}\n\n";
    let delta = "data: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"i\",\"delta\":\"{}\"}\n\n";
    let done = "data: {\"type\":\"response.function_call_arguments.done\",\"item_id\":\"i\"}\n\n";
    for (body, expected_id) in [
        (format!("{START_CALL}{FINISH_ARGS}{item}{FINISH_ARGS}{END}"), "c"),
        (format!("{START_CALL}{delta}{done}{done}{END}"), "c"),
        (format!("{standalone}{paired}{item}{END}"), "c"),
        (format!("{paired}{paired}{END}"), "c"),
        (format!("{standalone}{END}"), "c"),
        (format!("{item}{END}"), "i"),
    ] {
        let events = replay(Responses, &body).await;
        assert!(matches!(events.as_slice(),
            [ModelEvent::FirstToken, ModelEvent::ToolCall { call }, ModelEvent::Completed { tool_calls, .. }]
                if call.call_id == expected_id && call.name == "read" && call.arguments.is_empty()
                    && tool_calls.as_slice() == std::slice::from_ref(call)
        ), "{body}: {events:?}");
    }
}

#[tokio::test]
async fn failure_diagnostic_excludes_buffered_payloads() {
    let body = format!("{TEXT}data: {{\"type\":\"response.failed\",\"response\":{{\"error\":{{\"message\":\"quota exceeded\"}}}}}}\n\n");
    let events = replay(Responses, &body).await;
    assert!(matches!(events.as_slice(),
        [ModelEvent::FirstToken, ModelEvent::Error { message, .. }]
            if message.contains("quota exceeded") && !message.contains("partial")
    ), "{events:?}");
}

#[tokio::test]
async fn responses_text_must_agree_with_the_declared_output() {
    let mut body = serde_json::json!({"status":"completed","output":[
        {"type":"message","role":"assistant","content":[{"type":"output_text","text":"first"}]},
        {"type":"message","role":"assistant","content":[{"type":"output_text","text":"fi"},{"type":"output_text","text":"nal"}]}
    ]});
    for (declared, expected) in [
        (None, "firstfinal"),
        (Some("firstfinal"), "firstfinal"),
        (Some("final"), "final"),
    ] {
        if let Some(value) = declared {
            body["output_text"] = value.into();
        }
        let events = replay(Responses, &body.to_string()).await;
        let deltas: String = events.iter().filter_map(|event| match event {
            ModelEvent::TextDelta { delta } => Some(delta.as_str()),
            _ => None,
        }).collect();
        assert_eq!(deltas, expected);
        assert!(matches!(events.last(), Some(ModelEvent::Completed {text, ..}) if text == expected));
    }
    body["output_text"] = "unrelated".into();
    let events = replay(Responses, &body.to_string()).await;
    assert!(matches!(events.as_slice(), [ModelEvent::Error { .. }]), "{events:?}");
}

#[tokio::test]
async fn preserves_compatible_frames_and_split_utf8() {
    for (protocol, body) in [
        (Responses, "data: {\"type\":\"response.output_text.delta\",\"delta\":\"世界\"}\n\ndata: {\"type\":\"response.done\",\"response\":{}}\n\ndata: [DONE]\n\n"),
        (Anthropic, "data: {\"type\":\"ping\"}\r\n\r\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"世界\"}}\r\n\r\ndata: {\"type\":\"message_stop\"}\r\n\r\n"),
        (Responses, r#"{"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"世界"}]}]}"#),
        (Anthropic, r#"{"stop_reason":"end_turn","content":[{"type":"text","text":"世界"}]}"#),
        (OpenAiChat, "data: {\"choices\":[{\"delta\":{\"content\":\"世界\"},\"finish_reason\":null}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"),
        (OpenAiChat, r#"{"choices":[{"message":{"role":"assistant","content":"世界"},"finish_reason":"stop"}]}"#),
    ] {
        let events = replay(protocol, body).await;
        assert!(matches!(events.last(), Some(ModelEvent::Completed {text, ..}) if text == "世界"), "{events:?}");
        assert_eq!(events.iter().filter(|ev| matches!(ev, ModelEvent::TextDelta {delta} if delta == "世界")).count(), 1);
    }
}

#[tokio::test]
async fn rejected_header_never_reaches_another_request() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let req = request(ProviderProtocol::CodexResponses, &listener);
    let client = Client::builder().no_proxy().build().unwrap();
    tokio::join!(
        serve(&listener, TEXT, "x-codex-turn-state: rejected\r\n"),
        invoke_model_codec(&client, &req, |_| {})
    );
    let (headers, ()) = tokio::join!(
        serve(&listener, END, ""),
        invoke_model_codec(&client, &req, |_| {})
    );
    assert!(!headers.contains("x-codex-turn-state:"));
}

#[tokio::test]
async fn only_a_valid_turn_can_refresh_its_header() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut req = request(ProviderProtocol::CodexResponses, &listener);
    let client = Client::builder().no_proxy().build().unwrap();
    let mut session = ha_operators::ModelCodecSession::default();
    let mut events = vec![];
    tokio::join!(
        serve(&listener, END, "x-codex-turn-state: good\r\n"),
        session.invoke(&client, &req, |e| events.push(e))
    );
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
    tokio::join!(
        serve(&listener, TEXT, "x-codex-turn-state: rejected\r\n"),
        session.invoke(&client, &req, |e| events.push(e))
    );
    assert!(
        matches!(events.last(), Some(ModelEvent::Error { code, retryable: true, .. }) if code == "provider.incomplete")
    );
    let (headers, ()) = tokio::join!(
        serve(&listener, END, ""),
        session.invoke(&client, &req, |_| {})
    );
    assert!(headers.contains("x-codex-turn-state: good"));
    let (headers, ()) = tokio::join!(
        serve(&listener, END, ""),
        invoke_model_codec(&client, &req, |_| {})
    );
    assert!(!headers.contains("x-codex-turn-state:"));
    let other = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let another = request(ProviderProtocol::CodexResponses, &other);
    let (headers, ()) = tokio::join!(
        serve(&other, END, ""),
        session.invoke(&client, &another, |_| {})
    );
    assert!(!headers.contains("x-codex-turn-state:"));
    req.endpoint.protocol = Responses;
    let (headers, ()) = tokio::join!(
        serve(&listener, END, ""),
        session.invoke(&client, &req, |_| {})
    );
    assert!(headers.contains("x-routecodex-session-id: shared"));
    assert!(!headers.contains("x-codex-turn-state:"));
    req.endpoint.protocol = ProviderProtocol::CodexResponses;
    req.cache_key = None;
    req.session_id = Some("sibling".into());
    let (headers, ()) = tokio::join!(
        serve(&listener, END, ""),
        session.invoke(&client, &req, |_| {})
    );
    assert!(!headers.contains("x-codex-turn-state:"));
}

async fn serve_truncated_chunked_sse(listener: &TcpListener, raw_sse: &str) -> String {
    let (mut socket, _) = tokio::time::timeout(std::time::Duration::from_secs(5), listener.accept())
        .await
        .expect("client did not connect to mock server within 5s")
        .unwrap();
    let mut request = vec![0; 8192];
    let mut n = 0;
    while !request[..n].windows(4).any(|s| s == b"\r\n\r\n") {
        let read = socket.read(&mut request[n..]).await.unwrap();
        assert!(read > 0);
        n += read;
    }
    let head = "HTTP/1.1 200 OK\r\nContent-Type: TEXT/EVENT-STREAM; charset=utf-8\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
    let mut reply = head.as_bytes().to_vec();
    let bytes = raw_sse.as_bytes();
    if !bytes.is_empty() {
        reply.extend(format!("{:x}\r\n", bytes.len()).as_bytes());
        reply.extend(bytes);
        reply.extend(b"\r\n");
    }
    // Intentionally omit terminating `0\r\n\r\n` chunk and drop socket so reqwest emits
    // hyper chunked EOF (`error decoding response body`).
    socket.write_all(&reply).await.unwrap();
    socket.flush().await.unwrap();
    drop(socket);
    String::from_utf8(request[..n].to_vec())
        .unwrap()
        .to_lowercase()
}

async fn serve_raw_eof_sse(listener: &TcpListener, content_type: &str, body: &str) -> String {
    let (mut socket, _) = tokio::time::timeout(std::time::Duration::from_secs(5), listener.accept())
        .await
        .expect("client did not connect to mock server within 5s")
        .unwrap();
    let mut request = vec![0; 8192];
    let mut n = 0;
    while !request[..n].windows(4).any(|s| s == b"\r\n\r\n") {
        let read = socket.read(&mut request[n..]).await.unwrap();
        assert!(read > 0);
        n += read;
    }
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nConnection: close\r\n\r\n{body}"
    );
    socket.write_all(head.as_bytes()).await.unwrap();
    socket.flush().await.unwrap();
    drop(socket);
    String::from_utf8(request[..n].to_vec())
        .unwrap()
        .to_lowercase()
}

#[tokio::test]
async fn chunked_eof_after_validated_terminal_frame_recovers_across_protocols() {
    let client = Client::builder().no_proxy().build().unwrap();
    let cases = [
        (Responses, format!("{TEXT}{END}")),
        (Anthropic, format!("{ANT_TEXT}{STOP}")),
        (OpenAiChat, format!("{CHAT_TEXT}{CHAT_STOP}")),
    ];
    for (protocol, body) in cases {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let req = request(protocol, &listener);
        let mut events = vec![];
        let (headers, ()) = tokio::join!(
            serve_truncated_chunked_sse(&listener, &body),
            invoke_model_codec(&client, &req, |e| events.push(e))
        );
        assert!(
            headers.contains("accept-encoding: identity")
                && headers.contains("cache-control: no-cache"),
            "{protocol:?} streaming request missing anti-proxy-buffering headers:\n{headers}"
        );
        assert!(
            matches!(events.last(), Some(ModelEvent::Completed { .. })),
            "{protocol:?} must recover when chunked EOF occurs after terminal frame: {events:?}"
        );
    }
}

#[tokio::test]
async fn chunked_eof_without_terminal_frame_fails_atomically_with_cause_chain_and_no_payload_leak() {
    let client = Client::builder().no_proxy().build().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let req = request(Responses, &listener);
    let partial = ": keepalive\n\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"SECRET_PARTIAL_PAYLOAD_999\"}\n\n";
    let mut events = vec![];
    tokio::join!(
        serve_truncated_chunked_sse(&listener, partial),
        invoke_model_codec(&client, &req, |e| events.push(e))
    );
    match events.last() {
        Some(ModelEvent::Error {
            code,
            message,
            retryable,
        }) => {
            assert_eq!(code, "provider.stream_error");
            assert!(*retryable);
            assert!(
                message.starts_with("SSE stream read error")
                    && message.contains("frames=1")
                    && message.contains("heartbeats=1"),
                "unexpected diagnostics in error message: {message}"
            );
            assert!(
                !message.contains("SECRET_PARTIAL_PAYLOAD_999"),
                "error message must never leak buffered payload: {message}"
            );
        }
        other => panic!("expected atomic stream error, got {other:?} (all events: {events:?})"),
    }
}

#[tokio::test]
async fn clean_eof_accepts_complete_unterminated_json_frame_but_rejects_truncated_frame() {
    let client = Client::builder().no_proxy().build().unwrap();

    // Complete JSON data: line without trailing newline on clean EOF must succeed.
    let complete_no_nl = format!(
        "{TEXT}data: {{\"type\":\"response.completed\",\"response\":{{\"usage\":{{\"input_tokens\":1,\"output_tokens\":2,\"total_tokens\":3}}}}}}"
    );
    let listener_ok = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let req_ok = request(Responses, &listener_ok);
    let mut events_ok = vec![];
    tokio::join!(
        serve_raw_eof_sse(&listener_ok, "text/event-stream", &complete_no_nl),
        invoke_model_codec(&client, &req_ok, |e| events_ok.push(e))
    );
    assert!(
        matches!(events_ok.last(), Some(ModelEvent::Completed { .. })),
        "complete trailing JSON SSE line without newline should succeed: {events_ok:?}"
    );

    // Truncated JSON data: line without trailing newline must still fail atomically.
    let truncated_no_nl = format!("{TEXT}data: {{\"type\":\"response.output_text");
    let listener_bad = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let req_bad = request(Responses, &listener_bad);
    let mut events_bad = vec![];
    tokio::join!(
        serve_raw_eof_sse(&listener_bad, "text/event-stream", &truncated_no_nl),
        invoke_model_codec(&client, &req_bad, |e| events_bad.push(e))
    );
    assert!(
        matches!(events_bad.last(), Some(ModelEvent::Error { .. })),
        "truncated trailing SSE line must fail atomically: {events_bad:?}"
    );
}

#[tokio::test]
async fn raw_json_error_under_event_stream_content_type_decodes_provider_error() {
    let client = Client::builder().no_proxy().build().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let req = request(Responses, &listener);
    let raw_json_err = r#"{"error":{"type":"rate_limit_error","message":"Concurrency limit exceeded for user"}}"#;
    let mut events = vec![];
    tokio::join!(
        serve_raw_eof_sse(&listener, "text/event-stream; charset=utf-8", raw_json_err),
        invoke_model_codec(&client, &req, |e| events.push(e))
    );
    match events.last() {
        Some(ModelEvent::Error { message, .. }) => {
            assert!(
                message.contains("Concurrency limit exceeded for user"),
                "must surface structured proxy error message instead of opaque EOF: {message}"
            );
        }
        other => panic!("expected structured error event, got {other:?}"),
    }
}

#[tokio::test]
async fn zero_byte_chunked_eof_classifies_as_upstream_pool_aborted_empty() {
    let client = Client::builder().no_proxy().build().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let req = request(Responses, &listener);
    let mut events = vec![];
    tokio::join!(
        serve_truncated_chunked_sse(&listener, ""),
        invoke_model_codec(&client, &req, |e| events.push(e))
    );
    match events.last() {
        Some(ModelEvent::Error {
            code,
            message,
            retryable,
        }) => {
            assert_eq!(code, "provider.stream_aborted_empty");
            assert!(*retryable);
            assert!(
                message.contains("frames=0, heartbeats=0, bytes=0")
                    && message.contains("gateway pool saturated"),
                "expected 0-byte pool saturation diagnostics, got: {message}"
            );
            assert_eq!(
                ha_operators::fsm::classify_error_kind(code, message),
                ha_operators::fsm::ErrorKind::RateLimited
            );
        }
        other => panic!("expected zero-byte abort error event, got {other:?}"),
    }
}

#[tokio::test]
async fn four_protocol_affinity_headers_and_body_fields_follow_layering_matrix() {
    let client = Client::builder().no_proxy().build().unwrap();
    let long_cache_key = format!("ha-slot-{}-worker-s0", "p".repeat(80));
    let expected_clamped = ha_operators::context_op::clamp_prompt_cache_key(&long_cache_key);
    assert!(expected_clamped.len() <= 64);

    // 1. Responses: session-id/x-session-id = session_id, x-conversation-id = conversation_id,
    // x-routecodex-session-id = cache_key, prompt_cache_retention opt-in, previous_response_id omitted.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut req = request(Responses, &listener);
    req.session_id = Some("ha-task-1".into());
    req.conversation_id = Some("ha-conv-root".into());
    req.cache_key = Some("ha-slot-proj-worker-s0".into());
    req.endpoint.prompt_cache_retention = Some("24h".into());
    let (raw, ()) = tokio::join!(
        serve(&listener, END, ""),
        invoke_model_codec(&client, &req, |_| {})
    );
    assert!(raw.contains("session-id: ha-task-1\r\n"), "{raw}");
    assert!(raw.contains("x-session-id: ha-task-1\r\n"), "{raw}");
    assert!(raw.contains("x-conversation-id: ha-conv-root\r\n"), "{raw}");
    assert!(raw.contains("x-routecodex-session-id: ha-slot-proj-worker-s0\r\n"), "{raw}");

    // 2. CodexResponses: session-id = cache_key, thread-id = conversation_id,
    // fresh x-client-request-id UUIDv4 on consecutive calls.
    let mut codex_req = request(ProviderProtocol::CodexResponses, &listener);
    codex_req.session_id = Some("ha-task-2".into());
    codex_req.conversation_id = Some("ha-conv-codex".into());
    codex_req.cache_key = Some("ha-slot-proj-implicit-s0".into());
    codex_req.endpoint.prompt_cache_retention = Some("24h".into());
    let (raw1, ()) = tokio::join!(
        serve(&listener, END, ""),
        invoke_model_codec(&client, &codex_req, |_| {})
    );
    let (raw2, ()) = tokio::join!(
        serve(&listener, END, ""),
        invoke_model_codec(&client, &codex_req, |_| {})
    );
    let extract = |raw: &str, name: &str| -> Option<String> {
        let prefix = format!("{name}: ");
        raw.lines()
            .find_map(|l| l.strip_prefix(&prefix))
            .map(|v| v.trim().to_string())
    };
    assert_eq!(extract(&raw1, "session-id").as_deref(), Some("ha-slot-proj-implicit-s0"));
    assert_eq!(extract(&raw1, "thread-id").as_deref(), Some("ha-conv-codex"));
    let rid1 = extract(&raw1, "x-client-request-id").expect("first x-client-request-id");
    let rid2 = extract(&raw2, "x-client-request-id").expect("second x-client-request-id");
    assert_ne!(rid1, rid2, "x-client-request-id must be fresh per request");
    assert!(uuid::Uuid::parse_str(&rid1).is_ok(), "must be UUIDv4: {rid1}");
    assert!(uuid::Uuid::parse_str(&rid2).is_ok(), "must be UUIDv4: {rid2}");

    // 3. OpenAiChat: affinity headers + prompt_cache_key default-on & opt-out + retention opt-in.
    let mut chat_req = request(OpenAiChat, &listener);
    chat_req.session_id = Some("ha-task-3".into());
    chat_req.conversation_id = Some("ha-conv-chat".into());
    chat_req.cache_key = Some(long_cache_key.clone());
    chat_req.endpoint.prompt_cache_retention = Some("24h".into());
    let (raw_chat, ()) = tokio::join!(
        serve(&listener, CHAT_STOP, ""),
        invoke_model_codec(&client, &chat_req, |_| {})
    );
    assert_eq!(extract(&raw_chat, "session-id").as_deref(), Some("ha-task-3"));
    assert_eq!(extract(&raw_chat, "x-session-id").as_deref(), Some("ha-task-3"));
    assert_eq!(extract(&raw_chat, "x-conversation-id").as_deref(), Some("ha-conv-chat"));
    assert_eq!(
        extract(&raw_chat, "x-routecodex-session-id").as_deref(),
        Some(long_cache_key.to_ascii_lowercase().as_str())
    );

    // 4. Anthropic: x-session-id, x-conversation-id, x-routecodex-session-id.
    let mut ant_req = request(Anthropic, &listener);
    ant_req.session_id = Some("ha-task-4".into());
    ant_req.conversation_id = Some("ha-conv-ant".into());
    ant_req.cache_key = Some("ha-slot-proj-reviewer-s0".into());
    let (raw_ant, ()) = tokio::join!(
        serve(&listener, STOP, ""),
        invoke_model_codec(&client, &ant_req, |_| {})
    );
    assert_eq!(extract(&raw_ant, "x-session-id").as_deref(), Some("ha-task-4"));
    assert_eq!(extract(&raw_ant, "x-conversation-id").as_deref(), Some("ha-conv-ant"));
    assert_eq!(
        extract(&raw_ant, "x-routecodex-session-id").as_deref(),
        Some("ha-slot-proj-reviewer-s0")
    );
}
