//! Real HTTP OpenAI (`/v1/chat/completions`, `/v1/responses`) and Anthropic (`/v1/messages`)
//! client with streaming SSE, tool call accumulation, cache hints, token usage, `/models`
//! discovery, and health probing.

use crate::echo::extract_prompt_text;
use plugin_common::{opt_bool, opt_str, RpcServiceError};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

#[derive(Default)]
struct ToolCallAcc {
    id: String,
    name: String,
    args_buf: String,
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

    let default_base = if protocol.contains("anthropic") {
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
        .map(str::to_string)
        .or_else(|| rcc.as_ref().map(|r| r.1.clone()).filter(|s| !s.is_empty()))
        .or_else(|| {
            if protocol.contains("anthropic") {
                std::env::var("ANTHROPIC_API_KEY").ok()
            } else {
                std::env::var("OPENAI_API_KEY").ok()
            }
        })
        .unwrap_or_default();

    if require_key && api_key.is_empty() {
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
            let name = t
                .get("name")
                .or_else(|| t.get("function").and_then(|f| f.get("name")))
                .and_then(Value::as_str)?;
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

fn finalize_tool_calls(map: BTreeMap<usize, ToolCallAcc>) -> Vec<Value> {
    map.into_values()
        .map(|tc| {
            let args = serde_json::from_str::<Value>(&tc.args_buf)
                .unwrap_or_else(|_| json!({ "raw": tc.args_buf }));
            json!({ "id": tc.id, "name": tc.name, "arguments": args })
        })
        .collect()
}

pub fn parse_sse_stream(raw: &str, protocol: &str) -> Value {
    let mut chunks = Vec::new();
    let mut events = Vec::new();
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut tool_map: BTreeMap<usize, ToolCallAcc> = BTreeMap::new();
    let mut usage = json!({
        "inputTokens": 0,
        "outputTokens": 0,
        "cacheReadTokens": 0,
        "cacheWriteTokens": 0,
    });
    let mut stop_reason = "stop".to_string();

    for line in raw.lines() {
        let trimmed = line.trim();
        let Some(data) = trimmed.strip_prefix("data:") else {
            continue;
        };
        let payload = data.trim();
        if payload.is_empty() || payload == "[DONE]" {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(payload) else {
            continue;
        };

        if protocol.contains("anthropic") {
            let kind = val.get("type").and_then(Value::as_str).unwrap_or("");
            match kind {
                "message_start" => {
                    if let Some(u) = val.get("message").and_then(|m| m.get("usage")) {
                        usage["inputTokens"] = u.get("input_tokens").cloned().unwrap_or(json!(0));
                        usage["cacheReadTokens"] = u.get("cache_read_input_tokens").cloned().unwrap_or(json!(0));
                        usage["cacheWriteTokens"] = u.get("cache_creation_input_tokens").cloned().unwrap_or(json!(0));
                    }
                }
                "content_block_start" => {
                    let idx = val.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                    if let Some(block) = val.get("content_block") {
                        if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                            let id = block.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                            let name = block.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                            events.push(json!({ "type": "tool.started", "id": id, "name": name }));
                            tool_map.insert(idx, ToolCallAcc { id, name, args_buf: String::new() });
                        }
                    }
                }
                "content_block_delta" => {
                    let idx = val.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                    if let Some(delta) = val.get("delta") {
                        if let Some(t) = delta.get("text").and_then(Value::as_str) {
                            text.push_str(t);
                            chunks.push(t.to_string());
                            events.push(json!({ "type": "assistant.delta", "delta": t }));
                        } else if let Some(th) = delta.get("thinking").and_then(Value::as_str) {
                            reasoning.push_str(th);
                            events.push(json!({ "type": "reasoning.delta", "delta": th }));
                        } else if let Some(part) = delta.get("partial_json").and_then(Value::as_str) {
                            let entry = tool_map.entry(idx).or_default();
                            entry.args_buf.push_str(part);
                        }
                    }
                }
                "message_delta" => {
                    if let Some(sr) = val.get("delta").and_then(|d| d.get("stop_reason")).and_then(Value::as_str) {
                        stop_reason = sr.to_string();
                    }
                    if let Some(u) = val.get("usage") {
                        usage["outputTokens"] = u.get("output_tokens").cloned().unwrap_or(usage["outputTokens"].clone());
                    }
                }
                _ => {}
            }
        } else {
            // OpenAI chat completions & responses SSE
            if let Some(u) = val.get("usage") {
                usage["inputTokens"] = u.get("prompt_tokens").or_else(|| u.get("input_tokens")).cloned().unwrap_or(usage["inputTokens"].clone());
                usage["outputTokens"] = u.get("completion_tokens").or_else(|| u.get("output_tokens")).cloned().unwrap_or(usage["outputTokens"].clone());
                if let Some(cached) = u.get("prompt_tokens_details").and_then(|d| d.get("cached_tokens")) {
                    usage["cacheReadTokens"] = cached.clone();
                }
            }
            if protocol.contains("responses") {
                if val.get("type").and_then(Value::as_str) == Some("response.output_text.delta") {
                    if let Some(d) = val.get("delta").and_then(Value::as_str) {
                        text.push_str(d);
                        chunks.push(d.to_string());
                        events.push(json!({ "type": "assistant.delta", "delta": d }));
                    }
                }
                continue;
            }
            if let Some(choice) = val.get("choices").and_then(Value::as_array).and_then(|a| a.first()) {
                if let Some(fr) = choice.get("finish_reason").and_then(Value::as_str) {
                    stop_reason = fr.to_string();
                }
                if let Some(delta) = choice.get("delta") {
                    if let Some(r) = delta.get("reasoning_content").and_then(Value::as_str) {
                        reasoning.push_str(r);
                        events.push(json!({ "type": "reasoning.delta", "delta": r }));
                    }
                    if let Some(c) = delta.get("content").and_then(Value::as_str) {
                        text.push_str(c);
                        chunks.push(c.to_string());
                        events.push(json!({ "type": "assistant.delta", "delta": c }));
                    }
                    if let Some(tcs) = delta.get("tool_calls").and_then(Value::as_array) {
                        for tc in tcs {
                            let idx = tc.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                            let entry = tool_map.entry(idx).or_default();
                            if let Some(id) = tc.get("id").and_then(Value::as_str) {
                                entry.id = id.to_string();
                            }
                            if let Some(f) = tc.get("function") {
                                if let Some(name) = f.get("name").and_then(Value::as_str) {
                                    entry.name.push_str(name);
                                    events.push(json!({ "type": "tool.started", "id": entry.id, "name": entry.name }));
                                }
                                if let Some(args) = f.get("arguments").and_then(Value::as_str) {
                                    entry.args_buf.push_str(args);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let tool_calls = finalize_tool_calls(tool_map);
    json!({
        "text": text,
        "reasoning": reasoning,
        "toolCalls": tool_calls,
        "usage": usage,
        "stopReason": stop_reason,
        "chunks": chunks,
        "events": events,
    })
}

pub async fn invoke_remote_llm(params: &Value, stream: bool, version: &str) -> Result<Value, RpcServiceError> {
    let resolved = resolve_provider(params, true)?;
    let messages = params
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_else(|| vec![json!({ "role": "user", "content": extract_prompt_text(params) })]);
    let tools = format_tools_for_protocol(params.get("tools").and_then(Value::as_array), &resolved.protocol);
    let max_tokens = params.get("maxTokens").and_then(Value::as_u64).unwrap_or(1024);
    let timeout_ms = params.get("timeoutMs").and_then(Value::as_u64).unwrap_or(30_000);
    let cache_key = opt_str(params, "promptCacheKey");
    let client = build_http_client(timeout_ms)?;

    let (endpoint, mut req) = if resolved.protocol.contains("anthropic") {
        let ep = format!("{}/v1/messages", resolved.base_url);
        let mut body = json!({
            "model": resolved.model,
            "max_tokens": max_tokens,
            "messages": messages,
            "stream": stream,
        });
        if let Some(sys) = opt_str(params, "system") {
            body["system"] = json!([{
                "type": "text",
                "text": sys,
                "cache_control": { "type": "ephemeral" },
            }]);
        }
        if !tools.is_empty() {
            body["tools"] = json!(tools);
        }
        let b = client
            .post(&ep)
            .header("x-api-key", &resolved.api_key)
            .header("anthropic-version", "2023-06-01")
            .json(&body);
        (ep, b)
    } else if resolved.protocol.contains("responses") {
        let ep = format!("{}/v1/responses", resolved.base_url);
        let mut body = json!({
            "model": resolved.model,
            "input": messages,
            "max_output_tokens": max_tokens,
            "stream": stream,
        });
        if !tools.is_empty() {
            body["tools"] = json!(tools);
        }
        if let Some(ck) = cache_key {
            body["prompt_cache_key"] = json!(ck);
        }
        (ep, client.post(&format!("{}/v1/responses", resolved.base_url)).bearer_auth(&resolved.api_key).json(&body))
    } else {
        let ep = format!("{}/v1/chat/completions", resolved.base_url);
        let mut body = json!({
            "model": resolved.model,
            "max_tokens": max_tokens,
            "messages": messages,
            "stream": stream,
        });
        if !tools.is_empty() {
            body["tools"] = json!(tools);
        }
        if let Some(ck) = cache_key {
            body["prompt_cache_key"] = json!(ck);
        }
        (ep, client.post(&format!("{}/v1/chat/completions", resolved.base_url)).bearer_auth(&resolved.api_key).json(&body))
    };

    if let Some(headers) = params.get("headers").and_then(Value::as_object) {
        for (k, v) in headers {
            if let Some(val) = v.as_str() {
                req = req.header(k.as_str(), val);
            }
        }
    }

    let mut resp = req
        .send()
        .await
        .map_err(|e| RpcServiceError::internal(format!("HTTP request to {endpoint} failed: {e}")))?;
    let status = resp.status();
    if !status.is_success() {
        let body_text = resp.text().await.unwrap_or_default();
        return Err(RpcServiceError::internal(format!(
            "upstream {} returned HTTP {status}: {body_text}",
            resolved.provider
        )));
    }

    if stream {
        let mut raw_sse = String::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| RpcServiceError::internal(format!("SSE read failed: {e}")))?
        {
            raw_sse.push_str(&String::from_utf8_lossy(&chunk));
        }
        let mut parsed = parse_sse_stream(&raw_sse, &resolved.protocol);
        parsed["ok"] = json!(true);
        parsed["provider"] = json!(resolved.provider);
        parsed["model"] = json!(resolved.model);
        parsed["pluginVersion"] = json!(version);
        parsed["mode"] = json!("http_stream");
        return Ok(parsed);
    }

    let body: Value = resp
        .json()
        .await
        .map_err(|e| RpcServiceError::internal(format!("invalid JSON from {endpoint}: {e}")))?;
    let mut tool_calls = Vec::new();
    let text = if resolved.protocol.contains("anthropic") {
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

    Ok(json!({
        "ok": true,
        "provider": resolved.provider,
        "model": resolved.model,
        "pluginVersion": version,
        "mode": "http",
        "text": text,
        "reasoning": "",
        "toolCalls": tool_calls,
        "events": [{ "type": "assistant.delta", "delta": text }],
        "raw": body,
    }))
}

pub async fn discover_models(params: &Value) -> Result<Value, RpcServiceError> {
    let resolved = resolve_provider(params, false)?;
    let client = build_http_client(params.get("timeoutMs").and_then(Value::as_u64).unwrap_or(8_000))?;
    let endpoint = format!("{}/v1/models", resolved.base_url);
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
    let endpoint = format!("{}/v1/models", resolved.base_url);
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
