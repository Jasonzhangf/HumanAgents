use ha_types::{MessageRole, ModelEvent, ModelRequest};
use reqwest::Client;
use crate::table_rows::{ordered, select};
use serde_json::{json, Value};
use std::time::Duration;

#[derive(Clone, Copy)]
enum AnthropicBasePath {
    Keep,
    Versioned,
    Api,
}
const ANTHROPIC_BASE_PATH: &[(fn(&str) -> bool, AnthropicBasePath)] = &[
    (|base| base.ends_with("/messages"), AnthropicBasePath::Keep),
    (|base| base.ends_with("/v1"), AnthropicBasePath::Versioned),
    (|_| true, AnthropicBasePath::Api),
];

const ANTHROPIC_ROLE_NAMES: &[(MessageRole, &'static str)] = &[
    (MessageRole::Assistant, "assistant"),
    (MessageRole::System, "user"),
    (MessageRole::User, "user"),
    (MessageRole::Tool, "user"),
];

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
    let base = req.endpoint.base_url.trim_end_matches('/');
    let url = match ordered(ANTHROPIC_BASE_PATH, |r| (r.0)(base))
        .expect("Anthropic path table is total")
        .1
    {
        AnthropicBasePath::Keep => base.to_string(),
        AnthropicBasePath::Versioned => format!("{base}/messages"),
        AnthropicBasePath::Api => format!("{base}/v1/messages"),
    };
    // Trust-boundary invariant: ensure 1:1 `tool_use` / `tool_result` pairing before wire encoding.
    let sanitized_owned;
    let effective_messages: &[ha_types::ModelMessage] =
        if crate::context_op::has_unpaired_tool_calls(&req.messages) {
            let mut cloned = req.messages.clone();
            let _ = crate::context_op::sanitize_tool_call_pairing(&mut cloned);
            sanitized_owned = cloned;
            &sanitized_owned
        } else {
            &req.messages
        };
    let wire_to_internal =
        crate::tool_wire_op::build_wire_tool_name_map(&req.tools, effective_messages);
    let system_text = effective_messages
        .iter()
        .filter(|m| m.role == MessageRole::System)
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");

    let mut non_system: Vec<Value> = Vec::new();
    for m in effective_messages {
        match m.role {
            MessageRole::System => continue,
            MessageRole::Tool => {
                let block = json!({
                    "type": "tool_result",
                    "tool_use_id": m.tool_call_id.as_deref().unwrap_or("tool"),
                    "content": m.content,
                });
                let can_merge = non_system
                    .last()
                    .and_then(|prev| {
                        let is_user = prev.get("role").and_then(|r| r.as_str()) == Some("user");
                        let all_tool = prev
                            .get("content")
                            .and_then(|c| c.as_array())
                            .map(|arr| {
                                !arr.is_empty()
                                    && arr.iter().all(|b| {
                                        b.get("type").and_then(|t| t.as_str())
                                            == Some("tool_result")
                                    })
                            })
                            .unwrap_or(false);
                        Some(is_user && all_tool)
                    })
                    .unwrap_or(false);
                if can_merge {
                    if let Some(arr) = non_system
                        .last_mut()
                        .and_then(|p| p.get_mut("content"))
                        .and_then(|c| c.as_array_mut())
                    {
                        arr.push(block);
                    }
                } else {
                    non_system.push(json!({ "role": "user", "content": [block] }));
                }
            }
            MessageRole::Assistant if !m.tool_calls.is_empty() => {
                let mut blocks: Vec<Value> = Vec::new();
                if !m.content.is_empty() {
                    blocks.push(json!({ "type": "text", "text": m.content }));
                }
                for tc in &m.tool_calls {
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": tc.call_id,
                        "name": crate::tool_wire_op::encode_codex_tool_name(&tc.name),
                        "input": tc.arguments,
                    }));
                }
                non_system.push(json!({ "role": "assistant", "content": blocks }));
            }
            MessageRole::User if !m.images.is_empty() => {
                let mut blocks: Vec<Value> = Vec::new();
                for img in &m.images {
                    if img.data_url.is_empty() {
                        continue;
                    }
                    let base64 = img
                        .data_url
                        .split_once(',')
                        .map(|(_, b)| b)
                        .unwrap_or(img.data_url.as_str());
                    blocks.push(json!({
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": if img.mime_type.is_empty() { "image/png" } else { img.mime_type.as_str() },
                            "data": base64,
                        }
                    }));
                }
                if !m.content.is_empty() {
                    blocks.push(json!({ "type": "text", "text": m.content }));
                }
                non_system.push(json!({ "role": "user", "content": blocks }));
            }
            _ => {
                let role_str = select(ANTHROPIC_ROLE_NAMES, |r| r.0 == m.role)
                    .expect("every message role has one Anthropic mapping")
                    .1;
                non_system.push(json!({ "role": role_str, "content": m.content }));
            }
        }
    }

    let mark_ephemeral_cache = |msg: &mut Value| {
        if let Some(text) = msg
            .get("content")
            .and_then(|c| c.as_str())
            .map(str::to_string)
        {
            if !text.is_empty() {
                msg["content"] = json!([{
                    "type": "text",
                    "text": text,
                    "cache_control": { "type": "ephemeral" }
                }]);
            }
        } else if let Some(arr) = msg.get_mut("content").and_then(|c| c.as_array_mut()) {
            if let Some(last_block) = arr.last_mut() {
                last_block["cache_control"] = json!({ "type": "ephemeral" });
            }
        }
    };

    // Breakpoint 3 & 4 (within Anthropic's 4-breakpoint limit: 1=system, 2=tools,
    // 3=directive/checkpoints anchor, 4=sliding conversation tail):
    // - Breakpoint 3 anchors the last leading `user` message before any `assistant` turn so
    //   frozen memory, persona, directive, and append-only checkpoints stay cached.
    // - Breakpoint 4 marks the latest message in `non_system` (when `non_system.len() > anchor_idx + 1`)
    //   so multi-step `tool_result` loops cache the growing tail instead of freezing at `anchor_idx`.
    let anchor_idx_opt = non_system
        .iter()
        .take_while(|m| m.get("role").and_then(|r| r.as_str()) == Some("user"))
        .count()
        .checked_sub(1);
    if let Some(anchor_idx) = anchor_idx_opt {
        if let Some(anchor_msg) = non_system.get_mut(anchor_idx) {
            mark_ephemeral_cache(anchor_msg);
        }
    }
    if let Some(tail_idx) = non_system.len().checked_sub(1) {
        let distinct_from_anchor = anchor_idx_opt.map(|a| tail_idx > a).unwrap_or(true);
        if distinct_from_anchor {
            if let Some(tail_msg) = non_system.get_mut(tail_idx) {
                mark_ephemeral_cache(tail_msg);
            }
        }
    }

    let mut body = json!({
        "model": req.endpoint.model,
        "max_tokens": 4096,
        "stream": req.stream,
        "messages": non_system,
    });
    if let Some(eff) = req.endpoint.reasoning_effort.as_deref() {
        if let Some(budget) =
            crate::provider_routing_op::map_anthropic_thinking_budget(&req.endpoint.model, eff)
        {
            body["thinking"] = json!({
                "type": "enabled",
                "budget_tokens": budget,
            });
            body["max_tokens"] = Value::from(budget.saturating_add(4096));
        }
    }
    if !system_text.is_empty() {
        body["system"] = json!([{
            "type": "text",
            "text": system_text,
            "cache_control": { "type": "ephemeral" },
        }]);
    }
    if !req.tools.is_empty() {
        let last_idx = req.tools.len() - 1;
        let tools_json: Vec<Value> = req
            .tools
            .iter()
            .enumerate()
            .map(|(idx, t)| {
                let mut obj = json!({
                    "name": crate::tool_wire_op::encode_codex_tool_name(&t.name),
                    "description": t.description,
                    "input_schema": t.parameters,
                });
                if idx == last_idx {
                    obj["cache_control"] = json!({ "type": "ephemeral" });
                }
                obj
            })
            .collect();
        body["tools"] = Value::Array(tools_json);
    }

    let header_timeout = Duration::from_millis(req.endpoint.timeout_ms.unwrap_or(120_000));
    let mut builder = client
        .post(&url)
        .header("content-type", "application/json")
        .header("anthropic-version", "2023-06-01");
    if req.stream {
        builder = builder.header("accept", "text/event-stream");
    }
    // Do not set reqwest total-request `.timeout(...)` on SSE streams; guard headers + per-chunk idle separately.
    if !req.stream {
        builder = builder.timeout(header_timeout);
    }
    if let Some(key) = &req.endpoint.api_key {
        builder = builder.header("x-api-key", key);
    }
    for (hk, hv) in &req.endpoint.extra_headers {
        builder = builder.header(hk, hv);
    }

    let resp = match tokio::time::timeout(header_timeout, builder.json(&body).send()).await {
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
