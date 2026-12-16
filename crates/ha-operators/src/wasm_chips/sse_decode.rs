//! Typed HumanAgent bridge over `inference-sse-decode-chip@0.1.0` (`appsdk-chip-wasm/v1`).

use super::runtime::{SealedChipHost, WasmChipError};
use crate::retry_op::RetryError;
use ha_types::{ModelEvent, ModelUsage, ProviderProtocol, ToolCall};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::OnceLock;

pub const SSE_DECODE_CHIP_ID: &str = "inference-sse-decode-chip";
pub const SSE_DECODE_CHIP_VERSION: &str = "0.1.0";

pub static SSE_DECODE_CHIP_HOST: SealedChipHost =
    SealedChipHost::new(SSE_DECODE_CHIP_ID, SSE_DECODE_CHIP_VERSION);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DecodeProtocol {
    Anthropic,
    Responses,
    CodexResponses,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct SseDecodePolicyTable {
    pub protocol: DecodeProtocol,
    pub transient_error_kinds: Vec<String>,
    pub allow_double_underscore_tool_fallback: bool,
    pub chars_per_token_est_x10: u32,
    pub min_stream_ms_for_tps: u64,
    pub sse_tail_window: usize,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct SseDecodeRequest {
    pub model: String,
    pub sse_data_lines: Vec<String>,
    pub wire_to_internal_tools: BTreeMap<String, String>,
    pub duration_ms: u64,
    pub first_token_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecodedToolCall {
    pub call_id: String,
    pub name: String,
    #[serde(default)]
    pub arguments: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecodedUsage {
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub output_tokens: Option<u64>,
    #[serde(default)]
    pub cached_input_tokens: Option<u64>,
    #[serde(default)]
    pub total_tokens: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecodedTiming {
    pub model: String,
    pub duration_ms: u64,
    #[serde(default)]
    pub first_token_ms: Option<u64>,
    pub output_tokens: u64,
    pub tokens_per_sec: f64,
    pub estimated: bool,
    #[serde(default)]
    pub cached_input_tokens: Option<u64>,
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub cache_hit_rate: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecodedStepOutput {
    pub text: String,
    pub reasoning: String,
    pub tool_calls: Vec<DecodedToolCall>,
    #[serde(default)]
    pub usage: Option<DecodedUsage>,
    pub timing: DecodedTiming,
}

pub fn to_decode_protocol(proto: ProviderProtocol) -> DecodeProtocol {
    match proto {
        ProviderProtocol::Anthropic => DecodeProtocol::Anthropic,
        ProviderProtocol::Responses => DecodeProtocol::Responses,
        ProviderProtocol::CodexResponses => DecodeProtocol::CodexResponses,
    }
}

const TRANSIENT_ERROR_KINDS: &[&str] = &[
    "overloaded_error",
    "rate_limit_error",
    "api_error",
    "server_error",
    "timeout",
    "unavailable",
];

pub fn ha_sse_decode_policy(
    protocol: ProviderProtocol,
    allow_double_underscore_fallback: bool,
) -> SseDecodePolicyTable {
    SseDecodePolicyTable {
        protocol: to_decode_protocol(protocol),
        transient_error_kinds: TRANSIENT_ERROR_KINDS
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        allow_double_underscore_tool_fallback: allow_double_underscore_fallback,
        chars_per_token_est_x10: 35,
        min_stream_ms_for_tps: 250,
        sse_tail_window: 3,
    }
}

fn cached_policy_bytes(protocol: ProviderProtocol) -> &'static [u8] {
    static ANTHROPIC: OnceLock<Vec<u8>> = OnceLock::new();
    static RESPONSES: OnceLock<Vec<u8>> = OnceLock::new();
    static CODEX: OnceLock<Vec<u8>> = OnceLock::new();
    let cell = match protocol {
        ProviderProtocol::Anthropic => &ANTHROPIC,
        ProviderProtocol::Responses => &RESPONSES,
        ProviderProtocol::CodexResponses => &CODEX,
    };
    cell.get_or_init(|| {
        serde_json::to_vec(&ha_sse_decode_policy(protocol, true))
            .expect("static sse decode policy serializes")
    })
    .as_slice()
}

pub fn invalid(message: impl Into<String>) -> RetryError {
    RetryError {
        code: "provider.parse".to_string(),
        message: message.into(),
        retryable: false,
    }
}

pub fn incomplete(message: impl Into<String>) -> RetryError {
    RetryError {
        code: "provider.incomplete".to_string(),
        message: message.into(),
        retryable: true,
    }
}

fn provider_error(code: &'static str, message: impl Into<String>, retryable: bool) -> RetryError {
    RetryError {
        code: code.to_string(),
        message: message.into(),
        retryable,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SseErrorKindBucket {
    RateLimited,
    Timeout,
    ServerUnavailable,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SseErrorClassificationRule {
    bucket: SseErrorKindBucket,
    base_retryable: Option<bool>,
    wire_code: &'static str,
    retryable: bool,
}

// @table:decisions object=SseErrorClassification module=sse_decode
const SSE_ERROR_CLASSIFICATION_TABLE: &[SseErrorClassificationRule] = &[
    SseErrorClassificationRule {
        bucket: SseErrorKindBucket::RateLimited,
        base_retryable: None,
        wire_code: "provider.429",
        retryable: true,
    },
    SseErrorClassificationRule {
        bucket: SseErrorKindBucket::Timeout,
        base_retryable: None,
        wire_code: "provider.timeout",
        retryable: true,
    },
    SseErrorClassificationRule {
        bucket: SseErrorKindBucket::ServerUnavailable,
        base_retryable: None,
        wire_code: "provider.503",
        retryable: true,
    },
    SseErrorClassificationRule {
        bucket: SseErrorKindBucket::Other,
        base_retryable: Some(true),
        wire_code: "provider.error",
        retryable: true,
    },
    SseErrorClassificationRule {
        bucket: SseErrorKindBucket::Other,
        base_retryable: Some(false),
        wire_code: "provider.error",
        retryable: false,
    },
];

fn classify_sse_error_envelope(
    err_type_or_code: Option<&str>,
    status_code: Option<u64>,
    msg: &str,
    base_retryable: bool,
) -> (&'static str, bool) {
    const TYPE_BUCKET_MAP: &[(&[&str], SseErrorKindBucket)] = &[
        (
            &["rate_limit_error", "overloaded_error", "too_many_requests", "429"],
            SseErrorKindBucket::RateLimited,
        ),
        (
            &["timeout", "request_timeout", "gateway_timeout"],
            SseErrorKindBucket::Timeout,
        ),
        (
            &[
                "server_error",
                "api_error",
                "unavailable",
                "internal_server_error",
                "service_unavailable",
                "500",
                "502",
                "503",
                "504",
            ],
            SseErrorKindBucket::ServerUnavailable,
        ),
    ];
    const MSG_BUCKET_MAP: &[(&[&str], SseErrorKindBucket)] = &[
        (
            &[
                "too many pending requests",
                "too many requests",
                "rate limit",
                "overloaded",
            ],
            SseErrorKindBucket::RateLimited,
        ),
        (
            &[
                "temporarily unavailable",
                "service unavailable",
                "currently unavailable",
            ],
            SseErrorKindBucket::ServerUnavailable,
        ),
    ];

    let trimmed_type = err_type_or_code.map(str::trim).filter(|s| !s.is_empty());
    let bucket = trimmed_type
        .and_then(|raw| {
            TYPE_BUCKET_MAP
                .iter()
                .find(|(keys, _)| keys.iter().any(|k| k.eq_ignore_ascii_case(raw)))
                .map(|&(_, b)| b)
        })
        .or(match status_code {
            Some(429) => Some(SseErrorKindBucket::RateLimited),
            Some(500..=599) => Some(SseErrorKindBucket::ServerUnavailable),
            _ => None,
        })
        .unwrap_or_else(|| {
            let lower = msg.to_ascii_lowercase();
            MSG_BUCKET_MAP
                .iter()
                .find(|(tokens, _)| tokens.iter().any(|t| lower.contains(t)))
                .map_or(SseErrorKindBucket::Other, |&(_, b)| b)
        });

    let row = appsdk_table_engine::find_rule(SSE_ERROR_CLASSIFICATION_TABLE, |r| {
        r.bucket == bucket
            && r.base_retryable
                .map_or(true, |expected| expected == base_retryable)
    })
    .expect("SSE_ERROR_CLASSIFICATION_TABLE has zero rule conflicts")
    .expect("SSE_ERROR_CLASSIFICATION_TABLE covers every SseErrorKindBucket");
    (row.wire_code, row.retryable)
}

/// Fail-Closed diagnostic classifier invoked ONLY AFTER `inference-sse-decode-chip` rejects
/// an SSE batch with `ERR_RULE_REFUSED` (`-5`) or `ERR_INVALID_INPUT` (`-3`).
/// Inspects strictly frame type / error / status metadata (never buffers text/tool payloads).
fn classify_rejected_sse_stream(
    protocol: ProviderProtocol,
    sse_data_lines: &[String],
    err: WasmChipError,
) -> RetryError {
    match err {
        WasmChipError::InvalidInput => return invalid("invalid model SSE frame"),
        WasmChipError::RuleRefused => {}
        other => return invalid(other.to_string()),
    }

    let is_anthropic = protocol == ProviderProtocol::Anthropic;
    let mut sse_tail: Vec<String> = Vec::new();
    let mut saw_terminal = false;
    let mut saw_incomplete = false;
    let mut explicit_error: Option<(String, &'static str, bool)> = None;

    for raw in sse_data_lines {
        let Ok(evt) = serde_json::from_str::<Value>(raw) else {
            return invalid("invalid JSON in model SSE stream");
        };
        let Some(obj) = evt.as_object() else {
            return invalid("model SSE frame is not a JSON object");
        };
        let event_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
        if !event_type.is_empty() {
            sse_tail.push(event_type.to_string());
            if sse_tail.len() > 3 {
                sse_tail.remove(0);
            }
        }

        // Check error envelope (`error` event type or `response.error` / `error` object)
        let err_obj = obj
            .get("error")
            .filter(|v| !v.is_null())
            .or_else(|| {
                obj.get("response")
                    .and_then(|r| r.get("error"))
                    .filter(|v| !v.is_null())
            });
        if matches!(
            event_type,
            "error" | "response.failed" | "response.cancelled"
        ) || err_obj.is_some()
        {
            let msg = err_obj
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(if event_type.is_empty() {
                    "provider error"
                } else {
                    event_type
                });
            let err_type_or_code = err_obj
                .and_then(|e| e.get("type").or_else(|| e.get("code")))
                .and_then(Value::as_str);
            let status_code = err_obj
                .and_then(|e| e.get("status").or_else(|| e.get("status_code")))
                .and_then(Value::as_u64);
            let base_retryable = err_type_or_code.is_some_and(|t| {
                TRANSIENT_ERROR_KINDS
                    .iter()
                    .any(|k| k.eq_ignore_ascii_case(t))
            });
            let (err_code, retryable) = classify_sse_error_envelope(
                err_type_or_code,
                status_code,
                msg,
                base_retryable,
            );
            explicit_error = Some((msg.to_string(), err_code, retryable));
            break;
        }

        if is_anthropic {
            if event_type == "message_delta" {
                if let Some(stop_reason) = obj
                    .get("delta")
                    .and_then(|d| d.get("stop_reason"))
                    .and_then(Value::as_str)
                {
                    if matches!(
                        stop_reason,
                        "max_tokens" | "model_context_window_exceeded" | "pause_turn"
                    ) {
                        saw_incomplete = true;
                    }
                }
            } else if event_type == "message_stop" {
                saw_terminal = true;
                if let Some(stop_reason) = obj.get("stop_reason").and_then(Value::as_str) {
                    if matches!(
                        stop_reason,
                        "max_tokens" | "model_context_window_exceeded" | "pause_turn"
                    ) {
                        saw_incomplete = true;
                    }
                }
            }
        } else {
            if event_type == "response.incomplete" {
                saw_incomplete = true;
            }
            if matches!(event_type, "response.completed" | "response.done") {
                saw_terminal = true;
                let resp = obj.get("response").unwrap_or(&Value::Null);
                let status = resp
                    .get("status")
                    .or_else(|| obj.get("status"))
                    .and_then(Value::as_str);
                if matches!(status, Some("incomplete" | "in_progress" | "queued"))
                    || !resp["incomplete_details"].is_null()
                {
                    saw_incomplete = true;
                }
            }
        }
    }

    if let Some((msg, err_code, retryable)) = explicit_error {
        let mut formatted = msg;
        if !sse_tail.is_empty() {
            formatted.push_str(&format!(" [sse_tail: {}]", sse_tail.join(" | ")));
        }
        return provider_error(err_code, formatted, retryable);
    }
    if saw_incomplete || !saw_terminal {
        return incomplete("model stream ended before valid completion terminal");
    }
    invalid("model stream failed structural validation")
}

pub fn decode_sse_batch_with_policy_wasm(
    policy: &SseDecodePolicyTable,
    protocol_for_diag: ProviderProtocol,
    req: &SseDecodeRequest,
) -> Result<DecodedStepOutput, RetryError> {
    match SSE_DECODE_CHIP_HOST.eval_json(policy, req) {
        Ok(out) => Ok(out),
        Err(err) => Err(classify_rejected_sse_stream(
            protocol_for_diag,
            &req.sse_data_lines,
            err,
        )),
    }
}

/// Decodes a complete SSE frame batch strictly inside `inference-sse-decode-chip@0.1.0`.
/// Fail-Closed: never falls back to a local decoder on rejection.
pub fn decode_sse_batch_wasm(
    protocol: ProviderProtocol,
    model: &str,
    sse_data_lines: &[String],
    wire_to_internal_tools: &BTreeMap<String, String>,
    duration_ms: u64,
    first_token_ms: Option<u64>,
) -> Result<DecodedStepOutput, RetryError> {
    let req = SseDecodeRequest {
        model: if model.trim().is_empty() {
            "unknown".to_string()
        } else {
            model.to_string()
        },
        sse_data_lines: sse_data_lines.to_vec(),
        wire_to_internal_tools: wire_to_internal_tools.clone(),
        duration_ms,
        first_token_ms,
    };
    let table_bytes = cached_policy_bytes(protocol);
    let input_bytes = serde_json::to_vec(&req).map_err(|e| invalid(e.to_string()))?;
    match SSE_DECODE_CHIP_HOST.eval_bytes(table_bytes, &input_bytes) {
        Ok(out_bytes) => {
            serde_json::from_slice(&out_bytes).map_err(|e| invalid(e.to_string()))
        }
        Err(err) => Err(classify_rejected_sse_stream(protocol, sse_data_lines, err)),
    }
}

pub fn decoded_to_model_events(out: DecodedStepOutput) -> Vec<ModelEvent> {
    decoded_to_model_events_with_chunks(out, &[])
}

pub fn decoded_to_model_events_with_chunks(
    mut out: DecodedStepOutput,
    text_chunks: &[String],
) -> Vec<ModelEvent> {
    let mut events = Vec::new();
    if !out.reasoning.is_empty() {
        events.push(ModelEvent::ReasoningDelta {
            delta: std::mem::take(&mut out.reasoning),
        });
    }
    if !out.text.is_empty() {
        let chunks_match = !text_chunks.is_empty()
            && text_chunks.iter().map(String::len).sum::<usize>() == out.text.len()
            && text_chunks.concat() == out.text;
        if chunks_match {
            for delta in text_chunks {
                if !delta.is_empty() {
                    events.push(ModelEvent::TextDelta {
                        delta: delta.clone(),
                    });
                }
            }
        } else {
            events.push(ModelEvent::TextDelta {
                delta: out.text.clone(),
            });
        }
    }
    let calls: Vec<ToolCall> = out
        .tool_calls
        .into_iter()
        .map(|tc| ToolCall {
            call_id: tc.call_id,
            name: tc.name,
            arguments: tc.arguments,
        })
        .collect();
    for call in &calls {
        events.push(ModelEvent::ToolCall { call: call.clone() });
    }
    let usage = out.usage.map(|u| ModelUsage {
        input_tokens: u.input_tokens,
        output_tokens: u.output_tokens,
        cached_input_tokens: u.cached_input_tokens,
        total_tokens: u.total_tokens,
    });
    events.push(ModelEvent::Completed {
        text: out.text,
        tool_calls: calls,
        usage,
    });
    events
}

fn last_responses_assistant_text(data: &Value) -> Option<String> {
    let output = data.get("output")?.as_array()?;
    let last_msg = output
        .iter()
        .rev()
        .find(|item| item.get("type").and_then(Value::as_str) == Some("message"))?;
    let parts = last_msg.get("content")?.as_array()?;
    let mut buf = String::new();
    for part in parts {
        if part.get("type").and_then(Value::as_str) == Some("output_text") {
            if let Some(t) = part.get("text").and_then(Value::as_str) {
                buf.push_str(t);
            }
        }
    }
    Some(buf)
}

/// Decodes a non-streaming Anthropic or Responses/Codex JSON body through `inference-sse-decode-chip@0.1.0`.
pub fn decode_json_response_via_wasm(
    protocol: ProviderProtocol,
    model: &str,
    data: &Value,
    wire_to_internal_tools: &BTreeMap<String, String>,
) -> Result<Vec<ModelEvent>, RetryError> {
    if !data.is_object() {
        return Err(invalid("model JSON response must be an object"));
    }
    if data["type"] == "error" || !data["error"].is_null() {
        let err_obj = data.get("error").filter(|v| !v.is_null());
        let msg = err_obj
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("provider error");
        let err_type_or_code = err_obj
            .and_then(|e| e.get("type").or_else(|| e.get("code")))
            .and_then(Value::as_str);
        let status_code = err_obj
            .and_then(|e| e.get("status").or_else(|| e.get("status_code")))
            .and_then(Value::as_u64);
        let base_retryable = err_type_or_code.is_some_and(|t| {
            TRANSIENT_ERROR_KINDS
                .iter()
                .any(|k| k.eq_ignore_ascii_case(t))
        });
        let (err_code, retryable) =
            classify_sse_error_envelope(err_type_or_code, status_code, msg, base_retryable);
        return Err(provider_error(err_code, msg, retryable));
    }

    match protocol {
        ProviderProtocol::Responses | ProviderProtocol::CodexResponses => {
            if data.get("status").and_then(Value::as_str).is_none() {
                return Err(incomplete("model Responses JSON missing terminal `status`"));
            }
            let frame = json!({ "type": "response.completed", "response": data }).to_string();
            let mut decoded =
                decode_sse_batch_wasm(protocol, model, &[frame], wire_to_internal_tools, 1, Some(1))?;
            if let Some(declared_raw) = data.get("output_text") {
                let declared = declared_raw
                    .as_str()
                    .ok_or_else(|| invalid("response `output_text` must be a string"))?;
                if declared != decoded.text {
                    let last_msg = last_responses_assistant_text(data);
                    if last_msg.as_deref() == Some(declared) {
                        decoded.text = declared.to_string();
                    } else {
                        return Err(invalid("response `output_text` disagrees with output messages"));
                    }
                }
            }
            Ok(decoded_to_model_events(decoded))
        }
        ProviderProtocol::Anthropic => {
            let content = data
                .get("content")
                .and_then(Value::as_array)
                .ok_or_else(|| invalid("Anthropic JSON response missing `content` array"))?;
            let mut frames = Vec::with_capacity(content.len() * 2 + 3);
            if let Some(usage) = data.get("usage").filter(|u| u.is_object()) {
                frames.push(
                    json!({
                        "type": "message_start",
                        "message": { "usage": usage }
                    })
                    .to_string(),
                );
            }
            for (idx, block) in content.iter().enumerate() {
                frames.push(
                    json!({
                        "type": "content_block_start",
                        "index": idx,
                        "content_block": block
                    })
                    .to_string(),
                );
                frames.push(
                    json!({
                        "type": "content_block_stop",
                        "index": idx
                    })
                    .to_string(),
                );
            }
            let stop_reason = data
                .get("stop_reason")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| invalid("Anthropic JSON response missing `stop_reason`"))?;
            let mut delta_evt = json!({
                "type": "message_delta",
                "delta": { "stop_reason": stop_reason }
            });
            if let Some(out_tok) = data
                .get("usage")
                .and_then(|u| u.get("output_tokens"))
                .and_then(Value::as_u64)
            {
                delta_evt["usage"] = json!({ "output_tokens": out_tok });
            }
            frames.push(delta_evt.to_string());
            frames.push(json!({ "type": "message_stop" }).to_string());

            let decoded =
                decode_sse_batch_wasm(protocol, model, &frames, wire_to_internal_tools, 1, Some(1))?;
            Ok(decoded_to_model_events(decoded))
        }
    }
}

/// Computes normalized throughput & cache hit timing strictly inside `inference-sse-decode-chip@0.1.0`.
pub fn compute_model_timing_wasm(
    model: &str,
    text: &str,
    tool_calls: &[ToolCall],
    usage: Option<&ModelUsage>,
    duration_ms: u64,
    first_token_ms: Option<u64>,
) -> Result<DecodedTiming, RetryError> {
    let mut output_items = Vec::with_capacity(1 + tool_calls.len());
    if !text.is_empty() {
        output_items.push(json!({
            "type": "message",
            "role": "assistant",
            "content": [{ "type": "output_text", "text": text }]
        }));
    }
    for (idx, tc) in tool_calls.iter().enumerate() {
        let args = serde_json::to_string(&tc.arguments).unwrap_or_else(|_| "{}".into());
        let call_id = if tc.call_id.trim().is_empty() {
            format!("call_{idx}")
        } else {
            tc.call_id.clone()
        };
        let name = if tc.name.trim().is_empty() {
            "tool".to_string()
        } else {
            tc.name.clone()
        };
        output_items.push(json!({
            "type": "function_call",
            "call_id": call_id,
            "name": name,
            "arguments": args
        }));
    }
    let mut resp = json!({
        "status": "completed",
        "output": output_items
    });
    if let Some(u) = usage {
        let mut usage_obj = serde_json::Map::new();
        if let Some(v) = u.input_tokens {
            usage_obj.insert("input_tokens".into(), json!(v));
        }
        if let Some(v) = u.output_tokens {
            usage_obj.insert("output_tokens".into(), json!(v));
        }
        if let Some(v) = u.total_tokens {
            usage_obj.insert("total_tokens".into(), json!(v));
        }
        if let Some(v) = u.cached_input_tokens {
            usage_obj.insert(
                "input_tokens_details".into(),
                json!({ "cached_tokens": v }),
            );
        }
        if !usage_obj.is_empty() {
            resp["usage"] = Value::Object(usage_obj);
        }
    }
    let frame = json!({ "type": "response.completed", "response": resp }).to_string();
    let decoded = decode_sse_batch_wasm(
        ProviderProtocol::Responses,
        model,
        &[frame],
        &BTreeMap::new(),
        duration_ms,
        first_token_ms,
    )?;
    Ok(decoded.timing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_rejected_sse_stream_extracts_rate_limit_and_server_error_codes() {
        let pending_lines = vec![serde_json::json!({
            "type": "error",
            "error": { "message": "Too many pending requests, please retry later" }
        })
        .to_string()];
        let err = classify_rejected_sse_stream(
            ProviderProtocol::Responses,
            &pending_lines,
            WasmChipError::RuleRefused,
        );
        assert_eq!(err.code, "provider.429");
        assert!(err.retryable);
        assert!(err.message.contains("[sse_tail: error]"));

        let server_lines = vec![serde_json::json!({
            "type": "error",
            "error": { "type": "server_error", "message": "upstream overloaded" }
        })
        .to_string()];
        let err_srv = classify_rejected_sse_stream(
            ProviderProtocol::Anthropic,
            &server_lines,
            WasmChipError::RuleRefused,
        );
        assert_eq!(err_srv.code, "provider.503");
        assert!(err_srv.retryable);

        // Exhaustive check across SSE_ERROR_CLASSIFICATION_TABLE + JSON error envelope decoding
        for (bucket, expected_code) in [
            (SseErrorKindBucket::RateLimited, "provider.429"),
            (SseErrorKindBucket::Timeout, "provider.timeout"),
            (SseErrorKindBucket::ServerUnavailable, "provider.503"),
        ] {
            for base_retryable in [false, true] {
                let row = appsdk_table_engine::find_rule(SSE_ERROR_CLASSIFICATION_TABLE, |r| {
                    r.bucket == bucket
                        && r.base_retryable
                            .map_or(true, |exp| exp == base_retryable)
                })
                .unwrap()
                .unwrap();
                assert_eq!(row.wire_code, expected_code);
                assert!(row.retryable);
            }
        }
        let non_stream_429 = serde_json::json!({
            "type": "error",
            "error": { "message": "Too many pending requests, please retry later" }
        });
        let non_stream_err = decode_json_response_via_wasm(
            ProviderProtocol::Responses,
            "deepseek-v4.1-flash",
            &non_stream_429,
            &BTreeMap::new(),
        )
        .unwrap_err();
        assert_eq!(non_stream_err.code, "provider.429");
        assert!(non_stream_err.retryable);
    }
}
