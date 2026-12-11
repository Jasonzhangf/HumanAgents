use futures_util::StreamExt;
use ha_types::{MessageRole, ModelEvent, ModelRequest, ModelUsage, ProviderProtocol, ToolCall};
use reqwest::Client;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::{OnceLock, RwLock};
use std::time::Duration;

fn codex_turn_state_store() -> &'static RwLock<HashMap<String, String>> {
    static STORE: OnceLock<RwLock<HashMap<String, String>>> = OnceLock::new();
    STORE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn safe_json_args(raw: &str) -> BTreeMap<String, Value> {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(map)) => map.into_iter().collect(),
        _ => {
            let mut m = BTreeMap::new();
            m.insert("raw".to_string(), Value::String(raw.to_string()));
            m
        }
    }
}

pub(crate) use crate::tool_wire_op::{
    build_wire_tool_name_map, decode_wire_tool_name, encode_codex_tool_name,
};

/// Independent OpenAI Responses API (`/v1/responses`) and Codex OAuth Responses API (`/codex/responses`) codec.
pub async fn responses_codec_op(
    client: &Client,
    req: &ModelRequest,
    mut on_event: impl FnMut(ModelEvent),
) {
    let is_codex = req.endpoint.protocol == ProviderProtocol::CodexResponses;
    // Trust-boundary invariant: ensure 1:1 `function_call` / `function_call_output` pairing before
    // encoding onto the wire so upstream Responses/Codex APIs never return HTTP 400
    // (`No tool output found for function call ...`). Zero-allocation fast path when balanced.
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
    let wire_to_internal = build_wire_tool_name_map(&req.tools, effective_messages);
    let base = req.endpoint.base_url.trim_end_matches('/');
    let url = if is_codex {
        crate::codex_oauth_op::resolve_codex_responses_url(base)
    } else if base.ends_with("/responses") {
        base.to_string()
    } else if base.ends_with("/v1") {
        format!("{base}/responses")
    } else {
        format!("{base}/v1/responses")
    };
    let mut input: Vec<Value> = Vec::new();
    for m in effective_messages {
        match m.role {
            MessageRole::Tool => {
                input.push(json!({
                    "type": "function_call_output",
                    "call_id": m.tool_call_id.as_deref().unwrap_or(""),
                    "output": m.content,
                }));
            }
            MessageRole::Assistant if !m.tool_calls.is_empty() => {
                if !m.content.is_empty() {
                    input.push(json!({ "role": "assistant", "content": m.content }));
                }
                for c in &m.tool_calls {
                    let args_str = serde_json::to_string(&c.arguments).unwrap_or_else(|_| "{}".into());
                    let wire_name = encode_codex_tool_name(&c.name);
                    input.push(json!({
                        "type": "function_call",
                        "call_id": c.call_id,
                        "name": wire_name,
                        "arguments": args_str,
                    }));
                }
            }
            MessageRole::User if !m.images.is_empty() => {
                let mut parts: Vec<Value> = Vec::new();
                if !m.content.is_empty() {
                    parts.push(json!({ "type": "input_text", "text": m.content }));
                }
                for img in &m.images {
                    if !img.data_url.is_empty() {
                        parts.push(json!({ "type": "input_image", "image_url": img.data_url }));
                    }
                }
                input.push(json!({ "role": "user", "content": parts }));
            }
            _ => {
                let role_str = match m.role {
                    MessageRole::System => "developer",
                    MessageRole::User => "user",
                    MessageRole::Assistant => "assistant",
                    MessageRole::Tool => "user",
                };
                input.push(json!({ "role": role_str, "content": m.content }));
            }
        }
    }

    let mut body = if is_codex {
        // Keep top-level `instructions` as a minimal fixed string (aligned with Codex CLI)
        // and carry full workspace/role system prompts as `role: "developer"` items in `input`
        // so the entire static system prefix participates in Codex KV prompt caching.
        json!({
            "model": req.endpoint.model,
            "store": false,
            "stream": true,
            "instructions": "You are HumanAgent.",
            "input": input,
            "tool_choice": "auto",
            "parallel_tool_calls": true,
        })
    } else {
        json!({
            "model": req.endpoint.model,
            "stream": req.stream,
            "input": input,
        })
    };
    if let Some(ck) = &req.cache_key {
        body["prompt_cache_key"] = Value::String(ck.clone());
    }
    if let Some(eff) = req.endpoint.reasoning_effort.as_deref() {
        if let Some(mapped) = crate::provider_routing_op::map_responses_reasoning_effort(
            req.endpoint.protocol,
            &req.endpoint.model,
            eff,
        ) {
            body["reasoning"] = json!({ "effort": mapped });
        }
    }
    if !req.tools.is_empty() {
        let tools_json: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                let wire_name = encode_codex_tool_name(&t.name);
                json!({
                    "type": "function",
                    "name": wire_name,
                    "description": t.description,
                    "parameters": t.parameters,
                })
            })
            .collect();
        body["tools"] = Value::Array(tools_json);
    }

    let header_timeout = Duration::from_millis(req.endpoint.timeout_ms.unwrap_or(120_000));
    let mut sent_headers: Vec<(String, String)> = vec![
        ("content-type".into(), "application/json".into()),
    ];
    let mut builder = client
        .post(&url)
        .header("content-type", "application/json");
    // For SSE streaming (`req.stream == true`), NEVER attach reqwest's total-request `.timeout(...)`
    // because reqwest enforces it across the entire response body lifetime and forcibly truncates
    // actively streaming long Planner/reasoning responses at 120s with `error decoding response body`.
    // Instead, headers are guarded by `header_timeout` below and each SSE chunk is guarded by `chunk_idle_timeout`.
    if !req.stream {
        builder = builder.timeout(header_timeout);
    }
    if is_codex {
        builder = builder
            .header("OpenAI-Beta", "responses=experimental")
            .header("originator", "pi")
            .header("accept", "text/event-stream");
        sent_headers.push(("OpenAI-Beta".into(), "responses=experimental".into()));
        sent_headers.push(("originator".into(), "pi".into()));
        sent_headers.push(("accept".into(), "text/event-stream".into()));
    }
    if let Some(key) = &req.endpoint.api_key {
        let auth = format!("Bearer {key}");
        builder = builder.header("authorization", &auth);
        sent_headers.push(("authorization".into(), auth));
    }
    for (hk, hv) in &req.endpoint.extra_headers {
        builder = builder.header(hk, hv);
        sent_headers.push((hk.clone(), hv.clone()));
    }
    let sticky_id = req.session_id.as_deref().or(req.cache_key.as_deref());
    if let Some(sid) = sticky_id {
        if is_codex {
            builder = builder
                .header("session-id", sid)
                .header("thread-id", sid)
                .header("x-client-request-id", sid);
            sent_headers.push(("session-id".into(), sid.to_string()));
            sent_headers.push(("thread-id".into(), sid.to_string()));
            sent_headers.push(("x-client-request-id".into(), sid.to_string()));
        } else {
            let rcc_sid = req.cache_key.as_deref().unwrap_or(sid);
            builder = builder
                .header("session-id", sid)
                .header("x-session-id", sid)
                .header("x-routecodex-session-id", rcc_sid);
            sent_headers.push(("session-id".into(), sid.to_string()));
            sent_headers.push(("x-session-id".into(), sid.to_string()));
            sent_headers.push(("x-routecodex-session-id".into(), rcc_sid.to_string()));
        }
        if let Ok(guard) = codex_turn_state_store().read() {
            if let Some(turn_state) = guard.get(sid) {
                builder = builder.header("x-codex-turn-state", turn_state);
                sent_headers.push(("x-codex-turn-state".into(), turn_state.clone()));
            }
        }
    }
    let proto_label = if is_codex { "codex-responses" } else { "responses" };

    let resp = match tokio::time::timeout(header_timeout, builder.json(&body).send()).await {
        Ok(Ok(r)) => r,
        Ok(Err(err)) => {
            crate::model_sample_op::capture_model_sample_if_enabled(
                proto_label,
                &url,
                &req.endpoint.model,
                req.cache_key.as_deref(),
                &sent_headers,
                &body,
                crate::model_sample_op::ModelSampleResponse {
                    status: 0,
                    response_turn_state: None,
                    usage: None,
                    finish_reason: None,
                    error: Some(err.to_string()),
                },
            );
            on_event(ModelEvent::Error {
                code: "provider.network".into(),
                message: err.to_string(),
                retryable: true,
            });
            return;
        }
        Err(_) => {
            let msg = format!(
                "Responses HTTP header timeout after {}ms before response started",
                header_timeout.as_millis()
            );
            crate::model_sample_op::capture_model_sample_if_enabled(
                proto_label,
                &url,
                &req.endpoint.model,
                req.cache_key.as_deref(),
                &sent_headers,
                &body,
                crate::model_sample_op::ModelSampleResponse {
                    status: 0,
                    response_turn_state: None,
                    usage: None,
                    finish_reason: None,
                    error: Some(msg.clone()),
                },
            );
            on_event(ModelEvent::Error {
                code: "provider.header_timeout".into(),
                message: msg,
                retryable: true,
            });
            return;
        }
    };

    let response_turn_state = resp
        .headers()
        .get("x-codex-turn-state")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    if let (Some(sid), Some(ts_val)) = (sticky_id, response_turn_state.as_deref()) {
        if let Ok(mut guard) = codex_turn_state_store().write() {
            guard.insert(sid.to_string(), ts_val.to_string());
        }
    }

    let status = resp.status();
    if !status.is_success() {
        let code = status.as_u16();
        let text = resp.text().await.unwrap_or_default();
        let msg = if text.is_empty() { format!("Responses HTTP {code}") } else { text };
        crate::model_sample_op::capture_model_sample_if_enabled(
            proto_label,
            &url,
            &req.endpoint.model,
            req.cache_key.as_deref(),
            &sent_headers,
            &body,
            crate::model_sample_op::ModelSampleResponse {
                status: code,
                response_turn_state,
                usage: None,
                finish_reason: None,
                error: Some(msg.clone()),
            },
        );
        on_event(ModelEvent::Error {
            code: format!("provider.{code}"),
            message: msg,
            retryable: code == 429 || code >= 500,
        });
        return;
    }

    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    if content_type.contains("application/json") {
        let Ok(json_body) = resp.json::<Value>().await else {
            on_event(ModelEvent::Error {
                code: "provider.parse".into(),
                message: "invalid JSON from /v1/responses".into(),
                retryable: true,
            });
            return;
        };
        let mut full_text = String::new();
        let mut tool_calls = Vec::new();
        if let Some(outputs) = json_body.get("output").and_then(|v| v.as_array()) {
            for item in outputs {
                match item.get("type").and_then(|v| v.as_str()) {
                    Some("message") => {
                        if let Some(parts) = item.get("content").and_then(|v| v.as_array()) {
                            for p in parts {
                                if p.get("type").and_then(|v| v.as_str()) == Some("output_text") {
                                    if let Some(t) = p.get("text").and_then(|v| v.as_str()) {
                                        full_text.push_str(t);
                                        on_event(ModelEvent::TextDelta { delta: t.to_string() });
                                    }
                                }
                            }
                        }
                    }
                    Some("function_call") => {
                        if let (Some(call_id), Some(name)) = (
                            item.get("call_id").and_then(|v| v.as_str()),
                            item.get("name").and_then(|v| v.as_str()),
                        ) {
                            let args_raw = item.get("arguments").and_then(|v| v.as_str()).unwrap_or("{}");
                            let decoded_name = decode_wire_tool_name(name, &wire_to_internal, true);
                            let call = ToolCall {
                                call_id: call_id.to_string(),
                                name: decoded_name,
                                arguments: safe_json_args(args_raw),
                            };
                            tool_calls.push(call.clone());
                            on_event(ModelEvent::ToolCall { call });
                        }
                    }
                    _ => {}
                }
            }
        }
        let usage = parse_responses_usage(json_body.get("usage"));
        crate::model_sample_op::capture_model_sample_if_enabled(
            proto_label,
            &url,
            &req.endpoint.model,
            req.cache_key.as_deref(),
            &sent_headers,
            &body,
            crate::model_sample_op::ModelSampleResponse {
                status: status.as_u16(),
                response_turn_state,
                usage: usage.clone(),
                finish_reason: Some(if tool_calls.is_empty() { "completed".into() } else { "tool_calls".into() }),
                error: None,
            },
        );
        on_event(ModelEvent::Completed {
            text: full_text,
            tool_calls,
            usage,
        });
        return;
    }

    let mut full_text = String::new();
    // Maps either `item_id` (official OpenAI/Codex Responses SSE key) or `call_id` -> (call_id, raw_name, args_buf).
    let mut pending_args: BTreeMap<String, (String, String, String)> = BTreeMap::new();
    let mut emitted_call_ids: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut sse_tail: std::collections::VecDeque<String> = std::collections::VecDeque::with_capacity(20);
    let mut tool_calls: Vec<ToolCall> = Vec::new();
    let mut emitted_first_token = false;
    let mut emitted_reasoning_delta = false;
    let mut usage: Option<ModelUsage> = None;
    let mut buf = String::new();
    let chunk_idle_timeout = Duration::from_millis(
        req.endpoint
            .timeout_ms
            .unwrap_or(90_000)
            .clamp(50, 120_000),
    );
    let mut stream = resp.bytes_stream();

    loop {
        let next_chunk = match tokio::time::timeout(chunk_idle_timeout, stream.next()).await {
            Ok(Some(res)) => res,
            Ok(None) => break,
            Err(_) => {
                on_event(ModelEvent::Error {
                    code: "provider.stream_idle_timeout".into(),
                    message: format!(
                        "Responses SSE stream idle timeout after {}s with no bytes received",
                        chunk_idle_timeout.as_secs()
                    ),
                    retryable: true,
                });
                return;
            }
        };
        let bytes = match next_chunk {
            Ok(b) => b,
            Err(err) => {
                on_event(ModelEvent::Error {
                    code: "provider.stream_error".into(),
                    message: format!("Responses SSE stream read error: {err}"),
                    retryable: true,
                });
                return;
            }
        };
        buf.push_str(&String::from_utf8_lossy(&bytes));
        while let Some(pos) = buf.find('\n') {
            let line = buf[..pos].trim().to_string();
            buf = buf[pos + 1..].to_string();
            let Some(raw) = line.strip_prefix("data:").map(str::trim) else {
                continue;
            };
            if raw.is_empty() || raw == "[DONE]" {
                continue;
            }
            if sse_tail.len() >= 20 {
                sse_tail.pop_front();
            }
            sse_tail.push_back(raw.chars().take(400).collect());
            let Ok(evt) = serde_json::from_str::<Value>(raw) else {
                continue;
            };
            match evt.get("type").and_then(|v| v.as_str()) {
                Some("response.output_text.delta") => {
                    if let Some(delta) = evt.get("delta").and_then(|v| v.as_str()) {
                        if !emitted_first_token {
                            emitted_first_token = true;
                            on_event(ModelEvent::FirstToken);
                        }
                        full_text.push_str(delta);
                        on_event(ModelEvent::TextDelta { delta: delta.to_string() });
                    }
                }
                Some("response.reasoning_summary_text.delta")
                | Some("response.reasoning_text.delta")
                | Some("response.reasoning.delta") => {
                    if !emitted_first_token {
                        emitted_first_token = true;
                        on_event(ModelEvent::FirstToken);
                    }
                    if let Some(delta) = evt.get("delta").and_then(|v| v.as_str()) {
                        if !delta.is_empty() {
                            emitted_reasoning_delta = true;
                            on_event(ModelEvent::ReasoningDelta {
                                delta: delta.to_string(),
                            });
                        }
                    }
                }
                Some("response.output_item.added") => {
                    if let Some(item) = evt.get("item") {
                        let item_type = item.get("type").and_then(|v| v.as_str());
                        if !emitted_first_token
                            && matches!(item_type, Some("reasoning" | "function_call" | "message"))
                        {
                            emitted_first_token = true;
                            on_event(ModelEvent::FirstToken);
                        }
                        if item_type == Some("function_call") {
                            let call_id = item
                                .get("call_id")
                                .or_else(|| item.get("id"))
                                .and_then(|v| v.as_str());
                            let item_id = item.get("id").and_then(|v| v.as_str());
                            let name = item.get("name").and_then(|v| v.as_str());
                            if let (Some(cid), Some(name)) = (call_id, name) {
                                let initial_args = item
                                    .get("arguments")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string();
                                pending_args.insert(
                                    cid.to_string(),
                                    (cid.to_string(), name.to_string(), initial_args.clone()),
                                );
                                if let Some(iid) = item_id {
                                    if iid != cid {
                                        pending_args.insert(
                                            iid.to_string(),
                                            (cid.to_string(), name.to_string(), initial_args),
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
                Some("response.function_call_arguments.delta") => {
                    if !emitted_first_token {
                        emitted_first_token = true;
                        on_event(ModelEvent::FirstToken);
                    }
                    let key = evt
                        .get("item_id")
                        .or_else(|| evt.get("call_id"))
                        .and_then(|v| v.as_str());
                    if let (Some(k), Some(delta)) = (key, evt.get("delta").and_then(|v| v.as_str())) {
                        if let Some(entry) = pending_args.get_mut(k) {
                            entry.2.push_str(delta);
                        }
                    }
                }
                Some("response.function_call_arguments.done") => {
                    let key = evt
                        .get("item_id")
                        .or_else(|| evt.get("call_id"))
                        .and_then(|v| v.as_str());
                    if let Some(k) = key {
                        let entry = pending_args.remove(k);
                        let call_id = evt
                            .get("call_id")
                            .and_then(|v| v.as_str())
                            .map(ToString::to_string)
                            .or_else(|| entry.as_ref().map(|e| e.0.clone()))
                            .unwrap_or_else(|| k.to_string());
                        if emitted_call_ids.insert(call_id.clone()) {
                            let raw_name = evt
                                .get("name")
                                .and_then(|v| v.as_str())
                                .map(ToString::to_string)
                                .or_else(|| entry.as_ref().map(|e| e.1.clone()))
                                .unwrap_or_else(|| "unknown".to_string());
                            let name = decode_wire_tool_name(&raw_name, &wire_to_internal, true);
                            let args_raw = evt
                                .get("arguments")
                                .and_then(|v| v.as_str())
                                .map(ToString::to_string)
                                .or_else(|| entry.map(|e| e.2))
                                .unwrap_or_else(|| "{}".to_string());
                            let call = ToolCall {
                                call_id,
                                name,
                                arguments: safe_json_args(&args_raw),
                            };
                            tool_calls.push(call.clone());
                            on_event(ModelEvent::ToolCall { call });
                        }
                    }
                }
                Some("response.output_item.done") => {
                    if let Some(item) = evt.get("item") {
                        match item.get("type").and_then(|v| v.as_str()) {
                            Some("function_call") => {
                                let call_id = item
                                    .get("call_id")
                                    .or_else(|| item.get("id"))
                                    .and_then(|v| v.as_str())
                                    .map(ToString::to_string);
                                if let Some(cid) = call_id {
                                    if emitted_call_ids.insert(cid.clone()) {
                                        let raw_name = item
                                            .get("name")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("unknown");
                                        let name = decode_wire_tool_name(raw_name, &wire_to_internal, true);
                                        let args_raw = item
                                            .get("arguments")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("{}");
                                        let call = ToolCall {
                                            call_id: cid,
                                            name,
                                            arguments: safe_json_args(args_raw),
                                        };
                                        tool_calls.push(call.clone());
                                        on_event(ModelEvent::ToolCall { call });
                                    }
                                }
                            }
                            Some("message") if full_text.is_empty() => {
                                if let Some(parts) = item.get("content").and_then(|v| v.as_array()) {
                                    for p in parts {
                                        if p.get("type").and_then(|v| v.as_str()) == Some("output_text") {
                                            if let Some(t) = p.get("text").and_then(|v| v.as_str()) {
                                                full_text.push_str(t);
                                                on_event(ModelEvent::TextDelta { delta: t.to_string() });
                                            }
                                        }
                                    }
                                }
                            }
                            Some("reasoning") => {
                                if !emitted_reasoning_delta {
                                    if let Some(summary) = item.get("summary").and_then(|v| v.as_array()) {
                                        for s in summary {
                                            if let Some(t) = s.get("text").and_then(|v| v.as_str()) {
                                                if !t.is_empty() {
                                                    on_event(ModelEvent::ReasoningDelta { delta: t.to_string() });
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Some("response.completed") | Some("response.done") => {
                    if let Some(resp_obj) = evt.get("response") {
                        usage = parse_responses_usage(resp_obj.get("usage"));
                    }
                }
                Some("response.failed") | Some("error") => {
                    let msg = evt
                        .get("response")
                        .and_then(|r| r.get("error"))
                        .and_then(|e| e.get("message"))
                        .and_then(|v| v.as_str())
                        .or_else(|| evt.get("error").and_then(|e| e.get("message")).and_then(|v| v.as_str()))
                        .or_else(|| evt.get("message").and_then(|v| v.as_str()))
                        .unwrap_or("Responses stream failed");
                    let tail_note = if sse_tail.is_empty() {
                        String::new()
                    } else {
                        let tail_joined = sse_tail.iter().rev().take(3).cloned().collect::<Vec<_>>().join(" | ");
                        format!(" [sse_tail: {tail_joined}]")
                    };
                    let full_err = format!("{msg}{tail_note}");
                    crate::model_sample_op::capture_model_sample_if_enabled(
                        proto_label,
                        &url,
                        &req.endpoint.model,
                        req.cache_key.as_deref(),
                        &sent_headers,
                        &body,
                        crate::model_sample_op::ModelSampleResponse {
                            status: status.as_u16(),
                            response_turn_state: response_turn_state.clone(),
                            usage: usage.clone(),
                            finish_reason: Some("error".into()),
                            error: Some(full_err.clone()),
                        },
                    );
                    on_event(ModelEvent::Error {
                        code: "provider.stream_error".into(),
                        message: full_err,
                        retryable: false,
                    });
                    return;
                }
                _ => {}
            }
        }
    }

    crate::model_sample_op::capture_model_sample_if_enabled(
        proto_label,
        &url,
        &req.endpoint.model,
        req.cache_key.as_deref(),
        &sent_headers,
        &body,
        crate::model_sample_op::ModelSampleResponse {
            status: status.as_u16(),
            response_turn_state,
            usage: usage.clone(),
            finish_reason: Some(if tool_calls.is_empty() { "completed".into() } else { "tool_calls".into() }),
            error: None,
        },
    );
    on_event(ModelEvent::Completed {
        text: full_text,
        tool_calls,
        usage,
    });
}

fn parse_responses_usage(u: Option<&Value>) -> Option<ModelUsage> {
    let obj = u?.as_object()?;
    let input_tokens = obj.get("input_tokens").and_then(|v| v.as_u64());
    let output_tokens = obj.get("output_tokens").and_then(|v| v.as_u64());
    let total_tokens = obj.get("total_tokens").and_then(|v| v.as_u64());
    let cached_input_tokens = obj
        .get("input_tokens_details")
        .and_then(|d| d.get("cached_tokens"))
        .and_then(|v| v.as_u64());
    if input_tokens.is_none() && output_tokens.is_none() {
        return None;
    }
    Some(ModelUsage {
        input_tokens,
        output_tokens,
        cached_input_tokens,
        total_tokens,
    })
}

#[cfg(test)]
mod tool_name_codec_tests {
    use super::{build_wire_tool_name_map, decode_wire_tool_name};
    use ha_types::ToolDefinition;
    use serde_json::json;

    fn mk_tool(name: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.to_string(),
            description: String::new(),
            parameters: json!({ "type": "object" }),
        }
    }

    #[test]
    fn decodes_underscored_and_numeric_suffix_wire_tool_names() {
        let tools = vec![
            mk_tool("task.create"),
            mk_tool("comm.send"),
            mk_tool("board.read"),
            mk_tool("exec_command"),
        ];
        let map = build_wire_tool_name_map(&tools, &[]);
        assert_eq!(decode_wire_tool_name("task.create", &map, false), "task.create");
        assert_eq!(decode_wire_tool_name("task_create", &map, false), "task.create");
        assert_eq!(decode_wire_tool_name("task_create_1", &map, false), "task.create");
        assert_eq!(decode_wire_tool_name("task_create_4", &map, false), "task.create");
        assert_eq!(decode_wire_tool_name("task__create", &map, true), "task.create");
        assert_eq!(decode_wire_tool_name("comm_send", &map, false), "comm.send");
        assert_eq!(decode_wire_tool_name("comm_send_1", &map, false), "comm.send");
        assert_eq!(decode_wire_tool_name("exec_command_2", &map, false), "exec_command");
        assert_eq!(decode_wire_tool_name("unknown_tool_9", &map, false), "unknown_tool_9");
    }
}
