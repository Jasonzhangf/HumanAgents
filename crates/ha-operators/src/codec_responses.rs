use ha_types::{ModelEvent, ModelRequest, ProviderProtocol};
use reqwest::Client;
use crate::table_rows::{ordered, select};
use serde_json::Value;
use std::time::{Duration, Instant};

pub(crate) struct TurnState {
    url: String,
    protocol: ProviderProtocol,
    model: String,
    sid: String,
    explicit_session: bool,
    value: String,
}

#[cfg(test)]
pub(crate) fn build_wire_tool_name_map(
    tools: &[ha_types::ToolDefinition],
    messages: &[ha_types::ModelMessage],
) -> std::collections::BTreeMap<String, String> {
    crate::wasm_chips::wire_encode::build_wire_tool_name_map_wasm(tools, messages)
        .expect("build_wire_tool_name_map_wasm")
}

#[cfg(test)]
pub(crate) fn decode_wire_tool_name(
    wire: &str,
    wire_to_internal: &std::collections::BTreeMap<String, String>,
    allow_double_underscore_fallback: bool,
) -> String {
    crate::wasm_chips::sse_decode::decode_wire_tool_name_host(
        wire,
        wire_to_internal,
        allow_double_underscore_fallback,
    )
}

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
    let sticky_id = req.session_id.clone().or_else(|| req.cache_key.clone());
    let expected_url = crate::wasm_chips::wire_encode::encode_wire_request_wasm(
        req,
        None,
        Some("You are HumanAgent."),
    )
    .map(|e| e.url);
    let active_turn_state = match (sticky_id.as_deref(), expected_url.as_deref()) {
        (Some(sid), Ok(target_url)) => session
            .sticky
            .as_ref()
            .filter(|state| {
                state.sid == sid
                    && state.url == target_url
                    && state.protocol == req.endpoint.protocol
                    && state.explicit_session == req.session_id.is_some()
                    && state.model == req.endpoint.model
                    && !req
                        .endpoint
                        .extra_headers
                        .keys()
                        .any(|key| key.eq_ignore_ascii_case("x-codex-turn-state"))
            })
            .map(|state| state.value.as_str()),
        _ => None,
    };
    let encoded = match crate::wasm_chips::wire_encode::encode_wire_request_wasm(
        req,
        active_turn_state,
        Some("You are HumanAgent."),
    ) {
        Ok(e) => e,
        Err(err) => {
            on_event(ModelEvent::Error {
                code: "provider.encode".into(),
                message: err.to_string(),
                retryable: false,
            });
            return;
        }
    };
    let wire_to_internal = encoded.wire_to_internal_tools;
    let url = encoded.url;
    let raw_json = encoded.body.get();
    let sample_body = if crate::model_sample_op::is_sample_capture_enabled() {
        serde_json::from_str::<Value>(raw_json).ok()
    } else {
        None
    };
    let body_bytes = raw_json.as_bytes().to_vec();
    let sent_headers = encoded.headers;

    let header_timeout = Duration::from_millis(req.endpoint.timeout_ms.unwrap_or(120_000));
    let mut builder = client.post(&url);
    for (hk, hv) in &sent_headers {
        builder = builder.header(hk, hv);
    }
    // For SSE streaming (`req.stream == true`), NEVER attach reqwest's total-request `.timeout(...)`
    // because reqwest enforces it across the entire response body lifetime and forcibly truncates
    // actively streaming long Planner/reasoning responses at 120s with `error decoding response body`.
    // Instead, headers are guarded by `header_timeout` below and each SSE chunk is guarded by `chunk_idle_timeout`.
    if !req.stream {
        builder = builder.timeout(header_timeout);
    }
    let proto_label = if is_codex {
        "codex-responses"
    } else {
        "responses"
    };

    let resp = match tokio::time::timeout(header_timeout, builder.body(body_bytes).send()).await {
        Ok(Ok(r)) => r,
        Ok(Err(err)) => {
            if let Some(ref sample_val) = sample_body {
                crate::model_sample_op::capture_model_sample_if_enabled(
                    proto_label,
                    &url,
                    &req.endpoint.model,
                    req.cache_key.as_deref(),
                    &sent_headers,
                    sample_val,
                    crate::model_sample_op::ModelSampleResponse {
                        status: 0,
                        response_turn_state: None,
                        usage: None,
                        finish_reason: None,
                        error: Some(err.to_string()),
                    },
                );
            }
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
            if let Some(ref sample_val) = sample_body {
                crate::model_sample_op::capture_model_sample_if_enabled(
                    proto_label,
                    &url,
                    &req.endpoint.model,
                    req.cache_key.as_deref(),
                    &sent_headers,
                    sample_val,
                    crate::model_sample_op::ModelSampleResponse {
                        status: 0,
                        response_turn_state: None,
                        usage: None,
                        finish_reason: None,
                        error: Some(msg.clone()),
                    },
                );
            }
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
        if let Some(ref sample_val) = sample_body {
            crate::model_sample_op::capture_model_sample_if_enabled(
                proto_label,
                &url,
                &req.endpoint.model,
                req.cache_key.as_deref(),
                &sent_headers,
                sample_val,
                crate::model_sample_op::ModelSampleResponse {
                    status: code,
                    response_turn_state,
                    usage: None,
                    finish_reason: None,
                    error: Some(msg.clone()),
                },
            );
        }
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
    let started = Instant::now();
    let result = if json {
        match resp.json::<Value>().await {
            Ok(data) => crate::wasm_chips::sse_decode::decode_json_response_via_wasm(
                req.endpoint.protocol,
                &req.endpoint.model,
                &data,
                &wire_to_internal,
            ),
            Err(e) => Err(crate::wasm_chips::sse_decode::invalid(e.to_string())),
        }
    } else {
        let mut lines: Vec<String> = Vec::new();
        let mut text_chunks: Vec<String> = Vec::new();
        let mut emitted_first_token = false;
        let read_res = crate::read_sse(
            resp,
            req,
            &first_response,
            |raw| {
                let mut out = Vec::new();
                if let Ok(event) = serde_json::from_str::<Value>(raw) {
                    if event.get("type").and_then(Value::as_str)
                        == Some("response.output_text.delta")
                    {
                        if let Some(delta) = event
                            .get("delta")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            text_chunks.push(delta.to_string());
                        }
                    }
                }
                if raw_responses_event_is_heartbeat(raw) {
                    first_response.heartbeat();
                } else if raw_responses_event_is_first_response(raw) {
                    first_response.notify();
                    if !emitted_first_token {
                        emitted_first_token = true;
                        out.push(ModelEvent::FirstToken);
                    }
                }
                lines.push(raw.to_string());
                Ok(out)
            },
            &mut on_event,
        )
        .await;
        read_res.and_then(|_| {
            let dur = started.elapsed().as_millis() as u64;
            let decoded = crate::wasm_chips::sse_decode::decode_sse_batch_wasm(
                req.endpoint.protocol,
                &req.endpoint.model,
                &lines,
                &wire_to_internal,
                dur,
                Some(dur),
            )?;
            Ok(
                crate::wasm_chips::sse_decode::decoded_to_model_events_with_chunks(
                    decoded,
                    &text_chunks,
                ),
            )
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
    if let Some(ref sample_val) = sample_body {
        crate::model_sample_op::capture_model_sample_if_enabled(
            proto_label,
            &url,
            &req.endpoint.model,
            req.cache_key.as_deref(),
            &sent_headers,
            sample_val,
            crate::model_sample_op::ModelSampleResponse {
                status: status.as_u16(),
                response_turn_state: response_turn_state.clone(),
                usage,
                finish_reason: Some(finish_reason.into()),
                error,
            },
        );
    }
    match result {
        Ok(events) => {
            if let (Some(sid), Some(value)) = (sticky_id.as_deref(), response_turn_state) {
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
            (item.get("id").and_then(Value::as_str).is_some_and(|id| !id.is_empty())
                || item.get("call_id").and_then(Value::as_str).is_some_and(|id| !id.is_empty()))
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
        Some("response.function_call_arguments.done") => event
            .get("arguments")
            .and_then(Value::as_str)
            .is_some()
            || event
                .get("call_id")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty())
            || event
                .get("item_id")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty()),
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
