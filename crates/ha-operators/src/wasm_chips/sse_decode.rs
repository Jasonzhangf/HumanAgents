//! Typed HumanAgent zero-copy bridge over native `inference-sse-decode-chip@0.3.0`.

use super::native_sse_decode::{self, RawDecodedStepOutput};
use super::runtime::{map_error_code, ChipWireProtocol, SealedChipHost};
use crate::retry_op::RetryError;
use ha_types::{ModelEvent, ModelUsage, ProviderProtocol, ToolCall};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::Value;
use std::collections::BTreeMap;

pub const SSE_DECODE_CHIP_ID: &str = "inference-sse-decode-chip";
pub const SSE_DECODE_CHIP_VERSION: &str = "0.3.0";

pub static SSE_DECODE_CHIP_HOST: SealedChipHost =
    SealedChipHost::new(SSE_DECODE_CHIP_ID, SSE_DECODE_CHIP_VERSION);

pub type DecodeProtocol = ChipWireProtocol;

fn default_true() -> bool {
    true
}
fn default_chars_per_token_x10() -> u32 {
    35
}
fn default_min_stream_ms() -> u64 {
    250
}
fn default_sse_tail_window() -> usize {
    3
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecodeErrorMode {
    #[default]
    Structured,
    RefuseCode,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct SseDecodePolicyTable {
    pub protocol: DecodeProtocol,
    #[serde(default)]
    pub transient_error_kinds: Vec<String>,
    #[serde(default = "default_true")]
    pub allow_double_underscore_tool_fallback: bool,
    #[serde(default = "default_chars_per_token_x10")]
    pub chars_per_token_est_x10: u32,
    #[serde(default = "default_min_stream_ms")]
    pub min_stream_ms_for_tps: u64,
    #[serde(default = "default_sse_tail_window")]
    pub sse_tail_window: usize,
    #[serde(default)]
    pub unknown_error_retryable: bool,
    #[serde(default)]
    pub error_mode: DecodeErrorMode,
    #[serde(default)]
    pub preserve_chunk_boundaries: bool,
}

/// Borrowed serialization view retained for compatibility with external callers.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct SseDecodeRequestRef<'a, J: Serialize + ?Sized = RawValue> {
    pub model: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sse_data_lines: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub json_response: Option<&'a J>,
    pub wire_to_internal_tools: &'a BTreeMap<String, String>,
    pub duration_ms: u64,
    pub first_token_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preserve_chunk_boundaries: Option<bool>,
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
    #[serde(default)]
    pub text_chunks: Vec<String>,
    #[serde(default)]
    pub reasoning_chunks: Vec<String>,
    pub tool_calls: Vec<DecodedToolCall>,
    #[serde(default)]
    pub usage: Option<DecodedUsage>,
    pub timing: DecodedTiming,
}

impl From<RawDecodedStepOutput> for DecodedStepOutput {
    fn from(raw: RawDecodedStepOutput) -> Self {
        Self {
            text: raw.text,
            reasoning: raw.reasoning,
            text_chunks: raw.text_chunks.unwrap_or_default(),
            reasoning_chunks: raw.reasoning_chunks.unwrap_or_default(),
            tool_calls: raw.tool_calls,
            usage: raw.usage,
            timing: raw.timing,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecodedErrorDetail {
    pub error_code: String,
    pub retryable: bool,
    pub message: String,
    #[serde(default)]
    pub sse_tail: Vec<String>,
    #[serde(default)]
    pub upstream_kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DecodeOutcome {
    Ok(DecodedStepOutput),
    Error(DecodedErrorDetail),
}

fn to_decode_protocol(proto: ProviderProtocol) -> DecodeProtocol {
    proto.into()
}

const TRANSIENT_ERROR_KINDS: &[&str] = &[
    "overloaded_error",
    "rate_limit_error",
    "api_error",
    "server_error",
    "timeout",
    "unavailable",
];

fn ha_sse_decode_policy(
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
        sse_tail_window: 32,
        unknown_error_retryable: false,
        error_mode: DecodeErrorMode::Structured,
        preserve_chunk_boundaries: true,
    }
}

pub fn invalid(message: impl Into<String>) -> RetryError {
    RetryError {
        code: "provider.parse".to_string(),
        message: message.into(),
        retryable: false,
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
                .is_none_or(|expected| expected == base_retryable)
    })
    .expect("SSE_ERROR_CLASSIFICATION_TABLE has zero rule conflicts")
    .expect("SSE_ERROR_CLASSIFICATION_TABLE covers every SseErrorKindBucket");
    (row.wire_code, row.retryable)
}

fn map_decode_result(
    res: Result<Result<RawDecodedStepOutput, DecodedErrorDetail>, i64>,
) -> Result<DecodedStepOutput, RetryError> {
    match res {
        Err(code) => Err(invalid(map_error_code(code).to_string())),
        Ok(Ok(raw)) => Ok(raw.into()),
        Ok(Err(detail)) => {
            let mut formatted = detail.message.clone();
            if !detail.sse_tail.is_empty() {
                formatted.push_str(&format!(" [sse_tail: {}]", detail.sse_tail.join(" | ")));
            }
            if detail.error_code == "provider.error" {
                let (wire_code, retryable) = classify_sse_error_envelope(
                    detail.upstream_kind.as_deref(),
                    None,
                    &detail.message,
                    detail.retryable,
                );
                Err(provider_error(wire_code, formatted, retryable))
            } else {
                Err(RetryError {
                    code: detail.error_code,
                    message: formatted,
                    retryable: detail.retryable,
                })
            }
        }
    }
}

/// Decodes a complete SSE frame batch directly in native Rust with zero JSON round-trip.
pub fn decode_sse_batch_wasm(
    protocol: ProviderProtocol,
    model: &str,
    sse_data_lines: &[String],
    wire_to_internal_tools: &BTreeMap<String, String>,
    duration_ms: u64,
    first_token_ms: Option<u64>,
) -> Result<DecodedStepOutput, RetryError> {
    let model_ref = if model.trim().is_empty() {
        "unknown"
    } else {
        model
    };
    let policy = ha_sse_decode_policy(protocol, true);
    map_decode_result(native_sse_decode::decode_sse_lines_native(
        &policy,
        model_ref,
        sse_data_lines,
        wire_to_internal_tools,
        duration_ms,
        first_token_ms,
    ))
}

pub fn decoded_to_model_events(mut out: DecodedStepOutput) -> Vec<ModelEvent> {
    let mut events = Vec::new();
    let reasoning_chunks = std::mem::take(&mut out.reasoning_chunks);
    if !reasoning_chunks.is_empty() {
        for delta in reasoning_chunks {
            if !delta.is_empty() {
                events.push(ModelEvent::ReasoningDelta { delta });
            }
        }
    } else if !out.reasoning.is_empty() {
        events.push(ModelEvent::ReasoningDelta {
            delta: std::mem::take(&mut out.reasoning),
        });
    }

    let text_chunks = std::mem::take(&mut out.text_chunks);
    if !text_chunks.is_empty() {
        for delta in text_chunks {
            if !delta.is_empty() {
                events.push(ModelEvent::TextDelta { delta });
            }
        }
    } else if !out.text.is_empty() {
        events.push(ModelEvent::TextDelta {
            delta: out.text.clone(),
        });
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
        finish_reason: None,
    });
    events
}

/// Decodes a raw non-streaming JSON body (`&RawValue`) directly in native Rust.
pub fn decode_raw_json_response_via_wasm(
    protocol: ProviderProtocol,
    model: &str,
    raw_json: &RawValue,
    wire_to_internal_tools: &BTreeMap<String, String>,
) -> Result<Vec<ModelEvent>, RetryError> {
    let model_ref = if model.trim().is_empty() {
        "unknown"
    } else {
        model
    };
    let value: Value =
        serde_json::from_str(raw_json.get()).map_err(|e| invalid(e.to_string()))?;
    let policy = ha_sse_decode_policy(protocol, true);
    let decoded = map_decode_result(native_sse_decode::decode_json_value_native(
        &policy,
        model_ref,
        &value,
        wire_to_internal_tools,
        1,
        Some(1),
    ))?;
    Ok(decoded_to_model_events(decoded))
}

/// Computes normalized throughput & cache hit timing directly in native Rust.
pub(crate) fn compute_model_timing_wasm(
    model: &str,
    text: &str,
    tool_calls: &[ToolCall],
    usage: Option<&ModelUsage>,
    duration_ms: u64,
    first_token_ms: Option<u64>,
) -> Result<DecodedTiming, RetryError> {
    let model_ref = if model.trim().is_empty() {
        "unknown"
    } else {
        model
    };
    let policy = ha_sse_decode_policy(ProviderProtocol::Responses, true);
    Ok(native_sse_decode::compute_model_timing_from_model_calls(
        &policy,
        model_ref,
        text,
        tool_calls,
        usage,
        duration_ms,
        first_token_ms,
    ))
}
