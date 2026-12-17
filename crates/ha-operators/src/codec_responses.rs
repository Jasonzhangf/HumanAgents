use crate::codec_transport::{
    decode_json_response, decode_sse_response, emit_codec_result, emit_encode_error,
    read_http_status_error, send_http_request, SseFrameSignal,
};
use ha_types::table_select::select;
use ha_types::{ModelEvent, ModelRequest, ProviderProtocol};
use reqwest::Client;
use serde_json::Value;

pub(crate) struct TurnState {
    url: String,
    protocol: ProviderProtocol,
    model: String,
    sid: String,
    explicit_session: bool,
    value: String,
}

const RESPONSE_FINISH_REASON: &[(bool, &'static str)] =
    &[(true, "completed"), (false, "tool_calls")];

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
    let candidate_sticky = sticky_id.as_deref().and_then(|sid| {
        session.sticky.as_ref().filter(|state| {
            state.sid == sid
                && state.protocol == req.endpoint.protocol
                && state.explicit_session == req.session_id.is_some()
                && state.model == req.endpoint.model
                && !req
                    .endpoint
                    .extra_headers
                    .keys()
                    .any(|key| key.eq_ignore_ascii_case("x-codex-turn-state"))
        })
    });
    let encoded_initial = crate::wasm_chips::wire_encode::encode_wire_request_wasm(
        req,
        candidate_sticky.map(|s| s.value.as_str()),
        Some("You are HumanAgent."),
    );
    let encoded = match (encoded_initial, candidate_sticky) {
        (Ok(env), Some(state)) if env.url != state.url => {
            match crate::wasm_chips::wire_encode::encode_wire_request_wasm(
                req,
                None,
                Some("You are HumanAgent."),
            ) {
                Ok(reencoded) => reencoded,
                Err(err) => {
                    emit_encode_error(err, on_event);
                    return;
                }
            }
        }
        (Ok(env), _) => env,
        (Err(err), _) => {
            emit_encode_error(err, on_event);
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
    let proto_label = if is_codex {
        "codex-responses"
    } else {
        "responses"
    };

    let resp = match send_http_request(client, req, &url, &sent_headers, body_bytes, "Responses")
        .await
    {
        Ok(r) => r,
        Err(err) => {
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
                        error: Some(err.message.clone()),
                    },
                );
            }
            crate::emit_error(err, on_event);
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
        let err = read_http_status_error(resp, "Responses").await;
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
                    error: Some(err.message.clone()),
                },
            );
        }
        crate::emit_error(err, on_event);
        return;
    }

    let json = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.to_ascii_lowercase().contains("application/json"));
    let result = if json {
        decode_json_response(
            resp,
            req.endpoint.protocol,
            &req.endpoint.model,
            &wire_to_internal,
        )
        .await
    } else {
        decode_sse_response(
            resp,
            req,
            req.endpoint.protocol,
            &wire_to_internal,
            &first_response,
            classify_responses_sse_frame,
            &mut on_event,
        )
        .await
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
    if result.is_ok() {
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
    }
    emit_codec_result(result, on_event);
}

fn classify_responses_sse_frame(raw: &str) -> SseFrameSignal {
    let Ok(event) = serde_json::from_str::<Value>(raw) else {
        return SseFrameSignal::None;
    };
    if raw_responses_event_is_heartbeat(&event) {
        SseFrameSignal::Heartbeat
    } else if raw_responses_event_is_first_response(&event) {
        SseFrameSignal::FirstResponse
    } else {
        SseFrameSignal::None
    }
}

fn raw_responses_event_is_heartbeat(event: &Value) -> bool {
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

fn raw_responses_event_is_first_response(event: &Value) -> bool {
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
    use crate::wasm_chips::sse_decode::{
        decode_sse_batch_wasm, decode_sse_batch_with_policy_wasm, ha_sse_decode_policy,
        SseDecodeRequestRef,
    };
    use crate::wasm_chips::wire_encode::encode_wire_request_wasm;
    use ha_types::{ModelEndpointConfig, ModelRequest, ProviderProtocol, ToolDefinition};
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
        let req = ModelRequest {
            endpoint: ModelEndpointConfig {
                protocol: ProviderProtocol::Responses,
                base_url: "http://127.0.0.1".into(),
                api_key: None,
                model: "gpt-test".into(),
                timeout_ms: None,
                first_response_timeout_ms: 5_000,
                extra_headers: Default::default(),
                reasoning_effort: None,
            },
            messages: Vec::new(),
            tools: vec![
                mk_tool("task.create"),
                mk_tool("comm.send"),
                mk_tool("board.read"),
                mk_tool("exec_command"),
            ],
            stream: true,
            cache_key: None,
            session_id: None,
        };
        let encoded = encode_wire_request_wasm(&req, None, None).unwrap();
        let sse_for = |call_id: &str, name: &str| -> Vec<String> {
            vec![
                json!({
                    "type": "response.output_item.done",
                    "item": {
                        "type": "function_call",
                        "call_id": call_id,
                        "name": name,
                        "arguments": "{}"
                    }
                })
                .to_string(),
                r#"{"type":"response.completed","response":{"status":"completed"}}"#.to_string(),
            ]
        };
        for (wire, expected) in [
            ("task.create", "task.create"),
            ("task_create", "task.create"),
            ("task_create_1", "task.create"),
            ("task_create_4", "task.create"),
            ("task__create", "task.create"),
            ("comm_send", "comm.send"),
            ("comm_send_1", "comm.send"),
            ("exec_command_2", "exec_command"),
            ("unknown_tool_9", "unknown_tool_9"),
        ] {
            let decoded = decode_sse_batch_wasm(
                ProviderProtocol::Responses,
                "gpt-test",
                &sse_for(wire, wire),
                &encoded.wire_to_internal_tools,
                10,
                Some(10),
            )
            .unwrap();
            assert_eq!(decoded.tool_calls[0].name, expected, "wire={wire}");
        }
        // With empty wire map, double-underscore fallback depends strictly on cold policy table.
        let empty_tools = std::collections::BTreeMap::new();
        let du_lines = sse_for("du", "board__read");
        for (allow_fallback, expected) in [(true, "board.read"), (false, "board__read")] {
            let policy = ha_sse_decode_policy(ProviderProtocol::Responses, allow_fallback);
            let res = decode_sse_batch_with_policy_wasm(
                &policy,
                ProviderProtocol::Responses,
                &SseDecodeRequestRef::<serde_json::value::RawValue> {
                    model: "gpt-test",
                    sse_data_lines: Some(&du_lines),
                    json_response: None,
                    wire_to_internal_tools: &empty_tools,
                    duration_ms: 10,
                    first_token_ms: Some(10),
                    preserve_chunk_boundaries: None,
                },
            )
            .unwrap();
            assert_eq!(res.tool_calls[0].name, expected, "allow_fallback={allow_fallback}");
        }
    }
}
