use crate::codec_transport::{emit_encode_error, execute_encoded_http_sse, SseFrameSignal};
use ha_types::{ModelEvent, ModelRequest, ProviderProtocol};
use reqwest::Client;
use serde_json::Value;

/// Independent OpenAI Chat Completions API (`/v1/chat/completions`) codec.
pub(crate) async fn openai_chat_codec_op(
    client: &Client,
    req: &ModelRequest,
    first_response: crate::first_response_timeout_op::FirstResponseSignal,
    on_event: impl FnMut(ModelEvent),
) {
    let encoded = match crate::wasm_chips::wire_encode::encode_wire_request_wasm(req, None, None) {
        Ok(e) => e,
        Err(err) => {
            emit_encode_error(err, on_event);
            return;
        }
    };
    execute_encoded_http_sse(
        client,
        req,
        encoded,
        ProviderProtocol::OpenAiChat,
        "OpenAI Chat",
        &first_response,
        classify_openai_chat_sse_frame,
        on_event,
    )
    .await;
}

fn classify_openai_chat_sse_frame(raw: &str) -> SseFrameSignal {
    let Ok(evt) = serde_json::from_str::<Value>(raw) else {
        return SseFrameSignal::None;
    };
    if raw_openai_chat_event_is_heartbeat(&evt) {
        SseFrameSignal::Heartbeat
    } else if raw_openai_chat_event_is_first_response(&evt) {
        SseFrameSignal::FirstResponse
    } else {
        SseFrameSignal::None
    }
}

fn raw_openai_chat_event_is_heartbeat(event: &Value) -> bool {
    event
        .get("choices")
        .and_then(Value::as_array)
        .is_some_and(|choices| choices.is_empty())
        && event.get("error").is_none()
}

fn raw_openai_chat_event_is_first_response(event: &Value) -> bool {
    let Some(choice) = event
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
    else {
        return false;
    };
    if choice
        .get("finish_reason")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
    {
        return true;
    }
    let Some(delta) = choice.get("delta") else {
        return false;
    };
    delta
        .get("content")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
        || delta
            .get("reasoning_content")
            .or_else(|| delta.get("reasoning"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
        || delta
            .get("tool_calls")
            .and_then(Value::as_array)
            .is_some_and(|tc| !tc.is_empty())
}
