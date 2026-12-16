//! Typed HumanAgent bridge over `inference-sse-decode-chip@0.3.0` (`appsdk-chip-wasm/v1`).

use super::runtime::SealedChipHost;
use crate::retry_op::RetryError;
use ha_types::{ModelEvent, ModelUsage, ProviderProtocol, ToolCall};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;

pub const SSE_DECODE_CHIP_ID: &str = "inference-sse-decode-chip";
pub const SSE_DECODE_CHIP_VERSION: &str = "0.3.0";

pub static SSE_DECODE_CHIP_HOST: SealedChipHost =
    SealedChipHost::new(SSE_DECODE_CHIP_ID, SSE_DECODE_CHIP_VERSION);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DecodeProtocol {
    Anthropic,
    Responses,
    CodexResponses,
    #[serde(rename = "openai-chat")]
    OpenAiChat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecodeErrorMode {
    Structured,
    RefuseCode,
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
    pub unknown_error_retryable: bool,
    pub error_mode: DecodeErrorMode,
    pub preserve_chunk_boundaries: bool,
}

/// Zero-copy borrowed serialization view into `inference-sse-decode-chip`.
/// Eliminates `.to_vec()` / `.clone()` on `sse_data_lines`, `json_response`, and `wire_to_internal_tools`.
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

pub fn to_decode_protocol(proto: ProviderProtocol) -> DecodeProtocol {
    match proto {
        ProviderProtocol::Anthropic => DecodeProtocol::Anthropic,
        ProviderProtocol::Responses => DecodeProtocol::Responses,
        ProviderProtocol::CodexResponses => DecodeProtocol::CodexResponses,
        ProviderProtocol::OpenAiChat => DecodeProtocol::OpenAiChat,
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
        sse_tail_window: 32,
        unknown_error_retryable: false,
        error_mode: DecodeErrorMode::Structured,
        preserve_chunk_boundaries: true,
    }
}

fn cached_policy_bytes(protocol: ProviderProtocol) -> &'static [u8] {
    static ANTHROPIC: OnceLock<Vec<u8>> = OnceLock::new();
    static RESPONSES: OnceLock<Vec<u8>> = OnceLock::new();
    static CODEX: OnceLock<Vec<u8>> = OnceLock::new();
    static OPENAI_CHAT: OnceLock<Vec<u8>> = OnceLock::new();
    let cell = match protocol {
        ProviderProtocol::Anthropic => &ANTHROPIC,
        ProviderProtocol::Responses => &RESPONSES,
        ProviderProtocol::CodexResponses => &CODEX,
        ProviderProtocol::OpenAiChat => &OPENAI_CHAT,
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

fn decode_outcome_to_result(outcome: DecodeOutcome) -> Result<DecodedStepOutput, RetryError> {
    match outcome {
        DecodeOutcome::Ok(out) => Ok(out),
        DecodeOutcome::Error(detail) => {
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

pub fn decode_sse_batch_with_policy_wasm<J: Serialize + ?Sized>(
    policy: &SseDecodePolicyTable,
    _protocol_for_diag: ProviderProtocol,
    req: &SseDecodeRequestRef<'_, J>,
) -> Result<DecodedStepOutput, RetryError> {
    let outcome: DecodeOutcome = SSE_DECODE_CHIP_HOST
        .eval_json(policy, req)
        .map_err(|err| invalid(err.to_string()))?;
    decode_outcome_to_result(outcome)
}

fn eval_decode_request_ref<J: Serialize + ?Sized>(
    protocol: ProviderProtocol,
    req: &SseDecodeRequestRef<'_, J>,
) -> Result<DecodedStepOutput, RetryError> {
    let table_bytes = cached_policy_bytes(protocol);
    let input_bytes = serde_json::to_vec(req).map_err(|e| invalid(e.to_string()))?;
    let out_bytes = SSE_DECODE_CHIP_HOST
        .eval_bytes(table_bytes, &input_bytes)
        .map_err(|err| invalid(err.to_string()))?;
    let outcome: DecodeOutcome =
        serde_json::from_slice(&out_bytes).map_err(|e| invalid(e.to_string()))?;
    decode_outcome_to_result(outcome)
}

/// Decodes a complete SSE frame batch strictly inside `inference-sse-decode-chip@0.3.0`.
/// Fail-Closed: relies directly on structured WASM `DecodeOutcome`, zero host secondary parsing or slice cloning.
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
    let req = SseDecodeRequestRef::<RawValue> {
        model: model_ref,
        sse_data_lines: Some(sse_data_lines),
        json_response: None,
        wire_to_internal_tools,
        duration_ms,
        first_token_ms,
        preserve_chunk_boundaries: None,
    };
    eval_decode_request_ref(protocol, &req)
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
    });
    events
}

/// Decodes a raw non-streaming JSON body (`&RawValue`) directly through `inference-sse-decode-chip`
/// (`json_response` input) with zero intermediate host `serde_json::Value` DOM allocation.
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
    let req = SseDecodeRequestRef {
        model: model_ref,
        sse_data_lines: None,
        json_response: Some(raw_json),
        wire_to_internal_tools,
        duration_ms: 1,
        first_token_ms: Some(1),
        preserve_chunk_boundaries: None,
    };
    let decoded = eval_decode_request_ref(protocol, &req)?;
    Ok(decoded_to_model_events(decoded))
}

/// Decodes a non-streaming Anthropic, Responses/Codex, or OpenAI Chat JSON value directly through
/// `inference-sse-decode-chip` (`json_response` input) via borrowed view (zero `.clone()`).
pub fn decode_json_response_via_wasm(
    protocol: ProviderProtocol,
    model: &str,
    data: &Value,
    wire_to_internal_tools: &BTreeMap<String, String>,
) -> Result<Vec<ModelEvent>, RetryError> {
    let model_ref = if model.trim().is_empty() {
        "unknown"
    } else {
        model
    };
    let req = SseDecodeRequestRef {
        model: model_ref,
        sse_data_lines: None,
        json_response: Some(data),
        wire_to_internal_tools,
        duration_ms: 1,
        first_token_ms: Some(1),
        preserve_chunk_boundaries: None,
    };
    let decoded = eval_decode_request_ref(protocol, &req)?;
    Ok(decoded_to_model_events(decoded))
}

#[derive(Serialize)]
struct TimingTextPartRef<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    text: &'a str,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum TimingOutputItemRef<'a> {
    Message {
        role: &'static str,
        content: [TimingTextPartRef<'a>; 1],
    },
    FunctionCall {
        call_id: &'a str,
        name: &'a str,
        arguments: String,
    },
}

#[derive(Serialize)]
struct TimingCachedDetails {
    cached_tokens: u64,
}

#[derive(Serialize)]
struct TimingUsageRef {
    #[serde(skip_serializing_if = "Option::is_none")]
    input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    total_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    input_tokens_details: Option<TimingCachedDetails>,
}

#[derive(Serialize)]
struct TimingResponseRef<'a> {
    status: &'static str,
    output: Vec<TimingOutputItemRef<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    usage: Option<TimingUsageRef>,
}

/// Computes normalized throughput & cache hit timing strictly inside `inference-sse-decode-chip`
/// via zero-DOM borrowed `json_response` serialization.
pub fn compute_model_timing_wasm(
    model: &str,
    text: &str,
    tool_calls: &[ToolCall],
    usage: Option<&ModelUsage>,
    duration_ms: u64,
    first_token_ms: Option<u64>,
) -> Result<DecodedTiming, RetryError> {
    static EMPTY_TOOLS: OnceLock<BTreeMap<String, String>> = OnceLock::new();
    let empty_tools = EMPTY_TOOLS.get_or_init(BTreeMap::new);

    let mut output = Vec::with_capacity(usize::from(!text.is_empty()) + tool_calls.len());
    if !text.is_empty() {
        output.push(TimingOutputItemRef::Message {
            role: "assistant",
            content: [TimingTextPartRef {
                kind: "output_text",
                text,
            }],
        });
    }
    for tc in tool_calls {
        let arguments = serde_json::to_string(&tc.arguments).unwrap_or_else(|_| "{}".into());
        let call_id = if tc.call_id.trim().is_empty() {
            "call_0"
        } else {
            tc.call_id.as_str()
        };
        let name = if tc.name.trim().is_empty() {
            "tool"
        } else {
            tc.name.as_str()
        };
        output.push(TimingOutputItemRef::FunctionCall {
            call_id,
            name,
            arguments,
        });
    }
    let usage_ref = usage.and_then(|u| {
        if u.input_tokens.is_none()
            && u.output_tokens.is_none()
            && u.total_tokens.is_none()
            && u.cached_input_tokens.is_none()
        {
            None
        } else {
            Some(TimingUsageRef {
                input_tokens: u.input_tokens,
                output_tokens: u.output_tokens,
                total_tokens: u.total_tokens,
                input_tokens_details: u
                    .cached_input_tokens
                    .map(|cached_tokens| TimingCachedDetails { cached_tokens }),
            })
        }
    });
    let resp = TimingResponseRef {
        status: "completed",
        output,
        usage: usage_ref,
    };
    let model_ref = if model.trim().is_empty() {
        "unknown"
    } else {
        model
    };
    let req = SseDecodeRequestRef {
        model: model_ref,
        sse_data_lines: None,
        json_response: Some(&resp),
        wire_to_internal_tools: empty_tools,
        duration_ms,
        first_token_ms,
        preserve_chunk_boundaries: Some(false),
    };
    Ok(eval_decode_request_ref(ProviderProtocol::Responses, &req)?.timing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wasm_structured_errors_classify_rate_limit_server_and_incomplete_with_sse_tail() {
        let pending_lines = vec![serde_json::json!({
            "type": "error",
            "error": { "message": "Too many pending requests, please retry later" }
        })
        .to_string()];
        let err = decode_sse_batch_wasm(
            ProviderProtocol::Responses,
            "gpt-5.4",
            &pending_lines,
            &BTreeMap::new(),
            10,
            Some(5),
        )
        .unwrap_err();
        assert_eq!(err.code, "provider.429");
        assert!(err.retryable);
        assert!(err.message.contains("[sse_tail: error]"));

        let server_lines = vec![serde_json::json!({
            "type": "error",
            "error": { "type": "server_error", "message": "upstream overloaded" }
        })
        .to_string()];
        let err_srv = decode_sse_batch_wasm(
            ProviderProtocol::Anthropic,
            "claude-sonnet-4",
            &server_lines,
            &BTreeMap::new(),
            10,
            Some(5),
        )
        .unwrap_err();
        assert_eq!(err_srv.code, "provider.503");
        assert!(err_srv.retryable);

        let incomplete_lines = vec![serde_json::json!({
            "type": "response.created",
            "response": { "status": "in_progress" }
        })
        .to_string()];
        let err_inc = decode_sse_batch_wasm(
            ProviderProtocol::Responses,
            "gpt-5.4",
            &incomplete_lines,
            &BTreeMap::new(),
            10,
            Some(5),
        )
        .unwrap_err();
        assert_eq!(err_inc.code, "provider.incomplete");
        assert!(err_inc.retryable);
        assert!(err_inc.message.contains("[sse_tail: response.created]"));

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

    #[test]
    fn openai_chat_sse_and_json_decode_preserve_chunks_tools_and_usage() {
        let mut wire_tools = BTreeMap::new();
        wire_tools.insert("shell_exec".to_string(), "shell.exec".to_string());
        let sse = vec![
            json!({
                "choices": [{
                    "delta": { "reasoning_content": "thinking ", "content": "Hello " },
                    "finish_reason": Value::Null
                }]
            })
            .to_string(),
            json!({
                "choices": [{
                    "delta": {
                        "content": "world",
                        "tool_calls": [{
                            "index": 0,
                            "id": "call_chat_1",
                            "function": { "name": "shell_exec", "arguments": "{\"cmd\":" }
                        }]
                    },
                    "finish_reason": Value::Null
                }]
            })
            .to_string(),
            json!({
                "choices": [{
                    "delta": {
                        "tool_calls": [{
                            "index": 0,
                            "function": { "arguments": "\"ls\"}" }
                        }]
                    },
                    "finish_reason": "tool_calls"
                }]
            })
            .to_string(),
            json!({
                "choices": [],
                "usage": {
                    "prompt_tokens": 120,
                    "completion_tokens": 30,
                    "total_tokens": 150,
                    "prompt_tokens_details": { "cached_tokens": 90 }
                }
            })
            .to_string(),
        ];
        let decoded = decode_sse_batch_wasm(
            ProviderProtocol::OpenAiChat,
            "gpt-5.4",
            &sse,
            &wire_tools,
            500,
            Some(50),
        )
        .expect("openai-chat sse decode");
        assert_eq!(decoded.text, "Hello world");
        assert_eq!(decoded.text_chunks, vec!["Hello ", "world"]);
        assert_eq!(decoded.reasoning, "thinking ");
        assert_eq!(decoded.reasoning_chunks, vec!["thinking "]);
        assert_eq!(decoded.tool_calls.len(), 1);
        assert_eq!(decoded.tool_calls[0].name, "shell.exec");
        assert_eq!(decoded.tool_calls[0].arguments["cmd"], "ls");
        assert_eq!(decoded.timing.cached_input_tokens, Some(90));
        assert_eq!(decoded.timing.cache_hit_rate, Some(75.0));

        let events = decoded_to_model_events(decoded);
        let deltas: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                ModelEvent::TextDelta { delta } => Some(delta.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(deltas, vec!["Hello ", "world"]);

        let non_stream_chat = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "Direct reply"
                },
                "finish_reason": "stop"
            }],
            "usage": {
                "prompt_tokens": 40,
                "completion_tokens": 10,
                "total_tokens": 50
            }
        });
        let json_events = decode_json_response_via_wasm(
            ProviderProtocol::OpenAiChat,
            "gpt-5.4",
            &non_stream_chat,
            &wire_tools,
        )
        .expect("openai-chat json decode");
        assert!(matches!(
            json_events.last(),
            Some(ModelEvent::Completed { text, .. }) if text == "Direct reply"
        ));
    }
}
