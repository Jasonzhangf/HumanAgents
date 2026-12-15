//! Pure borrowed wire request encoders for Responses, Codex-Responses, and Anthropic Messages APIs.
//! Zero HTTP client (`reqwest`), zero intermediate DOM construction, and zero host-proprietary defaults.

use crate::context::budget::{
    map_anthropic_thinking_budget_with_policy, map_responses_reasoning_effort_with_policy,
    StepBudgetPolicy, DEFAULT_STEP_BUDGET_POLICY,
};
use crate::context::pairing::{
    has_unpaired_tool_calls, sanitize_tool_call_pairing_with_note, DEFAULT_MISSING_TOOL_NOTE,
};
use crate::ports::{EncodedHttpRequest, EndpointSpec, Message, Protocol, Role, ToolSchema};
use crate::protocol::tool_wire::{build_wire_tool_name_map, encode_wire_tool_name};
use crate::table_util::{select, select_strict};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use serde::Serialize;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::BTreeMap;

pub const CODEX_DEFAULT_BASE_URL: &str = "https://chatgpt.com/backend-api";
pub const DEFAULT_CODEX_INSTRUCTIONS: &str = "You are a helpful coding assistant.";

/// Cold read-only policy for `encode_responses_request_chip` (injects static headers & instructions).
#[derive(Debug, Clone, Copy)]
pub struct ResponsesEncodePolicy {
    pub default_codex_base_url: &'static str,
    pub default_codex_instructions: &'static str,
    pub default_timeout_ms: u64,
    pub codex_static_headers: &'static [(&'static str, &'static str)],
    pub session_header_name: Option<&'static str>,
    pub sticky_turn_state_header: &'static str,
    pub budget_policy: &'static StepBudgetPolicy,
    pub missing_tool_note: &'static str,
}

pub const DEFAULT_RESPONSES_ENCODE_POLICY: ResponsesEncodePolicy = ResponsesEncodePolicy {
    default_codex_base_url: CODEX_DEFAULT_BASE_URL,
    default_codex_instructions: DEFAULT_CODEX_INSTRUCTIONS,
    default_timeout_ms: 120_000,
    codex_static_headers: &[("OpenAI-Beta", "responses=experimental")],
    session_header_name: None,
    sticky_turn_state_header: "x-codex-turn-state",
    budget_policy: &DEFAULT_STEP_BUDGET_POLICY,
    missing_tool_note: DEFAULT_MISSING_TOOL_NOTE,
};

/// Cold read-only policy for `encode_anthropic_request_chip`.
#[derive(Debug, Clone, Copy)]
pub struct AnthropicEncodePolicy {
    pub default_anthropic_version: &'static str,
    pub default_max_tokens: u64,
    pub default_timeout_ms: u64,
    pub static_headers: &'static [(&'static str, &'static str)],
    pub budget_policy: &'static StepBudgetPolicy,
    pub missing_tool_note: &'static str,
}

pub const DEFAULT_ANTHROPIC_ENCODE_POLICY: AnthropicEncodePolicy = AnthropicEncodePolicy {
    default_anthropic_version: "2023-06-01",
    default_max_tokens: 4096,
    default_timeout_ms: 120_000,
    static_headers: &[],
    budget_policy: &DEFAULT_STEP_BUDGET_POLICY,
    missing_tool_note: DEFAULT_MISSING_TOOL_NOTE,
};

/// Unified cold policy bundle for table-driven `encode_model_request`.
#[derive(Debug, Clone, Copy)]
pub struct ProtocolEncodePolicy {
    pub responses: &'static ResponsesEncodePolicy,
    pub anthropic: &'static AnthropicEncodePolicy,
}

pub const DEFAULT_PROTOCOL_ENCODE_POLICY: ProtocolEncodePolicy = ProtocolEncodePolicy {
    responses: &DEFAULT_RESPONSES_ENCODE_POLICY,
    anthropic: &DEFAULT_ANTHROPIC_ENCODE_POLICY,
};

pub fn resolve_codex_responses_url_with_default(base_url: &str, default_base: &str) -> String {
    let raw = base_url.trim();
    let base = if raw.is_empty() { default_base } else { raw };
    let normalized = base.trim_end_matches('/');
    if normalized.ends_with("/codex/responses") {
        normalized.to_string()
    } else if normalized.ends_with("/codex") {
        format!("{normalized}/responses")
    } else {
        format!("{normalized}/codex/responses")
    }
}

pub fn resolve_codex_responses_url(base_url: &str) -> String {
    resolve_codex_responses_url_with_default(base_url, CODEX_DEFAULT_BASE_URL)
}

#[derive(Clone, Copy)]
enum BasePathKind {
    Keep,
    Versioned,
    Api,
}

const RESPONSES_BASE_PATH: &[(fn(&str) -> bool, BasePathKind)] = &[
    (|base| base.ends_with("/responses"), BasePathKind::Keep),
    (
        |base| !base.ends_with("/responses") && base.ends_with("/v1"),
        BasePathKind::Versioned,
    ),
    (
        |base| !base.ends_with("/responses") && !base.ends_with("/v1"),
        BasePathKind::Api,
    ),
];

const ANTHROPIC_BASE_PATH: &[(fn(&str) -> bool, BasePathKind)] = &[
    (|base| base.ends_with("/messages"), BasePathKind::Keep),
    (
        |base| !base.ends_with("/messages") && base.ends_with("/v1"),
        BasePathKind::Versioned,
    ),
    (
        |base| !base.ends_with("/messages") && !base.ends_with("/v1"),
        BasePathKind::Api,
    ),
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

/// Zero-copy borrowed hot input for protocol request encoding.
#[derive(Debug, Clone)]
pub struct ModelRequestEncodeInput<'a> {
    pub endpoint: &'a EndpointSpec,
    pub messages: &'a [Message],
    pub tools: &'a [ToolSchema],
    pub stream: bool,
    pub cache_key: Option<&'a str>,
    pub session_id: Option<&'a str>,
    pub sticky_turn_state: Option<&'a str>,
    pub codex_instructions: Option<&'a str>,
    pub anthropic_version: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct SanitizedEncodeInput<'a> {
    pub raw: ModelRequestEncodeInput<'a>,
    pub messages: Cow<'a, [Message]>,
    pub wire_to_internal: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct ResolvedProtocolEndpoint<'a> {
    pub sanitized: SanitizedEncodeInput<'a>,
    pub url: String,
    pub is_codex: bool,
    pub timeout_ms: u64,
    pub headers: Vec<(String, String)>,
    pub sticky_session_id: Option<String>,
}

fn sanitize_pairing_and_wire_tools_inner<'a>(
    input: ModelRequestEncodeInput<'a>,
    missing_tool_note: &str,
) -> Result<SanitizedEncodeInput<'a>, String> {
    let messages = if has_unpaired_tool_calls(input.messages) {
        let mut owned = input.messages.to_vec();
        let _ = sanitize_tool_call_pairing_with_note(&mut owned, missing_tool_note);
        Cow::Owned(owned)
    } else {
        Cow::Borrowed(input.messages)
    };
    let wire_to_internal = build_wire_tool_name_map(input.tools, messages.as_ref());
    Ok(SanitizedEncodeInput {
        raw: input,
        messages,
        wire_to_internal,
    })
}

fn sanitize_responses_pairing<'a>(
    policy: &ResponsesEncodePolicy,
    input: ModelRequestEncodeInput<'a>,
) -> Result<SanitizedEncodeInput<'a>, String> {
    sanitize_pairing_and_wire_tools_inner(input, policy.missing_tool_note)
}

fn sanitize_anthropic_pairing<'a>(
    policy: &AnthropicEncodePolicy,
    input: ModelRequestEncodeInput<'a>,
) -> Result<SanitizedEncodeInput<'a>, String> {
    sanitize_pairing_and_wire_tools_inner(input, policy.missing_tool_note)
}

fn resolve_responses_endpoint<'a>(
    policy: &ResponsesEncodePolicy,
    sanitized: SanitizedEncodeInput<'a>,
) -> Result<ResolvedProtocolEndpoint<'a>, String> {
    let ep = sanitized.raw.endpoint;
    let is_codex = ep.protocol == Protocol::CodexResponses;
    if ep.protocol == Protocol::Anthropic {
        return Err("Responses encoder cannot handle Anthropic protocol".to_string());
    }
    let base = ep.base_url.trim_end_matches('/');
    let url = if is_codex {
        resolve_codex_responses_url_with_default(base, policy.default_codex_base_url)
    } else {
        match select(RESPONSES_BASE_PATH, |r| (r.0)(base))
            .expect("Responses path table is mutually exclusive")
            .1
        {
            BasePathKind::Keep => base.to_string(),
            BasePathKind::Versioned => format!("{base}/responses"),
            BasePathKind::Api => format!("{base}/v1/responses"),
        }
    };
    let mut headers: Vec<(String, String)> =
        vec![("content-type".into(), "application/json".into())];
    if sanitized.raw.stream || is_codex {
        headers.push(("accept".into(), "text/event-stream".into()));
    }
    if is_codex {
        for &(k, v) in policy.codex_static_headers {
            headers.push((k.into(), v.into()));
        }
    }
    if let Some(key) = &ep.api_key {
        headers.push(("authorization".into(), format!("Bearer {key}")));
    }
    for (hk, hv) in &ep.extra_headers {
        headers.push((hk.clone(), hv.clone()));
    }
    let sticky_session_id = sanitized
        .raw
        .session_id
        .or(sanitized.raw.cache_key)
        .map(ToString::to_string);
    if let Some(sid) = sticky_session_id.as_deref() {
        if is_codex {
            headers.push(("session-id".into(), sid.to_string()));
            headers.push(("thread-id".into(), sid.to_string()));
            headers.push(("x-client-request-id".into(), sid.to_string()));
        } else {
            headers.push(("session-id".into(), sid.to_string()));
            headers.push(("x-session-id".into(), sid.to_string()));
            if let Some(hdr) = policy.session_header_name {
                let extra_sid = sanitized.raw.cache_key.unwrap_or(sid);
                headers.push((hdr.into(), extra_sid.to_string()));
            }
        }
        if let Some(state_val) = sanitized.raw.sticky_turn_state.filter(|_| {
            !ep.extra_headers
                .keys()
                .any(|key| key.eq_ignore_ascii_case(policy.sticky_turn_state_header))
        }) {
            headers.push((policy.sticky_turn_state_header.into(), state_val.to_string()));
        }
    }
    let timeout_ms = ep.timeout_ms.unwrap_or(policy.default_timeout_ms);
    Ok(ResolvedProtocolEndpoint {
        sanitized,
        url,
        is_codex,
        timeout_ms,
        headers,
        sticky_session_id,
    })
}

// Direct-write Responses wire serialization structs (zero Value DOM allocation).

#[derive(Serialize)]
#[serde(untagged)]
enum ResponsesInputItem<'a> {
    FunctionCallOutput {
        #[serde(rename = "type")]
        kind: &'static str,
        call_id: &'a str,
        output: &'a str,
    },
    FunctionCall {
        #[serde(rename = "type")]
        kind: &'static str,
        call_id: &'a str,
        name: String,
        arguments: String,
    },
    TextMessage {
        role: &'static str,
        content: &'a str,
    },
    MultipartUser {
        role: &'static str,
        content: Vec<ResponsesPart<'a>>,
    },
}

#[derive(Serialize)]
#[serde(tag = "type")]
enum ResponsesPart<'a> {
    #[serde(rename = "input_text")]
    InputText { text: &'a str },
    #[serde(rename = "input_image")]
    InputImage { image_url: &'a str },
}

#[derive(Serialize)]
struct ResponsesReasoning<'a> {
    effort: &'a str,
}

#[derive(Serialize)]
struct ResponsesToolWire<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    name: String,
    description: &'a str,
    parameters: &'a Value,
}

#[derive(Serialize)]
struct ResponsesWireBody<'a> {
    model: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    store: Option<bool>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    instructions: Option<&'a str>,
    input: Vec<ResponsesInputItem<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parallel_tool_calls: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_cache_key: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<ResponsesReasoning<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<ResponsesToolWire<'a>>>,
}

fn build_responses_payload<'a>(
    policy: &ResponsesEncodePolicy,
    resolved: ResolvedProtocolEndpoint<'a>,
) -> Result<EncodedHttpRequest, String> {
    let raw = &resolved.sanitized.raw;
    let msgs = resolved.sanitized.messages.as_ref();
    let mut input: Vec<ResponsesInputItem<'_>> = Vec::with_capacity(msgs.len());

    for m in msgs {
        match m.role {
            Role::Tool => {
                input.push(ResponsesInputItem::FunctionCallOutput {
                    kind: "function_call_output",
                    call_id: m.tool_call_id.as_deref().unwrap_or(""),
                    output: m.content.as_str(),
                });
            }
            Role::Assistant if !m.tool_calls.is_empty() => {
                if !m.content.is_empty() {
                    input.push(ResponsesInputItem::TextMessage {
                        role: "assistant",
                        content: m.content.as_str(),
                    });
                }
                for c in &m.tool_calls {
                    let args_str =
                        serde_json::to_string(&c.arguments).unwrap_or_else(|_| "{}".into());
                    input.push(ResponsesInputItem::FunctionCall {
                        kind: "function_call",
                        call_id: c.call_id.as_str(),
                        name: encode_wire_tool_name(&c.name),
                        arguments: args_str,
                    });
                }
            }
            Role::User if !m.images.is_empty() => {
                let mut parts = Vec::with_capacity(m.images.len() + 1);
                if !m.content.is_empty() {
                    parts.push(ResponsesPart::InputText {
                        text: m.content.as_str(),
                    });
                }
                for img in &m.images {
                    if !img.data_url.is_empty() {
                        parts.push(ResponsesPart::InputImage {
                            image_url: img.data_url.as_str(),
                        });
                    }
                }
                input.push(ResponsesInputItem::MultipartUser {
                    role: "user",
                    content: parts,
                });
            }
            _ => {
                let role_str = select(RESPONSE_ROLE_NAMES, |r| r.0 == m.role)
                    .expect("every message role has one Responses mapping")
                    .1;
                input.push(ResponsesInputItem::TextMessage {
                    role: role_str,
                    content: m.content.as_str(),
                });
            }
        }
    }

    let reasoning = raw.endpoint.reasoning_effort.as_deref().and_then(|eff| {
        map_responses_reasoning_effort_with_policy(
            policy.budget_policy,
            raw.endpoint.protocol,
            &raw.endpoint.model,
            eff,
        )
        .map(|effort| ResponsesReasoning { effort })
    });
    let tools = if raw.tools.is_empty() {
        None
    } else {
        Some(
            raw.tools
                .iter()
                .map(|t| ResponsesToolWire {
                    kind: "function",
                    name: encode_wire_tool_name(&t.name),
                    description: t.description.as_str(),
                    parameters: &t.parameters,
                })
                .collect(),
        )
    };
    let wire = ResponsesWireBody {
        model: raw.endpoint.model.as_str(),
        store: resolved.is_codex.then_some(false),
        stream: raw.stream || resolved.is_codex,
        instructions: resolved.is_codex.then(|| {
            raw.codex_instructions
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(policy.default_codex_instructions)
        }),
        input,
        tool_choice: resolved.is_codex.then_some("auto"),
        parallel_tool_calls: resolved.is_codex.then_some(true),
        prompt_cache_key: raw.cache_key,
        reasoning,
        tools,
    };
    let body_bytes =
        serde_json::to_vec(&wire).map_err(|e| format!("responses direct serialize: {e}"))?;

    Ok(EncodedHttpRequest {
        protocol: raw.endpoint.protocol,
        url: resolved.url,
        headers: resolved.headers,
        body_bytes,
        stream: raw.stream || resolved.is_codex,
        timeout_ms: resolved.timeout_ms,
        wire_to_internal_tools: resolved.sanitized.wire_to_internal,
        sticky_session_id: resolved.sticky_session_id,
    })
}

fn resolve_anthropic_endpoint<'a>(
    policy: &AnthropicEncodePolicy,
    sanitized: SanitizedEncodeInput<'a>,
) -> Result<ResolvedProtocolEndpoint<'a>, String> {
    let ep = sanitized.raw.endpoint;
    if ep.protocol != Protocol::Anthropic {
        return Err("Anthropic encoder requires Anthropic protocol".to_string());
    }
    let base = ep.base_url.trim_end_matches('/');
    let url = match select(ANTHROPIC_BASE_PATH, |r| (r.0)(base))
        .expect("Anthropic path table is mutually exclusive")
        .1
    {
        BasePathKind::Keep => base.to_string(),
        BasePathKind::Versioned => format!("{base}/messages"),
        BasePathKind::Api => format!("{base}/v1/messages"),
    };
    let version = sanitized
        .raw
        .anthropic_version
        .unwrap_or(policy.default_anthropic_version);
    let mut headers: Vec<(String, String)> = vec![
        ("content-type".into(), "application/json".into()),
        ("anthropic-version".into(), version.to_string()),
    ];
    for &(hk, hv) in policy.static_headers {
        headers.push((hk.into(), hv.into()));
    }
    if sanitized.raw.stream {
        headers.push(("accept".into(), "text/event-stream".into()));
    }
    if let Some(key) = &ep.api_key {
        headers.push(("x-api-key".into(), key.clone()));
    }
    for (hk, hv) in &ep.extra_headers {
        headers.push((hk.clone(), hv.clone()));
    }
    let timeout_ms = ep.timeout_ms.unwrap_or(policy.default_timeout_ms);
    Ok(ResolvedProtocolEndpoint {
        sanitized,
        url,
        is_codex: false,
        timeout_ms,
        headers,
        sticky_session_id: None,
    })
}

// Direct-write Anthropic wire serialization structs (zero Value DOM allocation).

#[derive(Clone, Copy, Serialize)]
struct EphemeralCacheControl {
    #[serde(rename = "type")]
    kind: &'static str,
}

const EPHEMERAL_CACHE: EphemeralCacheControl = EphemeralCacheControl { kind: "ephemeral" };

#[derive(Serialize)]
struct ImageSourceWire<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    media_type: &'a str,
    data: &'a str,
}

#[derive(Serialize)]
#[serde(tag = "type")]
enum AnthropicBlockWire<'a> {
    #[serde(rename = "text")]
    Text {
        text: Cow<'a, str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<EphemeralCacheControl>,
    },
    #[serde(rename = "tool_result")]
    ToolResult {
        tool_use_id: &'a str,
        content: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<EphemeralCacheControl>,
    },
    #[serde(rename = "tool_use")]
    ToolUse {
        id: &'a str,
        name: String,
        input: &'a BTreeMap<String, Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<EphemeralCacheControl>,
    },
    #[serde(rename = "image")]
    Image {
        source: ImageSourceWire<'a>,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<EphemeralCacheControl>,
    },
}

impl<'a> AnthropicBlockWire<'a> {
    fn set_cache(&mut self) {
        match self {
            Self::Text { cache_control, .. }
            | Self::ToolResult { cache_control, .. }
            | Self::ToolUse { cache_control, .. }
            | Self::Image { cache_control, .. } => *cache_control = Some(EPHEMERAL_CACHE),
        }
    }
}

#[derive(Serialize)]
#[serde(untagged)]
enum AnthropicContentWire<'a> {
    Text(&'a str),
    Blocks(Vec<AnthropicBlockWire<'a>>),
}

#[derive(Serialize)]
struct AnthropicMsgWire<'a> {
    role: &'static str,
    content: AnthropicContentWire<'a>,
    #[serde(skip)]
    all_tool_results: bool,
}

impl<'a> AnthropicMsgWire<'a> {
    fn mark_ephemeral(&mut self) {
        match &mut self.content {
            AnthropicContentWire::Text(text) if !text.is_empty() => {
                let s = *text;
                self.content = AnthropicContentWire::Blocks(vec![AnthropicBlockWire::Text {
                    text: Cow::Borrowed(s),
                    cache_control: Some(EPHEMERAL_CACHE),
                }]);
            }
            AnthropicContentWire::Blocks(blocks) => {
                if let Some(last) = blocks.last_mut() {
                    last.set_cache();
                }
            }
            _ => {}
        }
    }
}

#[derive(Serialize)]
struct AnthropicThinkingWire {
    #[serde(rename = "type")]
    kind: &'static str,
    budget_tokens: u64,
}

#[derive(Serialize)]
struct AnthropicToolWire<'a> {
    name: String,
    description: &'a str,
    input_schema: &'a Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<EphemeralCacheControl>,
}

#[derive(Serialize)]
struct AnthropicWireBody<'a> {
    model: &'a str,
    max_tokens: u64,
    stream: bool,
    messages: Vec<AnthropicMsgWire<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<AnthropicThinkingWire>,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<[AnthropicBlockWire<'a>; 1]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<AnthropicToolWire<'a>>>,
}

fn build_anthropic_payload<'a>(
    policy: &AnthropicEncodePolicy,
    resolved: ResolvedProtocolEndpoint<'a>,
) -> Result<EncodedHttpRequest, String> {
    let raw = &resolved.sanitized.raw;
    let msgs = resolved.sanitized.messages.as_ref();

    let mut system_parts: Vec<&str> = Vec::new();
    let mut non_system: Vec<AnthropicMsgWire<'_>> = Vec::with_capacity(msgs.len());

    for m in msgs {
        match m.role {
            Role::System => system_parts.push(m.content.as_str()),
            Role::Tool => {
                let block = AnthropicBlockWire::ToolResult {
                    tool_use_id: m.tool_call_id.as_deref().unwrap_or("tool"),
                    content: m.content.as_str(),
                    cache_control: None,
                };
                if let Some(prev) = non_system.last_mut().filter(|p| p.all_tool_results) {
                    if let AnthropicContentWire::Blocks(ref mut arr) = prev.content {
                        arr.push(block);
                    }
                } else {
                    non_system.push(AnthropicMsgWire {
                        role: "user",
                        content: AnthropicContentWire::Blocks(vec![block]),
                        all_tool_results: true,
                    });
                }
            }
            Role::Assistant if !m.tool_calls.is_empty() => {
                let mut blocks = Vec::with_capacity(m.tool_calls.len() + 1);
                if !m.content.is_empty() {
                    blocks.push(AnthropicBlockWire::Text {
                        text: Cow::Borrowed(m.content.as_str()),
                        cache_control: None,
                    });
                }
                for tc in &m.tool_calls {
                    blocks.push(AnthropicBlockWire::ToolUse {
                        id: tc.call_id.as_str(),
                        name: encode_wire_tool_name(&tc.name),
                        input: &tc.arguments,
                        cache_control: None,
                    });
                }
                non_system.push(AnthropicMsgWire {
                    role: "assistant",
                    content: AnthropicContentWire::Blocks(blocks),
                    all_tool_results: false,
                });
            }
            Role::User if !m.images.is_empty() => {
                let mut blocks = Vec::with_capacity(m.images.len() + 1);
                for img in &m.images {
                    if img.data_url.is_empty() {
                        continue;
                    }
                    let base64 = img
                        .data_url
                        .split_once(',')
                        .map(|(_, b)| b)
                        .unwrap_or(img.data_url.as_str());
                    blocks.push(AnthropicBlockWire::Image {
                        source: ImageSourceWire {
                            kind: "base64",
                            media_type: if img.mime_type.is_empty() {
                                "image/png"
                            } else {
                                img.mime_type.as_str()
                            },
                            data: base64,
                        },
                        cache_control: None,
                    });
                }
                if !m.content.is_empty() {
                    blocks.push(AnthropicBlockWire::Text {
                        text: Cow::Borrowed(m.content.as_str()),
                        cache_control: None,
                    });
                }
                non_system.push(AnthropicMsgWire {
                    role: "user",
                    content: AnthropicContentWire::Blocks(blocks),
                    all_tool_results: false,
                });
            }
            _ => {
                let role_str = select(ANTHROPIC_ROLE_NAMES, |r| r.0 == m.role)
                    .expect("every message role has one Anthropic mapping")
                    .1;
                non_system.push(AnthropicMsgWire {
                    role: role_str,
                    content: AnthropicContentWire::Text(m.content.as_str()),
                    all_tool_results: false,
                });
            }
        }
    }

    let system_joined = system_parts.join("\n\n");

    // Anthropic 4-breakpoint KV cache: 1=system, 2=tools, 3=last leading user, 4=latest tail.
    let anchor_idx_opt = non_system
        .iter()
        .take_while(|m| m.role == "user")
        .count()
        .checked_sub(1);
    if let Some(anchor_idx) = anchor_idx_opt {
        if let Some(anchor_msg) = non_system.get_mut(anchor_idx) {
            anchor_msg.mark_ephemeral();
        }
    }
    if let Some(tail_idx) = non_system.len().checked_sub(1) {
        if anchor_idx_opt.map(|a| tail_idx > a).unwrap_or(true) {
            if let Some(tail_msg) = non_system.get_mut(tail_idx) {
                tail_msg.mark_ephemeral();
            }
        }
    }

    let thinking = raw.endpoint.reasoning_effort.as_deref().and_then(|eff| {
        map_anthropic_thinking_budget_with_policy(
            policy.budget_policy,
            &raw.endpoint.model,
            eff,
        )
        .map(|budget_tokens| AnthropicThinkingWire {
            kind: "enabled",
            budget_tokens,
        })
    });
    let max_tokens = match &thinking {
        Some(t) => t.budget_tokens.saturating_add(policy.default_max_tokens),
        None => policy.default_max_tokens,
    };
    let system = if system_joined.is_empty() {
        None
    } else {
        Some([AnthropicBlockWire::Text {
            text: Cow::Owned(system_joined),
            cache_control: Some(EPHEMERAL_CACHE),
        }])
    };
    let tools = if raw.tools.is_empty() {
        None
    } else {
        let last_idx = raw.tools.len() - 1;
        Some(
            raw.tools
                .iter()
                .enumerate()
                .map(|(idx, t)| AnthropicToolWire {
                    name: encode_wire_tool_name(&t.name),
                    description: t.description.as_str(),
                    input_schema: &t.parameters,
                    cache_control: (idx == last_idx).then_some(EPHEMERAL_CACHE),
                })
                .collect(),
        )
    };

    let wire = AnthropicWireBody {
        model: raw.endpoint.model.as_str(),
        max_tokens,
        stream: raw.stream,
        messages: non_system,
        thinking,
        system,
        tools,
    };
    let body_bytes =
        serde_json::to_vec(&wire).map_err(|e| format!("anthropic direct serialize: {e}"))?;

    Ok(EncodedHttpRequest {
        protocol: Protocol::Anthropic,
        url: resolved.url,
        headers: resolved.headers,
        body_bytes,
        stream: raw.stream,
        timeout_ms: resolved.timeout_ms,
        wire_to_internal_tools: resolved.sanitized.wire_to_internal,
        sticky_session_id: None,
    })
}

/// Compile-time wired Responses / Codex-Responses HTTP request encoder chip with cold policy `&ResponsesEncodePolicy`.
#[compile_chips(typed)]
pub fn encode_responses_request_chip<'a>(
) -> impl CompositeChip<ResponsesEncodePolicy, ModelRequestEncodeInput<'a>, EncodedHttpRequest> + 'a
{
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
                sanitize_responses_pairing,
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

/// Compile-time wired Anthropic Messages HTTP request encoder chip with cold policy `&AnthropicEncodePolicy`.
#[compile_chips(typed)]
pub fn encode_anthropic_request_chip<'a>(
) -> impl CompositeChip<AnthropicEncodePolicy, ModelRequestEncodeInput<'a>, EncodedHttpRequest> + 'a
{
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
                sanitize_anthropic_pairing,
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

type ProtocolEncoderFn =
    for<'a> fn(&ProtocolEncodePolicy, ModelRequestEncodeInput<'a>) -> Result<EncodedHttpRequest, String>;

const PROTOCOL_ENCODE_DISPATCH_TABLE: &[(Protocol, ProtocolEncoderFn)] = &[
    (Protocol::Anthropic, |policy, input| {
        encode_anthropic_request_chip().run(policy.anthropic, input)
    }),
    (Protocol::Responses, |policy, input| {
        encode_responses_request_chip().run(policy.responses, input)
    }),
    (Protocol::CodexResponses, |policy, input| {
        encode_responses_request_chip().run(policy.responses, input)
    }),
];

/// Table-driven protocol dispatcher replacing the retired micro-wrapper chip.
pub fn encode_model_request(
    policy: &ProtocolEncodePolicy,
    input: ModelRequestEncodeInput<'_>,
) -> Result<EncodedHttpRequest, String> {
    if input.endpoint.model.trim().is_empty() {
        return Err("encode_model_request: endpoint.model must not be empty".to_string());
    }
    if input.endpoint.base_url.trim().is_empty()
        && input.endpoint.protocol != Protocol::CodexResponses
    {
        return Err("encode_model_request: endpoint.base_url must not be empty".to_string());
    }
    let (_, encoder) =
        select_strict(PROTOCOL_ENCODE_DISPATCH_TABLE, |r| r.0 == input.endpoint.protocol)
            .map_err(|e| format!("encode_model_request dispatch error: {e}"))?;
    encoder(policy, input)
}
