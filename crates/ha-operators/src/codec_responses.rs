use futures_util::StreamExt;
use ha_types::{MessageRole, ModelEvent, ModelRequest, ProviderProtocol};
use reqwest::Client;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};
use std::time::Duration;

fn codex_turn_state_store() -> &'static RwLock<HashMap<String, String>> {
    static STORE: OnceLock<RwLock<HashMap<String, String>>> = OnceLock::new();
    STORE.get_or_init(|| RwLock::new(HashMap::new()))
}

pub(crate) use crate::tool_wire_op::{build_wire_tool_name_map, encode_codex_tool_name};
#[cfg(test)]
pub(crate) use crate::tool_wire_op::decode_wire_tool_name;

/// Independent OpenAI Responses API (`/v1/responses`) and Codex OAuth Responses API (`/codex/responses`) codec.
pub(crate) async fn responses_codec_op(
    client: &Client,
    req: &ModelRequest,
    first_response: crate::first_response_timeout_op::FirstResponseSignal,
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
        let (events, finish_reason, usage) =
            crate::stream_fold_op::fold_responses_json_response(&json_body, &wire_to_internal);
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
                usage,
                finish_reason: Some(finish_reason.to_string()),
                error: None,
            },
        );
        for ev in events {
            on_event(ev);
        }
        return;
    }

    let mut acc = crate::stream_fold_op::ResponsesStreamAccumulator::new();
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
            if serde_json::from_str::<Value>(raw)
                .ok()
                .is_some_and(|event| is_first_tool_response_event(&event))
            {
                first_response.notify();
            }
            match acc.fold_sse_raw_line(raw, &wire_to_internal) {
                Ok(events) => {
                    for ev in events {
                        on_event(ev);
                    }
                }
                Err(full_err) => {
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
                            usage: acc.usage(),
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
            }
        }
    }

    let (completed_ev, usage, finish_reason) = acc.into_completed_event();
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
            usage,
            finish_reason: Some(finish_reason.to_string()),
            error: None,
        },
    );
    on_event(completed_ev);
}

fn is_first_tool_response_event(event: &Value) -> bool {
    match event.get("type").and_then(Value::as_str) {
        Some("response.output_item.added") => event
            .get("item")
            .and_then(|item| item.get("type"))
            .and_then(Value::as_str)
            == Some("function_call"),
        Some("response.function_call_arguments.delta") => event
            .get("delta")
            .and_then(Value::as_str)
            .is_some_and(|delta| !delta.trim().is_empty()),
        _ => false,
    }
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
