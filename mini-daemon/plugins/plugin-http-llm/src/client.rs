//! Real HTTP OpenAI (`/v1/chat/completions`, `/v1/responses`) and Anthropic (`/v1/messages`)
//! client with incremental streaming SSE, tool call accumulation, cache hints, token usage,
//! latency metrics (`ttftMs`, `durationMs`), `/models` discovery, and health probing.

use crate::anthropic_cache::{apply_anthropic_bp1_bp4, build_anthropic_system_blocks};
use crate::codex_oauth::{
    codex_responses_endpoint, get_fresh_token, CODEX_DEFAULT_BASE_URL, CODEX_OAUTH_TOKEN_URL,
};
use crate::echo::extract_prompt_text;
use crate::sse_parser::SseStreamState;
use crate::wire_tools::{
    build_wire_tool_name_map, convert_messages_to_anthropic,
    convert_messages_to_chat_completions, decode_tool_calls_in_slice,
    decode_tool_names_in_response, encode_wire_tool_name,
};
use plugin_common::{emit_stream_delta, opt_bool, opt_str, resolve_data_root, RpcServiceError};
use serde_json::{json, Value};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

fn is_stale_keepalive_error(chain: &str) -> bool {
    let lower = chain.to_ascii_lowercase();
    lower.contains("connection closed before message completed")
        || lower.contains("broken pipe")
        || lower.contains("connection reset")
}

/// Format an error including its full `.source()` chain so transport/TLS/EOF failures
/// expose the underlying root cause rather than bare `error sending request for url`.
fn format_error_chain(err: &dyn std::error::Error) -> String {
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
fn shared_stream_client() -> Result<&'static reqwest::Client, RpcServiceError> {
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

fn load_rcc_provider(provider_hint: Option<&str>) -> Option<(String, String, String)> {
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

fn is_local_or_private_url(url: &str) -> bool {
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
    if matches!(lower.as_str(), "localhost" | "127.0.0.1" | "::1" | "0.0.0.0") {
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

fn join_v1_endpoint(base_url: &str, suffix: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    if trimmed.ends_with("/v1") {
        format!("{trimmed}{suffix}")
    } else {
        format!("{trimmed}/v1{suffix}")
    }
}

fn convert_messages_to_responses_input(messages: &[Value]) -> (Option<String>, Vec<Value>) {
    let mut instructions: Option<String> = None;
    let mut input = Vec::new();
    for msg in messages {
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("user");
        let content = msg.get("content").and_then(Value::as_str).unwrap_or("");
        match role {
            "system" => {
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
            "tool" => {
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
            "assistant" => {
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

fn build_http_client(timeout_ms: u64) -> Result<reqwest::Client, RpcServiceError> {
    reqwest::Client::builder()
        .timeout(Duration::from_millis(timeout_ms.max(500)))
        .build()
        .map_err(|e| RpcServiceError::internal(format!("failed to build HTTP client: {e}")))
}

fn format_tools_for_protocol(tools: Option<&Vec<Value>>, protocol: &str) -> Vec<Value> {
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

fn extract_non_stream_usage(body: &Value, protocol: &str) -> Value {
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

const HEADER_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);
const SSE_CHUNK_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);

async fn send_with_heartbeat(
    fut: impl std::future::Future<Output = Result<reqwest::Response, reqwest::Error>>,
    idle_timeout: Duration,
    heartbeat_every: Duration,
    endpoint: &str,
) -> Result<Result<reqwest::Response, reqwest::Error>, RpcServiceError> {
    tokio::pin!(fut);
    let deadline = tokio::time::sleep(idle_timeout);
    tokio::pin!(deadline);
    let mut hb = tokio::time::interval(heartbeat_every.max(Duration::from_millis(10)));
    hb.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // First tick fires immediately; consume it so heartbeats start after one interval.
    hb.tick().await;
    loop {
        tokio::select! {
            res = &mut fut => return Ok(res),
            _ = hb.tick() => {
                emit_stream_delta(json!({ "kind": "heartbeat" }));
            }
            _ = &mut deadline => {
                return Err(RpcServiceError::internal(format!(
                    "HTTP request to {endpoint} timed out waiting for response headers after {}ms",
                    idle_timeout.as_millis()
                )));
            }
        }
    }
}

pub async fn invoke_remote_llm(params: &Value, stream: bool, version: &str) -> Result<Value, RpcServiceError> {
    invoke_remote_llm_inner(
        params,
        stream,
        version,
        HEADER_HEARTBEAT_INTERVAL,
        SSE_CHUNK_HEARTBEAT_INTERVAL,
    )
    .await
}

pub(crate) async fn invoke_remote_llm_inner(
    params: &Value,
    stream: bool,
    version: &str,
    header_heartbeat_every: Duration,
    chunk_heartbeat_every: Duration,
) -> Result<Value, RpcServiceError> {
    let started = Instant::now();
    let resolved = resolve_provider(params, true)?;
    let is_codex = resolved.protocol == "codex-responses";
    let stream = if is_codex { true } else { stream };
    let client = shared_stream_client()?;
    let (auth_bearer, codex_account_id) = if is_codex {
        if !resolved.api_key.is_empty() {
            (
                resolved.api_key.clone(),
                opt_str(params, "accountId").map(str::to_string),
            )
        } else {
            let data_root = resolve_data_root(params);
            let provider_id = opt_str(params, "providerId").unwrap_or(&resolved.provider);
            let token_url = opt_str(params, "tokenUrl").unwrap_or(CODEX_OAUTH_TOKEN_URL);
            let tok = get_fresh_token(client, &data_root, provider_id, token_url, false)
                .await
                .map_err(RpcServiceError::internal)?;
            (
                tok.access_token,
                opt_str(params, "accountId")
                    .map(str::to_string)
                    .or(tok.account_id),
            )
        }
    } else {
        (resolved.api_key.clone(), None)
    };
    let messages = params
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_else(|| vec![json!({ "role": "user", "content": extract_prompt_text(params) })]);
    let raw_tools = params.get("tools").and_then(Value::as_array);
    let wire_to_internal = build_wire_tool_name_map(raw_tools, &messages);
    let tools = format_tools_for_protocol(raw_tools, &resolved.protocol);
    let max_tokens = params.get("maxTokens").and_then(Value::as_u64).unwrap_or(1024);
    let timeout_ms = params.get("timeoutMs").and_then(Value::as_u64).unwrap_or(90_000);
    let idle_timeout = Duration::from_millis(timeout_ms.max(100));
    let cache_key = opt_str(params, "promptCacheKey");

    let (endpoint, body) = if resolved.protocol.contains("anthropic") {
        let ep = join_v1_endpoint(&resolved.base_url, "/messages");
        let (sys_parts, mut non_sys_msgs) = convert_messages_to_anthropic(&messages);
        let mut sys_blocks = build_anthropic_system_blocks(params, &sys_parts);
        let mut wire_tools = tools;
        let _bp_count = apply_anthropic_bp1_bp4(&mut sys_blocks, &mut wire_tools, &mut non_sys_msgs);
        let mut body = json!({
            "model": resolved.model,
            "max_tokens": max_tokens,
            "messages": non_sys_msgs,
            "stream": stream,
        });
        if !sys_blocks.is_empty() {
            body["system"] = json!(sys_blocks);
        }
        if !wire_tools.is_empty() {
            body["tools"] = json!(wire_tools);
        }
        (ep, body)
    } else if is_codex {
        let ep = codex_responses_endpoint(&resolved.base_url);
        let (instructions, input_items) = convert_messages_to_responses_input(&messages);
        let mut body = json!({
            "model": resolved.model,
            "input": input_items,
            "store": false,
            "stream": true,
        });
        if let Some(inst) = instructions {
            body["instructions"] = json!(inst);
        }
        if !tools.is_empty() {
            body["tools"] = json!(tools);
        }
        if let Some(ck) = cache_key {
            body["prompt_cache_key"] = json!(ck);
        }
        (ep, body)
    } else if resolved.protocol.contains("responses") {
        let ep = join_v1_endpoint(&resolved.base_url, "/responses");
        let (instructions, input_items) = convert_messages_to_responses_input(&messages);
        let mut body = json!({
            "model": resolved.model,
            "input": input_items,
            "max_output_tokens": max_tokens,
            "stream": stream,
        });
        if let Some(inst) = instructions {
            body["instructions"] = json!(inst);
        }
        if !tools.is_empty() {
            body["tools"] = json!(tools);
        }
        if let Some(ck) = cache_key {
            body["prompt_cache_key"] = json!(ck);
        }
        (ep, body)
    } else {
        let ep = join_v1_endpoint(&resolved.base_url, "/chat/completions");
        let wire_messages = convert_messages_to_chat_completions(&messages);
        let mut body = json!({
            "model": resolved.model,
            "max_tokens": max_tokens,
            "messages": wire_messages,
            "stream": stream,
        });
        if !tools.is_empty() {
            body["tools"] = json!(tools);
        }
        if let Some(ck) = cache_key {
            body["prompt_cache_key"] = json!(ck);
        }
        (ep, body)
    };

    let build_req = || {
        let mut b = if resolved.protocol.contains("anthropic") {
            client
                .post(&endpoint)
                .header("x-api-key", &auth_bearer)
                .header("anthropic-version", "2023-06-01")
                .json(&body)
        } else {
            let mut req_b = client.post(&endpoint).json(&body);
            if !auth_bearer.is_empty() {
                req_b = req_b.bearer_auth(&auth_bearer);
            }
            if is_codex {
                req_b = req_b
                    .header("OpenAI-Beta", "responses=experimental")
                    .header("originator", "codex_cli_rs");
                if let Some(ref acct) = codex_account_id {
                    if !acct.trim().is_empty() {
                        req_b = req_b.header("chatgpt-account-id", acct.trim());
                    }
                }
            }
            req_b
        };
        if let Some(headers) = params.get("headers").and_then(Value::as_object) {
            for (k, v) in headers {
                if let Some(val) = v.as_str() {
                    b = b.header(k.as_str(), val);
                }
            }
        }
        b
    };

    let mut resp = match send_with_heartbeat(
        build_req().send(),
        idle_timeout,
        header_heartbeat_every,
        &endpoint,
    )
    .await?
    {
        Ok(r) => r,
        Err(e) => {
            let chain = format_error_chain(&e);
            if is_stale_keepalive_error(&chain) {
                send_with_heartbeat(
                    build_req().send(),
                    idle_timeout,
                    header_heartbeat_every,
                    &endpoint,
                )
                .await?
                .map_err(|e2| {
                    RpcServiceError::internal(format!(
                        "HTTP request to {endpoint} failed: {}",
                        format_error_chain(&e2)
                    ))
                })?
            } else {
                return Err(RpcServiceError::internal(format!(
                    "HTTP request to {endpoint} failed: {chain}"
                )));
            }
        }
    };
    let status = resp.status();
    if !status.is_success() {
        let body_text = tokio::time::timeout(idle_timeout, resp.text())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        return Err(RpcServiceError::internal(format!(
            "upstream {} returned HTTP {status}: {body_text}",
            resolved.provider
        )));
    }

    if stream {
        let mut state = SseStreamState::new(&resolved.protocol);
        let mut ttft_ms: Option<u64> = None;
        let last_uds_notify_ms = std::sync::atomic::AtomicU64::new(0);
        let mut on_delta = |ev: Value| {
            let elapsed_ms = started.elapsed().as_millis() as u64;
            if ttft_ms.is_none() {
                ttft_ms = Some(elapsed_ms);
            }
            last_uds_notify_ms.store(elapsed_ms, std::sync::atomic::Ordering::Relaxed);
            emit_stream_delta(ev);
        };
        loop {
            let chunk_res = tokio::time::timeout(idle_timeout, resp.chunk())
                .await
                .map_err(|_| {
                    RpcServiceError::internal(format!(
                        "SSE stream idle timeout from {endpoint} after {}ms",
                        idle_timeout.as_millis()
                    ))
                })?;
            let next_chunk = match chunk_res {
                Ok(c) => c,
                Err(e) => {
                    let chain = format_error_chain(&e);
                    if state.is_completed() && chain.to_ascii_lowercase().contains("unexpected eof") {
                        break;
                    }
                    return Err(RpcServiceError::internal(format!(
                        "SSE read failed: {chain}"
                    )));
                }
            };
            let Some(chunk) = next_chunk else {
                break;
            };
            state.push_bytes(&chunk, &mut on_delta);
            if !chunk.is_empty() {
                let now_ms = started.elapsed().as_millis() as u64;
                let last_ms = last_uds_notify_ms.load(std::sync::atomic::Ordering::Relaxed);
                if Duration::from_millis(now_ms.saturating_sub(last_ms)) >= chunk_heartbeat_every {
                    emit_stream_delta(json!({ "kind": "heartbeat" }));
                    last_uds_notify_ms.store(now_ms, std::sync::atomic::Ordering::Relaxed);
                }
            }
        }
        let mut parsed = state.finish(&mut on_delta);
        if let Some(err_msg) = parsed
            .get("upstreamError")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            return Err(RpcServiceError::internal(format!(
                "upstream {} SSE error: {err_msg}",
                resolved.provider
            )));
        }
        let no_text = parsed
            .get("text")
            .and_then(Value::as_str)
            .is_none_or(|s| s.trim().is_empty());
        let no_reasoning = parsed
            .get("reasoning")
            .and_then(Value::as_str)
            .is_none_or(|s| s.trim().is_empty());
        let no_tools = parsed
            .get("toolCalls")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty);
        let in_tok = parsed
            .get("usage")
            .and_then(|u| u.get("inputTokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if no_text && no_reasoning && no_tools && in_tok == 0 {
            return Err(RpcServiceError::internal(format!(
                "upstream {} returned empty SSE stream (no text, reasoning, toolCalls, or usage)",
                resolved.provider
            )));
        }
        decode_tool_names_in_response(&mut parsed, &wire_to_internal);
        let duration_ms = started.elapsed().as_millis() as u64;
        parsed["ok"] = json!(true);
        parsed["provider"] = json!(resolved.provider);
        parsed["model"] = json!(resolved.model);
        parsed["pluginVersion"] = json!(version);
        parsed["mode"] = json!("http_stream");
        parsed["ttftMs"] = json!(ttft_ms.unwrap_or(duration_ms));
        parsed["durationMs"] = json!(duration_ms);
        return Ok(parsed);
    }

    let body: Value = tokio::time::timeout(idle_timeout, resp.json())
        .await
        .map_err(|_| {
            RpcServiceError::internal(format!(
                "JSON response from {endpoint} timed out after {}ms",
                idle_timeout.as_millis()
            ))
        })?
        .map_err(|e| {
            RpcServiceError::internal(format!(
                "invalid JSON from {endpoint}: {}",
                format_error_chain(&e)
            ))
        })?;
    let mut tool_calls = Vec::new();
    let text = if resolved.protocol.contains("responses") {
        let mut buf = body
            .get("output_text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if let Some(outputs) = body.get("output").and_then(Value::as_array) {
            for item in outputs {
                let itype = item.get("type").and_then(Value::as_str).unwrap_or("");
                if itype == "function_call" {
                    let raw_args = item.get("arguments").and_then(Value::as_str).unwrap_or("{}");
                    let args = serde_json::from_str::<Value>(raw_args)
                        .unwrap_or_else(|_| json!({ "raw": raw_args }));
                    tool_calls.push(json!({
                        "id": item.get("call_id").or_else(|| item.get("id")).cloned().unwrap_or(Value::Null),
                        "name": item.get("name").cloned().unwrap_or(Value::Null),
                        "arguments": args,
                    }));
                } else if itype == "message" && buf.is_empty() {
                    if let Some(parts) = item.get("content").and_then(Value::as_array) {
                        for part in parts {
                            if let Some(t) = part.get("text").and_then(Value::as_str) {
                                buf.push_str(t);
                            }
                        }
                    }
                }
            }
        }
        buf
    } else if resolved.protocol.contains("anthropic") {
        let mut buf = String::new();
        if let Some(blocks) = body.get("content").and_then(Value::as_array) {
            for b in blocks {
                if b.get("type").and_then(Value::as_str) == Some("text") {
                    if let Some(t) = b.get("text").and_then(Value::as_str) {
                        buf.push_str(t);
                    }
                } else if b.get("type").and_then(Value::as_str) == Some("tool_use") {
                    tool_calls.push(json!({
                        "id": b.get("id").cloned().unwrap_or(Value::Null),
                        "name": b.get("name").cloned().unwrap_or(Value::Null),
                        "arguments": b.get("input").cloned().unwrap_or_else(|| json!({})),
                    }));
                }
            }
        }
        buf
    } else {
        let msg = body.get("choices").and_then(Value::as_array).and_then(|a| a.first()).and_then(|c| c.get("message"));
        if let Some(tcs) = msg.and_then(|m| m.get("tool_calls")).and_then(Value::as_array) {
            for tc in tcs {
                let name = tc.get("function").and_then(|f| f.get("name")).and_then(Value::as_str).unwrap_or("");
                let raw_args = tc.get("function").and_then(|f| f.get("arguments")).and_then(Value::as_str).unwrap_or("{}");
                let args = serde_json::from_str::<Value>(raw_args).unwrap_or_else(|_| json!({ "raw": raw_args }));
                tool_calls.push(json!({
                    "id": tc.get("id").cloned().unwrap_or(Value::Null),
                    "name": name,
                    "arguments": args,
                }));
            }
        }
        msg.and_then(|m| m.get("content")).and_then(Value::as_str).unwrap_or("").to_string()
    };

    decode_tool_calls_in_slice(&mut tool_calls, &wire_to_internal);
    let duration_ms = started.elapsed().as_millis() as u64;
    let usage = extract_non_stream_usage(&body, &resolved.protocol);
    Ok(json!({
        "ok": true,
        "provider": resolved.provider,
        "model": resolved.model,
        "pluginVersion": version,
        "mode": "http",
        "text": text,
        "reasoning": "",
        "toolCalls": tool_calls,
        "usage": usage,
        "ttftMs": duration_ms,
        "durationMs": duration_ms,
        "events": [{ "type": "assistant.delta", "delta": text }],
        "raw": body,
    }))
}

pub async fn discover_models(params: &Value) -> Result<Value, RpcServiceError> {
    let resolved = resolve_provider(params, false)?;
    let client = build_http_client(params.get("timeoutMs").and_then(Value::as_u64).unwrap_or(8_000))?;
    let endpoint = join_v1_endpoint(&resolved.base_url, "/models");
    let mut req = client.get(&endpoint);
    if !resolved.api_key.is_empty() {
        req = if resolved.protocol.contains("anthropic") {
            req.header("x-api-key", &resolved.api_key)
                .header("anthropic-version", "2023-06-01")
        } else {
            req.bearer_auth(&resolved.api_key)
        };
    }
    let resp = req
        .send()
        .await
        .map_err(|e| RpcServiceError::internal(format!("GET {endpoint} failed: {e}")))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(RpcServiceError::internal(format!("GET {endpoint} returned HTTP {status}")));
    }
    let body: Value = resp
        .json()
        .await
        .map_err(|e| RpcServiceError::internal(format!("invalid /v1/models JSON: {e}")))?;
    let models: Vec<String> = body
        .get("data")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.get("id").and_then(Value::as_str).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Ok(json!({ "ok": true, "provider": resolved.provider, "endpoint": endpoint, "models": models }))
}

pub async fn probe_provider(params: &Value) -> Result<Value, RpcServiceError> {
    let resolved = resolve_provider(params, false)?;
    let started = Instant::now();
    let client = build_http_client(params.get("timeoutMs").and_then(Value::as_u64).unwrap_or(5_000))?;
    let endpoint = join_v1_endpoint(&resolved.base_url, "/models");
    let mut req = client.get(&endpoint);
    if !resolved.api_key.is_empty() {
        req = req.bearer_auth(&resolved.api_key);
    }
    match req.send().await {
        Ok(resp) => Ok(json!({
            "ok": resp.status().is_success(),
            "provider": resolved.provider,
            "endpoint": endpoint,
            "httpStatus": resp.status().as_u16(),
            "latencyMs": started.elapsed().as_millis() as u64,
        })),
        Err(err) => Ok(json!({
            "ok": false,
            "provider": resolved.provider,
            "endpoint": endpoint,
            "latencyMs": started.elapsed().as_millis() as u64,
            "error": err.to_string(),
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_keepalive_matcher_catches_transport_reset_and_ignores_http_400() {
        assert!(is_stale_keepalive_error(
            "error sending request: client error (SendRequest): connection closed before message completed"
        ));
        assert!(is_stale_keepalive_error("Broken pipe (os error 32)"));
        assert!(is_stale_keepalive_error("connection reset by peer"));
        assert!(!is_stale_keepalive_error("upstream returned HTTP 400: bad json"));
    }

    #[tokio::test]
    async fn anthropic_extracts_system_and_responses_forwards_prompt_cache_key() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let mut captured = Vec::new();
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.expect("accept");
                let mut buf = vec![0u8; 16384];
                let n = sock.read(&mut buf).await.expect("read");
                let raw = String::from_utf8_lossy(&buf[..n]).to_string();
                let body = raw.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
                captured.push(body);
                let resp_json = if captured.len() == 1 {
                    r#"{"content":[{"type":"text","text":"ok-anth"}],"usage":{"input_tokens":10,"output_tokens":2}}"#
                } else {
                    r#"{"output_text":"ok-resp","usage":{"input_tokens":10,"output_tokens":2}}"#
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_json.len(),
                    resp_json
                );
                sock.write_all(resp.as_bytes()).await.expect("write");
            }
            captured
        });

        let base = format!("http://{addr}");
        let anth_params = json!({
            "provider": "mock-anth",
            "protocol": "anthropic-messages",
            "baseUrl": base,
            "apiKey": "sk-test",
            "model": "claude-test",
            "messages": [
                { "role": "system", "content": "SYS_FROM_MSG" },
                { "role": "user", "content": "hello" }
            ]
        });
        let r1 = invoke_remote_llm(&anth_params, false, "0.1.0").await.expect("anth");
        assert_eq!(r1["text"], "ok-anth");

        let resp_params = json!({
            "provider": "mock-resp",
            "protocol": "openai-responses",
            "baseUrl": base,
            "apiKey": "sk-test",
            "model": "gpt-test",
            "promptCacheKey": "ha:proj:task-123",
            "messages": [
                { "role": "system", "content": "SYS_RESP" },
                { "role": "user", "content": "hello" }
            ]
        });
        let r2 = invoke_remote_llm(&resp_params, false, "0.1.0").await.expect("resp");
        assert_eq!(r2["text"], "ok-resp");

        let bodies = server.await.expect("server");
        let b1: Value = serde_json::from_str(&bodies[0]).expect("b1 json");
        assert_eq!(b1["system"][0]["text"], "SYS_FROM_MSG");
        assert_eq!(b1["system"][0]["cache_control"]["type"], "ephemeral");
        assert!(b1["messages"]
            .as_array()
            .expect("msgs")
            .iter()
            .all(|m| m["role"] != "system"));

        let b2: Value = serde_json::from_str(&bodies[1]).expect("b2 json");
        assert_eq!(b2["prompt_cache_key"], "ha:proj:task-123");
    }

    #[tokio::test]
    async fn wire_tool_names_encoded_on_request_and_decoded_on_response() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let mut captured = Vec::new();
            let responses = [
                ("text/event-stream", concat!(
                    "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"call_id\":\"c_r\",\"name\":\"swarm__spawn\"}}\n\n",
                    "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":9,\"output_tokens\":3},\"output\":[{\"type\":\"function_call\",\"call_id\":\"c_r\",\"name\":\"swarm__spawn\",\"arguments\":\"{\\\"title\\\":\\\"t\\\"}\"}]}}\n\n"
                )),
                ("application/json", r#"{"content":[{"type":"tool_use","id":"c_a","name":"fs__op","input":{"op":"list"}}],"usage":{"input_tokens":5,"output_tokens":2}}"#),
                ("application/json", r#"{"choices":[{"message":{"content":null,"tool_calls":[{"id":"c_c","type":"function","function":{"name":"turn__end","arguments":"{\"summary\":\"ok\"}"}}]}}],"usage":{"prompt_tokens":4,"completion_tokens":1}}"#),
            ];
            for (ctype, payload) in responses {
                let (mut sock, _) = listener.accept().await.expect("accept");
                let mut buf = vec![0u8; 32768];
                let n = sock.read(&mut buf).await.expect("read");
                let raw = String::from_utf8_lossy(&buf[..n]).to_string();
                let body = raw.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
                captured.push(body);
                let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}", payload.len());
                sock.write_all(resp.as_bytes()).await.expect("write");
            }
            captured
        });

        let base = format!("http://{addr}");
        let tools = json!([{ "name": "fs.op" }, { "name": "turn.end" }, { "name": "swarm.spawn" }]);
        let msgs = json!([
            { "role": "user", "content": "hi" },
            { "role": "assistant", "content": "", "toolCalls": [{ "id": "p1", "name": "fs.op", "arguments": { "op": "list" } }] },
            { "role": "tool", "toolCallId": "p1", "content": "[]" }
        ]);
        let r_resp = invoke_remote_llm(&json!({ "provider": "m", "protocol": "openai-responses", "baseUrl": base, "apiKey": "k", "model": "g", "tools": tools, "messages": msgs }), true, "0.1.0").await.expect("resp");
        assert_eq!(r_resp["toolCalls"][0]["name"], "swarm.spawn");
        assert_eq!(r_resp["events"][0]["name"], "swarm.spawn");
        let r_anth = invoke_remote_llm(&json!({ "provider": "m", "protocol": "anthropic-messages", "baseUrl": base, "apiKey": "k", "model": "c", "tools": tools, "messages": msgs }), false, "0.1.0").await.expect("anth");
        assert_eq!(r_anth["toolCalls"][0]["name"], "fs.op");
        let r_chat = invoke_remote_llm(&json!({ "provider": "m", "protocol": "openai-chat-completions", "baseUrl": base, "apiKey": "k", "model": "g", "tools": tools, "messages": msgs }), false, "0.1.0").await.expect("chat");
        assert_eq!(r_chat["toolCalls"][0]["name"], "turn.end");

        let bodies = server.await.expect("server");
        let b0: Value = serde_json::from_str(&bodies[0]).expect("b0");
        assert_eq!(b0["tools"][0]["name"], "fs__op");
        assert_eq!(b0["tools"][1]["name"], "turn__end");
        assert_eq!(b0["tools"][2]["name"], "swarm__spawn");
        assert_eq!(b0["input"][1]["name"], "fs__op");
        for t in b0["tools"].as_array().expect("tools") {
            let n = t["name"].as_str().expect("name");
            assert!(n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'), "bad wire name {n}");
        }
        let b1: Value = serde_json::from_str(&bodies[1]).expect("b1");
        assert_eq!(b1["tools"][0]["name"], "fs__op");
        assert_eq!(b1["messages"][1]["content"][0]["type"], "tool_use");
        assert_eq!(b1["messages"][1]["content"][0]["name"], "fs__op");
        assert_eq!(b1["messages"][2]["content"][0]["type"], "tool_result");
        let b2: Value = serde_json::from_str(&bodies[2]).expect("b2");
        assert_eq!(b2["tools"][1]["function"]["name"], "turn__end");
        assert_eq!(b2["messages"][1]["tool_calls"][0]["function"]["name"], "fs__op");
        assert_eq!(b2["messages"][2]["tool_call_id"], "p1");
    }
}
