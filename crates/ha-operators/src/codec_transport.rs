//! Shared protocol-agnostic HTTP/SSE transport primitives for model codecs.
//! Protocol wire encoding, headers, sticky session state, and SSE frame semantics
//! remain strictly owned by each individual codec module.

use crate::first_response_timeout_op::FirstResponseSignal;
use crate::retry_op::RetryError;
use crate::wasm_chips::wire_encode::EncodedWireEnvelope;
use ha_types::{ModelEvent, ModelRequest, ProviderProtocol};
use reqwest::Client;
use std::collections::BTreeMap;
use std::fmt::Display;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SseFrameSignal {
    None,
    Heartbeat,
    FirstResponse,
}

pub(crate) fn emit_encode_error(err: impl Display, mut on_event: impl FnMut(ModelEvent)) {
    on_event(ModelEvent::Error {
        code: "provider.encode".into(),
        message: err.to_string(),
        retryable: false,
    });
}

pub(crate) fn emit_codec_result(
    result: Result<Vec<ModelEvent>, RetryError>,
    on_event: impl FnMut(ModelEvent),
) {
    match result {
        Ok(events) => events.into_iter().for_each(on_event),
        Err(err) => crate::emit_error(err, on_event),
    }
}

pub(crate) async fn send_http_request(
    client: &Client,
    req: &ModelRequest,
    url: &str,
    headers: &[(String, String)],
    body_bytes: Vec<u8>,
    protocol_label: &str,
) -> Result<reqwest::Response, RetryError> {
    let header_timeout = Duration::from_millis(req.endpoint.timeout_ms.unwrap_or(120_000));
    let mut builder = client.post(url);
    for (hk, hv) in headers {
        builder = builder.header(hk, hv);
    }
    // For SSE streaming (`req.stream == true`), NEVER attach reqwest's total-request `.timeout(...)`
    // because reqwest enforces it across the entire response body lifetime and forcibly truncates
    // actively streaming long responses. Headers are guarded by `header_timeout` below and each
    // SSE chunk is guarded separately.
    if !req.stream {
        builder = builder.timeout(header_timeout);
    }

    match tokio::time::timeout(header_timeout, builder.body(body_bytes).send()).await {
        Ok(Ok(resp)) => Ok(resp),
        Ok(Err(err)) => {
            let (code, retryable) =
                crate::fsm::classify_http_send_error(err.is_builder(), err.is_timeout());
            Err(RetryError {
                code: code.into(),
                message: err.to_string(),
                retryable,
            })
        }
        Err(_) => Err(RetryError {
            code: "provider.header_timeout".into(),
            message: format!(
                "{protocol_label} HTTP header timeout after {}ms before response started",
                header_timeout.as_millis()
            ),
            retryable: true,
        }),
    }
}

pub(crate) async fn read_http_status_error(
    resp: reqwest::Response,
    protocol_label: &str,
) -> RetryError {
    let code = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    RetryError {
        code: format!("provider.{code}"),
        message: crate::fsm::error_fsm_op::format_http_status_error(protocol_label, code, &text),
        retryable: crate::fsm::error_fsm_op::classify_http_status_retryable(code),
    }
}

pub(crate) async fn decode_json_response(
    resp: reqwest::Response,
    protocol: ProviderProtocol,
    model: &str,
    wire_to_internal: &BTreeMap<String, String>,
) -> Result<Vec<ModelEvent>, RetryError> {
    match resp.text().await {
        Ok(raw_body) => match serde_json::value::RawValue::from_string(raw_body) {
            Ok(raw_json) => crate::wasm_chips::sse_decode::decode_raw_json_response_via_wasm(
                protocol,
                model,
                &raw_json,
                wire_to_internal,
            ),
            Err(e) => Err(crate::wasm_chips::sse_decode::invalid(e.to_string())),
        },
        Err(e) => Err(crate::wasm_chips::sse_decode::invalid(e.to_string())),
    }
}

pub(crate) async fn decode_sse_response(
    resp: reqwest::Response,
    req: &ModelRequest,
    protocol: ProviderProtocol,
    wire_to_internal: &BTreeMap<String, String>,
    first_response: &FirstResponseSignal,
    mut classify_frame: impl FnMut(&str) -> SseFrameSignal,
    on_event: &mut impl FnMut(ModelEvent),
) -> Result<Vec<ModelEvent>, RetryError> {
    let started = Instant::now();
    let mut lines: Vec<String> = Vec::new();
    let mut emitted_first_token = false;
    crate::read_sse(
        resp,
        req,
        first_response,
        |raw| {
            let mut out = Vec::new();
            match classify_frame(raw) {
                SseFrameSignal::Heartbeat => first_response.heartbeat(),
                SseFrameSignal::FirstResponse => {
                    first_response.notify();
                    if !emitted_first_token {
                        emitted_first_token = true;
                        out.push(ModelEvent::FirstToken);
                    }
                }
                SseFrameSignal::None => {}
            }
            lines.push(raw.to_string());
            Ok(out)
        },
        &mut *on_event,
    )
    .await
    .and_then(|_| {
        let dur = started.elapsed().as_millis() as u64;
        let decoded = crate::wasm_chips::sse_decode::decode_sse_batch_wasm(
            protocol,
            &req.endpoint.model,
            &lines,
            wire_to_internal,
            dur,
            Some(dur),
        )?;
        Ok(crate::wasm_chips::sse_decode::decoded_to_model_events(decoded))
    })
}

pub(crate) async fn execute_encoded_http_sse(
    client: &Client,
    req: &ModelRequest,
    encoded: EncodedWireEnvelope,
    protocol: ProviderProtocol,
    protocol_label: &str,
    first_response: &FirstResponseSignal,
    classify_frame: impl FnMut(&str) -> SseFrameSignal,
    mut on_event: impl FnMut(ModelEvent),
) {
    let wire_to_internal = encoded.wire_to_internal_tools;
    let body_bytes = encoded.body.get().as_bytes().to_vec();
    let resp = match send_http_request(
        client,
        req,
        &encoded.url,
        &encoded.headers,
        body_bytes,
        protocol_label,
    )
    .await
    {
        Ok(r) => r,
        Err(err) => {
            crate::emit_error(err, on_event);
            return;
        }
    };

    if !resp.status().is_success() {
        let err = read_http_status_error(resp, protocol_label).await;
        crate::emit_error(err, on_event);
        return;
    }

    let is_sse = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.contains("text/event-stream"));

    let result = if !is_sse {
        decode_json_response(resp, protocol, &req.endpoint.model, &wire_to_internal).await
    } else {
        decode_sse_response(
            resp,
            req,
            protocol,
            &wire_to_internal,
            first_response,
            classify_frame,
            &mut on_event,
        )
        .await
    };
    emit_codec_result(result, on_event);
}
