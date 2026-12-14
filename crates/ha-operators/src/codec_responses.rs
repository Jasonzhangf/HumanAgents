use ha_types::{MessageRole, ModelEvent, ModelRequest, ProviderProtocol};
use reqwest::Client;
use crate::table_rows::{ordered, select};
use serde_json::{json, Value};
use std::time::Duration;

pub(crate) struct TurnState {
    url: String,
    protocol: ProviderProtocol,
    model: String,
    sid: String,
    explicit_session: bool,
    value: String,
}

#[cfg(test)]
pub(crate) use crate::tool_wire_op::decode_wire_tool_name;
pub(crate) use crate::tool_wire_op::{build_wire_tool_name_map, encode_codex_tool_name};

#[derive(Clone, Copy)]
enum ResponsesBasePath {
    Keep,
    Versioned,
    Api,
}

const RESPONSES_BASE_PATH: &[(fn(&str) -> bool, ResponsesBasePath)] = &[
    (|base| base.ends_with("/responses"), ResponsesBasePath::Keep),
    (|base| base.ends_with("/v1"), ResponsesBasePath::Versioned),
    (|_| true, ResponsesBasePath::Api),
];

const RESPONSE_ROLE_NAMES: &[(MessageRole, &'static str)] = &[
    (MessageRole::System, "developer"),
    (MessageRole::User, "user"),
    (MessageRole::Assistant, "assistant"),
    (MessageRole::Tool, "user"),
];

const RESPONSE_FINISH_REASON: &[(bool, &'static str)] =
    &[(true, "completed"), (false, "tool_calls")];

const RESPONSE_HTTP_RETRY: &[(fn(u16) -> bool, bool)] =
    &[(|code| code == 429 || code >= 500, true), (|_| true, false)];

/// Independent OpenAI Responses API (`/v1/responses`) and Codex OAuth Responses API (`/codex/responses`) codec.
pub(crate) async fn invoke(
    session: &mut crate::ModelCodecSession,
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
    } else {
        match ordered(RESPONSES_BASE_PATH, |r| (r.0)(base))
            .expect("Responses path table is total")
            .1
        {
            ResponsesBasePath::Keep => base.to_string(),
            ResponsesBasePath::Versioned => format!("{base}/responses"),
            ResponsesBasePath::Api => format!("{base}/v1/responses"),
        }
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
                    let args_str =
                        serde_json::to_string(&c.arguments).unwrap_or_else(|_| "{}".into());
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
                let role_str = select(RESPONSE_ROLE_NAMES, |r| r.0 == m.role)
                    .expect("every message role has one Responses mapping")
                    .1;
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
    let mut sent_headers: Vec<(String, String)> =
        vec![("content-type".into(), "application/json".into())];
    let mut builder = client.post(&url).header("content-type", "application/json");
    // For SSE streaming (`req.stream == true`), NEVER attach reqwest's total-request `.timeout(...)`
    // because reqwest enforces it across the entire response body lifetime and forcibly truncates
    // actively streaming long Planner/reasoning responses at 120s with `error decoding response body`.
    // Instead, headers are guarded by `header_timeout` below and each SSE chunk is guarded by `chunk_idle_timeout`.
    if !req.stream {
        builder = builder.timeout(header_timeout);
    }
    if req.stream || is_codex {
        builder = builder.header("accept", "text/event-stream");
        sent_headers.push(("accept".into(), "text/event-stream".into()));
    }
    if is_codex {
        builder = builder
            .header("OpenAI-Beta", "responses=experimental")
            .header("originator", "pi");
        sent_headers.push(("OpenAI-Beta".into(), "responses=experimental".into()));
        sent_headers.push(("originator".into(), "pi".into()));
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
        if let Some(state) = session.sticky.as_ref().filter(|state| {
            state.sid == sid
                && state.url == url
                && state.protocol == req.endpoint.protocol
                && state.explicit_session == req.session_id.is_some()
                && state.model == req.endpoint.model
                && !req
                    .endpoint
                    .extra_headers
                    .keys()
                    .any(|key| key.eq_ignore_ascii_case("x-codex-turn-state"))
        }) {
            builder = builder.header("x-codex-turn-state", &state.value);
            sent_headers.push(("x-codex-turn-state".into(), state.value.clone()));
        }
    }
    let proto_label = if is_codex {
        "codex-responses"
    } else {
        "responses"
    };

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

    let status = resp.status();
    if !status.is_success() {
        let code = status.as_u16();
        let text = resp.text().await.unwrap_or_default();
        let msg = if text.is_empty() {
            format!("Responses HTTP {code}")
        } else {
            text
        };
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
            retryable: ordered(RESPONSE_HTTP_RETRY, |r| (r.0)(code))
                .expect("Responses HTTP retry policy is total")
                .1,
        });
        return;
    }

    let json = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.contains("application/json"));
    let result = if json {
        match resp.json::<Value>().await {
            Ok(data) => {
                crate::stream_fold_op::fold_responses_json_response(&data, &wire_to_internal)
            }
            Err(e) => Err(crate::stream_fold_op::invalid(e.to_string())),
        }
    } else {
        let mut acc = crate::stream_fold_op::ResponsesStreamAccumulator::new();
        crate::read_sse(
            resp,
            req,
            &first_response,
            |raw| {
                if raw_responses_event_is_heartbeat(raw) {
                    first_response.heartbeat();
                } else if raw_responses_event_is_first_response(raw) {
                    first_response.notify();
                }
                let events = acc.fold_sse_raw_line(raw, &wire_to_internal)?;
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
        .await
        .and_then(|mut events| {
            events.push(acc.into_completed_event()?);
            Ok(events)
        })
    };

    let (finish_reason, usage, error) = match &result {
        Ok(events) => match events.last() {
            Some(ModelEvent::Completed {
                tool_calls, usage, ..
            }) => (
                select(RESPONSE_FINISH_REASON, |r| r.0 == tool_calls.is_empty())
                    .expect("empty and non-empty tool call sets have finish reasons")
                    .1,
                usage.clone(),
                None,
            ),
            _ => unreachable!("validated response ends with Completed"),
        },
        Err(err) => ("error", None, Some(err.message.clone())),
    };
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
            usage,
            finish_reason: Some(finish_reason.into()),
            error,
        },
    );
    match result {
        Ok(events) => {
            if let (Some(sid), Some(value)) = (sticky_id, response_turn_state) {
                session.sticky = Some(TurnState {
                    url,
                    protocol: req.endpoint.protocol,
                    model: req.endpoint.model.clone(),
                    sid: sid.into(),
                    explicit_session: req.session_id.is_some(),
                    value,
                });
            }
            events.into_iter().for_each(on_event);
        }
        Err(err) => crate::emit_error(err, on_event),
    }
}

fn raw_responses_event_is_heartbeat(raw: &str) -> bool {
    let Ok(event) = serde_json::from_str::<Value>(raw) else {
        return false;
    };
    matches!(
        event.get("type").and_then(Value::as_str),
        Some("ping" | "keepalive" | "keep_alive")
    )
}

fn responses_item_is_nonempty_first_response(item: &Value) -> bool {
    match item.get("type").and_then(Value::as_str) {
        Some("function_call") => {
            item.get("id").and_then(Value::as_str).is_some_and(|id| !id.is_empty())
                && item.get("call_id").and_then(Value::as_str).is_some_and(|id| !id.is_empty())
                && item.get("name").and_then(Value::as_str).is_some_and(|name| !name.is_empty())
        }
        Some("message") => item
            .get("content")
            .and_then(Value::as_array)
            .is_some_and(|parts| {
                parts.iter().any(|p| {
                    p.get("type").and_then(Value::as_str) == Some("output_text")
                        && p.get("text")
                            .and_then(Value::as_str)
                            .is_some_and(|t| !t.trim().is_empty())
                })
            }),
        _ => false,
    }
}

fn raw_responses_event_is_first_response(raw: &str) -> bool {
    let Ok(event) = serde_json::from_str::<Value>(raw) else {
        return false;
    };
    match event.get("type").and_then(Value::as_str) {
        Some("response.output_text.delta") => event
            .get("delta")
            .and_then(Value::as_str)
            .is_some_and(|delta| !delta.trim().is_empty()),
        Some(
            "response.reasoning_text.delta"
            | "response.reasoning_summary_text.delta"
            | "response.reasoning.delta",
        ) => event
            .get("delta")
            .and_then(Value::as_str)
            .is_some_and(|delta| !delta.trim().is_empty()),
        Some("response.function_call_arguments.delta") => event
            .get("delta")
            .and_then(Value::as_str)
            .is_some_and(|delta| !delta.trim().is_empty()),
        Some("response.output_item.added") => event
            .get("item")
            .filter(|item| item.get("type").and_then(Value::as_str) == Some("function_call"))
            .is_some_and(responses_item_is_nonempty_first_response),
        Some("response.output_item.done") => event
            .get("item")
            .is_some_and(responses_item_is_nonempty_first_response),
        Some("response.completed" | "response.done") => {
            let resp = &event["response"];
            resp.get("output_text")
                .and_then(Value::as_str)
                .is_some_and(|t| !t.trim().is_empty())
                || resp
                    .get("output")
                    .and_then(Value::as_array)
                    .is_some_and(|items| items.iter().any(responses_item_is_nonempty_first_response))
        }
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
        assert_eq!(
            decode_wire_tool_name("task.create", &map, false),
            "task.create"
        );
        assert_eq!(
            decode_wire_tool_name("task_create", &map, false),
            "task.create"
        );
        assert_eq!(
            decode_wire_tool_name("task_create_1", &map, false),
            "task.create"
        );
        assert_eq!(
            decode_wire_tool_name("task_create_4", &map, false),
            "task.create"
        );
        assert_eq!(
            decode_wire_tool_name("task__create", &map, true),
            "task.create"
        );
        assert_eq!(decode_wire_tool_name("comm_send", &map, false), "comm.send");
        assert_eq!(
            decode_wire_tool_name("comm_send_1", &map, false),
            "comm.send"
        );
        assert_eq!(
            decode_wire_tool_name("exec_command_2", &map, false),
            "exec_command"
        );
        assert_eq!(
            decode_wire_tool_name("unknown_tool_9", &map, false),
            "unknown_tool_9"
        );
    }
}
