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

pub(crate) fn classify_json_sse_frame<FH, FF>(
    raw: &str,
    is_heartbeat: FH,
    is_first_response: FF,
) -> SseFrameSignal
where
    FH: FnOnce(&serde_json::Value) -> bool,
    FF: FnOnce(&serde_json::Value) -> bool,
{
    let Ok(event) = serde_json::from_str::<serde_json::Value>(raw) else {
        return SseFrameSignal::None;
    };
    if is_heartbeat(&event) {
        SseFrameSignal::Heartbeat
    } else if is_first_response(&event) {
        SseFrameSignal::FirstResponse
    } else {
        SseFrameSignal::None
    }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SseReadTerminationAction {
    DecodeSse,
    AcceptRecoveredSse,
    DecodeRawJson,
    FailUpstreamPoolClosedEmpty,
    FailStreamReadError,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SseReadTerminationPolicyRow {
    pub has_read_error: Option<bool>,
    pub has_frames: Option<bool>,
    pub sse_decode_ok: Option<bool>,
    pub has_raw_json_body: Option<bool>,
    pub is_zero_byte_abort: Option<bool>,
    pub action: SseReadTerminationAction,
}

// @table:decisions object=SseReadTerminationPolicy module=codec_transport
pub const SSE_READ_TERMINATION_POLICY_TABLE: &[SseReadTerminationPolicyRow] = &[
    SseReadTerminationPolicyRow {
        has_read_error: Some(false),
        has_frames: Some(true),
        sse_decode_ok: None,
        has_raw_json_body: None,
        is_zero_byte_abort: None,
        action: SseReadTerminationAction::DecodeSse,
    },
    SseReadTerminationPolicyRow {
        has_read_error: Some(false),
        has_frames: Some(false),
        sse_decode_ok: None,
        has_raw_json_body: Some(true),
        is_zero_byte_abort: None,
        action: SseReadTerminationAction::DecodeRawJson,
    },
    SseReadTerminationPolicyRow {
        has_read_error: Some(false),
        has_frames: Some(false),
        sse_decode_ok: None,
        has_raw_json_body: Some(false),
        is_zero_byte_abort: None,
        action: SseReadTerminationAction::DecodeSse,
    },
    SseReadTerminationPolicyRow {
        has_read_error: Some(true),
        has_frames: Some(true),
        sse_decode_ok: Some(true),
        has_raw_json_body: None,
        is_zero_byte_abort: None,
        action: SseReadTerminationAction::AcceptRecoveredSse,
    },
    SseReadTerminationPolicyRow {
        has_read_error: Some(true),
        has_frames: Some(true),
        sse_decode_ok: Some(false),
        has_raw_json_body: None,
        is_zero_byte_abort: None,
        action: SseReadTerminationAction::FailStreamReadError,
    },
    SseReadTerminationPolicyRow {
        has_read_error: Some(true),
        has_frames: Some(false),
        sse_decode_ok: None,
        has_raw_json_body: Some(true),
        is_zero_byte_abort: None,
        action: SseReadTerminationAction::DecodeRawJson,
    },
    SseReadTerminationPolicyRow {
        has_read_error: Some(true),
        has_frames: Some(false),
        sse_decode_ok: None,
        has_raw_json_body: Some(false),
        is_zero_byte_abort: Some(true),
        action: SseReadTerminationAction::FailUpstreamPoolClosedEmpty,
    },
    SseReadTerminationPolicyRow {
        has_read_error: Some(true),
        has_frames: Some(false),
        sse_decode_ok: None,
        has_raw_json_body: Some(false),
        is_zero_byte_abort: Some(false),
        action: SseReadTerminationAction::FailStreamReadError,
    },
];

pub(crate) async fn send_http_request(
    client: &Client,
    req: &ModelRequest,
    url: &str,
    headers: &[(String, String)],
    body_bytes: Vec<u8>,
    protocol_label: &str,
) -> Result<reqwest::Response, RetryError> {
    let header_timeout = Duration::from_millis(req.endpoint.timeout_ms.unwrap_or(150_000));
    let mut builder = client.post(url);
    for (hk, hv) in headers {
        builder = builder.header(hk, hv);
    }
    if req.stream {
        let has_header = |target: &str| {
            headers
                .iter()
                .any(|(hk, _)| hk.eq_ignore_ascii_case(target))
        };
        if !has_header("accept-encoding") {
            builder = builder.header("Accept-Encoding", "identity");
        }
        if !has_header("cache-control") {
            builder = builder.header("Cache-Control", "no-cache");
        }
        if !has_header("accept") {
            builder = builder.header("Accept", "text/event-stream");
        }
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

/// Extracts a normalized terminal finish/stop reason from raw SSE frames or JSON body across
/// OpenAI Responses, OpenAI Chat, and Anthropic protocols.
pub fn extract_finish_reason_from_frames(
    protocol: ProviderProtocol,
    sse_lines: Option<&[String]>,
    raw_json: Option<&str>,
) -> Option<String> {
    let parse_one = |val: &serde_json::Value| -> Option<String> {
        match protocol {
            ProviderProtocol::Responses | ProviderProtocol::CodexResponses => val
                .get("response")
                .and_then(|r| {
                    r.get("incomplete_details")
                        .and_then(|d| d.get("reason"))
                        .and_then(|s| s.as_str())
                })
                .or_else(|| {
                    val.get("incomplete_details")
                        .and_then(|d| d.get("reason"))
                        .and_then(|s| s.as_str())
                })
                .map(ToString::to_string),
            ProviderProtocol::OpenAiChat => val
                .get("choices")
                .and_then(|c| c.as_array())
                .and_then(|arr| arr.first())
                .and_then(|first| first.get("finish_reason"))
                .and_then(|s| s.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(ToString::to_string),
            ProviderProtocol::Anthropic => val
                .get("delta")
                .and_then(|d| d.get("stop_reason"))
                .and_then(|s| s.as_str())
                .or_else(|| val.get("stop_reason").and_then(|s| s.as_str()))
                .filter(|s| !s.trim().is_empty())
                .map(ToString::to_string),
        }
    };

    if let Some(lines) = sse_lines {
        for raw in lines.iter().rev() {
            let trimmed = raw.trim();
            let trimmed = trimmed.strip_prefix("data:").map(str::trim).unwrap_or(trimmed);
            if trimmed.is_empty() || trimmed == "[DONE]" {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
                if let Some(reason) = parse_one(&val) {
                    return Some(reason);
                }
            }
        }
    }
    if let Some(body) = raw_json {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(body.trim()) {
            return parse_one(&val);
        }
    }
    None
}

fn attach_finish_reason(
    result: Result<Vec<ModelEvent>, RetryError>,
    reason: Option<String>,
) -> Result<Vec<ModelEvent>, RetryError> {
    match result {
        Ok(mut events) => {
            if let Some(r) = reason {
                if let Some(ModelEvent::Completed { finish_reason, .. }) = events.last_mut() {
                    if finish_reason.is_none() {
                        *finish_reason = Some(r);
                    }
                }
            }
            Ok(events)
        }
        Err(err) => {
            // Preserve strict wire_protocol atomic error contract; append extracted truncation
            // reason detail only when missing so upper-layer truncation recovery can identify it.
            if err.code == "provider.incomplete"
                && crate::fsm::is_max_tokens_finish_reason(reason.as_deref())
                && reason
                    .as_deref()
                    .is_some_and(|r| !err.message.contains(r))
            {
                let r = reason.unwrap();
                Err(RetryError {
                    code: err.code,
                    message: format!("{} (reason={r})", err.message),
                    retryable: err.retryable,
                })
            } else {
                Err(err)
            }
        }
    }
}

pub(crate) async fn decode_json_response(
    resp: reqwest::Response,
    protocol: ProviderProtocol,
    model: &str,
    wire_to_internal: &BTreeMap<String, String>,
) -> Result<Vec<ModelEvent>, RetryError> {
    match resp.text().await {
        Ok(raw_body) => {
            let reason = extract_finish_reason_from_frames(protocol, None, Some(&raw_body));
            match serde_json::value::RawValue::from_string(raw_body) {
                Ok(raw_json) => attach_finish_reason(
                    crate::wasm_chips::sse_decode::decode_raw_json_response_via_wasm(
                        protocol,
                        model,
                        &raw_json,
                        wire_to_internal,
                    ),
                    reason,
                ),
                Err(e) => Err(crate::wasm_chips::sse_decode::invalid(e.to_string())),
            }
        }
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
    let outcome = crate::read_sse(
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
    .await?;

    let has_read_error = outcome.stream_read_error.is_some();
    let has_frames = !lines.is_empty();
    let tentative_decode = if has_read_error && has_frames {
        let dur = started.elapsed().as_millis() as u64;
        Some(
            crate::wasm_chips::sse_decode::decode_sse_batch_wasm(
                protocol,
                &req.endpoint.model,
                &lines,
                wire_to_internal,
                dur,
                Some(dur),
            )
            .map(crate::wasm_chips::sse_decode::decoded_to_model_events),
        )
    } else {
        None
    };
    let sse_decode_ok = tentative_decode.as_ref().is_some_and(Result::is_ok);
    let has_raw_json_body = outcome
        .raw_non_sse_body
        .as_deref()
        .is_some_and(|raw| serde_json::from_str::<serde_json::Value>(raw.trim()).is_ok());
    let is_zero_byte_abort =
        outcome.bytes_read == 0 && outcome.frame_count == 0 && outcome.heartbeat_count == 0;

    let row = appsdk_table_engine::find_rule(SSE_READ_TERMINATION_POLICY_TABLE, |r| {
        r.has_read_error.is_none_or(|v| v == has_read_error)
            && r.has_frames.is_none_or(|v| v == has_frames)
            && r.sse_decode_ok.is_none_or(|v| v == sse_decode_ok)
            && r.has_raw_json_body.is_none_or(|v| v == has_raw_json_body)
            && r.is_zero_byte_abort.is_none_or(|v| v == is_zero_byte_abort)
    })
    .map_err(|code| crate::wasm_chips::sse_decode::invalid(code.to_string()))?
    .ok_or_else(|| crate::wasm_chips::sse_decode::invalid("missing SSE read termination rule"))?;

    let raw_reason = extract_finish_reason_from_frames(
        protocol,
        Some(&lines),
        outcome.raw_non_sse_body.as_deref(),
    );
    let mapped = match row.action {
        SseReadTerminationAction::AcceptRecoveredSse => {
            tentative_decode.expect("sse_decode_ok requires tentative_decode")
        }
        SseReadTerminationAction::DecodeRawJson => {
            let raw = outcome
                .raw_non_sse_body
                .expect("has_raw_json_body requires raw_non_sse_body");
            let json_res = match serde_json::value::RawValue::from_string(raw.trim().to_string()) {
                Ok(raw_json) => crate::wasm_chips::sse_decode::decode_raw_json_response_via_wasm(
                    protocol,
                    &req.endpoint.model,
                    &raw_json,
                    wire_to_internal,
                ),
                Err(e) => Err(crate::wasm_chips::sse_decode::invalid(e.to_string())),
            };
            match (json_res, outcome.stream_read_error) {
                (Ok(events), _) => Ok(events),
                (Err(err), None) => Err(err),
                (Err(_), Some(detail)) => Err(RetryError {
                    code: "provider.stream_error".into(),
                    message: format!(
                        "SSE stream read error (frames={}, heartbeats={}, bytes={}): {}",
                        outcome.frame_count, outcome.heartbeat_count, outcome.bytes_read, detail
                    ),
                    retryable: true,
                }),
            }
        }
        SseReadTerminationAction::DecodeSse => {
            let dur = started.elapsed().as_millis() as u64;
            crate::wasm_chips::sse_decode::decode_sse_batch_wasm(
                protocol,
                &req.endpoint.model,
                &lines,
                wire_to_internal,
                dur,
                Some(dur),
            )
            .map(crate::wasm_chips::sse_decode::decoded_to_model_events)
        }
        SseReadTerminationAction::FailUpstreamPoolClosedEmpty => {
            let detail = outcome
                .stream_read_error
                .unwrap_or_else(|| "unknown stream read error".to_string());
            Err(RetryError {
                code: "provider.stream_aborted_empty".into(),
                message: format!(
                    "SSE stream read error: upstream closed empty chunked stream before first byte (frames=0, heartbeats=0, bytes=0; likely gateway pool saturated): {}",
                    detail
                ),
                retryable: true,
            })
        }
        SseReadTerminationAction::FailStreamReadError => {
            let detail = outcome
                .stream_read_error
                .unwrap_or_else(|| "unknown stream read error".to_string());
            Err(RetryError {
                code: "provider.stream_error".into(),
                message: format!(
                    "SSE stream read error (frames={}, heartbeats={}, bytes={}): {}",
                    outcome.frame_count, outcome.heartbeat_count, outcome.bytes_read, detail
                ),
                retryable: true,
            })
        }
    };
    attach_finish_reason(mapped, raw_reason)
}

pub(crate) enum EncodedHttpObservation<'a> {
    TransportError {
        error: &'a RetryError,
    },
    StatusError {
        status: u16,
        response_turn_state: Option<&'a str>,
        error: &'a RetryError,
    },
    Completed {
        status: u16,
        response_turn_state: Option<&'a str>,
        result: &'a Result<Vec<ModelEvent>, RetryError>,
    },
}

pub(crate) async fn execute_encoded_http_sse(
    client: &Client,
    req: &ModelRequest,
    encoded: EncodedWireEnvelope,
    protocol: ProviderProtocol,
    protocol_label: &str,
    first_response: &FirstResponseSignal,
    classify_frame: impl FnMut(&str) -> SseFrameSignal,
    on_event: impl FnMut(ModelEvent),
) {
    execute_encoded_http_sse_observed(
        client,
        req,
        encoded,
        protocol,
        protocol_label,
        first_response,
        classify_frame,
        |_| {},
        on_event,
    )
    .await;
}

pub(crate) async fn execute_encoded_http_sse_observed(
    client: &Client,
    req: &ModelRequest,
    encoded: EncodedWireEnvelope,
    protocol: ProviderProtocol,
    protocol_label: &str,
    first_response: &FirstResponseSignal,
    classify_frame: impl FnMut(&str) -> SseFrameSignal,
    mut observe: impl FnMut(EncodedHttpObservation<'_>),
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
            observe(EncodedHttpObservation::TransportError { error: &err });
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
        let err = read_http_status_error(resp, protocol_label).await;
        observe(EncodedHttpObservation::StatusError {
            status: code,
            response_turn_state: response_turn_state.as_deref(),
            error: &err,
        });
        crate::emit_error(err, on_event);
        return;
    }

    let is_sse = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/event-stream"));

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
    observe(EncodedHttpObservation::Completed {
        status: status.as_u16(),
        response_turn_state: response_turn_state.as_deref(),
        result: &result,
    });
    emit_codec_result(result, on_event);
}
