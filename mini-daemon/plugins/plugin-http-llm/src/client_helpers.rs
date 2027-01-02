//! Provider resolution, RCC lookup, URL normalization, and request/usage helpers
//! extracted from `client.rs`.

use crate::codex_oauth::CODEX_DEFAULT_BASE_URL;
use crate::wire_tools::{classify_llm_role, encode_wire_tool_name, LlmRole};
use plugin_common::{opt_bool, opt_str, RpcServiceError};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

const LOCAL_HOST_NAMES: &[&str] = &["localhost", "127.0.0.1", "::1", "0.0.0.0"];

#[derive(Clone, Copy)]
pub(crate) enum ResponsesOutputItemKind {
    FunctionCall,
    Message,
}

// @table:protocols object=ResponsesOutputItemKind module=plugin_http_llm dir=in
const RESPONSES_OUTPUT_ITEM_TABLE: &[(&str, ResponsesOutputItemKind)] = &[
    ("function_call", ResponsesOutputItemKind::FunctionCall),
    ("message", ResponsesOutputItemKind::Message),
];

pub(crate) fn classify_responses_output_item(itype: &str) -> Option<ResponsesOutputItemKind> {
    plugin_common::find_rule(RESPONSES_OUTPUT_ITEM_TABLE, |(k, _)| *k == itype)
        .ok()
        .flatten()
        .map(|(_, kind)| *kind)
}

pub(crate) fn is_stale_keepalive_error(chain: &str) -> bool {
    let lower = chain.to_ascii_lowercase();
    lower.contains("connection closed before message completed")
        || lower.contains("broken pipe")
        || lower.contains("connection reset")
}

/// Format an error including its full `.source()` chain so transport/TLS/EOF failures
/// expose the underlying root cause rather than bare `error sending request for url`.
pub(crate) fn format_error_chain(err: &dyn std::error::Error) -> String {
    let mut out = err.to_string();
    let mut cur = err.source();
    while let Some(src) = cur {
        let msg = src.to_string();
        if !msg.is_empty() && !out.contains(&msg) {
            out.push_str(": ");
            out.push_str(&msg);
        }
        cur = src.source();
    }
    out
}

/// Shared pooled streaming HTTP client with connect timeout only (no total-request timeout,
/// so active multi-minute SSE streams are never killed mid-flight).
pub(crate) fn shared_stream_client() -> Result<&'static reqwest::Client, RpcServiceError> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    match CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .pool_idle_timeout(Duration::from_secs(20))
            .tcp_keepalive(Duration::from_secs(30))
            .build()
            .map_err(|e| format!("failed to build HTTP stream client: {e}"))
    }) {
        Ok(c) => Ok(c),
        Err(msg) => Err(RpcServiceError::internal(msg.clone())),
    }
}

pub struct ResolvedProvider {
    pub provider: String,
    pub protocol: String,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
}

pub(crate) fn load_rcc_provider(provider_hint: Option<&str>) -> Option<(String, String, String)> {
    let home = std::env::var("HOME").ok()?;
    let rcc_path = std::path::PathBuf::from(home).join(".rcc").join("config.json");
    let raw = std::fs::read_to_string(rcc_path).ok()?;
    let val = serde_json::from_str::<Value>(&raw).ok()?;
    let providers = val.get("providers")?.as_object()?;
    let key = provider_hint
        .and_then(|h| providers.contains_key(h).then_some(h))
        .or_else(|| providers.keys().next().map(String::as_str))?;
    let entry = providers.get(key)?;
    let base = entry.get("baseUrl").or_else(|| entry.get("base_url")).and_then(Value::as_str)?.to_string();
    let api_key = entry.get("apiKey").or_else(|| entry.get("api_key")).and_then(Value::as_str).unwrap_or("").to_string();
    let model = entry.get("model").or_else(|| entry.get("defaultModel")).and_then(Value::as_str).unwrap_or("").to_string();
    Some((base, api_key, model))
}

pub(crate) fn is_local_or_private_url(url: &str) -> bool {
    let stripped = url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url);
    let host_port = stripped.split('/').next().unwrap_or(stripped);
    let host = if let Some(rest) = host_port.strip_prefix('[') {
        rest.split(']').next().unwrap_or(rest)
    } else {
        host_port.split(':').next().unwrap_or(host_port)
    };
    let lower = host.to_ascii_lowercase();
    if plugin_common::find_rule(LOCAL_HOST_NAMES, |h| *h == lower.as_str())
        .ok()
        .flatten()
        .is_some()
    {
        return true;
    }
    if lower.starts_with("10.") || lower.starts_with("192.168.") || lower.starts_with("100.") {
        return true;
    }
    if let Some(rest) = lower.strip_prefix("172.") {
        if let Some(octet) = rest.split('.').next().and_then(|s| s.parse::<u8>().ok()) {
            if (16..=31).contains(&octet) {
                return true;
            }
        }
    }
    false
}

pub(crate) fn join_v1_endpoint(base_url: &str, suffix: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    if trimmed.ends_with("/v1") {
        format!("{trimmed}{suffix}")
    } else {
        format!("{trimmed}/v1{suffix}")
    }
}

pub(crate) fn convert_messages_to_responses_input(messages: &[Value]) -> (Option<String>, Vec<Value>) {
    let mut instructions: Option<String> = None;
    let mut input = Vec::new();
    for msg in messages {
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("user");
        let content = msg.get("content").and_then(Value::as_str).unwrap_or("");
        match classify_llm_role(role) {
            Some(LlmRole::System) => {
                if !content.is_empty() {
                    match &mut instructions {
                        Some(buf) => {
                            buf.push_str("\n\n");
                            buf.push_str(content);
                        }
                        None => instructions = Some(content.to_string()),
                    }
                }
            }
            Some(LlmRole::Tool) => {
                let call_id = msg
                    .get("toolCallId")
                    .or_else(|| msg.get("tool_call_id"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                input.push(json!({
                    "type": "function_call_output",
                    "call_id": call_id,
                    "output": content,
                }));
            }
            Some(LlmRole::Assistant) => {
                if !content.is_empty() {
                    input.push(json!({ "role": "assistant", "content": content }));
                }
                let tcs = msg
                    .get("toolCalls")
                    .or_else(|| msg.get("tool_calls"))
                    .and_then(Value::as_array);
                if let Some(arr) = tcs {
                    for tc in arr {
                        let call_id = tc.get("id").and_then(Value::as_str).unwrap_or("");
                        let name = tc.get("name").and_then(Value::as_str).unwrap_or("");
                        let args_val = tc.get("arguments").cloned().unwrap_or_else(|| json!({}));
                        let args_str = match args_val {
                            Value::String(s) => s,
                            other => other.to_string(),
                        };
                        input.push(json!({
                            "type": "function_call",
                            "call_id": call_id,
                            "name": encode_wire_tool_name(name),
                            "arguments": args_str,
                        }));
                    }
                }
            }
            _ => {
                input.push(json!({ "role": role, "content": content }));
            }
        }
    }
    (instructions, input)
}

pub fn resolve_provider(params: &Value, require_key: bool) -> Result<ResolvedProvider, RpcServiceError> {
    let provider = opt_str(params, "provider").unwrap_or("openai").to_string();
    let protocol = opt_str(params, "protocol")
        .unwrap_or(if provider.eq_ignore_ascii_case("anthropic") {
            "anthropic-messages"
        } else {
            "openai-chat-completions"
        })
        .to_string();

    let rcc = if opt_bool(params, "useRcc").unwrap_or(false) {
        load_rcc_provider(Some(&provider))
    } else {
        None
    };

    let default_base = if protocol == "codex-responses" {
        CODEX_DEFAULT_BASE_URL
    } else if protocol.contains("anthropic") {
        "https://api.anthropic.com"
    } else {
        "https://api.openai.com"
    };
    let base_url = opt_str(params, "baseUrl")
        .map(str::to_string)
        .or_else(|| rcc.as_ref().map(|r| r.0.clone()).filter(|s| !s.is_empty()))
        .or_else(|| std::env::var("HA_LLM_BASE_URL").ok())
        .unwrap_or_else(|| default_base.to_string())
        .trim_end_matches('/')
        .to_string();

    let api_key = opt_str(params, "apiKey")
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| rcc.as_ref().map(|r| r.1.clone()).filter(|s| !s.is_empty()))
        .or_else(|| {
            if protocol == "codex-responses" || is_local_or_private_url(&base_url) {
                None
            } else if protocol.contains("anthropic") {
                std::env::var("ANTHROPIC_API_KEY").ok()
            } else {
                std::env::var("OPENAI_API_KEY").ok()
            }
        })
        .unwrap_or_default();

    if require_key
        && protocol != "codex-responses"
        && api_key.is_empty()
        && !is_local_or_private_url(&base_url)
    {
        return Err(RpcServiceError::invalid_params(format!(
            "missing API key for remote provider `{provider}` (set params.apiKey or use provider=\"echo\")"
        )));
    }

    let default_model = if protocol.contains("anthropic") {
        "claude-sonnet-4-20250514"
    } else {
        "gpt-4o-mini"
    };
    let model = opt_str(params, "model")
        .map(str::to_string)
        .or_else(|| rcc.as_ref().map(|r| r.2.clone()).filter(|s| !s.is_empty()))
        .unwrap_or_else(|| default_model.to_string());

    Ok(ResolvedProvider {
        provider,
        protocol,
        base_url,
        api_key,
        model,
    })
}

pub(crate) fn build_http_client(timeout_ms: u64) -> Result<reqwest::Client, RpcServiceError> {
    reqwest::Client::builder()
        .timeout(Duration::from_millis(timeout_ms.max(500)))
        .build()
        .map_err(|e| RpcServiceError::internal(format!("failed to build HTTP client: {e}")))
}

pub(crate) fn format_tools_for_protocol(tools: Option<&Vec<Value>>, protocol: &str) -> Vec<Value> {
    let Some(arr) = tools else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|t| {
            let name = encode_wire_tool_name(
                t.get("name")
                    .or_else(|| t.get("function").and_then(|f| f.get("name")))
                    .and_then(Value::as_str)?,
            );
            let description = t
                .get("description")
                .or_else(|| t.get("function").and_then(|f| f.get("description")))
                .and_then(Value::as_str)
                .unwrap_or("");
            let schema = t
                .get("inputSchema")
                .or_else(|| t.get("input_schema"))
                .or_else(|| t.get("parameters"))
                .or_else(|| t.get("function").and_then(|f| f.get("parameters")))
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            if protocol.contains("anthropic") {
                Some(json!({ "name": name, "description": description, "input_schema": schema }))
            } else if protocol.contains("responses") {
                Some(json!({ "type": "function", "name": name, "description": description, "parameters": schema }))
            } else {
                Some(json!({ "type": "function", "function": { "name": name, "description": description, "parameters": schema } }))
            }
        })
        .collect()
}

pub(crate) fn extract_non_stream_usage(body: &Value, protocol: &str) -> Value {
    let Some(u) = body.get("usage") else {
        return json!({
            "inputTokens": 0,
            "outputTokens": 0,
            "cacheReadTokens": 0,
            "cacheWriteTokens": 0,
        });
    };
    if protocol.contains("anthropic") {
        json!({
            "inputTokens": u.get("input_tokens").cloned().unwrap_or(json!(0)),
            "outputTokens": u.get("output_tokens").cloned().unwrap_or(json!(0)),
            "cacheReadTokens": u.get("cache_read_input_tokens").cloned().unwrap_or(json!(0)),
            "cacheWriteTokens": u.get("cache_creation_input_tokens").cloned().unwrap_or(json!(0)),
        })
    } else {
        let cached = u
            .get("input_tokens_details")
            .or_else(|| u.get("prompt_tokens_details"))
            .and_then(|d| d.get("cached_tokens"))
            .cloned()
            .unwrap_or(json!(0));
        json!({
            "inputTokens": u.get("input_tokens").or_else(|| u.get("prompt_tokens")).cloned().unwrap_or(json!(0)),
            "outputTokens": u.get("output_tokens").or_else(|| u.get("completion_tokens")).cloned().unwrap_or(json!(0)),
            "cacheReadTokens": cached,
            "cacheWriteTokens": 0,
        })
    }
}

pub(crate) const HEADER_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);
pub(crate) const SSE_CHUNK_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);

