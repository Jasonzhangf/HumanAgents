//! Pure wire request encoders for Responses, Codex-Responses, and Anthropic Messages APIs.
//! Zero HTTP client (`reqwest`) or filesystem coupling.

use crate::context::budget::{map_anthropic_thinking_budget, map_responses_reasoning_effort};
use crate::context::pairing::{has_unpaired_tool_calls, sanitize_tool_call_pairing};
use crate::ports::{EncodedHttpRequest, EndpointSpec, Message, Protocol, Role, ToolSchema};
use crate::protocol::tool_wire::{build_wire_tool_name_map, encode_wire_tool_name};
use crate::table_util::{ordered, select};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub const CODEX_DEFAULT_BASE_URL: &str = "https://chatgpt.com/backend-api";
pub const DEFAULT_CODEX_INSTRUCTIONS: &str = "You are a helpful coding assistant.";

pub fn resolve_codex_responses_url(base_url: &str) -> String {
    let raw = base_url.trim();
    let base = if raw.is_empty() {
        CODEX_DEFAULT_BASE_URL
    } else {
        raw
    };
    let normalized = base.trim_end_matches('/');
    if normalized.ends_with("/codex/responses") {
        normalized.to_string()
    } else if normalized.ends_with("/codex") {
        format!("{normalized}/responses")
    } else {
        format!("{normalized}/codex/responses")
    }
}

#[derive(Clone, Copy)]
enum ResponsesBasePath {
    Keep,
    Versioned,
    Api,
}

const RESPONSES_BASE_PATH: &[(fn(&str) -> bool, ResponsesBasePath)] = &[
    (|base| base.ends_with("/responses"), ResponsesBasePath::Keep),
    (|base| base.ends_with("/v1"), ResponsesBasePath::Versioned),
    (|_| true, ResponsesBasePath::Api),
];

#[derive(Clone, Copy)]
enum AnthropicBasePath {
    Keep,
    Versioned,
    Api,
}

const ANTHROPIC_BASE_PATH: &[(fn(&str) -> bool, AnthropicBasePath)] = &[
    (|base| base.ends_with("/messages"), AnthropicBasePath::Keep),
    (|base| base.ends_with("/v1"), AnthropicBasePath::Versioned),
    (|_| true, AnthropicBasePath::Api),
];

const RESPONSE_ROLE_NAMES: &[(Role, &'static str)] = &[
    (Role::System, "developer"),
    (Role::User, "user"),
    (Role::Assistant, "assistant"),
    (Role::Tool, "user"),
];

const ANTHROPIC_ROLE_NAMES: &[(Role, &'static str)] = &[
    (Role::Assistant, "assistant"),
    (Role::System, "user"),
    (Role::User, "user"),
    (Role::Tool, "user"),
];

#[derive(Debug, Clone)]
pub struct ModelRequestEncodeInput {
    pub endpoint: EndpointSpec,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSchema>,
    pub stream: bool,
    pub cache_key: Option<String>,
    pub session_id: Option<String>,
    pub sticky_turn_state: Option<String>,
    pub codex_instructions: Option<String>,
    pub anthropic_version: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SanitizedEncodeInput {
    pub input: ModelRequestEncodeInput,
    pub wire_to_internal: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct ResolvedProtocolEndpoint {
    pub sanitized: SanitizedEncodeInput,
    pub url: String,
    pub is_codex: bool,
    pub timeout_ms: u64,
    pub headers: Vec<(String, String)>,
    pub sticky_session_id: Option<String>,
}

fn sanitize_pairing_and_wire_tools(
    _: &(),
    mut input: ModelRequestEncodeInput,
) -> Result<SanitizedEncodeInput, String> {
    if has_unpaired_tool_calls(&input.messages) {
        let _ = sanitize_tool_call_pairing(&mut input.messages);
    }
    let wire_to_internal = build_wire_tool_name_map(&input.tools, &input.messages);
    Ok(SanitizedEncodeInput {
        input,
        wire_to_internal,
    })
}

fn resolve_responses_endpoint(
    _: &(),
    sanitized: SanitizedEncodeInput,
) -> Result<ResolvedProtocolEndpoint, String> {
    let ep = &sanitized.input.endpoint;
    let is_codex = ep.protocol == Protocol::CodexResponses;
    if ep.protocol == Protocol::Anthropic {
        return Err("Responses encoder cannot handle Anthropic protocol".to_string());
    }
    let base = ep.base_url.trim_end_matches('/');
    let url = if is_codex {
        resolve_codex_responses_url(base)
    } else {
        match ordered(RESPONSES_BASE_PATH, |r| (r.0)(base))
            .expect("Responses path table is total")
            .1
        {
            ResponsesBasePath::Keep => base.to_string(),
            ResponsesBasePath::Versioned => format!("{base}/responses"),
            ResponsesBasePath::Api => format!("{base}/v1/responses"),
        }
    };
    let mut headers: Vec<(String, String)> =
        vec![("content-type".into(), "application/json".into())];
    if sanitized.input.stream || is_codex {
        headers.push(("accept".into(), "text/event-stream".into()));
    }
    if is_codex {
        headers.push(("OpenAI-Beta".into(), "responses=experimental".into()));
        headers.push(("originator".into(), "pi".into()));
    }
    if let Some(key) = &ep.api_key {
        headers.push(("authorization".into(), format!("Bearer {key}")));
    }
    for (hk, hv) in &ep.extra_headers {
        headers.push((hk.clone(), hv.clone()));
    }
    let sticky_session_id = sanitized
        .input
        .session_id
        .as_deref()
        .or(sanitized.input.cache_key.as_deref())
        .map(ToString::to_string);
    if let Some(sid) = sticky_session_id.as_deref() {
        if is_codex {
            headers.push(("session-id".into(), sid.to_string()));
            headers.push(("thread-id".into(), sid.to_string()));
            headers.push(("x-client-request-id".into(), sid.to_string()));
        } else {
            let rcc_sid = sanitized.input.cache_key.as_deref().unwrap_or(sid);
            headers.push(("session-id".into(), sid.to_string()));
            headers.push(("x-session-id".into(), sid.to_string()));
            headers.push(("x-routecodex-session-id".into(), rcc_sid.to_string()));
        }
        if let Some(state_val) = sanitized.input.sticky_turn_state.as_ref().filter(|_| {
            !ep.extra_headers
                .keys()
                .any(|key| key.eq_ignore_ascii_case("x-codex-turn-state"))
        }) {
            headers.push(("x-codex-turn-state".into(), state_val.clone()));
        }
    }
    let timeout_ms = ep.timeout_ms.unwrap_or(120_000);
    Ok(ResolvedProtocolEndpoint {
        sanitized,
        url,
        is_codex,
        timeout_ms,
        headers,
        sticky_session_id,
    })
}

fn build_responses_payload(
    _: &(),
    resolved: ResolvedProtocolEndpoint,
) -> Result<EncodedHttpRequest, String> {
    let input_req = &resolved.sanitized.input;
    let mut input: Vec<Value> = Vec::new();
    for m in &input_req.messages {
        match m.role {
            Role::Tool => {
                input.push(json!({
                    "type": "function_call_output",
                    "call_id": m.tool_call_id.as_deref().unwrap_or(""),
                    "output": m.content,
                }));
            }
            Role::Assistant if !m.tool_calls.is_empty() => {
                if !m.content.is_empty() {
                    input.push(json!({ "role": "assistant", "content": m.content }));
                }
                for c in &m.tool_calls {
                    let args_str =
                        serde_json::to_string(&c.arguments).unwrap_or_else(|_| "{}".into());
                    input.push(json!({
                        "type": "function_call",
                        "call_id": c.call_id,
                        "name": encode_wire_tool_name(&c.name),
                        "arguments": args_str,
                    }));
                }
            }
            Role::User if !m.images.is_empty() => {
                let mut parts: Vec<Value> = Vec::new();
                if !m.content.is_empty() {
                    parts.push(json!({ "type": "input_text", "text": m.content }));
                }
                for img in &m.images {
                    if !img.data_url.is_empty() {
                        parts.push(json!({ "type": "input_image", "image_url": img.data_url }));
                    }
                }
                input.push(json!({ "role": "user", "content": parts }));
            }
            _ => {
                let role_str = select(RESPONSE_ROLE_NAMES, |r| r.0 == m.role)
                    .expect("every message role has one Responses mapping")
                    .1;
                input.push(json!({ "role": role_str, "content": m.content }));
            }
        }
    }

    let mut body = if resolved.is_codex {
        let instructions = input_req
            .codex_instructions
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(DEFAULT_CODEX_INSTRUCTIONS);
        json!({
            "model": input_req.endpoint.model,
            "store": false,
            "stream": true,
            "instructions": instructions,
            "input": input,
            "tool_choice": "auto",
            "parallel_tool_calls": true,
        })
    } else {
        json!({
            "model": input_req.endpoint.model,
            "stream": input_req.stream,
            "input": input,
        })
    };
    if let Some(ck) = &input_req.cache_key {
        body["prompt_cache_key"] = Value::String(ck.clone());
    }
    if let Some(eff) = input_req.endpoint.reasoning_effort.as_deref() {
        if let Some(mapped) =
            map_responses_reasoning_effort(input_req.endpoint.protocol, &input_req.endpoint.model, eff)
        {
            body["reasoning"] = json!({ "effort": mapped });
        }
    }
    if !input_req.tools.is_empty() {
        let tools_json: Vec<Value> = input_req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "name": encode_wire_tool_name(&t.name),
                    "description": t.description,
                    "parameters": t.parameters,
                })
            })
            .collect();
        body["tools"] = Value::Array(tools_json);
    }

    Ok(EncodedHttpRequest {
        protocol: input_req.endpoint.protocol,
        url: resolved.url,
        headers: resolved.headers,
        body,
        stream: input_req.stream || resolved.is_codex,
        timeout_ms: resolved.timeout_ms,
        wire_to_internal_tools: resolved.sanitized.wire_to_internal,
        sticky_session_id: resolved.sticky_session_id,
    })
}

fn resolve_anthropic_endpoint(
    _: &(),
    sanitized: SanitizedEncodeInput,
) -> Result<ResolvedProtocolEndpoint, String> {
    let ep = &sanitized.input.endpoint;
    if ep.protocol != Protocol::Anthropic {
        return Err("Anthropic encoder requires Anthropic protocol".to_string());
    }
    let base = ep.base_url.trim_end_matches('/');
    let url = match ordered(ANTHROPIC_BASE_PATH, |r| (r.0)(base))
        .expect("Anthropic path table is total")
        .1
    {
        AnthropicBasePath::Keep => base.to_string(),
        AnthropicBasePath::Versioned => format!("{base}/messages"),
        AnthropicBasePath::Api => format!("{base}/v1/messages"),
    };
    let version = sanitized
        .input
        .anthropic_version
        .as_deref()
        .unwrap_or("2023-06-01");
    let mut headers: Vec<(String, String)> = vec![
        ("content-type".into(), "application/json".into()),
        ("anthropic-version".into(), version.to_string()),
    ];
    if sanitized.input.stream {
        headers.push(("accept".into(), "text/event-stream".into()));
    }
    if let Some(key) = &ep.api_key {
        headers.push(("x-api-key".into(), key.clone()));
    }
    for (hk, hv) in &ep.extra_headers {
        headers.push((hk.clone(), hv.clone()));
    }
    let timeout_ms = ep.timeout_ms.unwrap_or(120_000);
    Ok(ResolvedProtocolEndpoint {
        sanitized,
        url,
        is_codex: false,
        timeout_ms,
        headers,
        sticky_session_id: None,
    })
}

fn build_anthropic_payload(
    _: &(),
    resolved: ResolvedProtocolEndpoint,
) -> Result<EncodedHttpRequest, String> {
    let input_req = &resolved.sanitized.input;
    let system_text = input_req
        .messages
        .iter()
        .filter(|m| m.role == Role::System)
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");

    let mut non_system: Vec<Value> = Vec::new();
    for m in &input_req.messages {
        match m.role {
            Role::System => continue,
            Role::Tool => {
                let block = json!({
                    "type": "tool_result",
                    "tool_use_id": m.tool_call_id.as_deref().unwrap_or("tool"),
                    "content": m.content,
                });
                let can_merge = non_system
                    .last()
                    .and_then(|prev| {
                        let is_user = prev.get("role").and_then(|r| r.as_str()) == Some("user");
                        let all_tool = prev
                            .get("content")
                            .and_then(|c| c.as_array())
                            .map(|arr| {
                                !arr.is_empty()
                                    && arr.iter().all(|b| {
                                        b.get("type").and_then(|t| t.as_str())
                                            == Some("tool_result")
                                    })
                            })
                            .unwrap_or(false);
                        Some(is_user && all_tool)
                    })
                    .unwrap_or(false);
                if can_merge {
                    if let Some(arr) = non_system
                        .last_mut()
                        .and_then(|p| p.get_mut("content"))
                        .and_then(|c| c.as_array_mut())
                    {
                        arr.push(block);
                    }
                } else {
                    non_system.push(json!({ "role": "user", "content": [block] }));
                }
            }
            Role::Assistant if !m.tool_calls.is_empty() => {
                let mut blocks: Vec<Value> = Vec::new();
                if !m.content.is_empty() {
                    blocks.push(json!({ "type": "text", "text": m.content }));
                }
                for tc in &m.tool_calls {
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": tc.call_id,
                        "name": encode_wire_tool_name(&tc.name),
                        "input": tc.arguments,
                    }));
                }
                non_system.push(json!({ "role": "assistant", "content": blocks }));
            }
            Role::User if !m.images.is_empty() => {
                let mut blocks: Vec<Value> = Vec::new();
                for img in &m.images {
                    if img.data_url.is_empty() {
                        continue;
                    }
                    let base64 = img
                        .data_url
                        .split_once(',')
                        .map(|(_, b)| b)
                        .unwrap_or(img.data_url.as_str());
                    blocks.push(json!({
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": if img.mime_type.is_empty() { "image/png" } else { img.mime_type.as_str() },
                            "data": base64,
                        }
                    }));
                }
                if !m.content.is_empty() {
                    blocks.push(json!({ "type": "text", "text": m.content }));
                }
                non_system.push(json!({ "role": "user", "content": blocks }));
            }
            _ => {
                let role_str = select(ANTHROPIC_ROLE_NAMES, |r| r.0 == m.role)
                    .expect("every message role has one Anthropic mapping")
                    .1;
                non_system.push(json!({ "role": role_str, "content": m.content }));
            }
        }
    }

    let mark_ephemeral_cache = |msg: &mut Value| {
        if let Some(text) = msg
            .get("content")
            .and_then(|c| c.as_str())
            .map(str::to_string)
        {
            if !text.is_empty() {
                msg["content"] = json!([{
                    "type": "text",
                    "text": text,
                    "cache_control": { "type": "ephemeral" }
                }]);
            }
        } else if let Some(arr) = msg.get_mut("content").and_then(|c| c.as_array_mut()) {
            if let Some(last_block) = arr.last_mut() {
                last_block["cache_control"] = json!({ "type": "ephemeral" });
            }
        }
    };

    // Anthropic 4-breakpoint KV cache: 1=system, 2=tools, 3=last leading user, 4=latest tail.
    let anchor_idx_opt = non_system
        .iter()
        .take_while(|m| m.get("role").and_then(|r| r.as_str()) == Some("user"))
        .count()
        .checked_sub(1);
    if let Some(anchor_idx) = anchor_idx_opt {
        if let Some(anchor_msg) = non_system.get_mut(anchor_idx) {
            mark_ephemeral_cache(anchor_msg);
        }
    }
    if let Some(tail_idx) = non_system.len().checked_sub(1) {
        if anchor_idx_opt.map(|a| tail_idx > a).unwrap_or(true) {
            if let Some(tail_msg) = non_system.get_mut(tail_idx) {
                mark_ephemeral_cache(tail_msg);
            }
        }
    }

    let mut body = json!({
        "model": input_req.endpoint.model,
        "max_tokens": 4096,
        "stream": input_req.stream,
        "messages": non_system,
    });
    if let Some(eff) = input_req.endpoint.reasoning_effort.as_deref() {
        if let Some(budget) = map_anthropic_thinking_budget(&input_req.endpoint.model, eff) {
            body["thinking"] = json!({
                "type": "enabled",
                "budget_tokens": budget,
            });
            body["max_tokens"] = Value::from(budget.saturating_add(4096));
        }
    }
    if !system_text.is_empty() {
        body["system"] = json!([{
            "type": "text",
            "text": system_text,
            "cache_control": { "type": "ephemeral" },
        }]);
    }
    if !input_req.tools.is_empty() {
        let last_idx = input_req.tools.len() - 1;
        let tools_json: Vec<Value> = input_req
            .tools
            .iter()
            .enumerate()
            .map(|(idx, t)| {
                let mut obj = json!({
                    "name": encode_wire_tool_name(&t.name),
                    "description": t.description,
                    "input_schema": t.parameters,
                });
                if idx == last_idx {
                    obj["cache_control"] = json!({ "type": "ephemeral" });
                }
                obj
            })
            .collect();
        body["tools"] = Value::Array(tools_json);
    }

    Ok(EncodedHttpRequest {
        protocol: Protocol::Anthropic,
        url: resolved.url,
        headers: resolved.headers,
        body,
        stream: input_req.stream,
        timeout_ms: resolved.timeout_ms,
        wire_to_internal_tools: resolved.sanitized.wire_to_internal,
        sticky_session_id: None,
    })
}

/// Compile-time wired Responses / Codex-Responses HTTP request encoder chip.
#[compile_chips(typed)]
pub fn encode_responses_request_chip(
) -> impl CompositeChip<(), ModelRequestEncodeInput, EncodedHttpRequest> {
    StaticChain::bind_chips(
        "EncodeResponsesRequest",
        "model_request_encode_input",
        "encoded_http_request",
        [
            Chip::new(
                "SanitizeResponsesToolPairing",
                "model_request_encode_input",
                "sanitized_encode_input",
                Effect::Pure,
                sanitize_pairing_and_wire_tools,
            ),
            Chip::new(
                "ResolveResponsesEndpoint",
                "sanitized_encode_input",
                "resolved_protocol_endpoint",
                Effect::Pure,
                resolve_responses_endpoint,
            ),
            Chip::new(
                "BuildResponsesPayloadAndHeaders",
                "resolved_protocol_endpoint",
                "encoded_http_request",
                Effect::Pure,
                build_responses_payload,
            ),
        ],
    )
}

/// Compile-time wired Anthropic Messages HTTP request encoder chip.
#[compile_chips(typed)]
pub fn encode_anthropic_request_chip(
) -> impl CompositeChip<(), ModelRequestEncodeInput, EncodedHttpRequest> {
    StaticChain::bind_chips(
        "EncodeAnthropicRequest",
        "model_request_encode_input",
        "encoded_http_request",
        [
            Chip::new(
                "SanitizeAnthropicToolPairing",
                "model_request_encode_input",
                "sanitized_encode_input",
                Effect::Pure,
                sanitize_pairing_and_wire_tools,
            ),
            Chip::new(
                "ResolveAnthropicEndpoint",
                "sanitized_encode_input",
                "resolved_protocol_endpoint",
                Effect::Pure,
                resolve_anthropic_endpoint,
            ),
            Chip::new(
                "BuildAnthropicPayloadAndHeaders",
                "resolved_protocol_endpoint",
                "encoded_http_request",
                Effect::Pure,
                build_anthropic_payload,
            ),
        ],
    )
}

fn validate_protocol_encode_input(
    _: &(),
    input: ModelRequestEncodeInput,
) -> Result<ModelRequestEncodeInput, String> {
    if input.endpoint.model.trim().is_empty() {
        return Err("encode_model_request_chip: endpoint.model must not be empty".to_string());
    }
    if input.endpoint.base_url.trim().is_empty() && input.endpoint.protocol != Protocol::CodexResponses
    {
        return Err("encode_model_request_chip: endpoint.base_url must not be empty".to_string());
    }
    Ok(input)
}

fn dispatch_protocol_encoder(
    _: &(),
    input: ModelRequestEncodeInput,
) -> Result<EncodedHttpRequest, String> {
    match input.endpoint.protocol {
        Protocol::Anthropic => encode_anthropic_request_chip().run(&(), input),
        Protocol::Responses | Protocol::CodexResponses => {
            encode_responses_request_chip().run(&(), input)
        }
    }
}

/// Compile-time wired protocol-dispatching request encoder chip supporting Responses, Codex, and Anthropic.
#[compile_chips(typed)]
pub fn encode_model_request_chip(
) -> impl CompositeChip<(), ModelRequestEncodeInput, EncodedHttpRequest> {
    StaticChain::bind_chips(
        "EncodeModelRequest",
        "model_request_encode_input",
        "encoded_http_request",
        [
            Chip::new(
                "ValidateProtocolEncodeInput",
                "model_request_encode_input",
                "validated_encode_input",
                Effect::Pure,
                validate_protocol_encode_input,
            ),
            Chip::new(
                "DispatchProtocolEncoder",
                "validated_encode_input",
                "encoded_http_request",
                Effect::Pure,
                dispatch_protocol_encoder,
            ),
        ],
    )
}
