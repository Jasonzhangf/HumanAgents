use agent_inference_chips::protocol::{encode_responses_request_chip, ModelRequestEncodeInput};
use ha_types::{ModelEvent, ModelRequest, ProviderProtocol};
use pipeline_runtime::ontology::CompositeChip;
use reqwest::Client;
use crate::table_rows::{ordered, select};
use serde_json::Value;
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
pub(crate) fn build_wire_tool_name_map(
    tools: &[ha_types::ToolDefinition],
    messages: &[ha_types::ModelMessage],
) -> std::collections::BTreeMap<String, String> {
    let chip_tools: Vec<_> = tools
        .iter()
        .map(crate::inference_bridge::tool_schema_to_chip)
        .collect();
    let chip_msgs: Vec<_> = messages
        .iter()
        .map(crate::inference_bridge::message_to_chip)
        .collect();
    agent_inference_chips::protocol::tool_wire::build_wire_tool_name_map(&chip_tools, &chip_msgs)
}

#[cfg(test)]
pub(crate) fn decode_wire_tool_name(
    wire: &str,
    wire_to_internal: &std::collections::BTreeMap<String, String>,
    allow_double_underscore_fallback: bool,
) -> String {
    agent_inference_chips::protocol::tool_wire::decode_wire_tool_name(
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
        codex_instructions: Some("You are HumanAgent."),
        anthropic_version: None,
    };
    let encoded = match encode_responses_request_chip()
        .run(&crate::inference_bridge::HA_RESPONSES_ENCODE_POLICY, encode_input)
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
    let sticky_id = encoded.sticky_session_id;
    let sample_body = if crate::model_sample_op::is_sample_capture_enabled() {
        serde_json::from_slice::<Value>(&encoded.body_bytes).ok()
    } else {
        None
    };
    let body_bytes = encoded.body_bytes;
    let mut sent_headers = encoded.headers;
    if let Some(sid) = sticky_id.as_deref() {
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
            sent_headers.push(("x-codex-turn-state".into(), state.value.clone()));
        }
    }

    let header_timeout = Duration::from_millis(encoded.timeout_ms);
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
