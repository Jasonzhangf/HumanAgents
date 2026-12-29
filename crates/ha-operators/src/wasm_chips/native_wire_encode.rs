//! Native zero-copy Rust port of `inference-wire-encode-chip@0.2.0` (`appsdk` rev `98423b0`).
//! Zero host imports, zero I/O, pure native Rust. Table-driven via `appsdk_table_engine`.

use super::runtime::{ChipWireProtocol as WireProtocol, ChipWireRole as WireRole};
use super::wire_encode::{
    EncodedWireEnvelope, HeaderIdSource, ModelPatternRule, WireEncodePolicyTable,
};
use appsdk_table_engine::find_rule;
use ha_types::{ImageAttachment, MessageRole, ModelMessage, ModelRequest, ToolCall, ToolDefinition};
use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Write};

pub const ERR_INVALID_TABLE: i64 = -2;
pub const ERR_INVALID_INPUT: i64 = -3;
pub const ERR_RULE_REFUSED: i64 = -5;

const MAX_ANTHROPIC_BREAKPOINTS: usize = 4;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
struct WireImageOwned {
    #[serde(default)]
    mime_type: String,
    #[serde(default)]
    data_url: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
struct WireToolCallOwned {
    call_id: String,
    name: String,
    #[serde(default)]
    arguments: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
struct WireMessageOwned {
    role: WireRole,
    #[serde(default)]
    content: String,
    #[serde(default)]
    images: Vec<WireImageOwned>,
    #[serde(default)]
    tool_calls: Vec<WireToolCallOwned>,
    #[serde(default)]
    tool_call_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
struct WireToolDefOwned {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    parameters: Value,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
struct StaticPrefixInputOwned {
    #[serde(default)]
    global_text: String,
    #[serde(default)]
    scope_text: String,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
struct WireEncodeRequestOwned {
    #[serde(default)]
    base_url: String,
    model: String,
    #[serde(default = "default_true")]
    stream: bool,
    #[serde(default)]
    max_tokens: u64,
    #[serde(default)]
    reasoning_effort: Option<String>,
    #[serde(default)]
    static_prefix: Option<StaticPrefixInputOwned>,
    #[serde(default)]
    messages: Vec<WireMessageOwned>,
    #[serde(default)]
    tools: Vec<WireToolDefOwned>,
    #[serde(default)]
    transient_nudge: Option<String>,
    #[serde(default)]
    cache_key: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    conversation_id: Option<String>,
    #[serde(default)]
    send_prompt_cache_key: Option<bool>,
    #[serde(default)]
    prompt_cache_retention: Option<String>,
    #[serde(default)]
    anthropic_cache_ttl: Option<String>,
    #[serde(default)]
    previous_response_id: Option<String>,
    #[serde(default)]
    turn_state: Option<String>,
    #[serde(default)]
    instructions: Option<String>,
    #[serde(default)]
    extra_headers: BTreeMap<String, String>,
    #[serde(default)]
    extra_params: Option<Value>,
}

/// Borrowed view traits so both `ModelRequest` (zero-copy hot path) and `eval_bytes`
/// JSON inputs share one exact encoding circuit without cloning messages, tools, or headers.
trait ImageView {
    fn mime_type(&self) -> &str;
    fn data_url(&self) -> &str;
}

trait ToolCallView {
    fn call_id(&self) -> &str;
    fn name(&self) -> &str;
    fn arguments(&self) -> &BTreeMap<String, Value>;
}

trait MessageView {
    type Image: ImageView;
    type Call: ToolCallView;
    fn wire_role(&self) -> WireRole;
    fn content(&self) -> &str;
    fn images(&self) -> &[Self::Image];
    fn tool_calls(&self) -> &[Self::Call];
    fn tool_call_id(&self) -> Option<&str>;
}

trait ToolDefView {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn parameters(&self) -> &Value;
}

impl ImageView for WireImageOwned {
    fn mime_type(&self) -> &str {
        &self.mime_type
    }
    fn data_url(&self) -> &str {
        &self.data_url
    }
}

impl ToolCallView for WireToolCallOwned {
    fn call_id(&self) -> &str {
        &self.call_id
    }
    fn name(&self) -> &str {
        &self.name
    }
    fn arguments(&self) -> &BTreeMap<String, Value> {
        &self.arguments
    }
}

impl MessageView for WireMessageOwned {
    type Image = WireImageOwned;
    type Call = WireToolCallOwned;
    fn wire_role(&self) -> WireRole {
        self.role
    }
    fn content(&self) -> &str {
        &self.content
    }
    fn images(&self) -> &[Self::Image] {
        &self.images
    }
    fn tool_calls(&self) -> &[Self::Call] {
        &self.tool_calls
    }
    fn tool_call_id(&self) -> Option<&str> {
        self.tool_call_id.as_deref()
    }
}

impl ToolDefView for WireToolDefOwned {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters(&self) -> &Value {
        &self.parameters
    }
}

impl ImageView for ImageAttachment {
    fn mime_type(&self) -> &str {
        &self.mime_type
    }
    fn data_url(&self) -> &str {
        &self.data_url
    }
}

impl ToolCallView for ToolCall {
    fn call_id(&self) -> &str {
        &self.call_id
    }
    fn name(&self) -> &str {
        &self.name
    }
    fn arguments(&self) -> &BTreeMap<String, Value> {
        &self.arguments
    }
}

impl MessageView for ModelMessage {
    type Image = ImageAttachment;
    type Call = ToolCall;
    fn wire_role(&self) -> WireRole {
        match self.role {
            MessageRole::System => WireRole::System,
            MessageRole::User => WireRole::User,
            MessageRole::Assistant => WireRole::Assistant,
            MessageRole::Tool => WireRole::Tool,
        }
    }
    fn content(&self) -> &str {
        &self.content
    }
    fn images(&self) -> &[Self::Image] {
        &self.images
    }
    fn tool_calls(&self) -> &[Self::Call] {
        &self.tool_calls
    }
    fn tool_call_id(&self) -> Option<&str> {
        self.tool_call_id.as_deref()
    }
}

impl ToolDefView for ToolDefinition {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters(&self) -> &Value {
        &self.parameters
    }
}

fn encode_wire_tool_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
        } else if ch == '.' {
            out.push_str("__");
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "tool".to_string()
    } else {
        out
    }
}

fn wire_tool_name<'a>(name: &'a str, encode: bool) -> Cow<'a, str> {
    if encode {
        Cow::Owned(encode_wire_tool_name(name))
    } else {
        Cow::Borrowed(name)
    }
}

fn build_wire_tool_name_map<T: ToolDefView, M: MessageView>(
    tools: &[T],
    messages: &[M],
    encode_names: bool,
) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let mut reg = |orig: &str| {
        if orig.is_empty() {
            return;
        }
        map.entry(orig.to_string()).or_insert_with(|| orig.to_string());
        if encode_names {
            let encoded = encode_wire_tool_name(orig);
            map.entry(encoded).or_insert_with(|| orig.to_string());
            if orig.contains('.') {
                map.entry(orig.replace('.', "_"))
                    .or_insert_with(|| orig.to_string());
            }
        }
    };
    for t in tools {
        reg(t.name());
    }
    for m in messages {
        for c in m.tool_calls() {
            reg(c.name());
        }
    }
    map
}

#[derive(Clone, Copy)]
enum BasePathKind {
    Keep,
    Versioned,
    Api,
}

struct BasePathRow {
    matches: fn(&str) -> bool,
    kind: BasePathKind,
}

// @table:decisions object=WireUrl module=inference_wire_encode_chip kind=anthropic_base_path
const ANTHROPIC_BASE_PATH_TABLE: &[BasePathRow] = &[
    BasePathRow {
        matches: |b| b.ends_with("/messages"),
        kind: BasePathKind::Keep,
    },
    BasePathRow {
        matches: |b| !b.ends_with("/messages") && b.ends_with("/v1"),
        kind: BasePathKind::Versioned,
    },
    BasePathRow {
        matches: |b| !b.ends_with("/messages") && !b.ends_with("/v1"),
        kind: BasePathKind::Api,
    },
];

// @table:decisions object=WireUrl module=inference_wire_encode_chip kind=responses_base_path
const RESPONSES_BASE_PATH_TABLE: &[BasePathRow] = &[
    BasePathRow {
        matches: |b| b.ends_with("/responses"),
        kind: BasePathKind::Keep,
    },
    BasePathRow {
        matches: |b| !b.ends_with("/responses") && b.ends_with("/v1"),
        kind: BasePathKind::Versioned,
    },
    BasePathRow {
        matches: |b| !b.ends_with("/responses") && !b.ends_with("/v1"),
        kind: BasePathKind::Api,
    },
];

// @table:decisions object=WireUrl module=inference_wire_encode_chip kind=codex_base_path
const CODEX_BASE_PATH_TABLE: &[BasePathRow] = &[
    BasePathRow {
        matches: |b| b.ends_with("/codex/responses"),
        kind: BasePathKind::Keep,
    },
    BasePathRow {
        matches: |b| !b.ends_with("/codex/responses") && b.ends_with("/codex"),
        kind: BasePathKind::Versioned,
    },
    BasePathRow {
        matches: |b| !b.ends_with("/codex/responses") && !b.ends_with("/codex"),
        kind: BasePathKind::Api,
    },
];

// @table:decisions object=WireUrl module=inference_wire_encode_chip kind=openai_chat_base_path
const OPENAI_CHAT_BASE_PATH_TABLE: &[BasePathRow] = &[
    BasePathRow {
        matches: |b| b.ends_with("/chat/completions"),
        kind: BasePathKind::Keep,
    },
    BasePathRow {
        matches: |b| !b.ends_with("/chat/completions") && b.ends_with("/v1"),
        kind: BasePathKind::Versioned,
    },
    BasePathRow {
        matches: |b| !b.ends_with("/chat/completions") && !b.ends_with("/v1"),
        kind: BasePathKind::Api,
    },
];

struct ProtocolSpecRow {
    protocol: WireProtocol,
    base_path_table: &'static [BasePathRow],
    versioned_suffix: &'static str,
    api_suffix: &'static str,
}

// @table:decisions object=ProtocolWire module=inference_wire_encode_chip kind=spec_lookup
const PROTOCOL_SPEC_TABLE: &[ProtocolSpecRow] = &[
    ProtocolSpecRow {
        protocol: WireProtocol::Anthropic,
        base_path_table: ANTHROPIC_BASE_PATH_TABLE,
        versioned_suffix: "/messages",
        api_suffix: "/v1/messages",
    },
    ProtocolSpecRow {
        protocol: WireProtocol::Responses,
        base_path_table: RESPONSES_BASE_PATH_TABLE,
        versioned_suffix: "/responses",
        api_suffix: "/v1/responses",
    },
    ProtocolSpecRow {
        protocol: WireProtocol::CodexResponses,
        base_path_table: CODEX_BASE_PATH_TABLE,
        versioned_suffix: "/responses",
        api_suffix: "/codex/responses",
    },
    ProtocolSpecRow {
        protocol: WireProtocol::OpenAiChat,
        base_path_table: OPENAI_CHAT_BASE_PATH_TABLE,
        versioned_suffix: "/chat/completions",
        api_suffix: "/v1/chat/completions",
    },
];

fn resolve_url(policy: &WireEncodePolicyTable, req_base: &str) -> Result<String, i64> {
    let raw = req_base.trim();
    let base = if raw.is_empty() {
        policy.default_base_url.trim()
    } else {
        raw
    };
    if base.is_empty() {
        return Err(ERR_RULE_REFUSED);
    }
    let normalized = base.trim_end_matches('/');
    let spec = find_rule(PROTOCOL_SPEC_TABLE, |r| r.protocol == policy.protocol)
        .map_err(|_| ERR_INVALID_TABLE)?
        .ok_or(ERR_INVALID_TABLE)?;
    let row = find_rule(spec.base_path_table, |r| (r.matches)(normalized))
        .map_err(|_| ERR_INVALID_TABLE)?
        .ok_or(ERR_INVALID_TABLE)?;
    Ok(match row.kind {
        BasePathKind::Keep => normalized.to_string(),
        BasePathKind::Versioned => format!("{normalized}{}", spec.versioned_suffix),
        BasePathKind::Api => format!("{normalized}{}", spec.api_suffix),
    })
}

fn contains_any_marker(text: &str, markers: &[String]) -> bool {
    markers
        .iter()
        .any(|m| !m.is_empty() && text.contains(m.as_str()))
}

fn resolve_anthropic_system_slices<'a, M: MessageView>(
    policy: &WireEncodePolicyTable,
    static_prefix: Option<(&'a str, &'a str)>,
    messages: &'a [M],
) -> (Option<&'a str>, Option<&'a str>) {
    if let Some((global_text, scope_text)) = static_prefix {
        let g = (!global_text.trim().is_empty()).then_some(global_text);
        let s = (!scope_text.trim().is_empty()).then_some(scope_text);
        match (g, s) {
            (Some(a), Some(b)) => return (Some(a), Some(b)),
            (Some(a), None) => return (Some(a), None),
            (None, Some(b)) => return (Some(b), None),
            (None, None) => {}
        }
    }
    let Some(sys) = messages
        .iter()
        .find(|m| m.wire_role() == WireRole::System && !m.content().trim().is_empty())
        .map(MessageView::content)
    else {
        return (None, None);
    };
    let split_idx = policy
        .system_split_markers
        .iter()
        .filter(|m| !m.is_empty())
        .filter_map(|m| sys.find(m.as_str()))
        .min();
    match split_idx {
        Some(idx) => {
            let g = sys[..idx].trim();
            let s = sys[idx..].trim_start_matches('\n');
            match (
                (!g.is_empty()).then_some(g),
                (!s.trim().is_empty()).then_some(s),
            ) {
                (Some(a), Some(b)) => (Some(a), Some(b)),
                (Some(a), None) => (Some(a), None),
                (None, Some(b)) => (Some(b), None),
                (None, None) => (None, None),
            }
        }
        None => (Some(sys), None),
    }
}

fn msg_has_cacheable_content<M: MessageView>(msg: &M) -> bool {
    match msg.wire_role() {
        WireRole::System => false,
        WireRole::Tool => true,
        WireRole::Assistant => !msg.content().is_empty() || !msg.tool_calls().is_empty(),
        WireRole::User => {
            !msg.content().is_empty() || msg.images().iter().any(|img| !img.data_url().is_empty())
        }
    }
}

struct AnthropicCachePlan {
    system_block_count: u8,
    cache_all_system_blocks: bool,
    cache_tools_tail: bool,
    bp3_idx: Option<usize>,
    bp4_last_idx: Option<usize>,
    breakpoint_count: u8,
}

fn plan_anthropic_cache<T: ToolDefView, M: MessageView>(
    policy: &WireEncodePolicyTable,
    static_prefix: Option<(&str, &str)>,
    messages: &[M],
    tools: &[T],
) -> AnthropicCachePlan {
    let (s0, s1) = resolve_anthropic_system_slices(policy, static_prefix, messages);
    let system_block_count = usize::from(s0.is_some()) + usize::from(s1.is_some());
    let cache_tools_tail = !tools.is_empty();
    let cache_all_system_blocks = !cache_tools_tail;
    let system_cached_blocks = if cache_tools_tail {
        usize::from(system_block_count > 0)
    } else {
        system_block_count
    };
    let mut remaining = MAX_ANTHROPIC_BREAKPOINTS
        .saturating_sub(system_cached_blocks + usize::from(cache_tools_tail));

    let mut bp3_idx = None;
    if remaining > 0 {
        for (idx, m) in messages.iter().enumerate() {
            match m.wire_role() {
                WireRole::System => continue,
                WireRole::User => {
                    if contains_any_marker(m.content(), &policy.volatile_prefix_markers) {
                        break;
                    }
                    if msg_has_cacheable_content(m) {
                        bp3_idx = Some(idx);
                    }
                }
                WireRole::Assistant | WireRole::Tool => break,
            }
        }
        if bp3_idx.is_some() {
            remaining = remaining.saturating_sub(1);
        }
    }

    let mut bp4_last_idx = None;
    if remaining > 0 {
        for (idx, m) in messages.iter().enumerate().rev() {
            if m.wire_role() == WireRole::System
                || contains_any_marker(m.content(), &policy.ephemeral_tail_markers)
            {
                continue;
            }
            if bp3_idx.is_some_and(|a| idx <= a) {
                break;
            }
            if msg_has_cacheable_content(m) {
                bp4_last_idx = Some(idx);
            }
            break;
        }
    }

    let breakpoint_count = (system_cached_blocks
        + usize::from(cache_tools_tail)
        + usize::from(bp3_idx.is_some())
        + usize::from(bp4_last_idx.is_some())) as u8;

    AnthropicCachePlan {
        system_block_count: system_block_count as u8,
        cache_all_system_blocks,
        cache_tools_tail,
        bp3_idx,
        bp4_last_idx,
        breakpoint_count,
    }
}

fn match_model_pattern<'a>(
    model: &str,
    patterns: &'a [ModelPatternRule],
) -> Option<&'a ModelPatternRule> {
    let lower = model.trim().to_ascii_lowercase();
    let stride = std::mem::size_of::<ModelPatternRule>();
    let base = patterns.as_ptr() as usize;
    let mut selected = appsdk_table_engine::decide(
        patterns,
        appsdk_table_engine::Mode::Ordered,
        |row| {
            row.contains_any
                .iter()
                .any(|pat| !pat.is_empty() && lower.contains(&pat.to_ascii_lowercase()))
        },
        |row| {
            let idx = if stride == 0 {
                0
            } else {
                ((row as *const ModelPatternRule as usize) - base) / stride
            };
            Ok(idx)
        },
    )
    .ok()?;
    selected.truncate(1);
    let idx = selected.pop()?;
    patterns.get(idx)
}

fn map_anthropic_thinking_budget(
    policy: &WireEncodePolicyTable,
    model: &str,
    effort: &str,
) -> Option<u64> {
    if !policy.anthropic_thinking_model_patterns.is_empty() {
        let matched = match_model_pattern(model, &policy.anthropic_thinking_model_patterns)?;
        if !matched.enabled {
            return None;
        }
    }
    let trimmed = effort.trim();
    find_rule(&policy.anthropic_thinking_budgets, |r| {
        r.effort.eq_ignore_ascii_case(trimmed)
    })
    .ok()
    .flatten()
    .and_then(|r| r.budget_tokens)
    .filter(|&b| b > 0)
}

fn map_responses_reasoning_effort<'a>(
    policy: &'a WireEncodePolicyTable,
    model: &str,
    effort: &str,
) -> Option<&'a str> {
    let (supports_xhigh, supports_none, supports_minimal) =
        if policy.responses_reasoning_model_patterns.is_empty() {
            let is_codex = policy.protocol == WireProtocol::CodexResponses;
            (is_codex, is_codex, is_codex)
        } else {
            let matched = match_model_pattern(model, &policy.responses_reasoning_model_patterns)?;
            if !matched.enabled {
                return None;
            }
            (
                matched.supports_xhigh,
                matched.supports_none,
                matched.supports_minimal,
            )
        };
    let trimmed = effort.trim();
    let row = find_rule(&policy.responses_reasoning_rules, |r| {
        r.effort.eq_ignore_ascii_case(trimmed)
    })
    .ok()
    .flatten()?;
    if supports_none {
        if let Some(none_wire) = row.none_wire.as_deref() {
            return Some(none_wire);
        }
    }
    if supports_minimal {
        if let Some(minimal_wire) = row.minimal_wire.as_deref() {
            return Some(minimal_wire);
        }
    }
    if supports_xhigh {
        row.xhigh_wire.as_deref()
    } else {
        row.standard_wire.as_deref()
    }
}

#[derive(Clone, Copy, Serialize)]
struct EphemeralCacheControl {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    ttl: Option<&'static str>,
}

const EPHEMERAL_CACHE_CONTROL_5M: EphemeralCacheControl = EphemeralCacheControl {
    kind: "ephemeral",
    ttl: None,
};

const EPHEMERAL_CACHE_CONTROL_1H: EphemeralCacheControl = EphemeralCacheControl {
    kind: "ephemeral",
    ttl: Some("1h"),
};

fn resolve_anthropic_cache_control(raw_ttl: Option<&str>) -> &'static EphemeralCacheControl {
    if raw_ttl.map(str::trim) == Some("1h") {
        &EPHEMERAL_CACHE_CONTROL_1H
    } else {
        &EPHEMERAL_CACHE_CONTROL_5M
    }
}

struct ExtraObjectFields<'a> {
    extra: Option<&'a Value>,
    reserved: &'static [&'static str],
}

impl Serialize for ExtraObjectFields<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Some(Value::Object(map)) = self.extra else {
            return serializer.serialize_map(Some(0))?.end();
        };
        let mut ser = serializer.serialize_map(None)?;
        for (k, v) in map {
            if !self.reserved.contains(&k.as_str()) {
                ser.serialize_entry(k.as_str(), v)?;
            }
        }
        ser.end()
    }
}

// --- Zero-DOM Anthropic Serializers ---

#[derive(Serialize)]
struct AnthropicThinkingBlock {
    #[serde(rename = "type")]
    kind: &'static str,
    budget_tokens: u64,
}

#[derive(Serialize)]
struct AnthropicSystemBlock<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    text: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<&'static EphemeralCacheControl>,
}

struct AnthropicSystemBlocks<'a> {
    first: Option<&'a str>,
    second: Option<&'a str>,
    cache_all: bool,
    cache_control: &'static EphemeralCacheControl,
}

impl Serialize for AnthropicSystemBlocks<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let len = usize::from(self.first.is_some()) + usize::from(self.second.is_some());
        let mut seq = serializer.serialize_seq(Some(len))?;
        for (idx, text) in [self.first, self.second].into_iter().flatten().enumerate() {
            let attach_cc = self.cache_all || idx + 1 == len;
            seq.serialize_element(&AnthropicSystemBlock {
                kind: "text",
                text,
                cache_control: attach_cc.then_some(self.cache_control),
            })?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
struct AnthropicToolDef<'a> {
    name: Cow<'a, str>,
    description: &'a str,
    input_schema: &'a Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<&'static EphemeralCacheControl>,
}

struct AnthropicToolsSeq<'a, T: ToolDefView> {
    tools: &'a [T],
    cache_tail: bool,
    encode_names: bool,
    cache_control: &'static EphemeralCacheControl,
}

impl<T: ToolDefView> Serialize for AnthropicToolsSeq<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let last_idx = self.tools.len().saturating_sub(1);
        let mut seq = serializer.serialize_seq(Some(self.tools.len()))?;
        for (idx, t) in self.tools.iter().enumerate() {
            seq.serialize_element(&AnthropicToolDef {
                name: wire_tool_name(t.name(), self.encode_names),
                description: t.description(),
                input_schema: t.parameters(),
                cache_control: (self.cache_tail && idx == last_idx).then_some(self.cache_control),
            })?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
struct AnthropicTextBlock<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    text: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<&'static EphemeralCacheControl>,
}

#[derive(Serialize)]
struct AnthropicImageSource<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    media_type: &'a str,
    data: &'a str,
}

#[derive(Serialize)]
struct AnthropicImageBlock<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    source: AnthropicImageSource<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<&'static EphemeralCacheControl>,
}

#[derive(Serialize)]
struct AnthropicToolUseBlock<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    id: &'a str,
    name: Cow<'a, str>,
    input: &'a BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<&'static EphemeralCacheControl>,
}

#[derive(Serialize)]
struct AnthropicToolResultBlock<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    tool_use_id: &'a str,
    content: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<&'static EphemeralCacheControl>,
}

struct AnthropicToolResultsSeq<'a, M: MessageView> {
    tools: &'a [M],
    cache_last: bool,
    cache_control: &'static EphemeralCacheControl,
}

impl<M: MessageView> Serialize for AnthropicToolResultsSeq<'_, M> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let last_idx = self.tools.len().saturating_sub(1);
        let mut seq = serializer.serialize_seq(Some(self.tools.len()))?;
        for (idx, m) in self.tools.iter().enumerate() {
            seq.serialize_element(&AnthropicToolResultBlock {
                kind: "tool_result",
                tool_use_id: m.tool_call_id().unwrap_or("tool"),
                content: m.content(),
                cache_control: (self.cache_last && idx == last_idx).then_some(self.cache_control),
            })?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
#[serde(bound = "")]
struct AnthropicMergedToolUserMsg<'a, M: MessageView> {
    role: &'static str,
    content: AnthropicToolResultsSeq<'a, M>,
}

struct AnthropicAssistantContent<'a, C: ToolCallView> {
    text: &'a str,
    tool_calls: &'a [C],
    cache_last: bool,
    encode_names: bool,
    cache_control: &'static EphemeralCacheControl,
}

impl<C: ToolCallView> Serialize for AnthropicAssistantContent<'_, C> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let has_text = !self.text.is_empty();
        let last_tc = self.tool_calls.len().saturating_sub(1);
        let mut seq =
            serializer.serialize_seq(Some(usize::from(has_text) + self.tool_calls.len()))?;
        if has_text {
            seq.serialize_element(&AnthropicTextBlock {
                kind: "text",
                text: self.text,
                cache_control: (self.cache_last && self.tool_calls.is_empty())
                    .then_some(self.cache_control),
            })?;
        }
        for (idx, tc) in self.tool_calls.iter().enumerate() {
            seq.serialize_element(&AnthropicToolUseBlock {
                kind: "tool_use",
                id: tc.call_id(),
                name: wire_tool_name(tc.name(), self.encode_names),
                input: tc.arguments(),
                cache_control: (self.cache_last && idx == last_tc).then_some(self.cache_control),
            })?;
        }
        seq.end()
    }
}

struct AnthropicVisionContent<'a, I: ImageView> {
    images: &'a [I],
    text: &'a str,
    cache_last: bool,
    cache_control: &'static EphemeralCacheControl,
}

impl<I: ImageView> Serialize for AnthropicVisionContent<'_, I> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let imgs = self.images.iter().filter(|i| !i.data_url().is_empty()).count();
        let has_text = !self.text.is_empty();
        let mut seq = serializer.serialize_seq(Some(imgs + usize::from(has_text)))?;
        let mut emitted = 0usize;
        for img in self.images {
            if img.data_url().is_empty() {
                continue;
            }
            emitted += 1;
            let data = img
                .data_url()
                .split_once(',')
                .map(|(_, b)| b)
                .unwrap_or(img.data_url());
            let media_type = if img.mime_type().is_empty() {
                "image/png"
            } else {
                img.mime_type()
            };
            seq.serialize_element(&AnthropicImageBlock {
                kind: "image",
                source: AnthropicImageSource {
                    kind: "base64",
                    media_type,
                    data,
                },
                cache_control: (self.cache_last && !has_text && emitted == imgs)
                    .then_some(self.cache_control),
            })?;
        }
        if has_text {
            seq.serialize_element(&AnthropicTextBlock {
                kind: "text",
                text: self.text,
                cache_control: self.cache_last.then_some(self.cache_control),
            })?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
struct AnthropicPlainMsg<'a> {
    role: &'static str,
    content: &'a str,
}

#[derive(Serialize)]
struct AnthropicCachedTextArrayMsg<'a> {
    role: &'static str,
    content: [AnthropicTextBlock<'a>; 1],
}

#[derive(Serialize)]
#[serde(bound = "")]
struct AnthropicAssistantBlocksMsg<'a, C: ToolCallView> {
    role: &'static str,
    content: AnthropicAssistantContent<'a, C>,
}

#[derive(Serialize)]
#[serde(bound = "")]
struct AnthropicVisionMsg<'a, I: ImageView> {
    role: &'static str,
    content: AnthropicVisionContent<'a, I>,
}

struct AnthropicMessagesSeq<'a, M: MessageView> {
    messages: &'a [M],
    transient_nudge: Option<&'a str>,
    bp3_idx: Option<usize>,
    bp4_last_idx: Option<usize>,
    encode_names: bool,
    cache_control: &'static EphemeralCacheControl,
}

impl<M: MessageView> Serialize for AnthropicMessagesSeq<'_, M> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(None)?;
        let mut i = 0usize;
        while i < self.messages.len() {
            let msg = &self.messages[i];
            match msg.wire_role() {
                WireRole::System => {
                    i += 1;
                }
                WireRole::Tool => {
                    let start = i;
                    while i < self.messages.len() && self.messages[i].wire_role() == WireRole::Tool
                    {
                        i += 1;
                    }
                    let cache_last = self.bp4_last_idx.is_some_and(|bp| bp >= start && bp < i);
                    seq.serialize_element(&AnthropicMergedToolUserMsg {
                        role: "user",
                        content: AnthropicToolResultsSeq {
                            tools: &self.messages[start..i],
                            cache_last,
                            cache_control: self.cache_control,
                        },
                    })?;
                }
                WireRole::Assistant if !msg.tool_calls().is_empty() => {
                    let cache_last = self.bp3_idx == Some(i) || self.bp4_last_idx == Some(i);
                    seq.serialize_element(&AnthropicAssistantBlocksMsg {
                        role: "assistant",
                        content: AnthropicAssistantContent {
                            text: msg.content(),
                            tool_calls: msg.tool_calls(),
                            cache_last,
                            encode_names: self.encode_names,
                            cache_control: self.cache_control,
                        },
                    })?;
                    i += 1;
                }
                WireRole::User if msg.images().iter().any(|img| !img.data_url().is_empty()) => {
                    let cache_last = self.bp3_idx == Some(i) || self.bp4_last_idx == Some(i);
                    seq.serialize_element(&AnthropicVisionMsg {
                        role: "user",
                        content: AnthropicVisionContent {
                            images: msg.images(),
                            text: msg.content(),
                            cache_last,
                            cache_control: self.cache_control,
                        },
                    })?;
                    i += 1;
                }
                role => {
                    let role_str = match role {
                        WireRole::Assistant => "assistant",
                        WireRole::User | WireRole::System | WireRole::Tool => "user",
                    };
                    let cache = self.bp3_idx == Some(i) || self.bp4_last_idx == Some(i);
                    if cache && !msg.content().is_empty() {
                        seq.serialize_element(&AnthropicCachedTextArrayMsg {
                            role: role_str,
                            content: [AnthropicTextBlock {
                                kind: "text",
                                text: msg.content(),
                                cache_control: Some(self.cache_control),
                            }],
                        })?;
                    } else {
                        seq.serialize_element(&AnthropicPlainMsg {
                            role: role_str,
                            content: msg.content(),
                        })?;
                    }
                    i += 1;
                }
            }
        }
        if let Some(nudge) = self.transient_nudge.filter(|s| !s.is_empty()) {
            seq.serialize_element(&AnthropicPlainMsg {
                role: "user",
                content: nudge,
            })?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
#[serde(bound = "")]
struct AnthropicPayload<'a, T: ToolDefView, M: MessageView> {
    model: &'a str,
    max_tokens: u64,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<AnthropicSystemBlocks<'a>>,
    messages: AnthropicMessagesSeq<'a, M>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<AnthropicToolsSeq<'a, T>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<AnthropicThinkingBlock>,
    #[serde(flatten)]
    extra: ExtraObjectFields<'a>,
}

const ANTHROPIC_RESERVED_KEYS: &[&str] = &[
    "model",
    "max_tokens",
    "stream",
    "system",
    "messages",
    "tools",
    "thinking",
];

// --- Zero-DOM Responses / Codex Serializers ---

struct FmtWriteAdapter<'a, 'b> {
    fmt: &'a mut fmt::Formatter<'b>,
    pending: [u8; 4],
    pending_len: usize,
}

impl<'a, 'b> FmtWriteAdapter<'a, 'b> {
    fn new(fmt: &'a mut fmt::Formatter<'b>) -> Self {
        Self {
            fmt,
            pending: [0; 4],
            pending_len: 0,
        }
    }
    fn push_str(&mut self, s: &str) -> io::Result<()> {
        self.fmt
            .write_str(s)
            .map_err(io::Error::other)
    }
}

impl Write for FmtWriteAdapter<'_, '_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut slice = buf;
        if self.pending_len > 0 {
            while self.pending_len < 4 && !slice.is_empty() {
                self.pending[self.pending_len] = slice[0];
                self.pending_len += 1;
                slice = &slice[1..];
                if let Ok(s) = std::str::from_utf8(&self.pending[..self.pending_len]) {
                    self.fmt
                        .write_str(s)
                        .map_err(io::Error::other)?;
                    self.pending_len = 0;
                    break;
                }
            }
            if self.pending_len == 4 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid UTF-8"));
            }
        }
        match std::str::from_utf8(slice) {
            Ok(s) => self.push_str(s)?,
            Err(err) => {
                let valid = err.valid_up_to();
                if valid > 0 {
                    let s = std::str::from_utf8(&slice[..valid])
                        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                    self.push_str(s)?;
                }
                let rem = &slice[valid..];
                if err.error_len().is_some() || rem.len() >= 4 {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid UTF-8"));
                }
                self.pending[..rem.len()].copy_from_slice(rem);
                self.pending_len = rem.len();
            }
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct JsonDisplayMap<'a>(&'a BTreeMap<String, Value>);
impl fmt::Display for JsonDisplayMap<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut adapter = FmtWriteAdapter::new(f);
        serde_json::to_writer(&mut adapter, self.0).map_err(|_| fmt::Error)?;
        if adapter.pending_len != 0 {
            return Err(fmt::Error);
        }
        Ok(())
    }
}

struct JsonStringifiedMap<'a>(&'a BTreeMap<String, Value>);
impl Serialize for JsonStringifiedMap<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&JsonDisplayMap(self.0))
    }
}

#[derive(Serialize)]
struct ResponsesRoleTextItem<'a> {
    role: &'static str,
    content: &'a str,
}

#[derive(Serialize)]
struct ResponsesInputTextPart<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    text: &'a str,
}

#[derive(Serialize)]
struct ResponsesInputImagePart<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    image_url: &'a str,
}

struct ResponsesVisionParts<'a, I: ImageView> {
    text: &'a str,
    images: &'a [I],
}

impl<I: ImageView> Serialize for ResponsesVisionParts<'_, I> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let has_text = !self.text.is_empty();
        let imgs = self.images.iter().filter(|i| !i.data_url().is_empty()).count();
        let mut seq = serializer.serialize_seq(Some(usize::from(has_text) + imgs))?;
        if has_text {
            seq.serialize_element(&ResponsesInputTextPart {
                kind: "input_text",
                text: self.text,
            })?;
        }
        for img in self.images {
            if !img.data_url().is_empty() {
                seq.serialize_element(&ResponsesInputImagePart {
                    kind: "input_image",
                    image_url: img.data_url(),
                })?;
            }
        }
        seq.end()
    }
}

#[derive(Serialize)]
#[serde(bound = "")]
struct ResponsesVisionItem<'a, I: ImageView> {
    role: &'static str,
    content: ResponsesVisionParts<'a, I>,
}

#[derive(Serialize)]
struct ResponsesFunctionCallItem<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    call_id: &'a str,
    name: Cow<'a, str>,
    arguments: JsonStringifiedMap<'a>,
}

#[derive(Serialize)]
struct ResponsesFunctionCallOutputItem<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    call_id: &'a str,
    output: &'a str,
}

struct ResponsesInputSeq<'a, M: MessageView> {
    static_prefix: Option<&'a str>,
    messages: &'a [M],
    transient_nudge: Option<&'a str>,
    encode_names: bool,
}

impl<M: MessageView> Serialize for ResponsesInputSeq<'_, M> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(None)?;
        if let Some(sp) = self.static_prefix.filter(|s| !s.trim().is_empty()) {
            let already = self
                .messages
                .first()
                .is_some_and(|f| f.wire_role() == WireRole::System && f.content() == sp);
            if !already {
                seq.serialize_element(&ResponsesRoleTextItem {
                    role: "developer",
                    content: sp,
                })?;
            }
        }
        for m in self.messages {
            match m.wire_role() {
                WireRole::Tool => {
                    seq.serialize_element(&ResponsesFunctionCallOutputItem {
                        kind: "function_call_output",
                        call_id: m.tool_call_id().unwrap_or(""),
                        output: m.content(),
                    })?;
                }
                WireRole::Assistant if !m.tool_calls().is_empty() => {
                    if !m.content().is_empty() {
                        seq.serialize_element(&ResponsesRoleTextItem {
                            role: "assistant",
                            content: m.content(),
                        })?;
                    }
                    for tc in m.tool_calls() {
                        seq.serialize_element(&ResponsesFunctionCallItem {
                            kind: "function_call",
                            call_id: tc.call_id(),
                            name: wire_tool_name(tc.name(), self.encode_names),
                            arguments: JsonStringifiedMap(tc.arguments()),
                        })?;
                    }
                }
                WireRole::User if m.images().iter().any(|img| !img.data_url().is_empty()) => {
                    seq.serialize_element(&ResponsesVisionItem {
                        role: "user",
                        content: ResponsesVisionParts {
                            text: m.content(),
                            images: m.images(),
                        },
                    })?;
                }
                role => {
                    let role_str = match role {
                        WireRole::System => "developer",
                        WireRole::User | WireRole::Tool => "user",
                        WireRole::Assistant => "assistant",
                    };
                    seq.serialize_element(&ResponsesRoleTextItem {
                        role: role_str,
                        content: m.content(),
                    })?;
                }
            }
        }
        if let Some(nudge) = self.transient_nudge.filter(|s| !s.is_empty()) {
            seq.serialize_element(&ResponsesRoleTextItem {
                role: "user",
                content: nudge,
            })?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
struct ResponsesReasoning<'a> {
    effort: &'a str,
}

#[derive(Serialize)]
struct ResponsesToolDef<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    name: Cow<'a, str>,
    description: &'a str,
    parameters: &'a Value,
}

struct ResponsesToolsSeq<'a, T: ToolDefView> {
    tools: &'a [T],
    encode_names: bool,
}

impl<T: ToolDefView> Serialize for ResponsesToolsSeq<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.tools.len()))?;
        for t in self.tools {
            seq.serialize_element(&ResponsesToolDef {
                kind: "function",
                name: wire_tool_name(t.name(), self.encode_names),
                description: t.description(),
                parameters: t.parameters(),
            })?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
#[serde(bound = "")]
struct ResponsesPayload<'a, T: ToolDefView, M: MessageView> {
    model: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    store: Option<bool>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    instructions: Option<&'a str>,
    input: ResponsesInputSeq<'a, M>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parallel_tool_calls: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_cache_key: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_cache_retention: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    previous_response_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<ResponsesReasoning<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<ResponsesToolsSeq<'a, T>>,
    #[serde(flatten)]
    extra: ExtraObjectFields<'a>,
}

const RESPONSES_RESERVED_KEYS: &[&str] = &[
    "model",
    "store",
    "stream",
    "instructions",
    "input",
    "tool_choice",
    "parallel_tool_calls",
    "prompt_cache_key",
    "prompt_cache_retention",
    "previous_response_id",
    "reasoning",
    "tools",
];

// --- Zero-DOM OpenAI Chat Completions Serializers ---

#[derive(Serialize)]
struct OpenAiChatStreamOptions {
    include_usage: bool,
}

#[derive(Serialize)]
struct OpenAiChatTextPart<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    text: &'a str,
}

#[derive(Serialize)]
struct OpenAiChatImageUrl<'a> {
    url: &'a str,
}

#[derive(Serialize)]
struct OpenAiChatImagePart<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    image_url: OpenAiChatImageUrl<'a>,
}

struct OpenAiChatVisionParts<'a, I: ImageView> {
    text: &'a str,
    images: &'a [I],
}

impl<I: ImageView> Serialize for OpenAiChatVisionParts<'_, I> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let has_text = !self.text.is_empty();
        let imgs = self.images.iter().filter(|i| !i.data_url().is_empty()).count();
        let mut seq = serializer.serialize_seq(Some(usize::from(has_text) + imgs))?;
        if has_text {
            seq.serialize_element(&OpenAiChatTextPart {
                kind: "text",
                text: self.text,
            })?;
        }
        for img in self.images {
            if !img.data_url().is_empty() {
                seq.serialize_element(&OpenAiChatImagePart {
                    kind: "image_url",
                    image_url: OpenAiChatImageUrl {
                        url: img.data_url(),
                    },
                })?;
            }
        }
        seq.end()
    }
}

#[derive(Serialize)]
#[serde(bound = "")]
struct OpenAiChatVisionMsg<'a, I: ImageView> {
    role: &'static str,
    content: OpenAiChatVisionParts<'a, I>,
}

#[derive(Serialize)]
struct OpenAiChatRoleTextMsg<'a> {
    role: &'static str,
    content: &'a str,
}

#[derive(Serialize)]
struct OpenAiChatToolMsg<'a> {
    role: &'static str,
    tool_call_id: &'a str,
    content: &'a str,
}

#[derive(Serialize)]
struct OpenAiChatFunctionCallBody<'a> {
    name: Cow<'a, str>,
    arguments: JsonStringifiedMap<'a>,
}

#[derive(Serialize)]
struct OpenAiChatToolCallItem<'a> {
    id: &'a str,
    #[serde(rename = "type")]
    kind: &'static str,
    function: OpenAiChatFunctionCallBody<'a>,
}

struct OpenAiChatToolCallsSeq<'a, C: ToolCallView> {
    calls: &'a [C],
    encode_names: bool,
}

impl<C: ToolCallView> Serialize for OpenAiChatToolCallsSeq<'_, C> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.calls.len()))?;
        for tc in self.calls {
            seq.serialize_element(&OpenAiChatToolCallItem {
                id: tc.call_id(),
                kind: "function",
                function: OpenAiChatFunctionCallBody {
                    name: wire_tool_name(tc.name(), self.encode_names),
                    arguments: JsonStringifiedMap(tc.arguments()),
                },
            })?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
#[serde(bound = "")]
struct OpenAiChatAssistantToolMsg<'a, C: ToolCallView> {
    role: &'static str,
    content: Option<&'a str>,
    tool_calls: OpenAiChatToolCallsSeq<'a, C>,
}

struct OpenAiChatMessagesSeq<'a, M: MessageView> {
    static_prefix: Option<&'a str>,
    messages: &'a [M],
    transient_nudge: Option<&'a str>,
    encode_names: bool,
}

impl<M: MessageView> Serialize for OpenAiChatMessagesSeq<'_, M> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(None)?;
        if let Some(sp) = self.static_prefix.filter(|s| !s.trim().is_empty()) {
            let already = self
                .messages
                .first()
                .is_some_and(|f| f.wire_role() == WireRole::System && f.content() == sp);
            if !already {
                seq.serialize_element(&OpenAiChatRoleTextMsg {
                    role: "system",
                    content: sp,
                })?;
            }
        }
        for m in self.messages {
            match m.wire_role() {
                WireRole::System => {
                    seq.serialize_element(&OpenAiChatRoleTextMsg {
                        role: "system",
                        content: m.content(),
                    })?;
                }
                WireRole::User if m.images().iter().any(|img| !img.data_url().is_empty()) => {
                    seq.serialize_element(&OpenAiChatVisionMsg {
                        role: "user",
                        content: OpenAiChatVisionParts {
                            text: m.content(),
                            images: m.images(),
                        },
                    })?;
                }
                WireRole::Assistant if !m.tool_calls().is_empty() => {
                    seq.serialize_element(&OpenAiChatAssistantToolMsg {
                        role: "assistant",
                        content: (!m.content().is_empty()).then_some(m.content()),
                        tool_calls: OpenAiChatToolCallsSeq {
                            calls: m.tool_calls(),
                            encode_names: self.encode_names,
                        },
                    })?;
                }
                WireRole::Tool => {
                    seq.serialize_element(&OpenAiChatToolMsg {
                        role: "tool",
                        tool_call_id: m.tool_call_id().unwrap_or(""),
                        content: m.content(),
                    })?;
                }
                role => {
                    let role_str = match role {
                        WireRole::System => "system",
                        WireRole::User | WireRole::Tool => "user",
                        WireRole::Assistant => "assistant",
                    };
                    seq.serialize_element(&OpenAiChatRoleTextMsg {
                        role: role_str,
                        content: m.content(),
                    })?;
                }
            }
        }
        if let Some(nudge) = self.transient_nudge.filter(|s| !s.is_empty()) {
            seq.serialize_element(&OpenAiChatRoleTextMsg {
                role: "user",
                content: nudge,
            })?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
struct OpenAiChatFunctionDef<'a> {
    name: Cow<'a, str>,
    description: &'a str,
    parameters: &'a Value,
}

#[derive(Serialize)]
struct OpenAiChatToolDef<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    function: OpenAiChatFunctionDef<'a>,
}

struct OpenAiChatToolsSeq<'a, T: ToolDefView> {
    tools: &'a [T],
    encode_names: bool,
}

impl<T: ToolDefView> Serialize for OpenAiChatToolsSeq<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.tools.len()))?;
        for t in self.tools {
            seq.serialize_element(&OpenAiChatToolDef {
                kind: "function",
                function: OpenAiChatFunctionDef {
                    name: wire_tool_name(t.name(), self.encode_names),
                    description: t.description(),
                    parameters: t.parameters(),
                },
            })?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
#[serde(bound = "")]
struct OpenAiChatPayload<'a, T: ToolDefView, M: MessageView> {
    model: &'a str,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_options: Option<OpenAiChatStreamOptions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_cache_key: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_cache_retention: Option<&'a str>,
    messages: OpenAiChatMessagesSeq<'a, M>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<OpenAiChatToolsSeq<'a, T>>,
    #[serde(flatten)]
    extra: ExtraObjectFields<'a>,
}

const OPENAI_CHAT_RESERVED_KEYS: &[&str] = &[
    "model",
    "stream",
    "stream_options",
    "max_tokens",
    "reasoning_effort",
    "prompt_cache_key",
    "prompt_cache_retention",
    "messages",
    "tools",
];

#[derive(Serialize)]
struct EncodedWireEnvelopeSer<'a, B: Serialize> {
    protocol: WireProtocol,
    url: String,
    headers: Vec<(String, String)>,
    body: B,
    stream: bool,
    wire_to_internal_tools: BTreeMap<String, String>,
    breakpoint_count: u8,
    system_block_count: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    _marker: Option<&'a str>,
}

fn push_header(headers: &mut Vec<(String, String)>, key: String, val: String) {
    if let Some((_, existing)) = headers
        .iter_mut()
        .find(|(k, _)| k.eq_ignore_ascii_case(&key))
    {
        *existing = val;
    } else {
        headers.push((key, val));
    }
}

fn resolve_id_source(
    source: HeaderIdSource,
    session_id: Option<&str>,
    conversation_id: Option<&str>,
    cache_key: Option<&str>,
) -> Option<String> {
    match source {
        HeaderIdSource::SessionId => session_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        HeaderIdSource::ConversationId => conversation_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        HeaderIdSource::CacheKey => cache_key
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        HeaderIdSource::FreshRequestUuid => Some(uuid::Uuid::new_v4().to_string()),
    }
}

fn build_headers(
    policy: &WireEncodePolicyTable,
    session_id: Option<&str>,
    conversation_id: Option<&str>,
    cache_key: Option<&str>,
    turn_state: Option<&str>,
    extra_headers: &BTreeMap<String, String>,
    effective_stream: bool,
) -> Vec<(String, String)> {
    let mut headers = vec![("content-type".to_string(), "application/json".to_string())];
    if policy.protocol == WireProtocol::Anthropic {
        push_header(
            &mut headers,
            "anthropic-version".to_string(),
            policy.anthropic_version.clone(),
        );
    }
    if effective_stream {
        push_header(
            &mut headers,
            "accept".to_string(),
            "text/event-stream".to_string(),
        );
    }
    for (k, v) in &policy.static_headers {
        push_header(&mut headers, k.clone(), v.clone());
    }
    for rule in &policy.header_bindings {
        let name = rule.name.trim();
        if name.is_empty()
            || extra_headers
                .keys()
                .any(|k| k.eq_ignore_ascii_case(name))
        {
            continue;
        }
        let resolved = resolve_id_source(rule.source, session_id, conversation_id, cache_key)
            .or_else(|| {
                rule.fallback
                    .and_then(|fb| resolve_id_source(fb, session_id, conversation_id, cache_key))
            });
        if let Some(val) = resolved {
            push_header(&mut headers, name.to_string(), val);
        }
    }
    if session_id
        .or(cache_key)
        .map(str::trim)
        .is_some_and(|s| !s.is_empty())
    {
        if let Some(ts_header) = policy
            .sticky_turn_state_header
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(ts_val) = turn_state.map(str::trim).filter(|s| !s.is_empty()) {
                if !extra_headers
                    .keys()
                    .any(|k| k.eq_ignore_ascii_case(ts_header))
                {
                    push_header(&mut headers, ts_header.to_string(), ts_val.to_string());
                }
            }
        }
    }
    for (k, v) in extra_headers {
        push_header(&mut headers, k.clone(), v.clone());
    }
    headers
}

use super::runtime::encode_json_fail_closed as serialize_fail_closed;

/// Zero-copy native encoding straight from `&ModelRequest` + sanitized `&[ModelMessage]`
/// into `Box<RawValue>`, with zero intermediate DOM and zero header/message cloning.
pub(crate) fn encode_wire_request_native(
    policy: &WireEncodePolicyTable,
    req: &ModelRequest,
    messages: &[ModelMessage],
    turn_state: Option<&str>,
    codex_instructions: Option<&str>,
) -> Result<EncodedWireEnvelope, i64> {
    if req.endpoint.model.trim().is_empty() {
        return Err(ERR_INVALID_INPUT);
    }
    let url = resolve_url(policy, &req.endpoint.base_url)?;
    let wire_to_internal_tools =
        build_wire_tool_name_map(&req.tools, messages, policy.encode_wire_tool_names);
    let max_tokens_in = if req.endpoint.max_tokens > 0 {
        req.endpoint.max_tokens
    } else {
        ha_types::DEFAULT_MAX_OUTPUT_TOKENS
    };

    match policy.protocol {
        WireProtocol::Anthropic => {
            let cache = plan_anthropic_cache(policy, None, messages, &req.tools);
            let cache_control =
                resolve_anthropic_cache_control(req.endpoint.anthropic_cache_ttl.as_deref());
            let headers = build_headers(
                policy,
                req.session_id.as_deref(),
                req.conversation_id.as_deref(),
                req.cache_key.as_deref(),
                turn_state,
                &req.endpoint.extra_headers,
                req.stream,
            );
            let base_max = if max_tokens_in > 0 {
                max_tokens_in
            } else {
                policy.default_max_tokens.max(1)
            };
            let thinking = req
                .endpoint
                .reasoning_effort
                .as_deref()
                .and_then(|eff| map_anthropic_thinking_budget(policy, &req.endpoint.model, eff))
                .map(|budget_tokens| AnthropicThinkingBlock {
                    kind: "enabled",
                    budget_tokens,
                });
            let max_tokens = match &thinking {
                Some(t) => base_max.max(t.budget_tokens.saturating_add(4096)),
                None => base_max,
            };
            let (sys0, sys1) = resolve_anthropic_system_slices(policy, None, messages);
            let system = (sys0.is_some() || sys1.is_some()).then_some(AnthropicSystemBlocks {
                first: sys0,
                second: sys1,
                cache_all: cache.cache_all_system_blocks,
                cache_control,
            });
            let tools = (!req.tools.is_empty()).then_some(AnthropicToolsSeq {
                tools: &req.tools,
                cache_tail: cache.cache_tools_tail,
                encode_names: policy.encode_wire_tool_names,
                cache_control,
            });
            let payload = AnthropicPayload {
                model: &req.endpoint.model,
                max_tokens,
                stream: req.stream,
                system,
                messages: AnthropicMessagesSeq {
                    messages,
                    transient_nudge: None,
                    bp3_idx: cache.bp3_idx,
                    bp4_last_idx: cache.bp4_last_idx,
                    encode_names: policy.encode_wire_tool_names,
                    cache_control,
                },
                tools,
                thinking,
                extra: ExtraObjectFields {
                    extra: None,
                    reserved: ANTHROPIC_RESERVED_KEYS,
                },
            };
            let body = serde_json::value::to_raw_value(&payload).map_err(|_| ERR_RULE_REFUSED)?;
            Ok(EncodedWireEnvelope {
                protocol: WireProtocol::Anthropic,
                url,
                headers,
                body,
                stream: req.stream,
                wire_to_internal_tools,
                breakpoint_count: cache.breakpoint_count,
                system_block_count: cache.system_block_count,
            })
        }
        WireProtocol::Responses | WireProtocol::CodexResponses => {
            let is_codex = policy.protocol == WireProtocol::CodexResponses;
            let effective_stream = req.stream || is_codex;
            let headers = build_headers(
                policy,
                req.session_id.as_deref(),
                req.conversation_id.as_deref(),
                req.cache_key.as_deref(),
                turn_state,
                &req.endpoint.extra_headers,
                effective_stream,
            );
            let instructions = if is_codex {
                let custom = codex_instructions
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                custom.or_else(|| {
                    let d = policy.default_instructions.trim();
                    (!d.is_empty()).then_some(d)
                })
            } else {
                None
            };
            let reasoning = req
                .endpoint
                .reasoning_effort
                .as_deref()
                .and_then(|eff| map_responses_reasoning_effort(policy, &req.endpoint.model, eff))
                .map(|effort| ResponsesReasoning { effort });
            let tools = (!req.tools.is_empty()).then_some(ResponsesToolsSeq {
                tools: &req.tools,
                encode_names: policy.encode_wire_tool_names,
            });
            let prompt_cache_retention = (!is_codex)
                .then_some(req.endpoint.prompt_cache_retention.as_deref())
                .flatten()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let payload = ResponsesPayload {
                model: &req.endpoint.model,
                store: is_codex.then_some(false),
                stream: effective_stream,
                instructions,
                input: ResponsesInputSeq {
                    static_prefix: None,
                    messages,
                    transient_nudge: None,
                    encode_names: policy.encode_wire_tool_names,
                },
                tool_choice: is_codex.then_some("auto"),
                parallel_tool_calls: is_codex.then_some(true),
                prompt_cache_key: req
                    .cache_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
                prompt_cache_retention,
                previous_response_id: None,
                reasoning,
                tools,
                extra: ExtraObjectFields {
                    extra: None,
                    reserved: RESPONSES_RESERVED_KEYS,
                },
            };
            let body = serde_json::value::to_raw_value(&payload).map_err(|_| ERR_RULE_REFUSED)?;
            Ok(EncodedWireEnvelope {
                protocol: policy.protocol,
                url,
                headers,
                body,
                stream: effective_stream,
                wire_to_internal_tools,
                breakpoint_count: 0,
                system_block_count: 0,
            })
        }
        WireProtocol::OpenAiChat => {
            let headers = build_headers(
                policy,
                req.session_id.as_deref(),
                req.conversation_id.as_deref(),
                req.cache_key.as_deref(),
                turn_state,
                &req.endpoint.extra_headers,
                req.stream,
            );
            let reasoning_effort = req
                .endpoint
                .reasoning_effort
                .as_deref()
                .and_then(|eff| map_responses_reasoning_effort(policy, &req.endpoint.model, eff));
            let prompt_cache_key = req
                .endpoint
                .send_prompt_cache_key
                .unwrap_or(true)
                .then_some(req.cache_key.as_deref())
                .flatten()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(crate::context_op::clamp_prompt_cache_key);
            let prompt_cache_retention = req
                .endpoint
                .prompt_cache_retention
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let tools = (!req.tools.is_empty()).then_some(OpenAiChatToolsSeq {
                tools: &req.tools,
                encode_names: policy.encode_wire_tool_names,
            });
            let payload = OpenAiChatPayload {
                model: &req.endpoint.model,
                stream: req.stream,
                stream_options: req
                    .stream
                    .then_some(OpenAiChatStreamOptions { include_usage: true }),
                max_tokens: (max_tokens_in > 0).then_some(max_tokens_in),
                reasoning_effort,
                prompt_cache_key: prompt_cache_key.as_deref(),
                prompt_cache_retention,
                messages: OpenAiChatMessagesSeq {
                    static_prefix: None,
                    messages,
                    transient_nudge: None,
                    encode_names: policy.encode_wire_tool_names,
                },
                tools,
                extra: ExtraObjectFields {
                    extra: None,
                    reserved: OPENAI_CHAT_RESERVED_KEYS,
                },
            };
            let body = serde_json::value::to_raw_value(&payload).map_err(|_| ERR_RULE_REFUSED)?;
            Ok(EncodedWireEnvelope {
                protocol: WireProtocol::OpenAiChat,
                url,
                headers,
                body,
                stream: req.stream,
                wire_to_internal_tools,
                breakpoint_count: 0,
                system_block_count: 0,
            })
        }
    }
}

pub(crate) fn eval_bytes(table: &[u8], input: &[u8], out: &mut [u8]) -> i64 {
    if table.is_empty() {
        return ERR_INVALID_TABLE;
    }
    if input.is_empty() {
        return ERR_INVALID_INPUT;
    }
    let Ok(policy) = serde_json::from_slice::<WireEncodePolicyTable>(table) else {
        return ERR_INVALID_TABLE;
    };
    let Ok(req) = serde_json::from_slice::<WireEncodeRequestOwned>(input) else {
        return ERR_INVALID_INPUT;
    };
    if req.model.trim().is_empty() {
        return ERR_INVALID_INPUT;
    }
    let url = match resolve_url(&policy, &req.base_url) {
        Ok(u) => u,
        Err(code) => return code,
    };
    let wire_to_internal_tools =
        build_wire_tool_name_map(&req.tools, &req.messages, policy.encode_wire_tool_names);
    let sp_pair = req
        .static_prefix
        .as_ref()
        .map(|sp| (sp.global_text.as_str(), sp.scope_text.as_str()));

    match policy.protocol {
        WireProtocol::Anthropic => {
            let cache = plan_anthropic_cache(&policy, sp_pair, &req.messages, &req.tools);
            let cache_control =
                resolve_anthropic_cache_control(req.anthropic_cache_ttl.as_deref());
            let headers = build_headers(
                &policy,
                req.session_id.as_deref(),
                req.conversation_id.as_deref(),
                req.cache_key.as_deref(),
                req.turn_state.as_deref(),
                &req.extra_headers,
                req.stream,
            );
            let base_max = if req.max_tokens > 0 {
                req.max_tokens
            } else {
                policy.default_max_tokens.max(1)
            };
            let thinking = req
                .reasoning_effort
                .as_deref()
                .and_then(|eff| map_anthropic_thinking_budget(&policy, &req.model, eff))
                .map(|budget_tokens| AnthropicThinkingBlock {
                    kind: "enabled",
                    budget_tokens,
                });
            let max_tokens = match &thinking {
                Some(t) => base_max.max(t.budget_tokens.saturating_add(4096)),
                None => base_max,
            };
            let (sys0, sys1) = resolve_anthropic_system_slices(&policy, sp_pair, &req.messages);
            let system = (sys0.is_some() || sys1.is_some()).then_some(AnthropicSystemBlocks {
                first: sys0,
                second: sys1,
                cache_all: cache.cache_all_system_blocks,
                cache_control,
            });
            let tools = (!req.tools.is_empty()).then_some(AnthropicToolsSeq {
                tools: &req.tools,
                cache_tail: cache.cache_tools_tail,
                encode_names: policy.encode_wire_tool_names,
                cache_control,
            });
            let env = EncodedWireEnvelopeSer {
                protocol: WireProtocol::Anthropic,
                url,
                headers,
                body: AnthropicPayload {
                    model: &req.model,
                    max_tokens,
                    stream: req.stream,
                    system,
                    messages: AnthropicMessagesSeq {
                        messages: &req.messages,
                        transient_nudge: req.transient_nudge.as_deref(),
                        bp3_idx: cache.bp3_idx,
                        bp4_last_idx: cache.bp4_last_idx,
                        encode_names: policy.encode_wire_tool_names,
                        cache_control,
                    },
                    tools,
                    thinking,
                    extra: ExtraObjectFields {
                        extra: req.extra_params.as_ref(),
                        reserved: ANTHROPIC_RESERVED_KEYS,
                    },
                },
                stream: req.stream,
                wire_to_internal_tools,
                breakpoint_count: cache.breakpoint_count,
                system_block_count: cache.system_block_count,
                _marker: None,
            };
            serialize_fail_closed(&env, out)
        }
        WireProtocol::Responses | WireProtocol::CodexResponses => {
            let is_codex = policy.protocol == WireProtocol::CodexResponses;
            let effective_stream = req.stream || is_codex;
            let headers = build_headers(
                &policy,
                req.session_id.as_deref(),
                req.conversation_id.as_deref(),
                req.cache_key.as_deref(),
                req.turn_state.as_deref(),
                &req.extra_headers,
                effective_stream,
            );
            let instructions = if is_codex {
                let custom = req
                    .instructions
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                custom.or_else(|| {
                    let d = policy.default_instructions.trim();
                    (!d.is_empty()).then_some(d)
                })
            } else {
                None
            };
            let reasoning = req
                .reasoning_effort
                .as_deref()
                .and_then(|eff| map_responses_reasoning_effort(&policy, &req.model, eff))
                .map(|effort| ResponsesReasoning { effort });
            let static_prefix_joined = req.static_prefix.as_ref().and_then(|sp| {
                match (
                    sp.global_text.trim().is_empty(),
                    sp.scope_text.trim().is_empty(),
                ) {
                    (true, true) => None,
                    (false, true) => Some(Cow::Borrowed(sp.global_text.as_str())),
                    (true, false) => Some(Cow::Borrowed(sp.scope_text.as_str())),
                    (false, false) => Some(Cow::Owned(format!(
                        "{}\n\n{}",
                        sp.global_text, sp.scope_text
                    ))),
                }
            });
            let tools = (!req.tools.is_empty()).then_some(ResponsesToolsSeq {
                tools: &req.tools,
                encode_names: policy.encode_wire_tool_names,
            });
            let prompt_cache_retention = (!is_codex)
                .then_some(req.prompt_cache_retention.as_deref())
                .flatten()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let env = EncodedWireEnvelopeSer {
                protocol: policy.protocol,
                url,
                headers,
                body: ResponsesPayload {
                    model: &req.model,
                    store: is_codex.then_some(false),
                    stream: effective_stream,
                    instructions,
                    input: ResponsesInputSeq {
                        static_prefix: static_prefix_joined.as_deref(),
                        messages: &req.messages,
                        transient_nudge: req.transient_nudge.as_deref(),
                        encode_names: policy.encode_wire_tool_names,
                    },
                    tool_choice: is_codex.then_some("auto"),
                    parallel_tool_calls: is_codex.then_some(true),
                    prompt_cache_key: req
                        .cache_key
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty()),
                    prompt_cache_retention,
                    previous_response_id: None,
                    reasoning,
                    tools,
                    extra: ExtraObjectFields {
                        extra: req.extra_params.as_ref(),
                        reserved: RESPONSES_RESERVED_KEYS,
                    },
                },
                stream: effective_stream,
                wire_to_internal_tools,
                breakpoint_count: 0,
                system_block_count: 0,
                _marker: None,
            };
            serialize_fail_closed(&env, out)
        }
        WireProtocol::OpenAiChat => {
            let headers = build_headers(
                &policy,
                req.session_id.as_deref(),
                req.conversation_id.as_deref(),
                req.cache_key.as_deref(),
                req.turn_state.as_deref(),
                &req.extra_headers,
                req.stream,
            );
            let reasoning_effort = req
                .reasoning_effort
                .as_deref()
                .and_then(|eff| map_responses_reasoning_effort(&policy, &req.model, eff));
            let prompt_cache_key = req
                .send_prompt_cache_key
                .unwrap_or(true)
                .then_some(req.cache_key.as_deref())
                .flatten()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(crate::context_op::clamp_prompt_cache_key);
            let prompt_cache_retention = req
                .prompt_cache_retention
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let static_prefix_joined = req.static_prefix.as_ref().and_then(|sp| {
                match (
                    sp.global_text.trim().is_empty(),
                    sp.scope_text.trim().is_empty(),
                ) {
                    (true, true) => None,
                    (false, true) => Some(Cow::Borrowed(sp.global_text.as_str())),
                    (true, false) => Some(Cow::Borrowed(sp.scope_text.as_str())),
                    (false, false) => Some(Cow::Owned(format!(
                        "{}\n\n{}",
                        sp.global_text, sp.scope_text
                    ))),
                }
            });
            let tools = (!req.tools.is_empty()).then_some(OpenAiChatToolsSeq {
                tools: &req.tools,
                encode_names: policy.encode_wire_tool_names,
            });
            let env = EncodedWireEnvelopeSer {
                protocol: WireProtocol::OpenAiChat,
                url,
                headers,
                body: OpenAiChatPayload {
                    model: &req.model,
                    stream: req.stream,
                    stream_options: req
                        .stream
                        .then_some(OpenAiChatStreamOptions { include_usage: true }),
                    max_tokens: (req.max_tokens > 0).then_some(req.max_tokens),
                    reasoning_effort,
                    prompt_cache_key: prompt_cache_key.as_deref(),
                    prompt_cache_retention,
                    messages: OpenAiChatMessagesSeq {
                        static_prefix: static_prefix_joined.as_deref(),
                        messages: &req.messages,
                        transient_nudge: req.transient_nudge.as_deref(),
                        encode_names: policy.encode_wire_tool_names,
                    },
                    tools,
                    extra: ExtraObjectFields {
                        extra: req.extra_params.as_ref(),
                        reserved: OPENAI_CHAT_RESERVED_KEYS,
                    },
                },
                stream: req.stream,
                wire_to_internal_tools,
                breakpoint_count: 0,
                system_block_count: 0,
                _marker: None,
            };
            serialize_fail_closed(&env, out)
        }
    }
}
