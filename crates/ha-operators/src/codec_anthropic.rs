// @chip:circuit-pure
use crate::codec_transport::{emit_encode_error, execute_encoded_http_sse, SseFrameSignal};
use ha_types::{ModelEvent, ModelRequest, ProviderProtocol};
use pipeline_runtime::operators::cmp;
use reqwest::Client;
use serde_json::Value;

/// Independent Anthropic Messages API (`/v1/messages`) codec with ephemeral cache breakpoints,
/// alternating tool_result merging, and base64 vision image support.
pub(crate) async fn anthropic_codec_op(
    client: &Client,
    req: &ModelRequest,
    first_response: crate::first_response_timeout_op::FirstResponseSignal,
    mut on_event: impl FnMut(ModelEvent),
) {
    let Some(encoded) = crate::wasm_chips::wire_encode::encode_wire_request_wasm(req, None, None)
        .map_err(|err| emit_encode_error(err, &mut on_event))
        .ok()
    else {
        return;
    };
    execute_encoded_http_sse(
        client,
        req,
        encoded,
        ProviderProtocol::Anthropic,
        "Anthropic",
        &first_response,
        classify_anthropic_sse_frame,
        on_event,
    )
    .await;
}

fn classify_anthropic_sse_frame(raw: &str) -> SseFrameSignal {
    crate::codec_transport::classify_json_sse_frame(
        raw,
        |evt| evt.get("type").and_then(Value::as_str) == Some("ping"),
        raw_anthropic_event_is_first_response,
    )
}

fn raw_anthropic_event_is_first_response(event: &Value) -> bool {
    let event_type = event.get("type").and_then(Value::as_str);
    let tool_use_start = cmp::eq(event_type, Some("content_block_start"))
        .then(|| {
            event
                .get("content_block")
                .filter(|block| block.get("type").and_then(Value::as_str) == Some("tool_use"))
                .is_some_and(|block| {
                    block
                        .get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| !id.is_empty())
                        && block
                            .get("name")
                            .and_then(Value::as_str)
                            .is_some_and(|name| !name.is_empty())
                })
        })
        .unwrap_or(false);
    let delta_payload = |delta: &Value| {
        let delta_type = delta.get("type").and_then(Value::as_str);
        let payload_key = cmp::eq(delta_type, Some("text_delta"))
            .then_some("text")
            .or_else(|| cmp::eq(delta_type, Some("thinking_delta")).then_some("thinking"))
            .or_else(|| cmp::eq(delta_type, Some("input_json_delta")).then_some("partial_json"));
        payload_key
            .and_then(|key| delta.get(key))
            .and_then(Value::as_str)
            .is_some_and(|text| !text.trim().is_empty())
    };
    let content_delta = cmp::eq(event_type, Some("content_block_delta"))
        .then(|| event.get("delta").is_some_and(delta_payload))
        .unwrap_or(false);
    tool_use_start || content_delta
}

