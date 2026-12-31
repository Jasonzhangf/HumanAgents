//! Typed HumanAgent zero-copy bridge over native `inference-wire-encode-chip@0.2.0`.

use super::hygiene::sanitize_pairing_cow;
use super::native_wire_encode;
use super::runtime::{map_error_code, ChipWireProtocol, ChipWireRole, SealedChipHost, WasmChipError};
use ha_types::{ModelRequest, ProviderProtocol};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::collections::BTreeMap;

pub const WIRE_ENCODE_CHIP_ID: &str = "inference-wire-encode-chip";
pub const WIRE_ENCODE_CHIP_VERSION: &str = "0.2.0";

pub static WIRE_ENCODE_CHIP_HOST: SealedChipHost =
    SealedChipHost::new(WIRE_ENCODE_CHIP_ID, WIRE_ENCODE_CHIP_VERSION);

pub type WireProtocol = ChipWireProtocol;

fn default_max_tokens() -> u64 {
    4096
}
fn default_anthropic_version() -> String {
    "2023-06-01".to_string()
}
fn default_true() -> bool {
    true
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
    #[serde(default)]
    pub none_wire: Option<String>,
    #[serde(default)]
    pub minimal_wire: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ModelPatternRule {
    pub contains_any: Vec<String>,
    pub enabled: bool,
    #[serde(default)]
    pub supports_xhigh: bool,
    #[serde(default)]
    pub supports_none: bool,
    #[serde(default)]
    pub supports_minimal: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HeaderIdSource {
    SessionId,
    ConversationId,
    CacheKey,
    FreshRequestUuid,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct HeaderBindingRule {
    pub name: String,
    pub source: HeaderIdSource,
    #[serde(default)]
    pub fallback: Option<HeaderIdSource>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct WireEncodePolicyTable {
    pub protocol: WireProtocol,
    #[serde(default)]
    pub default_base_url: String,
    #[serde(default)]
    pub default_instructions: String,
    #[serde(default = "default_max_tokens")]
    pub default_max_tokens: u64,
    #[serde(default = "default_anthropic_version")]
    pub anthropic_version: String,
    #[serde(default)]
    pub static_headers: Vec<(String, String)>,
    #[serde(default)]
    pub header_bindings: Vec<HeaderBindingRule>,
    #[serde(default)]
    pub sticky_turn_state_header: Option<String>,
    #[serde(default)]
    pub system_split_markers: Vec<String>,
    #[serde(default)]
    pub volatile_prefix_markers: Vec<String>,
    #[serde(default)]
    pub ephemeral_tail_markers: Vec<String>,
    #[serde(default)]
    pub anthropic_thinking_budgets: Vec<ThinkingBudgetRule>,
    #[serde(default)]
    pub anthropic_thinking_model_patterns: Vec<ModelPatternRule>,
    #[serde(default)]
    pub responses_reasoning_rules: Vec<ReasoningEffortRule>,
    #[serde(default)]
    pub responses_reasoning_model_patterns: Vec<ModelPatternRule>,
    #[serde(default = "default_true")]
    pub encode_wire_tool_names: bool,
}

pub type WireRole = ChipWireRole;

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
        ("off", None, None, Some("none"), None),
        ("none", None, None, Some("none"), None),
        ("disabled", None, None, Some("none"), None),
        ("minimal", Some("low"), Some("low"), None, Some("minimal")),
        ("min", Some("low"), Some("low"), None, Some("minimal")),
        ("low", Some("low"), Some("low"), None, None),
        ("medium", Some("medium"), Some("medium"), None, None),
        ("med", Some("medium"), Some("medium"), None, None),
        ("high", Some("high"), Some("high"), None, None),
        ("xhigh", Some("high"), Some("xhigh"), None, None),
        ("max", Some("high"), Some("xhigh"), None, None),
    ]
    .into_iter()
    .map(|(effort, std_wire, xh_wire, none_wire, min_wire)| ReasoningEffortRule {
        effort: effort.to_string(),
        standard_wire: std_wire.map(str::to_string),
        xhigh_wire: xh_wire.map(str::to_string),
        none_wire: none_wire.map(str::to_string),
        minimal_wire: min_wire.map(str::to_string),
    })
    .collect()
}

/// Ordered model capability rules (`appsdk_table_engine::Mode::Ordered`: most specific first).
fn ha_responses_model_patterns() -> Vec<ModelPatternRule> {
    vec![
        ModelPatternRule {
            contains_any: vec![
                "codex".into(),
                "gpt-6".into(),
                "gpt-5.2".into(),
                "gpt-5.3".into(),
                "gpt-5.4".into(),
                "gpt-5.5".into(),
                "gpt-5.6".into(),
            ],
            enabled: true,
            supports_xhigh: true,
            supports_none: true,
            supports_minimal: true,
        },
        ModelPatternRule {
            contains_any: vec!["gpt-5.1".into()],
            enabled: true,
            supports_xhigh: false,
            supports_none: true,
            supports_minimal: true,
        },
        ModelPatternRule {
            contains_any: vec!["gpt-5.0".into(), "gpt-5-".into()],
            enabled: true,
            supports_xhigh: false,
            supports_none: false,
            supports_minimal: true,
        },
        ModelPatternRule {
            contains_any: vec![
                "gpt-3".into(),
                "gpt-4".into(),
                "o1".into(),
                "o3".into(),
                "o4".into(),
            ],
            enabled: true,
            supports_xhigh: false,
            supports_none: false,
            supports_minimal: false,
        },
        ModelPatternRule {
            contains_any: vec!["deepseek".into()],
            enabled: true,
            supports_xhigh: false,
            supports_none: true,
            supports_minimal: false,
        },
        ModelPatternRule {
            contains_any: vec![
                "qwen".into(),
                "glm".into(),
                "kimi".into(),
                "minimax".into(),
            ],
            enabled: true,
            supports_xhigh: false,
            supports_none: true,
            supports_minimal: false,
        },
        ModelPatternRule {
            contains_any: vec!["gpt-5".into(), "auto".into()],
            enabled: true,
            supports_xhigh: true,
            supports_none: true,
            supports_minimal: true,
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
    "\n## Role Instructions",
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
    "<boot-recovery-notice",
    "<intake-context-reference",
    "<historical-checkpoints-reference>",
    "<checkpoint-pointer",
    "<goal-patch-pointer",
    "<current-checkpoint-handoff",
    "<inflight-project-tasks",
    "<live-children",
    "<goal-update-check>",
    "<global-ceo-situation-digest>",
    "<charter-exploration-nudge projectId=",
];

const EPHEMERAL_TAIL_MARKER_LIST: &[&str] = &[
    crate::fsm::turn_fsm_op::EMPTY_RESPONSE_NUDGE_TEXT,
    crate::fsm::turn_fsm_op::EXPLICIT_EXIT_NUDGE_TEXT,
    crate::fsm::turn_fsm_op::NON_EXPLICIT_EXIT_NUDGE_TEXT,
    "<checkpoint-resume",
    "<boot-recovery-notice",
    "<step-clock-anchor>",
    "<turn-telemetry>",
    "<inflight-project-tasks",
    "<live-children",
    "<goal-update-check>",
    "<global-ceo-situation-digest>",
    "<charter-exploration-nudge projectId=",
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
        "\n## Role Instructions"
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

fn ha_system_split_markers() -> Vec<String> {
    SYSTEM_SPLIT_MARKER_LIST.iter().map(|s| (*s).to_string()).collect()
}

fn ha_volatile_prefix_markers() -> Vec<String> {
    VOLATILE_PREFIX_MARKER_LIST.iter().map(|s| (*s).to_string()).collect()
}

fn ha_ephemeral_tail_markers() -> Vec<String> {
    EPHEMERAL_TAIL_MARKER_LIST.iter().map(|s| (*s).to_string()).collect()
}

fn binding(
    name: &str,
    source: HeaderIdSource,
    fallback: Option<HeaderIdSource>,
) -> HeaderBindingRule {
    HeaderBindingRule {
        name: name.to_string(),
        source,
        fallback,
    }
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
            header_bindings: vec![
                binding("x-session-id", HeaderIdSource::SessionId, None),
                binding("x-conversation-id", HeaderIdSource::ConversationId, None),
                binding(
                    "x-routecodex-session-id",
                    HeaderIdSource::CacheKey,
                    Some(HeaderIdSource::SessionId),
                ),
            ],
            sticky_turn_state_header: None,
            system_split_markers: ha_system_split_markers(),
            volatile_prefix_markers: ha_volatile_prefix_markers(),
            ephemeral_tail_markers: ha_ephemeral_tail_markers(),
            anthropic_thinking_budgets: ha_anthropic_thinking_budgets(),
            anthropic_thinking_model_patterns: vec![ModelPatternRule {
                contains_any: vec!["claude".to_string()],
                enabled: true,
                supports_xhigh: false,
                supports_none: false,
                supports_minimal: false,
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
            header_bindings: vec![
                binding("session-id", HeaderIdSource::SessionId, None),
                binding("x-session-id", HeaderIdSource::SessionId, None),
                binding("x-conversation-id", HeaderIdSource::ConversationId, None),
                binding(
                    "x-routecodex-session-id",
                    HeaderIdSource::CacheKey,
                    Some(HeaderIdSource::SessionId),
                ),
            ],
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
            header_bindings: vec![
                binding(
                    "session-id",
                    HeaderIdSource::CacheKey,
                    Some(HeaderIdSource::SessionId),
                ),
                binding(
                    "thread-id",
                    HeaderIdSource::ConversationId,
                    Some(HeaderIdSource::SessionId),
                ),
                binding(
                    "x-client-request-id",
                    HeaderIdSource::FreshRequestUuid,
                    None,
                ),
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
            header_bindings: vec![
                binding("session-id", HeaderIdSource::SessionId, None),
                binding("x-session-id", HeaderIdSource::SessionId, None),
                binding("x-conversation-id", HeaderIdSource::ConversationId, None),
                binding(
                    "x-routecodex-session-id",
                    HeaderIdSource::CacheKey,
                    Some(HeaderIdSource::SessionId),
                ),
            ],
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

/// Encodes an outbound `ModelRequest` directly in zero-copy native Rust via
/// `inference-wire-encode-chip@0.2.0`, first enforcing 1:1 tool-call pairing via
/// `inference-hygiene-chip@0.1.0`.
pub fn encode_wire_request_wasm(
    req: &ModelRequest,
    turn_state: Option<&str>,
    codex_instructions: Option<&str>,
) -> Result<EncodedWireEnvelope, WasmChipError> {
    let msgs_cow = sanitize_pairing_cow(&req.messages)?;

    let policy = ha_wire_encode_policy(req.endpoint.protocol);
    let mut env = native_wire_encode::encode_wire_request_native(
        &policy,
        req,
        msgs_cow.as_ref(),
        turn_state,
        codex_instructions,
    )
    .map_err(map_error_code)?;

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
