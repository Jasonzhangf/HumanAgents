use crate::table_rows::ordered;
use ha_types::{ModelEvent, ModelRequest, ProviderProtocol};
use reqwest::Client;
use serde_json::Value;
use std::time::{Duration, Instant};

const OPENAI_CHAT_HTTP_RETRY: &[(fn(u16) -> bool, bool)] =
    &[(|code| code == 429 || code >= 500, true), (|_| true, false)];

const OPENAI_CHAT_HTTP_ERROR_TEXT: &[(fn(&str) -> bool, fn(u16, &str) -> String)] = &[
    (
        |text| text.is_empty(),
        |code, _| format!("OpenAI Chat HTTP {code}"),
    ),
    (|_| true, |_, text| text.to_owned()),
];

fn openai_chat_http_error_message(
    rules: &[(fn(&str) -> bool, fn(u16, &str) -> String)],
    code: u16,
    text: &str,
) -> String {
    let rule = ordered(rules, |r| (r.0)(text)).expect("OpenAI Chat error text table is total");
    (rule.1)(code, text)
}

/// Independent OpenAI Chat Completions API (`/v1/chat/completions`) codec.
pub(crate) async fn openai_chat_codec_op(
    client: &Client,
    req: &ModelRequest,
    first_response: crate::first_response_timeout_op::FirstResponseSignal,
    mut on_event: impl FnMut(ModelEvent),
) {
    let encoded = match crate::wasm_chips::wire_encode::encode_wire_request_wasm(req, None, None) {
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
    let body_bytes = encoded.body.get().as_bytes().to_vec();
    let header_timeout = Duration::from_millis(req.endpoint.timeout_ms.unwrap_or(120_000));
    let mut builder = client.post(&url);
    for (hk, hv) in &encoded.headers {
        builder = builder.header(hk, hv);
    }
    if !req.stream {
        builder = builder.timeout(header_timeout);
    }

    let resp = match tokio::time::timeout(header_timeout, builder.body(body_bytes).send()).await {
        Ok(Ok(r)) => r,
        Ok(Err(err)) => {
            let (code, retryable) =
                crate::fsm::classify_http_send_error(err.is_builder(), err.is_timeout());
            on_event(ModelEvent::Error {
                code: code.into(),
                message: err.to_string(),
                retryable,
            });
            return;
        }
        Err(_) => {
            on_event(ModelEvent::Error {
                code: "provider.header_timeout".into(),
                message: format!(
                    "OpenAI Chat HTTP header timeout after {}ms before response started",
                    header_timeout.as_millis()
                ),
                retryable: true,
            });
            return;
        }
    };

    let status = resp.status();
    if !status.is_success() {
        let code = status.as_u16();
        let text = resp.text().await.unwrap_or_default();
        on_event(ModelEvent::Error {
            code: format!("provider.{code}"),
            message: openai_chat_http_error_message(OPENAI_CHAT_HTTP_ERROR_TEXT, code, &text),
            retryable: ordered(OPENAI_CHAT_HTTP_RETRY, |r| (r.0)(code))
                .expect("OpenAI Chat HTTP retry policy is total")
                .1,
        });
        return;
    }

    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    if !content_type.contains("text/event-stream") {
        let result = match resp.json::<Value>().await {
            Ok(data) => crate::wasm_chips::sse_decode::decode_json_response_via_wasm(
                ProviderProtocol::OpenAiChat,
                &req.endpoint.model,
                &data,
                &wire_to_internal,
            ),
            Err(e) => Err(crate::wasm_chips::sse_decode::invalid(e.to_string())),
        };
        match result {
            Ok(events) => events.into_iter().for_each(on_event),
            Err(err) => crate::emit_error(err, on_event),
        }
        return;
    }

    let started = Instant::now();
    let mut lines: Vec<String> = Vec::new();
    let mut emitted_first_token = false;
    let result = crate::read_sse(
        resp,
        req,
        &first_response,
        |raw| {
            let mut out = Vec::new();
            if let Ok(evt) = serde_json::from_str::<Value>(raw) {
                if raw_openai_chat_event_is_heartbeat(&evt) {
                    first_response.heartbeat();
                } else if raw_openai_chat_event_is_first_response(&evt) {
                    first_response.notify();
                    if !emitted_first_token {
                        emitted_first_token = true;
                        out.push(ModelEvent::FirstToken);
                    }
                }
            }
            lines.push(raw.to_string());
            Ok(out)
        },
        &mut on_event,
    )
    .await
    .and_then(|_| {
        let dur = started.elapsed().as_millis() as u64;
        let decoded = crate::wasm_chips::sse_decode::decode_sse_batch_wasm(
            ProviderProtocol::OpenAiChat,
            &req.endpoint.model,
            &lines,
            &wire_to_internal,
            dur,
            Some(dur),
        )?;
        Ok(crate::wasm_chips::sse_decode::decoded_to_model_events(
            decoded,
        ))
    });
    match result {
        Ok(events) => events.into_iter().for_each(&mut on_event),
        Err(err) => crate::emit_error(err, on_event),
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
