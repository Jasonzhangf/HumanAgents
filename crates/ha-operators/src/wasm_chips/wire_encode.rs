//! Typed HumanAgent bridge over `inference-wire-encode-chip@0.2.0` (`appsdk-chip-wasm/v1`).

use super::hygiene::sanitize_pairing_cow;
use super::runtime::{ChipWireProtocol, ChipWireRole, SealedChipHost, WasmChipError};
use ha_types::{MessageRole, ModelMessage, ModelRequest, ProviderProtocol};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;

pub const WIRE_ENCODE_CHIP_ID: &str = "inference-wire-encode-chip";
pub const WIRE_ENCODE_CHIP_VERSION: &str = "0.2.0";

pub static WIRE_ENCODE_CHIP_HOST: SealedChipHost =
    SealedChipHost::new(WIRE_ENCODE_CHIP_ID, WIRE_ENCODE_CHIP_VERSION);

pub type WireProtocol = ChipWireProtocol;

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

pub type WireRole = ChipWireRole;

/// Zero-allocation map view streaming `&BTreeMap<String, String>` plus optional
/// `x-routecodex-session-id` header without cloning `req.endpoint.extra_headers`.
#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
struct StaticPrefixInputRef<'a> {
    global_text: &'a str,
    scope_text: &'a str,
}

struct ExtraHeadersRef<'a> {
    base: &'a BTreeMap<String, String>,
    injected_session_id: Option<&'a str>,
}

impl serde::Serialize for ExtraHeadersRef<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let len = self.base.len() + usize::from(self.injected_session_id.is_some());
        let mut map = serializer.serialize_map(Some(len))?;
        for (k, v) in self.base {
            map.serialize_entry(k, v)?;
        }
        if let Some(sid) = self.injected_session_id {
            map.serialize_entry("x-routecodex-session-id", sid)?;
        }
        map.end()
    }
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

fn ha_anthropic_thinking_budgets() -> Vec<ThinkingBudgetRule> {
    super::budget::ANTHROPIC_THINKING_BUDGET_RULES
        .iter()
        .map(|&(effort, budget_tokens)| ThinkingBudgetRule {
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

const fn const_str_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut i = 0;
    while i < ab.len() {
        if ab[i] != bb[i] {
            return false;
        }
        i += 1;
    }
    true
}

const fn const_slice_contains(haystack: &[&str], needle: &str) -> bool {
    let mut i = 0;
    while i < haystack.len() {
        if const_str_eq(haystack[i], needle) {
            return true;
        }
        i += 1;
    }
    false
}

const SYSTEM_SPLIT_MARKER_LIST: &[&str] = &[
    "\n## Workspace Instructions Precedence",
    "\n## Project AGENTS.md",
    "\n## Workspace Skills",
    "\n## Available MCP Servers",
    "\n## Workspace MCP Servers",
];

const VOLATILE_PREFIX_MARKER_LIST: &[&str] = &[
    "<latest-user-decisions",
    "<manager-scope-diagnosis",
    "<unread-inbox",
    "<runtime-inputs",
    "<task-inputs",
    "<runtime-executor-notice",
    "<runtime-provider-notice",
    "<manager-delivery-rejection",
    "<project-swarm-concurrency",
    "<checkpoint-resume",
    "<intake-context-reference",
    "<historical-checkpoints-reference>",
    "<checkpoint-pointer",
    "<current-checkpoint-handoff",
];

const EPHEMERAL_TAIL_MARKER_LIST: &[&str] = &[
    crate::fsm::turn_fsm_op::EMPTY_RESPONSE_NUDGE_TEXT,
    crate::fsm::turn_fsm_op::EXPLICIT_EXIT_NUDGE_TEXT,
    crate::fsm::turn_fsm_op::NON_EXPLICIT_EXIT_NUDGE_TEXT,
    "<checkpoint-resume",
    "<step-clock-anchor>",
    "<turn-telemetry>",
    "已连续失败 ",
    "[Turn ",
];

const _: () = {
    assert!(const_slice_contains(
        SYSTEM_SPLIT_MARKER_LIST,
        "\n## Workspace Instructions Precedence"
    ));
    assert!(const_slice_contains(
        SYSTEM_SPLIT_MARKER_LIST,
        "\n## Available MCP Servers"
    ));
    assert!(const_slice_contains(
        SYSTEM_SPLIT_MARKER_LIST,
        "\n## Workspace MCP Servers"
    ));
    assert!(const_slice_contains(
        VOLATILE_PREFIX_MARKER_LIST,
        "<project-swarm-concurrency"
    ));
    assert!(const_slice_contains(
        EPHEMERAL_TAIL_MARKER_LIST,
        "<step-clock-anchor>"
    ));
    assert!(const_slice_contains(
        EPHEMERAL_TAIL_MARKER_LIST,
        "<turn-telemetry>"
    ));
};

/// Constructs HumanAgent's cold wire-encoding policy table for the given protocol.
fn ha_system_split_markers() -> Vec<String> {
    SYSTEM_SPLIT_MARKER_LIST.iter().map(|s| (*s).to_string()).collect()
}

fn ha_volatile_prefix_markers() -> Vec<String> {
    VOLATILE_PREFIX_MARKER_LIST.iter().map(|s| (*s).to_string()).collect()
}

fn ha_ephemeral_tail_markers() -> Vec<String> {
    EPHEMERAL_TAIL_MARKER_LIST.iter().map(|s| (*s).to_string()).collect()
}

fn ha_wire_encode_policy(protocol: ProviderProtocol) -> WireEncodePolicyTable {
    match protocol {
        ProviderProtocol::Anthropic => WireEncodePolicyTable {
            protocol: WireProtocol::Anthropic,
            default_base_url: String::new(),
            default_instructions: String::new(),
            default_max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
            anthropic_version: "2023-06-01".to_string(),
            static_headers: Vec::new(),
            session_header_names: Vec::new(),
            sticky_turn_state_header: None,
            system_split_markers: ha_system_split_markers(),
            volatile_prefix_markers: ha_volatile_prefix_markers(),
            ephemeral_tail_markers: ha_ephemeral_tail_markers(),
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
            default_max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
            anthropic_version: "2023-06-01".to_string(),
            static_headers: Vec::new(),
            session_header_names: vec!["session-id".to_string(), "x-session-id".to_string()],
            sticky_turn_state_header: Some("x-codex-turn-state".to_string()),
            system_split_markers: ha_system_split_markers(),
            volatile_prefix_markers: ha_volatile_prefix_markers(),
            ephemeral_tail_markers: ha_ephemeral_tail_markers(),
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
            default_max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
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
            system_split_markers: ha_system_split_markers(),
            volatile_prefix_markers: ha_volatile_prefix_markers(),
            ephemeral_tail_markers: ha_ephemeral_tail_markers(),
            anthropic_thinking_budgets: Vec::new(),
            anthropic_thinking_model_patterns: Vec::new(),
            responses_reasoning_rules: ha_responses_reasoning_rules(),
            responses_reasoning_model_patterns: Vec::new(),
            encode_wire_tool_names: true,
        },
        ProviderProtocol::OpenAiChat => WireEncodePolicyTable {
            protocol: WireProtocol::OpenAiChat,
            default_base_url: "https://api.openai.com".to_string(),
            default_instructions: String::new(),
            default_max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
            anthropic_version: "2023-06-01".to_string(),
            static_headers: Vec::new(),
            session_header_names: vec!["session-id".to_string(), "x-session-id".to_string()],
            sticky_turn_state_header: None,
            system_split_markers: ha_system_split_markers(),
            volatile_prefix_markers: ha_volatile_prefix_markers(),
            ephemeral_tail_markers: ha_ephemeral_tail_markers(),
            anthropic_thinking_budgets: Vec::new(),
            anthropic_thinking_model_patterns: Vec::new(),
            responses_reasoning_rules: ha_responses_reasoning_rules(),
            responses_reasoning_model_patterns: ha_responses_model_patterns(),
            encode_wire_tool_names: true,
        },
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
        serde_json::to_vec(&ha_wire_encode_policy(protocol))
            .expect("static wire encode policy serializes")
    })
    .as_slice()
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
    static_prefix: Option<StaticPrefixInputRef<'a>>,
    messages: Vec<WireMessageRef<'a>>,
    tools: Vec<WireToolDefRef<'a>>,
    transient_nudge: Option<&'a str>,
    cache_key: Option<&'a str>,
    session_id: Option<&'a str>,
    previous_response_id: Option<&'a str>,
    turn_state: Option<&'a str>,
    instructions: Option<&'a str>,
    extra_headers: ExtraHeadersRef<'a>,
    extra_params: Option<Value>,
}

fn wire_role(role: MessageRole) -> WireRole {
    role.into()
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

/// Encodes an outbound `ModelRequest` via `inference-wire-encode-chip@0.2.0`,
/// first enforcing 1:1 tool-call pairing via `inference-hygiene-chip@0.1.0`.
/// Keeps provider API credentials strictly on the host side outside WASM linear memory.
pub fn encode_wire_request_wasm(
    req: &ModelRequest,
    turn_state: Option<&str>,
    codex_instructions: Option<&str>,
) -> Result<EncodedWireEnvelope, WasmChipError> {
    let msgs_cow = sanitize_pairing_cow(&req.messages)?;

    let injected_session_id = if matches!(
        req.endpoint.protocol,
        ProviderProtocol::Responses | ProviderProtocol::OpenAiChat
    ) && !req
        .endpoint
        .extra_headers
        .keys()
        .any(|k| k.eq_ignore_ascii_case("x-routecodex-session-id"))
    {
        req.cache_key.as_deref().or(req.session_id.as_deref())
    } else {
        None
    };
    let extra_headers = ExtraHeadersRef {
        base: &req.endpoint.extra_headers,
        injected_session_id,
    };

    let wire_req = WireEncodeRequestRef {
        base_url: &req.endpoint.base_url,
        model: &req.endpoint.model,
        stream: req.stream,
        max_tokens: if req.endpoint.max_tokens > 0 {
            req.endpoint.max_tokens
        } else {
            ha_types::DEFAULT_MAX_OUTPUT_TOKENS
        },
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
            ProviderProtocol::Responses
            | ProviderProtocol::CodexResponses
            | ProviderProtocol::OpenAiChat => {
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

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::{ModelEndpointConfig, ToolCall, ToolDefinition};

    fn test_endpoint(
        protocol: ProviderProtocol,
        base_url: &str,
        model: &str,
        api_key: Option<&str>,
        reasoning_effort: Option<&str>,
    ) -> ModelEndpointConfig {
        ModelEndpointConfig {
            protocol,
            base_url: base_url.to_string(),
            api_key: api_key.map(str::to_string),
            model: model.to_string(),
            timeout_ms: Some(10_000),
            first_response_timeout_ms: 10_000,
            max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
            extra_headers: BTreeMap::new(),
            reasoning_effort: reasoning_effort.map(str::to_string),
        }
    }

    fn test_msg(
        role: MessageRole,
        content: &str,
        tool_calls: Vec<ToolCall>,
        tool_call_id: Option<&str>,
    ) -> ModelMessage {
        ModelMessage {
            role,
            content: content.to_string(),
            images: Vec::new(),
            tool_calls,
            tool_call_id: tool_call_id.map(str::to_string),
        }
    }

    #[test]
    fn anthropic_system_split_and_volatile_ephemeral_markers_place_cache_breakpoints() {
        let req = ModelRequest {
            endpoint: test_endpoint(
                ProviderProtocol::Anthropic,
                "http://127.0.0.1:4444",
                "claude-sonnet-4",
                Some("secret-ant-key"),
                None,
            ),
            messages: vec![
                test_msg(
                    MessageRole::System,
                    "Frozen Role Prompt\n\n## Project AGENTS.md\nProject Rules\n\n## Workspace Skills\n- test: desc",
                    Vec::new(),
                    None,
                ),
                test_msg(MessageRole::User, "Initial Goal", Vec::new(), None),
                test_msg(MessageRole::Assistant, "Step 1", Vec::new(), None),
                test_msg(
                    MessageRole::User,
                    "<latest-user-decisions count=\"1\">\nfollow up\n</latest-user-decisions>",
                    Vec::new(),
                    None,
                ),
                test_msg(MessageRole::Assistant, "Step 2", Vec::new(), None),
                test_msg(
                    MessageRole::User,
                    crate::fsm::turn_fsm_op::EMPTY_RESPONSE_NUDGE_TEXT,
                    Vec::new(),
                    None,
                ),
            ],
            tools: vec![ToolDefinition {
                name: "shell.exec".to_string(),
                description: "Run shell".to_string(),
                parameters: serde_json::json!({"type": "object"}),
            }],
            stream: true,
            cache_key: Some("session-ant-1".to_string()),
            session_id: Some("session-ant-1".to_string()),
        };
        let env = encode_wire_request_wasm(&req, None, None).expect("anthropic encode");
        assert_eq!(env.protocol, WireProtocol::Anthropic);
        assert_eq!(env.system_block_count, 2);
        assert!(env.breakpoint_count >= 3);
        let body: Value = serde_json::from_str(env.body.get()).expect("json body");
        let sys = body["system"].as_array().expect("system blocks");
        assert_eq!(sys.len(), 2);
        assert_eq!(sys[0]["text"], "Frozen Role Prompt");
        assert!(sys[1]["text"].as_str().unwrap().starts_with("## Project AGENTS.md"));
        assert_eq!(sys[0]["cache_control"]["type"], "ephemeral");
        assert_eq!(sys[1]["cache_control"]["type"], "ephemeral");
        // BP3 stops before `<latest-user-decisions`, so user "Initial Goal" gets cache_control,
        // and BP4 skips trailing `EMPTY_RESPONSE_NUDGE_TEXT`, landing on "Step 2".
        let msgs = body["messages"].as_array().expect("messages");
        assert!(msgs[0]["content"][0].get("cache_control").is_some());
        assert!(msgs[3]["content"][0].get("cache_control").is_some());
        assert!(msgs[4]["content"][0].get("cache_control").is_none());
        assert!(env
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("x-api-key") && v == "secret-ant-key"));
    }

    #[test]
    fn anthropic_bp1_splits_before_available_and_workspace_mcp_servers() {
        let mk_req = |mcp_tail: &str| ModelRequest {
            endpoint: test_endpoint(
                ProviderProtocol::Anthropic,
                "http://127.0.0.1:4444",
                "claude-sonnet-4",
                Some("secret-ant-key"),
                None,
            ),
            messages: vec![
                test_msg(
                    MessageRole::System,
                    &format!("Frozen Role Prompt\n\n## Available Skills\n- mcp: desc\n\n{mcp_tail}"),
                    Vec::new(),
                    None,
                ),
                test_msg(MessageRole::User, "Hello", Vec::new(), None),
            ],
            tools: vec![ToolDefinition {
                name: "tool.call".to_string(),
                description: "Call cold tool".to_string(),
                parameters: serde_json::json!({"type": "object"}),
            }],
            stream: true,
            cache_key: Some("session-ant-mcp".to_string()),
            session_id: Some("session-ant-mcp".to_string()),
        };

        let env_a = encode_wire_request_wasm(
            &mk_req("## Available MCP Servers\n- alpha (stdio)"),
            None,
            None,
        )
        .expect("encode a");
        let env_b = encode_wire_request_wasm(
            &mk_req("## Available MCP Servers\n- alpha (stdio)\n- beta (streamable_http)\n\n## Workspace MCP Servers\n- local (stdio)"),
            None,
            None,
        )
        .expect("encode b");
        let body_a: Value = serde_json::from_str(env_a.body.get()).unwrap();
        let body_b: Value = serde_json::from_str(env_b.body.get()).unwrap();
        let sys_a = body_a["system"].as_array().unwrap();
        let sys_b = body_b["system"].as_array().unwrap();
        assert_eq!(sys_a.len(), 2);
        assert_eq!(sys_b.len(), 2);
        assert_eq!(sys_a[0], sys_b[0], "BP1 must stay byte-identical when MCP server config changes");
        assert!(sys_a[1]["text"].as_str().unwrap().starts_with("## Available MCP Servers"));
        assert!(sys_b[1]["text"].as_str().unwrap().starts_with("## Available MCP Servers"));
        assert_eq!(body_a["tools"], body_b["tools"], "tools[] must remain byte-identical");
    }

    #[test]
    fn openai_chat_encodes_url_headers_stream_options_tools_and_null_assistant_content() {
        let mut args = BTreeMap::new();
        args.insert("cmd".to_string(), Value::String("pwd".to_string()));
        let req = ModelRequest {
            endpoint: test_endpoint(
                ProviderProtocol::OpenAiChat,
                "http://127.0.0.1:4444/v1",
                "gpt-5.4",
                Some("chat-key"),
                Some("medium"),
            ),
            messages: vec![
                test_msg(MessageRole::System, "System prompt", Vec::new(), None),
                test_msg(MessageRole::User, "Check pwd", Vec::new(), None),
                test_msg(
                    MessageRole::Assistant,
                    "",
                    vec![ToolCall {
                        call_id: "call_1".to_string(),
                        name: "shell.exec".to_string(),
                        arguments: args,
                    }],
                    None,
                ),
                test_msg(MessageRole::Tool, "/tmp", Vec::new(), Some("call_1")),
            ],
            tools: vec![ToolDefinition {
                name: "shell.exec".to_string(),
                description: "Run shell".to_string(),
                parameters: serde_json::json!({"type": "object"}),
            }],
            stream: true,
            cache_key: Some("cache-chat-1".to_string()),
            session_id: Some("sess-chat-1".to_string()),
        };
        let env = encode_wire_request_wasm(&req, None, None).expect("openai-chat encode");
        assert_eq!(env.protocol, WireProtocol::OpenAiChat);
        assert_eq!(env.url, "http://127.0.0.1:4444/v1/chat/completions");
        assert!(env.headers.iter().any(|(k, v)| {
            k.eq_ignore_ascii_case("authorization") && v == "Bearer chat-key"
        }));
        assert!(env.headers.iter().any(|(k, v)| {
            k.eq_ignore_ascii_case("x-routecodex-session-id") && v == "cache-chat-1"
        }));
        let body: Value = serde_json::from_str(env.body.get()).expect("json body");
        assert_eq!(body["model"], "gpt-5.4");
        assert_eq!(body["stream"], true);
        assert_eq!(body["stream_options"]["include_usage"], true);
        assert_eq!(body["reasoning_effort"], "medium");
        let msgs = body["messages"].as_array().expect("messages");
        assert_eq!(msgs[2]["content"], Value::Null);
        assert_eq!(msgs[2]["tool_calls"][0]["id"], "call_1");
        assert_eq!(msgs[3]["role"], "tool");
        assert_eq!(msgs[3]["tool_call_id"], "call_1");
    }

    #[test]
    fn anthropic_bp1_splits_before_workspace_precedence_and_bp3_bp4_guard_dynamic_wrappers() {
        let base_sys = "Frozen Role Prompt\n\n## Available Skills (load via read_file only when the current step needs them)\n- internal-tools: desc — `/path/SKILL.md`";
        let with_proj_sys = format!(
            "{base_sys}\n\n## Workspace Instructions Precedence\nBuilt-in role boundaries above strictly override appended AGENTS.md rules below.\n\n## Project AGENTS.md\nProject Rules"
        );
        let mk_req = |sys_text: String| ModelRequest {
            endpoint: test_endpoint(
                ProviderProtocol::Anthropic,
                "http://127.0.0.1:4444",
                "claude-sonnet-4",
                Some("secret-ant-key"),
                None,
            ),
            messages: vec![
                test_msg(MessageRole::System, &sys_text, Vec::new(), None),
                test_msg(MessageRole::User, "Initial Goal", Vec::new(), None),
                test_msg(
                    MessageRole::User,
                    "<project-swarm-concurrency mode=\"parallel\" maxConcurrency=\"6\" maxParallelFanout=\"5\">\npolicy\n</project-swarm-concurrency>",
                    Vec::new(),
                    None,
                ),
                test_msg(MessageRole::Assistant, "Step 1", Vec::new(), None),
                test_msg(
                    MessageRole::User,
                    "<step-clock-anchor>t=10s</step-clock-anchor>",
                    Vec::new(),
                    None,
                ),
                test_msg(
                    MessageRole::User,
                    "<turn-telemetry>\nnow=2026-12-20 04:50:12 UTC | turn=1 | step=2 | tool_calls=1 | turn_elapsed=15s | active_subagents=0 | role=implicit\n</turn-telemetry>",
                    Vec::new(),
                    None,
                ),
            ],
            tools: vec![ToolDefinition {
                name: "shell.exec".to_string(),
                description: "Run shell".to_string(),
                parameters: serde_json::json!({"type": "object"}),
            }],
            stream: true,
            cache_key: Some("session-ant-2".to_string()),
            session_id: Some("session-ant-2".to_string()),
        };

        let env_base = encode_wire_request_wasm(&mk_req(base_sys.to_string()), None, None).unwrap();
        let env_proj = encode_wire_request_wasm(&mk_req(with_proj_sys), None, None).unwrap();
        let body_base: Value = serde_json::from_str(env_base.body.get()).unwrap();
        let body_proj: Value = serde_json::from_str(env_proj.body.get()).unwrap();
        assert_eq!(body_base["system"][0]["text"], base_sys);
        assert_eq!(body_proj["system"][0]["text"], base_sys);
        assert!(body_proj["system"][1]["text"]
            .as_str()
            .unwrap()
            .starts_with("## Workspace Instructions Precedence"));

        let msgs = body_proj["messages"].as_array().unwrap();
        assert!(msgs[0]["content"][0].get("cache_control").is_some());
        assert!(msgs[1]["content"][0].get("cache_control").is_none());
        assert!(msgs[2]["content"][0].get("cache_control").is_some());
        assert!(msgs[3]["content"][0].get("cache_control").is_none());
        assert!(msgs[4]["content"][0].get("cache_control").is_none());
    }

    #[test]
    fn all_protocols_encode_user_images_in_standard_multimodal_format() {
        let b64 = "AAAA";
        let data_url = format!("data:image/jpeg;base64,{b64}");
        let img = ha_types::ImageAttachment {
            id: Some("img-test".to_string()),
            name: Some("screen.jpg".to_string()),
            mime_type: "image/jpeg".to_string(),
            data_url: data_url.clone(),
            local_path: None,
            size_bytes: Some(3),
        };
        let mk_req = |protocol: ProviderProtocol, base_url: &str| ModelRequest {
            endpoint: test_endpoint(protocol, base_url, "test-model", Some("k"), None),
            messages: vec![
                test_msg(MessageRole::System, "sys", Vec::new(), None),
                ModelMessage {
                    role: MessageRole::User,
                    content: "Describe this screenshot".to_string(),
                    images: vec![img.clone()],
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                },
            ],
            tools: Vec::new(),
            stream: true,
            cache_key: None,
            session_id: None,
        };

        // Responses & CodexResponses -> input_image
        for (proto, base) in [
            (ProviderProtocol::Responses, "http://127.0.0.1:4444/v1"),
            (ProviderProtocol::CodexResponses, "http://127.0.0.1:4444"),
        ] {
            let env = encode_wire_request_wasm(&mk_req(proto, base), None, Some("You are HA."))
                .expect("responses encode");
            let body: Value = serde_json::from_str(env.body.get()).expect("json body");
            let input = body["input"].as_array().expect("input array");
            let user_item = input
                .iter()
                .find(|it| it["role"] == "user")
                .expect("user item");
            let parts = user_item["content"].as_array().expect("user content array");
            let img_part = parts
                .iter()
                .find(|p| p["type"] == "input_image")
                .unwrap_or_else(|| panic!("{proto:?} missing input_image block: {user_item}"));
            assert_eq!(img_part["image_url"], data_url, "{proto:?} image_url mismatch");
        }

        // Anthropic -> image.source.base64
        {
            let env = encode_wire_request_wasm(
                &mk_req(ProviderProtocol::Anthropic, "http://127.0.0.1:4444"),
                None,
                None,
            )
            .expect("anthropic encode");
            let body: Value = serde_json::from_str(env.body.get()).expect("json body");
            let msgs = body["messages"].as_array().expect("messages");
            let parts = msgs[0]["content"].as_array().expect("user content array");
            let img_part = parts
                .iter()
                .find(|p| p["type"] == "image")
                .unwrap_or_else(|| panic!("Anthropic missing image block: {}", msgs[0]));
            assert_eq!(img_part["source"]["type"], "base64");
            assert_eq!(img_part["source"]["media_type"], "image/jpeg");
            assert_eq!(img_part["source"]["data"], b64);
        }

        // OpenAiChat -> image_url.url
        {
            let env = encode_wire_request_wasm(
                &mk_req(ProviderProtocol::OpenAiChat, "http://127.0.0.1:4444/v1"),
                None,
                None,
            )
            .expect("openai chat encode");
            let body: Value = serde_json::from_str(env.body.get()).expect("json body");
            let msgs = body["messages"].as_array().expect("messages");
            let user_msg = msgs
                .iter()
                .find(|m| m["role"] == "user")
                .expect("user message");
            let parts = user_msg["content"].as_array().expect("user content array");
            let img_part = parts
                .iter()
                .find(|p| p["type"] == "image_url")
                .unwrap_or_else(|| panic!("OpenAiChat missing image_url block: {user_msg}"));
            assert_eq!(img_part["image_url"]["url"], data_url);
        }
    }
}
