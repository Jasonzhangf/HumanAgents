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
            extra_headers: Default::default(),
            reasoning_effort: None,
        },
        messages: vec![],
        tools: vec![],
        stream: true,
        cache_key: Some("shared".into()),
        session_id: Some("turn".into()),
    }
}

async fn serve(listener: &TcpListener, body: &str, headers: &str) -> String {
    let (mut socket, _) = listener.accept().await.unwrap();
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
    req.session_id = Some("sibling".into());
    let (headers, ()) = tokio::join!(
        serve(&listener, END, ""),
        session.invoke(&client, &req, |_| {})
    );
    assert!(!headers.contains("x-codex-turn-state:"));
}
