//! Typed HumanAgent bridge over `inference-wire-encode-chip@0.1.0` (`appsdk-chip-wasm/v1`).

use super::hygiene::sanitize_pairing_cow;
use super::runtime::{SealedChipHost, WasmChipError};
use ha_types::{MessageRole, ModelMessage, ModelRequest, ProviderProtocol, ToolDefinition};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;

pub const WIRE_ENCODE_CHIP_ID: &str = "inference-wire-encode-chip";
pub const WIRE_ENCODE_CHIP_VERSION: &str = "0.1.0";

pub static WIRE_ENCODE_CHIP_HOST: SealedChipHost =
    SealedChipHost::new(WIRE_ENCODE_CHIP_ID, WIRE_ENCODE_CHIP_VERSION);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WireProtocol {
    Anthropic,
    Responses,
    CodexResponses,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ThinkingBudgetRule {
    pub effort: String,
    pub budget_tokens: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ReasoningEffortRule {
    pub effort: String,
    pub standard_wire: Option<String>,
    pub xhigh_wire: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ModelPatternRule {
    pub contains_any: Vec<String>,
    pub enabled: bool,
    #[serde(default)]
    pub supports_xhigh: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct WireEncodePolicyTable {
    pub protocol: WireProtocol,
    pub default_base_url: String,
    pub default_instructions: String,
    pub default_max_tokens: u64,
    pub anthropic_version: String,
    pub static_headers: Vec<(String, String)>,
    pub session_header_names: Vec<String>,
    pub sticky_turn_state_header: Option<String>,
    pub system_split_markers: Vec<String>,
    pub volatile_prefix_markers: Vec<String>,
    pub ephemeral_tail_markers: Vec<String>,
    pub anthropic_thinking_budgets: Vec<ThinkingBudgetRule>,
    pub anthropic_thinking_model_patterns: Vec<ModelPatternRule>,
    pub responses_reasoning_rules: Vec<ReasoningEffortRule>,
    pub responses_reasoning_model_patterns: Vec<ModelPatternRule>,
    pub encode_wire_tool_names: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WireRole {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct WireImage {
    pub mime_type: String,
    pub data_url: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct WireToolCall {
    pub call_id: String,
    pub name: String,
    pub arguments: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct WireMessage {
    pub role: WireRole,
    pub content: String,
    pub images: Vec<WireImage>,
    pub tool_calls: Vec<WireToolCall>,
    pub tool_call_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct WireToolDef {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct StaticPrefixInput {
    pub global_text: String,
    pub scope_text: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct WireEncodeRequest {
    pub base_url: String,
    pub model: String,
    pub stream: bool,
    pub max_tokens: u64,
    pub reasoning_effort: Option<String>,
    pub static_prefix: Option<StaticPrefixInput>,
    pub messages: Vec<WireMessage>,
    pub tools: Vec<WireToolDef>,
    pub transient_nudge: Option<String>,
    pub cache_key: Option<String>,
    pub session_id: Option<String>,
    pub previous_response_id: Option<String>,
    pub turn_state: Option<String>,
    pub instructions: Option<String>,
    pub extra_headers: BTreeMap<String, String>,
    pub extra_params: Option<Value>,
}

#[derive(Debug, Deserialize)]
pub struct EncodedWireEnvelope {
    pub protocol: WireProtocol,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Box<RawValue>,
    pub stream: bool,
    pub wire_to_internal_tools: BTreeMap<String, String>,
    pub breakpoint_count: u8,
    pub system_block_count: u8,
}

pub fn to_wire_protocol(proto: ProviderProtocol) -> WireProtocol {
    match proto {
        ProviderProtocol::Anthropic => WireProtocol::Anthropic,
        ProviderProtocol::Responses => WireProtocol::Responses,
        ProviderProtocol::CodexResponses => WireProtocol::CodexResponses,
    }
}

pub fn to_wire_message(msg: &ModelMessage) -> WireMessage {
    WireMessage {
        role: match msg.role {
            MessageRole::System => WireRole::System,
            MessageRole::User => WireRole::User,
            MessageRole::Assistant => WireRole::Assistant,
            MessageRole::Tool => WireRole::Tool,
        },
        content: msg.content.clone(),
        images: msg
            .images
            .iter()
            .map(|img| WireImage {
                mime_type: img.mime_type.clone(),
                data_url: img.data_url.clone(),
            })
            .collect(),
        tool_calls: msg
            .tool_calls
            .iter()
            .map(|tc| WireToolCall {
                call_id: tc.call_id.clone(),
                name: tc.name.clone(),
                arguments: tc.arguments.clone(),
            })
            .collect(),
        tool_call_id: msg.tool_call_id.clone(),
    }
}

pub fn to_wire_tool(tool: &ToolDefinition) -> WireToolDef {
    WireToolDef {
        name: tool.name.clone(),
        description: tool.description.clone(),
        parameters: tool.parameters.clone(),
    }
}

fn ha_anthropic_thinking_budgets() -> Vec<ThinkingBudgetRule> {
    [
        ("off", None),
        ("none", None),
        ("disabled", None),
        ("low", Some(2048)),
        ("medium", Some(8192)),
        ("med", Some(8192)),
        ("high", Some(16384)),
        ("max", Some(32768)),
        ("xhigh", Some(32768)),
    ]
    .into_iter()
    .map(|(effort, budget_tokens)| ThinkingBudgetRule {
        effort: effort.to_string(),
        budget_tokens,
    })
    .collect()
}

fn ha_responses_reasoning_rules() -> Vec<ReasoningEffortRule> {
    [
        ("off", None, None),
        ("none", None, None),
        ("disabled", None, None),
        ("minimal", Some("minimal"), Some("minimal")),
        ("low", Some("low"), Some("low")),
        ("medium", Some("medium"), Some("medium")),
        ("med", Some("medium"), Some("medium")),
        ("high", Some("high"), Some("high")),
        ("xhigh", Some("high"), Some("xhigh")),
        ("max", Some("high"), Some("xhigh")),
    ]
    .into_iter()
    .map(|(effort, std_wire, xh_wire)| ReasoningEffortRule {
        effort: effort.to_string(),
        standard_wire: std_wire.map(str::to_string),
        xhigh_wire: xh_wire.map(str::to_string),
    })
    .collect()
}

/// Strictly mutually-exclusive model capability rules (`table_engine::find_rule` requires unique hit).
fn ha_responses_model_patterns() -> Vec<ModelPatternRule> {
    vec![
        ModelPatternRule {
            contains_any: vec![
                "codex".into(),
                "gpt-6".into(),
                "gpt-5.2".into(),
                "gpt-5.3".into(),
                "gpt-5.4".into(),
            ],
            enabled: true,
            supports_xhigh: true,
        },
        ModelPatternRule {
            contains_any: vec![
                "gpt-3".into(),
                "gpt-4".into(),
                "gpt-5.0".into(),
                "gpt-5.1".into(),
                "gpt-5-".into(),
                "o1".into(),
                "o3".into(),
                "o4".into(),
            ],
            enabled: true,
            supports_xhigh: false,
        },
    ]
}

/// Constructs HumanAgent's cold wire-encoding policy table for the given protocol.
pub fn ha_wire_encode_policy(protocol: ProviderProtocol) -> WireEncodePolicyTable {
    match protocol {
        ProviderProtocol::Anthropic => WireEncodePolicyTable {
            protocol: WireProtocol::Anthropic,
            default_base_url: String::new(),
            default_instructions: String::new(),
            default_max_tokens: 4096,
            anthropic_version: "2023-06-01".to_string(),
            static_headers: Vec::new(),
            session_header_names: Vec::new(),
            sticky_turn_state_header: None,
            system_split_markers: vec![
                "\n## 工作区规则".to_string(),
                "\n## Workspace".to_string(),
            ],
            volatile_prefix_markers: vec![
                "<historical-checkpoints-reference>".to_string(),
                "<current-checkpoint-handoff".to_string(),
            ],
            ephemeral_tail_markers: vec!["[Turn ".to_string()],
            anthropic_thinking_budgets: ha_anthropic_thinking_budgets(),
            anthropic_thinking_model_patterns: vec![ModelPatternRule {
                contains_any: vec!["claude".to_string()],
                enabled: true,
                supports_xhigh: false,
            }],
            responses_reasoning_rules: Vec::new(),
            responses_reasoning_model_patterns: Vec::new(),
            encode_wire_tool_names: true,
        },
        ProviderProtocol::Responses => WireEncodePolicyTable {
            protocol: WireProtocol::Responses,
            default_base_url: String::new(),
            default_instructions: String::new(),
            default_max_tokens: 4096,
            anthropic_version: "2023-06-01".to_string(),
            static_headers: Vec::new(),
            session_header_names: vec!["session-id".to_string(), "x-session-id".to_string()],
            sticky_turn_state_header: Some("x-codex-turn-state".to_string()),
            system_split_markers: Vec::new(),
            volatile_prefix_markers: Vec::new(),
            ephemeral_tail_markers: Vec::new(),
            anthropic_thinking_budgets: Vec::new(),
            anthropic_thinking_model_patterns: Vec::new(),
            responses_reasoning_rules: ha_responses_reasoning_rules(),
            responses_reasoning_model_patterns: ha_responses_model_patterns(),
            encode_wire_tool_names: true,
        },
        ProviderProtocol::CodexResponses => WireEncodePolicyTable {
            protocol: WireProtocol::CodexResponses,
            default_base_url: "https://chatgpt.com/backend-api".to_string(),
            default_instructions: "You are HumanAgent.".to_string(),
            default_max_tokens: 4096,
            anthropic_version: "2023-06-01".to_string(),
            static_headers: vec![
                ("OpenAI-Beta".to_string(), "responses=experimental".to_string()),
                ("originator".to_string(), "pi".to_string()),
            ],
            session_header_names: vec![
                "session-id".to_string(),
                "thread-id".to_string(),
                "x-client-request-id".to_string(),
            ],
            sticky_turn_state_header: Some("x-codex-turn-state".to_string()),
            system_split_markers: Vec::new(),
            volatile_prefix_markers: Vec::new(),
            ephemeral_tail_markers: Vec::new(),
            anthropic_thinking_budgets: Vec::new(),
            anthropic_thinking_model_patterns: Vec::new(),
            responses_reasoning_rules: ha_responses_reasoning_rules(),
            responses_reasoning_model_patterns: Vec::new(),
            encode_wire_tool_names: true,
        },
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
        serde_json::to_vec(&ha_wire_encode_policy(protocol))
            .expect("static wire encode policy serializes")
    })
    .as_slice()
}

pub fn encode_wire_with_policy_wasm(
    policy: &WireEncodePolicyTable,
    wire_req: &WireEncodeRequest,
) -> Result<EncodedWireEnvelope, WasmChipError> {
    WIRE_ENCODE_CHIP_HOST.eval_json(policy, wire_req)
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
struct WireImageRef<'a> {
    mime_type: &'a str,
    data_url: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
struct WireToolCallRef<'a> {
    call_id: &'a str,
    name: &'a str,
    arguments: &'a BTreeMap<String, Value>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
struct WireMessageRef<'a> {
    role: WireRole,
    content: &'a str,
    images: Vec<WireImageRef<'a>>,
    tool_calls: Vec<WireToolCallRef<'a>>,
    tool_call_id: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
struct WireToolDefRef<'a> {
    name: &'a str,
    description: &'a str,
    parameters: &'a Value,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
struct WireEncodeRequestRef<'a> {
    base_url: &'a str,
    model: &'a str,
    stream: bool,
    max_tokens: u64,
    reasoning_effort: Option<&'a str>,
    static_prefix: Option<StaticPrefixInput>,
    messages: Vec<WireMessageRef<'a>>,
    tools: Vec<WireToolDefRef<'a>>,
    transient_nudge: Option<&'a str>,
    cache_key: Option<&'a str>,
    session_id: Option<&'a str>,
    previous_response_id: Option<&'a str>,
    turn_state: Option<&'a str>,
    instructions: Option<&'a str>,
    extra_headers: BTreeMap<String, String>,
    extra_params: Option<Value>,
}

fn wire_role(role: MessageRole) -> WireRole {
    match role {
        MessageRole::System => WireRole::System,
        MessageRole::User => WireRole::User,
        MessageRole::Assistant => WireRole::Assistant,
        MessageRole::Tool => WireRole::Tool,
    }
}

fn to_wire_message_ref(msg: &ModelMessage) -> WireMessageRef<'_> {
    WireMessageRef {
        role: wire_role(msg.role),
        content: &msg.content,
        images: msg
            .images
            .iter()
            .map(|img| WireImageRef {
                mime_type: &img.mime_type,
                data_url: &img.data_url,
            })
            .collect(),
        tool_calls: msg
            .tool_calls
            .iter()
            .map(|tc| WireToolCallRef {
                call_id: &tc.call_id,
                name: &tc.name,
                arguments: &tc.arguments,
            })
            .collect(),
        tool_call_id: msg.tool_call_id.as_deref(),
    }
}

/// Encodes an outbound `ModelRequest` via `inference-wire-encode-chip@0.1.0`,
/// first enforcing 1:1 tool-call pairing via `inference-hygiene-chip@0.1.0`.
/// Keeps provider API credentials strictly on the host side outside WASM linear memory.
pub fn encode_wire_request_wasm(
    req: &ModelRequest,
    turn_state: Option<&str>,
    codex_instructions: Option<&str>,
) -> Result<EncodedWireEnvelope, WasmChipError> {
    let msgs_cow = sanitize_pairing_cow(&req.messages)?;

    let mut extra_headers = req.endpoint.extra_headers.clone();
    if req.endpoint.protocol == ProviderProtocol::Responses
        && !extra_headers
            .keys()
            .any(|k| k.eq_ignore_ascii_case("x-routecodex-session-id"))
    {
        if let Some(rc_sid) = req.cache_key.as_deref().or(req.session_id.as_deref()) {
            extra_headers.insert("x-routecodex-session-id".to_string(), rc_sid.to_string());
        }
    }

    let wire_req = WireEncodeRequestRef {
        base_url: &req.endpoint.base_url,
        model: &req.endpoint.model,
        stream: req.stream,
        max_tokens: 0,
        reasoning_effort: req.endpoint.reasoning_effort.as_deref(),
        static_prefix: None,
        messages: msgs_cow.iter().map(to_wire_message_ref).collect(),
        tools: req
            .tools
            .iter()
            .map(|tool| WireToolDefRef {
                name: &tool.name,
                description: &tool.description,
                parameters: &tool.parameters,
            })
            .collect(),
        transient_nudge: None,
        cache_key: req.cache_key.as_deref(),
        session_id: req.session_id.as_deref(),
        previous_response_id: None,
        turn_state,
        instructions: codex_instructions,
        extra_headers,
        extra_params: None,
    };

    let table_bytes = cached_policy_bytes(req.endpoint.protocol);
    let input_bytes =
        serde_json::to_vec(&wire_req).map_err(|e| WasmChipError::Codec(e.to_string()))?;
    let out_bytes = WIRE_ENCODE_CHIP_HOST.eval_bytes(table_bytes, &input_bytes)?;
    let mut env: EncodedWireEnvelope =
        serde_json::from_slice(&out_bytes).map_err(|e| WasmChipError::Codec(e.to_string()))?;

    // Inject credentials on the host side so API secrets never enter WASM linear memory.
    if let Some(key) = req.endpoint.api_key.as_deref().filter(|k| !k.is_empty()) {
        match req.endpoint.protocol {
            ProviderProtocol::Anthropic => {
                if !env
                    .headers
                    .iter()
                    .any(|(k, _)| k.eq_ignore_ascii_case("x-api-key"))
                {
                    env.headers.push(("x-api-key".to_string(), key.to_string()));
                }
            }
            ProviderProtocol::Responses | ProviderProtocol::CodexResponses => {
                if !env
                    .headers
                    .iter()
                    .any(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                {
                    env.headers
                        .push(("authorization".to_string(), format!("Bearer {key}")));
                }
            }
        }
    }

    Ok(env)
}

/// Computes wire->internal tool-name mappings through `inference-wire-encode-chip@0.1.0`.
pub fn build_wire_tool_name_map_wasm(
    tools: &[ToolDefinition],
    messages: &[ModelMessage],
) -> Result<BTreeMap<String, String>, WasmChipError> {
    let req = WireEncodeRequest {
        base_url: "http://127.0.0.1".to_string(),
        model: "tool-map".to_string(),
        stream: false,
        max_tokens: 1,
        reasoning_effort: None,
        static_prefix: None,
        messages: messages.iter().map(to_wire_message).collect(),
        tools: tools.iter().map(to_wire_tool).collect(),
        transient_nudge: None,
        cache_key: None,
        session_id: None,
        previous_response_id: None,
        turn_state: None,
        instructions: None,
        extra_headers: BTreeMap::new(),
        extra_params: None,
    };
    let table_bytes = cached_policy_bytes(ProviderProtocol::Responses);
    let input_bytes = serde_json::to_vec(&req).map_err(|e| WasmChipError::Codec(e.to_string()))?;
    let out_bytes = WIRE_ENCODE_CHIP_HOST.eval_bytes(table_bytes, &input_bytes)?;
    let env: EncodedWireEnvelope =
        serde_json::from_slice(&out_bytes).map_err(|e| WasmChipError::Codec(e.to_string()))?;
    Ok(env.wire_to_internal_tools)
}
