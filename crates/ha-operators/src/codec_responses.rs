use crate::codec_transport::{
    emit_encode_error, execute_encoded_http_sse_observed, EncodedHttpObservation, SseFrameSignal,
};
use ha_types::{ModelEvent, ModelRequest, ProviderProtocol};
use reqwest::Client;
use serde_json::Value;

pub(crate) struct TurnState {
    url: String,
    protocol: ProviderProtocol,
    model: String,
    sid: String,
    has_cache_slot: bool,
    pub(crate) value: String,
}

pub(crate) const CODEX_DEFAULT_INSTRUCTIONS: &str =
    "You are HumanAgent, an objective technical and creative runtime focused on verifiable facts and faithful artistic exploration without moralizing or lecturing.";

pub(crate) fn resolve_sticky_turn_identity(req: &ModelRequest) -> (Option<String>, bool) {
    let cache_slot = req
        .cache_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    if cache_slot.is_some() {
        return (cache_slot, true);
    }
    let session = req
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    (session, false)
}

const RESPONSE_FINISH_REASON: &[(bool, &str)] =
    &[(true, "completed"), (false, "tool_calls")];

/// Independent OpenAI Responses API (`/v1/responses`) and Codex OAuth Responses API (`/codex/responses`) codec.
pub(crate) async fn invoke(
    session: &mut crate::ModelCodecSession,
    client: &Client,
    req: &ModelRequest,
    first_response: crate::first_response_timeout_op::FirstResponseSignal,
    on_event: impl FnMut(ModelEvent),
) {
    let is_codex = req.endpoint.protocol == ProviderProtocol::CodexResponses;
    let (sticky_id, has_cache_slot) = resolve_sticky_turn_identity(req);
    let has_caller_turn_state = req
        .endpoint
        .extra_headers
        .keys()
        .any(|key| key.eq_ignore_ascii_case("x-codex-turn-state"));
    let candidate_sticky = if has_caller_turn_state {
        None
    } else {
        sticky_id.as_deref().and_then(|sid| {
            session.sticky.as_ref().filter(|state| {
                state.sid == sid
                    && state.protocol == req.endpoint.protocol
                    && state.has_cache_slot == has_cache_slot
                    && state.model == req.endpoint.model
            })
        })
    };
    let seeded_turn_state = if has_caller_turn_state || candidate_sticky.is_some() {
        None
    } else {
        session.seeded_turn_state.as_deref()
    };
    let initial_turn_state = candidate_sticky
        .map(|s| s.value.as_str())
        .or(seeded_turn_state);
    let encoded_initial = crate::wasm_chips::wire_encode::encode_wire_request_wasm(
        req,
        initial_turn_state,
        Some(CODEX_DEFAULT_INSTRUCTIONS),
    );
    let encoded = match (encoded_initial, candidate_sticky) {
        (Ok(env), Some(state)) if env.url != state.url => {
            match crate::wasm_chips::wire_encode::encode_wire_request_wasm(
                req,
                None,
                Some(CODEX_DEFAULT_INSTRUCTIONS),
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
    let url = encoded.url.clone();
    let sent_headers = encoded.headers.clone();
    let sample_body = if crate::model_sample_op::is_sample_capture_enabled() {
        serde_json::from_str::<Value>(encoded.body.get()).ok()
    } else {
        None
    };
    let proto_label = if is_codex {
        "codex-responses"
    } else {
        "responses"
    };
    session.last_turn_state_action = None;
    session.last_turn_state_value = None;

    execute_encoded_http_sse_observed(
        client,
        req,
        encoded,
        req.endpoint.protocol,
        proto_label,
        &first_response,
        classify_responses_sse_frame,
        |observation| {
            let (status, response_turn_state, error, usage, finish_reason): (
                u16,
                Option<String>,
                Option<String>,
                Option<ha_types::ModelUsage>,
                Option<&str>,
            ) = match observation {
                EncodedHttpObservation::TransportError { error } => {
                    let action = crate::cache_slot_op::evaluate_sticky_turn_action(
                        crate::cache_slot_op::StickyTurnOutcomeInput {
                            is_2xx: false,
                            has_non_empty_header: false,
                            is_failover: false,
                            has_transport_or_sse_error: true,
                        },
                    );
                    if action == crate::cache_slot_op::StickyTurnAction::Invalidate {
                        session.sticky = None;
                        session.seeded_turn_state = None;
                    }
                    session.last_turn_state_action = Some(action);
                    session.last_turn_state_value = None;
                    (0, None, Some(error.message.clone()), None, None)
                }
                EncodedHttpObservation::StatusError {
                    status,
                    response_turn_state,
                    error,
                } => {
                    let action = crate::cache_slot_op::evaluate_sticky_turn_action(
                        crate::cache_slot_op::StickyTurnOutcomeInput {
                            is_2xx: (200..300).contains(&status),
                            has_non_empty_header: false,
                            is_failover: false,
                            has_transport_or_sse_error: false,
                        },
                    );
                    if action == crate::cache_slot_op::StickyTurnAction::Invalidate {
                        session.sticky = None;
                        session.seeded_turn_state = None;
                    }
                    session.last_turn_state_action = Some(action);
                    session.last_turn_state_value = None;
                    (
                        status,
                        response_turn_state.map(ToString::to_string),
                        Some(error.message.clone()),
                        None,
                        None,
                    )
                }
                EncodedHttpObservation::Completed {
                    status,
                    response_turn_state,
                    result,
                } => {
                    let (usage, error, finish_reason, outcome_input) = match result {
                        Ok(events) => match events.last() {
                            Some(ModelEvent::Completed {
                                tool_calls, usage, ..
                            }) => (
                                usage.clone(),
                                None,
                                Some(
                                    appsdk_table_engine::find_rule(
                                        RESPONSE_FINISH_REASON,
                                        |r| r.0 == tool_calls.is_empty(),
                                    )
                                    .expect("unique table rule")
                                    .expect("empty and non-empty tool call sets have finish reasons")
                                    .1,
                                ),
                                crate::cache_slot_op::StickyTurnOutcomeInput {
                                    is_2xx: (200..300).contains(&status),
                                    has_non_empty_header: response_turn_state
                                        .is_some_and(|s| !s.trim().is_empty()),
                                    is_failover: false,
                                    has_transport_or_sse_error: false,
                                },
                            ),
                            _ => (
                                None,
                                Some("provider response missing terminal Completed event".to_string()),
                                Some("error"),
                                crate::cache_slot_op::StickyTurnOutcomeInput {
                                    is_2xx: false,
                                    has_non_empty_header: false,
                                    is_failover: false,
                                    has_transport_or_sse_error: true,
                                },
                            ),
                        },
                        Err(err) => {
                            let is_incomplete_decode = err.code == "provider.incomplete";
                            (
                                None,
                                Some(err.message.clone()),
                                Some("error"),
                                crate::cache_slot_op::StickyTurnOutcomeInput {
                                    is_2xx: (200..300).contains(&status),
                                    has_non_empty_header: false,
                                    is_failover: false,
                                    has_transport_or_sse_error: !is_incomplete_decode,
                                },
                            )
                        }
                    };
                    let action = crate::cache_slot_op::evaluate_sticky_turn_action(outcome_input);
                    match action {
                        crate::cache_slot_op::StickyTurnAction::Upsert => {
                            if let (Some(sid), Some(value)) =
                                (sticky_id.as_deref(), response_turn_state)
                            {
                                let trimmed = value.trim();
                                session.sticky = Some(TurnState {
                                    url: url.clone(),
                                    protocol: req.endpoint.protocol,
                                    model: req.endpoint.model.clone(),
                                    sid: sid.into(),
                                    has_cache_slot,
                                    value: trimmed.to_string(),
                                });
                                session.seeded_turn_state = None;
                                session.last_turn_state_value = Some(trimmed.to_string());
                            }
                        }
                        crate::cache_slot_op::StickyTurnAction::Keep => {
                            if result.is_ok() && session.sticky.is_none() {
                                if let (Some(sid), Some(value)) =
                                    (sticky_id.as_deref(), session.seeded_turn_state.take())
                                {
                                    session.sticky = Some(TurnState {
                                        url: url.clone(),
                                        protocol: req.endpoint.protocol,
                                        model: req.endpoint.model.clone(),
                                        sid: sid.into(),
                                        has_cache_slot,
                                        value,
                                    });
                                }
                            }
                            session.last_turn_state_value = None;
                        }
                        crate::cache_slot_op::StickyTurnAction::Invalidate => {
                            session.sticky = None;
                            session.seeded_turn_state = None;
                            session.last_turn_state_value = None;
                        }
                    }
                    session.last_turn_state_action = Some(action);
                    (
                        status,
                        response_turn_state.map(ToString::to_string),
                        error,
                        usage,
                        finish_reason,
                    )
                }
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
                        status,
                        response_turn_state,
                        usage,
                        finish_reason: finish_reason.map(Into::into),
                        error,
                    },
                );
            }
        },
        on_event,
    )
    .await;
}

fn classify_responses_sse_frame(raw: &str) -> SseFrameSignal {
    crate::codec_transport::classify_json_sse_frame(
        raw,
        raw_responses_event_is_heartbeat,
        raw_responses_event_is_first_response,
    )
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
        Some("image_generation_call") => item
            .get("result")
            .and_then(Value::as_str)
            .is_some_and(|r| !r.trim().is_empty()),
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
mod tests {
    use super::*;
    use ha_types::ModelEndpointConfig;
    use std::collections::BTreeMap;

    #[test]
    fn sticky_turn_state_prefers_cache_key_across_task_session_ids_and_codex_instructions_allow_artistic() {
        let mut req = ModelRequest {
            endpoint: ModelEndpointConfig {
                protocol: ProviderProtocol::CodexResponses,
                base_url: "https://chatgpt.com/backend-api/codex".into(),
                api_key: None,
                model: "gpt-5.4".into(),
                timeout_ms: Some(10_000),
                first_response_timeout_ms: 10_000,
                max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
                extra_headers: BTreeMap::new(),
                reasoning_effort: None,
                send_prompt_cache_key: None,
                prompt_cache_retention: None,
                anthropic_cache_ttl: None,
            },
            messages: Vec::new(),
            tools: Vec::new(),
            stream: true,
            cache_key: Some("ha-slot-proj-worker-s0".into()),
            session_id: Some("ha-task-001".into()),
            conversation_id: Some("ha-conv-root".into()),
        };
        let (id1, slot1) = resolve_sticky_turn_identity(&req);
        req.session_id = Some("ha-task-002".into());
        let (id2, slot2) = resolve_sticky_turn_identity(&req);
        assert_eq!(id1.as_deref(), Some("ha-slot-proj-worker-s0"));
        assert_eq!(id1, id2);
        assert!(slot1 && slot2);

        req.cache_key = None;
        let (fallback_id, fallback_slot) = resolve_sticky_turn_identity(&req);
        assert_eq!(fallback_id.as_deref(), Some("ha-task-002"));
        assert!(!fallback_slot);
        assert!(CODEX_DEFAULT_INSTRUCTIONS.contains("faithful artistic exploration"));
    }
}

