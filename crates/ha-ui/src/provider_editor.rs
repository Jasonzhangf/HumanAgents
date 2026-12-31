//! Sealed ontology, declarative protocol/decision tables, and single-entry state machine
//! for the full-width Provider Workbench (`active_center_tab == "providers"`).
//!
//! Enforces Complete Mediation:
//! - Smart constructor (`ProviderId`) and Typestate (`ProviderEditorTarget`) keep identity invariants sealed.
//! - Declarative tables (`PROVIDER_EDITOR_KIND_TABLE`, `PROVIDER_EDITOR_PROTOCOL_TABLE`,
//!   `PROVIDER_CACHE_KEY_MODE_TABLE`, `PROVIDER_EDITOR_FIELD_TABLE`, `PROVIDER_UI_OP_TABLE`,
//!   `PROVIDER_PROBE_VISUAL_TABLE`, `SETTINGS_TAB_SURFACE_TABLE`) are evaluated solely via
//!   `appsdk_table_engine::find_rule`.
//! - `ProviderWorkbenchState` hides all mutable draft/probe/tag fields and exposes a single
//!   UI mutation entry (`dispatch_ui_op`), sealed lifecycle/HTTP reducers, and read-only views.
//! - Outbound HTTP mutations emit an opaque capability token (`SealedProviderHttpOp`) only after
//!   all field/JSON/header validation passes.

use crate::store::ProviderPoolOption;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// Smart-constructed non-empty Provider identifier.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProviderId(String);

impl ProviderId {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("请先填写唯一的 Provider ID".to_string());
        }
        Ok(Self(trimmed.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Sealed key partitioning per-model probe states between saved Providers and unsaved drafts.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProviderProbeKey {
    Existing(ProviderId),
    Draft,
}

impl ProviderProbeKey {
    pub fn as_storage_key(&self) -> &str {
        match self {
            Self::Existing(id) => id.as_str(),
            Self::Draft => "__draft__",
        }
    }
}

/// Typestate separating a new Provider draft from an existing Provider (whose ID is immutable).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderEditorTarget {
    New { draft_id: String },
    Existing { provider_id: ProviderId },
}

impl Default for ProviderEditorTarget {
    fn default() -> Self {
        Self::Existing {
            provider_id: ProviderId(String::new()),
        }
    }
}

impl ProviderEditorTarget {
    pub fn is_new(&self) -> bool {
        matches!(self, Self::New { .. })
    }

    pub fn existing_id(&self) -> Option<&ProviderId> {
        match self {
            Self::Existing { provider_id } if !provider_id.as_str().is_empty() => Some(provider_id),
            _ => None,
        }
    }

    pub fn display_id(&self) -> &str {
        match self {
            Self::New { draft_id } => draft_id.as_str(),
            Self::Existing { provider_id } => provider_id.as_str(),
        }
    }

    pub fn probe_key(&self) -> ProviderProbeKey {
        if let Some(id) = self.existing_id() {
            return ProviderProbeKey::Existing(id.clone());
        }
        if let Self::New { draft_id } = self {
            if let Ok(id) = ProviderId::parse(draft_id) {
                return ProviderProbeKey::Existing(id);
            }
        }
        ProviderProbeKey::Draft
    }

    fn resolve_for_save(&self) -> Result<ProviderId, String> {
        match self {
            Self::Existing { provider_id } if !provider_id.as_str().is_empty() => {
                Ok(provider_id.clone())
            }
            Self::New { draft_id } => ProviderId::parse(draft_id),
            Self::Existing { .. } => Err("请先填写唯一的 Provider ID".to_string()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKind {
    Http,
    CodexOauth,
    Agy,
    Pi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderWireProtocol {
    Responses,
    OpenaiChat,
    Anthropic,
    CodexResponses,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptCacheKeyMode {
    Default,
    Enabled,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderModelProbeStatus {
    Probing,
    Ok,
    Err,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderEditorFieldKey {
    Id,
    Label,
    Kind,
    Protocol,
    BaseUrl,
    ApiKey,
    Enabled,
    MaxTokens,
    FirstResponseTimeoutMs,
    TimeoutMs,
    MaxInFlight,
    SendPromptCacheKey,
    PromptCacheRetention,
    AnthropicCacheTtl,
    HeadersJson,
    ModelFilter,
    NewModelInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderUiOpKind {
    ToggleAdvanced,
    ToggleApiKey,
    ToggleEnabled,
    SelectProvider,
    NewProvider,
    MobileBackList,
    SetDraftField,
    ResetDraft,
    AddModel,
    RemoveModel,
    RemoveFilteredModels,
    SetDefaultModel,
    ClearModels,
    SaveDraft,
    DiscoverDraftModels,
    ProbeModel,
    OpenPoolAdd,
    OpenPoolEdit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTabSurface {
    CenterProviderWorkbench,
    DrawerRemoteSettings,
}

#[derive(Debug, Clone, Copy)]
pub struct ProviderKindRule {
    pub kind: ProviderKind,
    pub wire: &'static str,
    pub label: &'static str,
    pub default_protocol: ProviderWireProtocol,
    pub supports_oauth: bool,
}

// @table:protocols id=ha_ui.provider_kind_wire object=ProviderKind direction=inbound protocol=provider-editor-kind
pub const PROVIDER_EDITOR_KIND_TABLE: &[ProviderKindRule] = &[
    ProviderKindRule {
        kind: ProviderKind::Http,
        wire: "http",
        label: "HTTP / BYOM",
        default_protocol: ProviderWireProtocol::Responses,
        supports_oauth: false,
    },
    ProviderKindRule {
        kind: ProviderKind::CodexOauth,
        wire: "codex-oauth",
        label: "Codex OAuth",
        default_protocol: ProviderWireProtocol::CodexResponses,
        supports_oauth: true,
    },
    ProviderKindRule {
        kind: ProviderKind::Agy,
        wire: "agy",
        label: "AGY",
        default_protocol: ProviderWireProtocol::Responses,
        supports_oauth: false,
    },
    ProviderKindRule {
        kind: ProviderKind::Pi,
        wire: "pi",
        label: "Pi",
        default_protocol: ProviderWireProtocol::Responses,
        supports_oauth: false,
    },
];

#[derive(Debug, Clone, Copy)]
pub struct ProviderProtocolRule {
    pub protocol: ProviderWireProtocol,
    pub wire: &'static str,
    pub option_label: &'static str,
    pub canonical: bool,
    pub show_in_select: bool,
}

// @table:protocols id=ha_ui.provider_protocol_wire object=ProviderWireProtocol direction=inbound protocol=provider-editor-protocol
pub const PROVIDER_EDITOR_PROTOCOL_TABLE: &[ProviderProtocolRule] = &[
    ProviderProtocolRule {
        protocol: ProviderWireProtocol::Responses,
        wire: "responses",
        option_label: "responses (OpenAI / RCC)",
        canonical: true,
        show_in_select: true,
    },
    ProviderProtocolRule {
        protocol: ProviderWireProtocol::OpenaiChat,
        wire: "openai-chat",
        option_label: "openai-chat (OpenAI Chat 兼容)",
        canonical: true,
        show_in_select: true,
    },
    ProviderProtocolRule {
        protocol: ProviderWireProtocol::OpenaiChat,
        wire: "chat-completions",
        option_label: "openai-chat (OpenAI Chat 兼容)",
        canonical: false,
        show_in_select: false,
    },
    ProviderProtocolRule {
        protocol: ProviderWireProtocol::Anthropic,
        wire: "anthropic",
        option_label: "anthropic (Anthropic Messages)",
        canonical: true,
        show_in_select: true,
    },
    ProviderProtocolRule {
        protocol: ProviderWireProtocol::Anthropic,
        wire: "anthropic-messages",
        option_label: "anthropic (Anthropic Messages)",
        canonical: false,
        show_in_select: false,
    },
    ProviderProtocolRule {
        protocol: ProviderWireProtocol::CodexResponses,
        wire: "codex-responses",
        option_label: "codex-responses (Codex OAuth)",
        canonical: true,
        show_in_select: true,
    },
];

#[derive(Debug, Clone, Copy)]
pub struct PromptCacheKeyModeRule {
    pub mode: PromptCacheKeyMode,
    pub wire: &'static str,
    pub label: &'static str,
    pub json_bool: Option<bool>,
}

// @table:protocols id=ha_ui.provider_cache_key_mode_wire object=PromptCacheKeyMode direction=inbound protocol=provider-editor-cache-key-mode
pub const PROVIDER_CACHE_KEY_MODE_TABLE: &[PromptCacheKeyModeRule] = &[
    PromptCacheKeyModeRule {
        mode: PromptCacheKeyMode::Default,
        wire: "",
        label: "默认",
        json_bool: None,
    },
    PromptCacheKeyModeRule {
        mode: PromptCacheKeyMode::Enabled,
        wire: "true",
        label: "启用",
        json_bool: Some(true),
    },
    PromptCacheKeyModeRule {
        mode: PromptCacheKeyMode::Disabled,
        wire: "false",
        label: "禁用",
        json_bool: Some(false),
    },
];

// @table:protocols id=ha_ui.provider_editor_field_wire object=ProviderEditorField direction=inbound protocol=provider-editor-field
pub const PROVIDER_EDITOR_FIELD_TABLE: &[(&'static str, ProviderEditorFieldKey)] = &[
    ("id", ProviderEditorFieldKey::Id),
    ("label", ProviderEditorFieldKey::Label),
    ("kind", ProviderEditorFieldKey::Kind),
    ("protocol", ProviderEditorFieldKey::Protocol),
    ("base_url", ProviderEditorFieldKey::BaseUrl),
    ("baseUrl", ProviderEditorFieldKey::BaseUrl),
    ("api_key", ProviderEditorFieldKey::ApiKey),
    ("apiKey", ProviderEditorFieldKey::ApiKey),
    ("enabled", ProviderEditorFieldKey::Enabled),
    ("max_tokens", ProviderEditorFieldKey::MaxTokens),
    ("maxTokens", ProviderEditorFieldKey::MaxTokens),
    ("first_response_timeout_ms", ProviderEditorFieldKey::FirstResponseTimeoutMs),
    ("firstResponseTimeoutMs", ProviderEditorFieldKey::FirstResponseTimeoutMs),
    ("timeout_ms", ProviderEditorFieldKey::TimeoutMs),
    ("timeoutMs", ProviderEditorFieldKey::TimeoutMs),
    ("max_in_flight", ProviderEditorFieldKey::MaxInFlight),
    ("maxInFlight", ProviderEditorFieldKey::MaxInFlight),
    ("send_prompt_cache_key", ProviderEditorFieldKey::SendPromptCacheKey),
    ("sendPromptCacheKey", ProviderEditorFieldKey::SendPromptCacheKey),
    ("prompt_cache_retention", ProviderEditorFieldKey::PromptCacheRetention),
    ("promptCacheRetention", ProviderEditorFieldKey::PromptCacheRetention),
    ("anthropic_cache_ttl", ProviderEditorFieldKey::AnthropicCacheTtl),
    ("anthropicCacheTtl", ProviderEditorFieldKey::AnthropicCacheTtl),
    ("headers_json", ProviderEditorFieldKey::HeadersJson),
    ("headersJson", ProviderEditorFieldKey::HeadersJson),
    ("model_filter", ProviderEditorFieldKey::ModelFilter),
    ("modelFilter", ProviderEditorFieldKey::ModelFilter),
    ("new_model_input", ProviderEditorFieldKey::NewModelInput),
    ("newModelInput", ProviderEditorFieldKey::NewModelInput),
];

#[derive(Debug, Clone, Copy)]
pub struct ProviderUiOpRule {
    pub op_name: &'static str,
    pub target_filter: &'static str,
    pub kind: ProviderUiOpKind,
}

// @table:protocols id=ha_ui.provider_ui_op_wire object=ProviderUiOp direction=inbound protocol=provider-editor-ui-op
pub const PROVIDER_UI_OP_TABLE: &[ProviderUiOpRule] = &[
    ProviderUiOpRule { op_name: "toggle_advanced", target_filter: "", kind: ProviderUiOpKind::ToggleAdvanced },
    ProviderUiOpRule { op_name: "toggle_api_key", target_filter: "", kind: ProviderUiOpKind::ToggleApiKey },
    ProviderUiOpRule { op_name: "toggle_enabled", target_filter: "", kind: ProviderUiOpKind::ToggleEnabled },
    ProviderUiOpRule { op_name: "select_provider", target_filter: "", kind: ProviderUiOpKind::SelectProvider },
    ProviderUiOpRule { op_name: "new_provider", target_filter: "", kind: ProviderUiOpKind::NewProvider },
    ProviderUiOpRule { op_name: "mobile_back_list", target_filter: "", kind: ProviderUiOpKind::MobileBackList },
    ProviderUiOpRule { op_name: "set_draft_field", target_filter: "", kind: ProviderUiOpKind::SetDraftField },
    ProviderUiOpRule { op_name: "reset_draft", target_filter: "", kind: ProviderUiOpKind::ResetDraft },
    ProviderUiOpRule { op_name: "add_model", target_filter: "", kind: ProviderUiOpKind::AddModel },
    ProviderUiOpRule { op_name: "remove_model", target_filter: "", kind: ProviderUiOpKind::RemoveModel },
    ProviderUiOpRule { op_name: "remove_filtered_models", target_filter: "", kind: ProviderUiOpKind::RemoveFilteredModels },
    ProviderUiOpRule { op_name: "set_default_model", target_filter: "", kind: ProviderUiOpKind::SetDefaultModel },
    ProviderUiOpRule { op_name: "clear_models", target_filter: "", kind: ProviderUiOpKind::ClearModels },
    ProviderUiOpRule { op_name: "save_draft", target_filter: "", kind: ProviderUiOpKind::SaveDraft },
    ProviderUiOpRule { op_name: "discover_draft_models", target_filter: "", kind: ProviderUiOpKind::DiscoverDraftModels },
    ProviderUiOpRule { op_name: "probe_model", target_filter: "", kind: ProviderUiOpKind::ProbeModel },
    ProviderUiOpRule { op_name: "open_cell", target_filter: "pool_add", kind: ProviderUiOpKind::OpenPoolAdd },
    ProviderUiOpRule { op_name: "open_cell", target_filter: "pool_edit", kind: ProviderUiOpKind::OpenPoolEdit },
];

#[derive(Debug, Clone, Copy)]
pub struct ProviderProbeVisualRule {
    pub status: Option<ProviderModelProbeStatus>,
    pub badge_cls: &'static str,
    pub badge_label: &'static str,
    pub button_label: &'static str,
    pub button_disabled: bool,
    pub show_reply_preview: bool,
    pub show_error: bool,
}

// @table:decisions object=ProviderProbeVisual module=provider_editor
pub const PROVIDER_PROBE_VISUAL_TABLE: &[ProviderProbeVisualRule] = &[
    ProviderProbeVisualRule {
        status: None,
        badge_cls: "v2-pw-probe-badge is-idle",
        badge_label: "未探活",
        button_label: "探活",
        button_disabled: false,
        show_reply_preview: false,
        show_error: false,
    },
    ProviderProbeVisualRule {
        status: Some(ProviderModelProbeStatus::Probing),
        badge_cls: "v2-pw-probe-badge is-probing",
        badge_label: "探活中…",
        button_label: "探活中…",
        button_disabled: true,
        show_reply_preview: false,
        show_error: false,
    },
    ProviderProbeVisualRule {
        status: Some(ProviderModelProbeStatus::Ok),
        badge_cls: "v2-pw-probe-badge is-ok",
        badge_label: "可用",
        button_label: "探活",
        button_disabled: false,
        show_reply_preview: true,
        show_error: false,
    },
    ProviderProbeVisualRule {
        status: Some(ProviderModelProbeStatus::Err),
        badge_cls: "v2-pw-probe-badge is-err",
        badge_label: "失败",
        button_label: "探活",
        button_disabled: false,
        show_reply_preview: false,
        show_error: true,
    },
];

// @table:decisions object=SettingsTabSurface module=provider_editor
pub const SETTINGS_TAB_SURFACE_TABLE: &[(&'static str, SettingsTabSurface)] = &[
    ("providers", SettingsTabSurface::CenterProviderWorkbench),
];

fn lookup_wire_or_default<T, V: Copy>(
    table: &'static [T],
    raw: &str,
    match_fn: impl Fn(&T, &str) -> bool,
    get_val: impl Fn(&T) -> V,
    default: V,
) -> V {
    let trimmed = raw.trim();
    appsdk_table_engine::find_rule(table, |r| match_fn(r, trimmed))
        .ok()
        .flatten()
        .map(get_val)
        .unwrap_or(default)
}

pub fn lookup_provider_kind(kind: ProviderKind) -> &'static ProviderKindRule {
    appsdk_table_engine::find_rule(PROVIDER_EDITOR_KIND_TABLE, |r| r.kind == kind)
        .expect("PROVIDER_EDITOR_KIND_TABLE must not contain conflicting rules")
        .expect("PROVIDER_EDITOR_KIND_TABLE covers all ProviderKind variants")
}

pub fn parse_provider_kind(raw: &str) -> ProviderKind {
    lookup_wire_or_default(
        PROVIDER_EDITOR_KIND_TABLE,
        raw,
        |r, t| r.wire == t,
        |r| r.kind,
        ProviderKind::Http,
    )
}

pub fn lookup_canonical_protocol(protocol: ProviderWireProtocol) -> &'static ProviderProtocolRule {
    appsdk_table_engine::find_rule(PROVIDER_EDITOR_PROTOCOL_TABLE, |r| {
        r.canonical && r.protocol == protocol
    })
    .expect("PROVIDER_EDITOR_PROTOCOL_TABLE must not contain conflicting canonical rules")
    .expect("PROVIDER_EDITOR_PROTOCOL_TABLE covers all ProviderWireProtocol variants")
}

pub fn parse_provider_protocol(raw: &str) -> ProviderWireProtocol {
    lookup_wire_or_default(
        PROVIDER_EDITOR_PROTOCOL_TABLE,
        raw,
        |r, t| r.wire == t,
        |r| r.protocol,
        ProviderWireProtocol::Responses,
    )
}

pub fn lookup_cache_key_mode(mode: PromptCacheKeyMode) -> &'static PromptCacheKeyModeRule {
    appsdk_table_engine::find_rule(PROVIDER_CACHE_KEY_MODE_TABLE, |r| r.mode == mode)
        .expect("PROVIDER_CACHE_KEY_MODE_TABLE must not contain conflicting rules")
        .expect("PROVIDER_CACHE_KEY_MODE_TABLE covers all PromptCacheKeyMode variants")
}

pub fn parse_cache_key_mode(raw: &str) -> PromptCacheKeyMode {
    lookup_wire_or_default(
        PROVIDER_CACHE_KEY_MODE_TABLE,
        raw,
        |r, t| r.wire == t,
        |r| r.mode,
        PromptCacheKeyMode::Default,
    )
}

pub fn lookup_provider_draft_field(raw: &str) -> Option<ProviderEditorFieldKey> {
    lookup_wire_or_default(
        PROVIDER_EDITOR_FIELD_TABLE,
        raw,
        |(alias, _), t| *alias == t,
        |(_, field)| Some(*field),
        None,
    )
}

pub fn lookup_provider_ui_op(op: &str, target_id: &str) -> Option<ProviderUiOpKind> {
    let clean_op = op.trim();
    let clean_target = target_id.trim();
    appsdk_table_engine::find_rule(PROVIDER_UI_OP_TABLE, |r| {
        r.op_name == clean_op
            && (r.target_filter.is_empty() || r.target_filter == clean_target)
    })
    .ok()
    .flatten()
    .map(|r| r.kind)
}

pub fn resolve_provider_probe_visual(
    status: Option<ProviderModelProbeStatus>,
) -> &'static ProviderProbeVisualRule {
    appsdk_table_engine::find_rule(PROVIDER_PROBE_VISUAL_TABLE, |r| r.status == status)
        .expect("PROVIDER_PROBE_VISUAL_TABLE must not contain conflicting rules")
        .expect("PROVIDER_PROBE_VISUAL_TABLE covers all probe status variants")
}

pub fn resolve_settings_tab_surface(tab: &str) -> SettingsTabSurface {
    lookup_wire_or_default(
        SETTINGS_TAB_SURFACE_TABLE,
        tab,
        |(tab_key, _), t| *tab_key == t,
        |(_, surface)| *surface,
        SettingsTabSurface::DrawerRemoteSettings,
    )
}

/// Sealed per-model probe outcome record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderModelProbeState {
    status: ProviderModelProbeStatus,
    latency_ms: Option<u64>,
    reply_preview: String,
    error: String,
}

impl ProviderModelProbeState {
    pub fn status(&self) -> ProviderModelProbeStatus {
        self.status
    }

    pub fn latency_ms(&self) -> Option<u64> {
        self.latency_ms
    }

    pub fn reply_preview(&self) -> &str {
        &self.reply_preview
    }

    pub fn error(&self) -> &str {
        &self.error
    }
}

/// Opaque outbound HTTP capability emitted only after workbench validation succeeds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedProviderHttpOp {
    notice: String,
    tag: String,
    target_id: String,
    op: String,
    extra_json: String,
}

impl SealedProviderHttpOp {
    pub(crate) fn notice(&self) -> &str {
        &self.notice
    }

    pub(crate) fn tag(&self) -> &str {
        &self.tag
    }

    pub(crate) fn target_id(&self) -> &str {
        &self.target_id
    }

    pub(crate) fn op(&self) -> &str {
        &self.op
    }

    pub(crate) fn extra_json(&self) -> &str {
        &self.extra_json
    }
}

/// Structured effect returned by the single workbench mutation entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderWorkbenchOutcome {
    pub open_center_providers: bool,
    pub refresh_settings_on_select: bool,
    pub sync_show_advanced: Option<bool>,
    pub status_notice: Option<String>,
    pub status_error_notice: Option<String>,
    pub http_op: Option<SealedProviderHttpOp>,
}

/// Read-only projection consumed by UI rendering chips.
#[derive(Debug, Clone)]
pub struct ProviderEditorView<'a> {
    pub is_new: bool,
    pub existing_id: Option<&'a str>,
    pub id: &'a str,
    pub label: &'a str,
    pub kind: ProviderKind,
    pub protocol: ProviderWireProtocol,
    pub supports_oauth: bool,
    pub base_url: &'a str,
    pub api_key: &'a str,
    pub has_api_key: bool,
    pub enabled: bool,
    pub default_model: &'a str,
    pub models: &'a [String],
    pub newly_discovered: &'a [String],
    pub model_filter: &'a str,
    pub new_model_input: &'a str,
    pub max_tokens: u64,
    pub first_response_timeout_ms: u64,
    pub timeout_ms: &'a str,
    pub max_in_flight: &'a str,
    pub cache_key_mode: PromptCacheKeyMode,
    pub prompt_cache_retention: &'a str,
    pub anthropic_cache_ttl: &'a str,
    pub headers_json: &'a str,
    pub oauth_authorized: bool,
    pub oauth_email: &'a str,
    pub show_advanced: bool,
    pub show_api_key: bool,
    pub dirty: bool,
    pub saving: bool,
    pub discovering: bool,
    pub discover_notice: Option<&'a str>,
    pub discover_error: Option<&'a str>,
    pub mobile_detail_open: bool,
    pub probe_key: ProviderProbeKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProviderEditorDraft {
    target: ProviderEditorTarget,
    label: String,
    kind: ProviderKind,
    protocol: ProviderWireProtocol,
    base_url: String,
    api_key: String,
    has_api_key: bool,
    enabled: bool,
    default_model: String,
    models: Vec<String>,
    newly_discovered: Vec<String>,
    model_filter: String,
    new_model_input: String,
    max_tokens: u64,
    first_response_timeout_ms: u64,
    timeout_ms: String,
    max_in_flight: String,
    cache_key_mode: PromptCacheKeyMode,
    prompt_cache_retention: String,
    anthropic_cache_ttl: String,
    headers_json: String,
    oauth_authorized: bool,
    oauth_email: String,
    show_advanced: bool,
    show_api_key: bool,
    dirty: bool,
    saving: bool,
    discovering: bool,
    discover_notice: Option<String>,
    discover_error: Option<String>,
    mobile_detail_open: bool,
}

impl Default for ProviderEditorDraft {
    fn default() -> Self {
        Self {
            target: ProviderEditorTarget::default(),
            label: String::new(),
            kind: ProviderKind::Http,
            protocol: ProviderWireProtocol::Responses,
            base_url: String::new(),
            api_key: String::new(),
            has_api_key: false,
            enabled: true,
            default_model: String::new(),
            models: Vec::new(),
            newly_discovered: Vec::new(),
            model_filter: String::new(),
            new_model_input: String::new(),
            max_tokens: 32_768,
            first_response_timeout_ms: 90_000,
            timeout_ms: String::new(),
            max_in_flight: String::new(),
            cache_key_mode: PromptCacheKeyMode::Default,
            prompt_cache_retention: String::new(),
            anthropic_cache_ttl: String::new(),
            headers_json: String::new(),
            oauth_authorized: false,
            oauth_email: String::new(),
            show_advanced: false,
            show_api_key: false,
            dirty: false,
            saving: false,
            discovering: false,
            discover_notice: None,
            discover_error: None,
            mobile_detail_open: false,
        }
    }
}

/// Sealed single-owner state container for the Provider Workbench.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderWorkbenchState {
    draft: ProviderEditorDraft,
    model_probes: BTreeMap<(ProviderProbeKey, String), ProviderModelProbeState>,
    probe_seq: u64,
    probe_inflight_tags: BTreeMap<String, (ProviderProbeKey, String)>,
}

fn format_headers_json(headers: &BTreeMap<String, String>) -> String {
    if headers.is_empty() {
        return String::new();
    }
    serde_json::to_string_pretty(headers).unwrap_or_default()
}

fn parse_headers_json(raw: &str) -> Result<BTreeMap<String, String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(BTreeMap::new());
    }
    let val: Value =
        serde_json::from_str(trimmed).map_err(|e| format!("Headers JSON 格式错误：{e}"))?;
    let Some(obj) = val.as_object() else {
        return Err("Headers 必须是 JSON 对象（例如 {\"X-Custom\": \"val\"}）".to_string());
    };
    let mut out = BTreeMap::new();
    for (k, v) in obj {
        let key = k.trim();
        if key.is_empty() {
            continue;
        }
        let s = match v {
            Value::String(s) => s.trim().to_string(),
            Value::Null => continue,
            other => other.to_string(),
        };
        out.insert(key.to_string(), s);
    }
    Ok(out)
}

fn encode_object_inner(map: &Map<String, Value>) -> Result<String, String> {
    let json = serde_json::to_string(&Value::Object(map.clone()))
        .map_err(|e| format!("序列化请求失败：{e}"))?;
    Ok(json
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .unwrap_or("")
        .to_string())
}

fn draft_from_pool_option(
    p: &ProviderPoolOption,
    preserve_ui_flags: Option<&ProviderEditorDraft>,
) -> ProviderEditorDraft {
    let default_model = if !p.default_model.trim().is_empty() {
        p.default_model.trim().to_string()
    } else {
        p.models.first().cloned().unwrap_or_default()
    };
    let kind = parse_provider_kind(&p.kind);
    let protocol = if p.protocol.trim().is_empty() {
        lookup_provider_kind(kind).default_protocol
    } else {
        parse_provider_protocol(&p.protocol)
    };
    let (show_adv, show_key, filter, mobile_open, disc_notice, disc_err) = match preserve_ui_flags {
        Some(prev) => (
            prev.show_advanced,
            prev.show_api_key,
            prev.model_filter.clone(),
            prev.mobile_detail_open,
            prev.discover_notice.clone(),
            prev.discover_error.clone(),
        ),
        None => (false, false, String::new(), true, None, None),
    };
    let cache_key_mode = match p.send_prompt_cache_key {
        Some(true) => PromptCacheKeyMode::Enabled,
        Some(false) => PromptCacheKeyMode::Disabled,
        None => PromptCacheKeyMode::Default,
    };
    ProviderEditorDraft {
        target: ProviderEditorTarget::Existing {
            provider_id: ProviderId(p.id.trim().to_string()),
        },
        label: p.label.clone(),
        kind,
        protocol,
        base_url: p.base_url.clone(),
        api_key: String::new(),
        has_api_key: p.has_api_key,
        enabled: p.enabled,
        default_model,
        models: p.models.clone(),
        newly_discovered: preserve_ui_flags
            .map(|prev| prev.newly_discovered.clone())
            .unwrap_or_default(),
        model_filter: filter,
        new_model_input: String::new(),
        max_tokens: if p.max_tokens > 0 { p.max_tokens } else { 32_768 },
        first_response_timeout_ms: if p.first_response_timeout_ms > 0 {
            p.first_response_timeout_ms
        } else {
            90_000
        },
        timeout_ms: p
            .timeout_ms
            .filter(|&v| v > 0)
            .map(|v| v.to_string())
            .unwrap_or_default(),
        max_in_flight: p.max_in_flight.map(|v| v.to_string()).unwrap_or_default(),
        cache_key_mode,
        prompt_cache_retention: p.prompt_cache_retention.clone(),
        anthropic_cache_ttl: p.anthropic_cache_ttl.clone(),
        headers_json: format_headers_json(&p.headers),
        oauth_authorized: p.oauth_authorized,
        oauth_email: p.oauth_email.clone(),
        show_advanced: show_adv,
        show_api_key: show_key,
        dirty: false,
        saving: false,
        discovering: false,
        discover_notice: disc_notice,
        discover_error: disc_err,
        mobile_detail_open: mobile_open,
    }
}

fn base_provider_req_map(draft: &ProviderEditorDraft) -> Result<Map<String, Value>, String> {
    let headers = parse_headers_json(&draft.headers_json)?;
    let mut map = Map::new();
    if let Some(id) = draft.target.existing_id() {
        map.insert("id".to_string(), Value::String(id.as_str().to_string()));
    }
    let kind_wire = lookup_provider_kind(draft.kind).wire;
    let proto_wire = lookup_canonical_protocol(draft.protocol).wire;
    map.insert("kind".to_string(), Value::String(kind_wire.to_string()));
    map.insert("protocol".to_string(), Value::String(proto_wire.to_string()));
    if !draft.base_url.trim().is_empty() {
        map.insert(
            "baseUrl".to_string(),
            Value::String(draft.base_url.trim().to_string()),
        );
    }
    if !draft.api_key.trim().is_empty() {
        map.insert(
            "apiKey".to_string(),
            Value::String(draft.api_key.trim().to_string()),
        );
    }
    if !headers.is_empty() {
        let h_map: Map<String, Value> = headers
            .into_iter()
            .map(|(k, v)| (k, Value::String(v)))
            .collect();
        map.insert("headers".to_string(), Value::Object(h_map));
    }
    Ok(map)
}

fn build_upsert_capability(draft: &ProviderEditorDraft) -> Result<SealedProviderHttpOp, String> {
    let id = draft.target.resolve_for_save()?;
    let mut map = base_provider_req_map(draft)?;
    map.insert("id".to_string(), Value::String(id.as_str().to_string()));
    let label = draft.label.trim();
    map.insert(
        "label".to_string(),
        Value::String(if label.is_empty() {
            id.as_str().to_string()
        } else {
            label.to_string()
        }),
    );
    map.insert("enabled".to_string(), Value::Bool(draft.enabled));
    // Always emit the exact curated models array (including `[]`) so deletions persist.
    let clean_models: Vec<Value> = draft
        .models
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| Value::String(s.to_string()))
        .collect();
    let effective_default = if clean_models.is_empty() {
        String::new()
    } else if clean_models
        .iter()
        .any(|v| v.as_str() == Some(draft.default_model.trim()))
    {
        draft.default_model.trim().to_string()
    } else {
        clean_models
            .first()
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    map.insert("models".to_string(), Value::Array(clean_models));
    if !effective_default.is_empty() {
        map.insert("model".to_string(), Value::String(effective_default));
    }
    if draft.max_tokens > 0 {
        map.insert(
            "maxTokens".to_string(),
            Value::Number(draft.max_tokens.into()),
        );
    }
    if draft.first_response_timeout_ms > 0 {
        map.insert(
            "firstResponseTimeoutMs".to_string(),
            Value::Number(draft.first_response_timeout_ms.into()),
        );
    }
    let timeout_trim = draft.timeout_ms.trim();
    if !timeout_trim.is_empty() {
        let parsed = timeout_trim
            .parse::<u64>()
            .map_err(|_| "timeoutMs 必须为正整数（毫秒）".to_string())?;
        if parsed > 0 {
            map.insert("timeoutMs".to_string(), Value::Number(parsed.into()));
        }
    }
    let inflight_trim = draft.max_in_flight.trim();
    if inflight_trim.is_empty() {
        map.insert("maxInFlight".to_string(), Value::Null);
    } else {
        let parsed = inflight_trim
            .parse::<u64>()
            .map_err(|_| "maxInFlight 必须为非负整数".to_string())?;
        map.insert("maxInFlight".to_string(), Value::Number(parsed.into()));
    }
    if let Some(flag) = lookup_cache_key_mode(draft.cache_key_mode).json_bool {
        map.insert("sendPromptCacheKey".to_string(), Value::Bool(flag));
    }
    let pcr = draft.prompt_cache_retention.trim();
    if !pcr.is_empty() {
        map.insert(
            "promptCacheRetention".to_string(),
            Value::String(pcr.to_string()),
        );
    }
    let acttl = draft.anthropic_cache_ttl.trim();
    if !acttl.is_empty() {
        map.insert(
            "anthropicCacheTtl".to_string(),
            Value::String(acttl.to_string()),
        );
    }
    let extra_json = encode_object_inner(&map)?;
    Ok(SealedProviderHttpOp {
        notice: format!("正在保存 Provider `{}` 配置...", id.as_str()),
        tag: "op:provider.upsert".to_string(),
        target_id: id.as_str().to_string(),
        op: "upsert".to_string(),
        extra_json,
    })
}

fn build_discover_capability(draft: &ProviderEditorDraft) -> Result<SealedProviderHttpOp, String> {
    let mut map = base_provider_req_map(draft)?;
    map.insert("persist".to_string(), Value::Bool(false));
    let extra_json = encode_object_inner(&map)?;
    Ok(SealedProviderHttpOp {
        notice: "正在从接口自动拉取可用模型列表...".to_string(),
        tag: "op:provider.discover_models:editor".to_string(),
        target_id: "pool".to_string(),
        op: "discover_models".to_string(),
        extra_json,
    })
}

fn build_probe_capability(
    draft: &ProviderEditorDraft,
    tag: String,
    model: &str,
) -> Result<SealedProviderHttpOp, String> {
    let mut map = base_provider_req_map(draft)?;
    map.insert("model".to_string(), Value::String(model.to_string()));
    let extra_json = encode_object_inner(&map)?;
    Ok(SealedProviderHttpOp {
        notice: format!("正在探活模型 `{model}`..."),
        tag,
        target_id: "pool".to_string(),
        op: "probe".to_string(),
        extra_json,
    })
}

impl ProviderWorkbenchState {
    pub fn editor_view(&self) -> ProviderEditorView<'_> {
        let d = &self.draft;
        ProviderEditorView {
            is_new: d.target.is_new(),
            existing_id: d.target.existing_id().map(ProviderId::as_str),
            id: d.target.display_id(),
            label: &d.label,
            kind: d.kind,
            protocol: d.protocol,
            supports_oauth: lookup_provider_kind(d.kind).supports_oauth,
            base_url: &d.base_url,
            api_key: &d.api_key,
            has_api_key: d.has_api_key,
            enabled: d.enabled,
            default_model: &d.default_model,
            models: &d.models,
            newly_discovered: &d.newly_discovered,
            model_filter: &d.model_filter,
            new_model_input: &d.new_model_input,
            max_tokens: d.max_tokens,
            first_response_timeout_ms: d.first_response_timeout_ms,
            timeout_ms: &d.timeout_ms,
            max_in_flight: &d.max_in_flight,
            cache_key_mode: d.cache_key_mode,
            prompt_cache_retention: &d.prompt_cache_retention,
            anthropic_cache_ttl: &d.anthropic_cache_ttl,
            headers_json: &d.headers_json,
            oauth_authorized: d.oauth_authorized,
            oauth_email: &d.oauth_email,
            show_advanced: d.show_advanced,
            show_api_key: d.show_api_key,
            dirty: d.dirty,
            saving: d.saving,
            discovering: d.discovering,
            discover_notice: d.discover_notice.as_deref(),
            discover_error: d.discover_error.as_deref(),
            mobile_detail_open: d.mobile_detail_open,
            probe_key: d.target.probe_key(),
        }
    }

    pub fn probe_for(
        &self,
        key: &ProviderProbeKey,
        model: &str,
    ) -> Option<&ProviderModelProbeState> {
        self.model_probes
            .get(&(key.clone(), model.trim().to_string()))
    }

    pub fn mobile_detail_open(&self) -> bool {
        self.draft.mobile_detail_open
    }

    /// Single sealed mutation entry for all `provider_ui` workbench operations.
    /// Returns `None` when `(op, target_id)` belongs to another domain (e.g. role routing).
    pub fn dispatch_ui_op(
        &mut self,
        op: &str,
        target_id: &str,
        arg1: &str,
        pool: &[ProviderPoolOption],
        default_provider_id: &str,
        active_center_tab: &str,
    ) -> Option<ProviderWorkbenchOutcome> {
        let kind = lookup_provider_ui_op(op, target_id)?;
        let mut out = ProviderWorkbenchOutcome::default();
        match kind {
            ProviderUiOpKind::ToggleAdvanced => {
                self.draft.show_advanced = !self.draft.show_advanced;
                out.sync_show_advanced = Some(self.draft.show_advanced);
            }
            ProviderUiOpKind::ToggleApiKey => {
                self.draft.show_api_key = !self.draft.show_api_key;
            }
            ProviderUiOpKind::ToggleEnabled => {
                self.draft.enabled = !self.draft.enabled;
                self.draft.dirty = true;
            }
            ProviderUiOpKind::SelectProvider => {
                out.open_center_providers = true;
                out.refresh_settings_on_select = true;
                self.open_existing(pool, target_id);
            }
            ProviderUiOpKind::NewProvider => {
                out.open_center_providers = true;
                self.open_new();
            }
            ProviderUiOpKind::OpenPoolAdd => {
                out.open_center_providers = true;
                self.open_new();
            }
            ProviderUiOpKind::OpenPoolEdit => {
                out.open_center_providers = true;
                self.open_existing(pool, arg1);
            }
            ProviderUiOpKind::MobileBackList => {
                self.draft.mobile_detail_open = false;
            }
            ProviderUiOpKind::SetDraftField => {
                self.set_field(target_id, arg1);
            }
            ProviderUiOpKind::ResetDraft => {
                self.reset_draft(pool, default_provider_id, active_center_tab);
            }
            ProviderUiOpKind::AddModel => {
                if self.add_model(arg1) {
                    out.status_notice =
                        Some("已添加模型到草稿，点击「保存配置」生效".to_string());
                }
            }
            ProviderUiOpKind::RemoveModel => {
                let model = if arg1.trim().is_empty() {
                    target_id
                } else {
                    arg1
                };
                self.remove_model(model);
            }
            ProviderUiOpKind::RemoveFilteredModels => {
                let removed = self.remove_filtered_models();
                if removed > 0 {
                    out.status_notice = Some(format!(
                        "已删除 {removed} 个匹配筛选条件的模型，点击「保存配置」生效"
                    ));
                }
            }
            ProviderUiOpKind::SetDefaultModel => {
                let model = if arg1.trim().is_empty() {
                    target_id
                } else {
                    arg1
                };
                self.set_default_model(model);
            }
            ProviderUiOpKind::ClearModels => {
                self.clear_models();
            }
            ProviderUiOpKind::SaveDraft => {
                self.apply_json_patch(arg1);
                match build_upsert_capability(&self.draft) {
                    Ok(cap) => {
                        self.draft.saving = true;
                        out.status_notice = Some(cap.notice.clone());
                        out.http_op = Some(cap);
                    }
                    Err(err) => {
                        out.status_error_notice = Some(err);
                    }
                }
            }
            ProviderUiOpKind::DiscoverDraftModels => {
                self.apply_json_patch(arg1);
                match build_discover_capability(&self.draft) {
                    Ok(cap) => {
                        self.draft.discovering = true;
                        self.draft.discover_notice = None;
                        self.draft.discover_error = None;
                        out.status_notice = Some(cap.notice.clone());
                        out.http_op = Some(cap);
                    }
                    Err(err) => {
                        self.draft.discover_error = Some(err.clone());
                        out.status_error_notice = Some(err);
                    }
                }
            }
            ProviderUiOpKind::ProbeModel => {
                self.apply_json_patch(arg1);
                let model = target_id.trim();
                if !model.is_empty() {
                    let next_seq = self.probe_seq.saturating_add(1);
                    let tag = format!("op:provider.probe:{next_seq}");
                    match build_probe_capability(&self.draft, tag.clone(), model) {
                        Ok(cap) => {
                            self.probe_seq = next_seq;
                            let pkey = self.draft.target.probe_key();
                            self.probe_inflight_tags
                                .insert(tag, (pkey.clone(), model.to_string()));
                            self.model_probes.insert(
                                (pkey, model.to_string()),
                                ProviderModelProbeState {
                                    status: ProviderModelProbeStatus::Probing,
                                    latency_ms: None,
                                    reply_preview: String::new(),
                                    error: String::new(),
                                },
                            );
                            out.status_notice = Some(cap.notice.clone());
                            out.http_op = Some(cap);
                        }
                        Err(err) => {
                            out.status_error_notice = Some(err);
                        }
                    }
                }
            }
        }
        Some(out)
    }

    pub fn ensure_selected(
        &mut self,
        pool: &[ProviderPoolOption],
        default_provider_id: &str,
        active_center_tab: &str,
    ) {
        if self.draft.target.is_new() {
            return;
        }
        if let Some(current_id) = self.draft.target.existing_id() {
            if let Some(entry) = pool.iter().find(|p| p.id == current_id.as_str()) {
                if !self.draft.dirty && !self.draft.saving {
                    let prev = self.draft.clone();
                    self.draft = draft_from_pool_option(entry, Some(&prev));
                }
                return;
            }
        }
        let on_workbench =
            resolve_settings_tab_surface(active_center_tab) == SettingsTabSurface::CenterProviderWorkbench;
        if !on_workbench && self.draft.target.existing_id().is_none() {
            return;
        }
        let preferred = if !default_provider_id.trim().is_empty() {
            pool.iter().find(|p| p.id == default_provider_id)
        } else {
            None
        };
        if let Some(entry) = preferred.or_else(|| pool.first()) {
            let mut next = draft_from_pool_option(entry, None);
            next.mobile_detail_open = self.draft.mobile_detail_open;
            self.draft = next;
        } else if on_workbench {
            self.draft = ProviderEditorDraft {
                target: ProviderEditorTarget::New {
                    draft_id: String::new(),
                },
                mobile_detail_open: self.draft.mobile_detail_open,
                ..ProviderEditorDraft::default()
            };
        }
    }

    pub fn on_upsert_ok(&mut self, val: &Value) -> String {
        let d = &mut self.draft;
        d.saving = false;
        d.dirty = false;
        let saved_id = d.target.display_id().trim().to_string();
        if let Ok(parsed) = ProviderId::parse(&saved_id) {
            d.target = ProviderEditorTarget::Existing {
                provider_id: parsed,
            };
        }
        if !d.api_key.trim().is_empty() {
            d.has_api_key = true;
        }
        d.api_key.clear();
        d.newly_discovered.clear();
        if let Some(pool) = val.get("pool").and_then(Value::as_array) {
            if pool
                .iter()
                .find(|e| e.get("id").and_then(Value::as_str) == Some(saved_id.as_str()))
                .and_then(|e| e.get("hasApiKey").and_then(Value::as_bool))
                == Some(true)
            {
                d.has_api_key = true;
            }
        }
        "已保存 Provider 配置".to_string()
    }

    pub fn on_upsert_err(&mut self) {
        self.draft.saving = false;
    }

    pub fn on_discover_ok(&mut self, val: &Value) {
        self.draft.discovering = false;
        if val.get("ok").and_then(Value::as_bool) == Some(false) {
            let err = val
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("拉取模型列表失败")
                .to_string();
            self.draft.discover_notice = None;
            self.draft.discover_error = Some(err);
            return;
        }
        let fetched: Vec<String> = val
            .get("models")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| {
                        v.as_str()
                            .or_else(|| v.get("id").and_then(Value::as_str))
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.draft.discover_error = None;
        if fetched.is_empty() {
            self.draft.discover_notice = Some(
                "接口返回空模型列表，请检查 Base URL / API Key 或手动添加模型".to_string(),
            );
            return;
        }
        let added = self.merge_discovered_models(&fetched);
        self.draft.discover_notice = Some(format!(
            "已拉取 {} 个模型（新增 {} 个），可删除不想展示的模型后点击「保存配置」",
            fetched.len(),
            added
        ));
    }

    pub fn on_discover_err(&mut self, err_msg: String) {
        self.draft.discovering = false;
        self.draft.discover_error = Some(err_msg);
    }

    pub fn on_probe_ok(&mut self, tag: &str, val: &Value) -> Option<String> {
        let tracked = self.probe_inflight_tags.remove(tag);
        let resp_model = val
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let (pkey, model) =
            tracked.or_else(|| resp_model.map(|m| (self.draft.target.probe_key(), m)))?;
        let ok = val.get("ok").and_then(Value::as_bool).unwrap_or(false);
        let latency_ms = val.get("latencyMs").and_then(Value::as_u64);
        let reply_preview = val
            .get("replyPreview")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let error = val
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let status = if ok {
            ProviderModelProbeStatus::Ok
        } else {
            ProviderModelProbeStatus::Err
        };
        let visual = resolve_provider_probe_visual(Some(status));
        self.model_probes.insert(
            (pkey, model.clone()),
            ProviderModelProbeState {
                status,
                latency_ms,
                reply_preview,
                error,
            },
        );
        Some(match latency_ms {
            Some(ms) => format!("模型 `{model}` 探活{}（{ms}ms）", visual.badge_label),
            None => format!("模型 `{model}` 探活{}", visual.badge_label),
        })
    }

    pub fn on_probe_err(&mut self, tag: &str, err_msg: String) -> Option<String> {
        let (pkey, model) = self.probe_inflight_tags.remove(tag)?;
        let visual = resolve_provider_probe_visual(Some(ProviderModelProbeStatus::Err));
        self.model_probes.insert(
            (pkey, model.clone()),
            ProviderModelProbeState {
                status: ProviderModelProbeStatus::Err,
                latency_ms: None,
                reply_preview: String::new(),
                error: err_msg,
            },
        );
        Some(format!("模型 `{model}` 探活{}", visual.badge_label))
    }

    pub fn on_delete_ok(
        &mut self,
        pool: &[ProviderPoolOption],
        default_provider_id: &str,
        active_center_tab: &str,
    ) {
        self.ensure_selected(pool, default_provider_id, active_center_tab);
    }

    fn open_existing(&mut self, pool: &[ProviderPoolOption], provider_id: &str) {
        let pid = provider_id.trim();
        if let Some(entry) = pool.iter().find(|p| p.id == pid) {
            self.draft = draft_from_pool_option(entry, None);
        }
    }

    fn open_new(&mut self) {
        self.draft = ProviderEditorDraft {
            target: ProviderEditorTarget::New {
                draft_id: String::new(),
            },
            mobile_detail_open: true,
            ..ProviderEditorDraft::default()
        };
    }

    fn reset_draft(
        &mut self,
        pool: &[ProviderPoolOption],
        default_provider_id: &str,
        active_center_tab: &str,
    ) {
        if self.draft.target.is_new() {
            self.open_new();
        } else if let Some(target_id) = self.draft.target.existing_id() {
            let owned = target_id.as_str().to_string();
            if let Some(entry) = pool.iter().find(|p| p.id == owned) {
                self.draft = draft_from_pool_option(entry, None);
            } else {
                self.ensure_selected(pool, default_provider_id, active_center_tab);
            }
        } else {
            self.ensure_selected(pool, default_provider_id, active_center_tab);
        }
    }

    fn set_field(&mut self, field: &str, value: &str) {
        let Some(field_key) = lookup_provider_draft_field(field) else {
            return;
        };
        let d = &mut self.draft;
        match field_key {
            ProviderEditorFieldKey::Id => {
                if let ProviderEditorTarget::New { draft_id } = &mut d.target {
                    let next = value.trim().to_string();
                    if *draft_id != next {
                        *draft_id = next;
                        d.dirty = true;
                    }
                }
            }
            ProviderEditorFieldKey::Label => {
                if d.label != value {
                    d.label = value.to_string();
                    d.dirty = true;
                }
            }
            ProviderEditorFieldKey::Kind => {
                let next_kind = parse_provider_kind(value);
                if d.kind != next_kind {
                    d.kind = next_kind;
                    let kind_rule = lookup_provider_kind(next_kind);
                    let cur_proto_oauth = d.protocol == ProviderWireProtocol::CodexResponses;
                    if kind_rule.supports_oauth || cur_proto_oauth {
                        d.protocol = kind_rule.default_protocol;
                    }
                    d.dirty = true;
                }
            }
            ProviderEditorFieldKey::Protocol => {
                let next = parse_provider_protocol(value);
                if d.protocol != next {
                    d.protocol = next;
                    d.dirty = true;
                }
            }
            ProviderEditorFieldKey::BaseUrl => {
                let next = value.trim().to_string();
                if d.base_url != next {
                    d.base_url = next;
                    d.dirty = true;
                }
            }
            ProviderEditorFieldKey::ApiKey => {
                if d.api_key != value {
                    d.api_key = value.to_string();
                    if !value.is_empty() {
                        d.dirty = true;
                    }
                }
            }
            ProviderEditorFieldKey::Enabled => {
                let next = crate::wire_tables::is_truthy_toggle_wire(value);
                if d.enabled != next {
                    d.enabled = next;
                    d.dirty = true;
                }
            }
            ProviderEditorFieldKey::MaxTokens => {
                if let Ok(n) = value.trim().parse::<u64>() {
                    let next = n.max(1024);
                    if d.max_tokens != next {
                        d.max_tokens = next;
                        d.dirty = true;
                    }
                }
            }
            ProviderEditorFieldKey::FirstResponseTimeoutMs => {
                if let Ok(n) = value.trim().parse::<u64>() {
                    if d.first_response_timeout_ms != n {
                        d.first_response_timeout_ms = n;
                        d.dirty = true;
                    }
                }
            }
            ProviderEditorFieldKey::TimeoutMs => {
                let next = value.trim().to_string();
                if d.timeout_ms != next {
                    d.timeout_ms = next;
                    d.dirty = true;
                }
            }
            ProviderEditorFieldKey::MaxInFlight => {
                let next = value.trim().to_string();
                if d.max_in_flight != next {
                    d.max_in_flight = next;
                    d.dirty = true;
                }
            }
            ProviderEditorFieldKey::SendPromptCacheKey => {
                let next = parse_cache_key_mode(value);
                if d.cache_key_mode != next {
                    d.cache_key_mode = next;
                    d.dirty = true;
                }
            }
            ProviderEditorFieldKey::PromptCacheRetention => {
                let next = value.trim().to_string();
                if d.prompt_cache_retention != next {
                    d.prompt_cache_retention = next;
                    d.dirty = true;
                }
            }
            ProviderEditorFieldKey::AnthropicCacheTtl => {
                let next = value.trim().to_string();
                if d.anthropic_cache_ttl != next {
                    d.anthropic_cache_ttl = next;
                    d.dirty = true;
                }
            }
            ProviderEditorFieldKey::HeadersJson => {
                if d.headers_json != value {
                    d.headers_json = value.to_string();
                    d.dirty = true;
                }
            }
            ProviderEditorFieldKey::ModelFilter => {
                d.model_filter = value.to_string();
            }
            ProviderEditorFieldKey::NewModelInput => {
                d.new_model_input = value.to_string();
            }
        }
    }

    fn apply_json_patch(&mut self, raw_json: &str) {
        let trimmed = raw_json.trim();
        if trimmed.is_empty() {
            return;
        }
        let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(trimmed) else {
            return;
        };
        for (k, v) in obj {
            if let Some(s) = v.as_str() {
                self.set_field(&k, s);
            } else if let Some(b) = v.as_bool() {
                self.set_field(&k, if b { "true" } else { "false" });
            } else if let Some(n) = v.as_u64() {
                self.set_field(&k, &n.to_string());
            }
        }
    }

    fn merge_discovered_models(&mut self, fetched: &[String]) -> usize {
        let d = &mut self.draft;
        let mut fresh = Vec::new();
        for raw in fetched {
            let model = raw.trim();
            if !model.is_empty()
                && !d.models.iter().any(|existing| existing == model)
                && !fresh.iter().any(|existing: &String| existing == model)
            {
                fresh.push(model.to_string());
            }
        }
        let added = fresh.len();
        if added > 0 {
            let mut merged = fresh.clone();
            merged.append(&mut d.models);
            d.models = merged;
            for m in fresh {
                if !d.newly_discovered.iter().any(|n| n == &m) {
                    d.newly_discovered.push(m);
                }
            }
            d.dirty = true;
        }
        if d.default_model.trim().is_empty() {
            if let Some(first) = d.models.first() {
                d.default_model = first.clone();
            }
        }
        added
    }

    fn add_model(&mut self, raw: &str) -> bool {
        let d = &mut self.draft;
        let source = if raw.trim().is_empty() {
            d.new_model_input.clone()
        } else {
            raw.to_string()
        };
        let mut added = 0usize;
        for part in source.split([',', '\n']) {
            let model = part.trim();
            if !model.is_empty() && !d.models.iter().any(|existing| existing == model) {
                d.models.push(model.to_string());
                added += 1;
            }
        }
        if d.default_model.trim().is_empty() {
            if let Some(first) = d.models.first() {
                d.default_model = first.clone();
            }
        }
        d.new_model_input.clear();
        if added > 0 {
            d.dirty = true;
        }
        added > 0
    }

    fn remove_model(&mut self, model: &str) -> bool {
        let target = model.trim();
        if target.is_empty() {
            return false;
        }
        let d = &mut self.draft;
        let before = d.models.len();
        d.models.retain(|m| m != target);
        d.newly_discovered.retain(|m| m != target);
        let removed = d.models.len() != before;
        if d.default_model.trim() == target {
            d.default_model = d.models.first().cloned().unwrap_or_default();
            d.dirty = true;
        }
        if removed {
            d.dirty = true;
        }
        removed
    }

    fn remove_filtered_models(&mut self) -> usize {
        let d = &mut self.draft;
        let filter_lc = d.model_filter.trim().to_ascii_lowercase();
        if filter_lc.is_empty() {
            return 0;
        }
        let before = d.models.len();
        d.models
            .retain(|m| !m.to_ascii_lowercase().contains(&filter_lc));
        d.newly_discovered
            .retain(|m| d.models.iter().any(|existing| existing == m));
        let removed = before.saturating_sub(d.models.len());
        if removed > 0 {
            if !d.models.iter().any(|m| m == d.default_model.trim()) {
                d.default_model = d.models.first().cloned().unwrap_or_default();
            }
            d.model_filter.clear();
            d.dirty = true;
        }
        removed
    }

    fn set_default_model(&mut self, model: &str) {
        let target = model.trim();
        if target.is_empty() {
            return;
        }
        let d = &mut self.draft;
        if !d.models.iter().any(|m| m == target) {
            d.models.push(target.to_string());
        }
        d.default_model = target.to_string();
        d.dirty = true;
    }

    fn clear_models(&mut self) {
        let d = &mut self.draft;
        if !d.models.is_empty() || !d.default_model.is_empty() {
            d.models.clear();
            d.newly_discovered.clear();
            d.default_model.clear();
            d.dirty = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_pool() -> Vec<ProviderPoolOption> {
        vec![ProviderPoolOption {
            id: "rcc-main".to_string(),
            label: "RCC Responses".to_string(),
            kind: "http".to_string(),
            protocol: "responses".to_string(),
            base_url: "http://127.0.0.1:4444/v1".to_string(),
            enabled: true,
            default_model: "m1".to_string(),
            models: vec!["m1".to_string(), "m2".to_string()],
            ..ProviderPoolOption::default()
        }]
    }

    #[test]
    fn declarative_tables_are_conflict_free_and_exhaustive() {
        for row in PROVIDER_EDITOR_KIND_TABLE {
            assert_eq!(lookup_provider_kind(row.kind).wire, row.wire);
            assert_eq!(parse_provider_kind(row.wire), row.kind);
        }
        for proto in [
            ProviderWireProtocol::Responses,
            ProviderWireProtocol::OpenaiChat,
            ProviderWireProtocol::Anthropic,
            ProviderWireProtocol::CodexResponses,
        ] {
            let row = lookup_canonical_protocol(proto);
            assert!(row.canonical);
            assert_eq!(parse_provider_protocol(row.wire), proto);
        }
        for mode in [
            PromptCacheKeyMode::Default,
            PromptCacheKeyMode::Enabled,
            PromptCacheKeyMode::Disabled,
        ] {
            let row = lookup_cache_key_mode(mode);
            assert_eq!(parse_cache_key_mode(row.wire), mode);
        }
        for status in [
            None,
            Some(ProviderModelProbeStatus::Probing),
            Some(ProviderModelProbeStatus::Ok),
            Some(ProviderModelProbeStatus::Err),
        ] {
            let _ = resolve_provider_probe_visual(status);
        }
        assert_eq!(
            resolve_settings_tab_surface("providers"),
            SettingsTabSurface::CenterProviderWorkbench
        );
        assert_eq!(
            resolve_settings_tab_surface("routing"),
            SettingsTabSurface::DrawerRemoteSettings
        );
    }

    #[test]
    fn provider_id_parse_and_existing_target_immutability() {
        assert!(ProviderId::parse("   ").is_err());
        assert_eq!(ProviderId::parse(" rcc ").unwrap().as_str(), "rcc");

        let pool = sample_pool();
        let mut wb = ProviderWorkbenchState::default();
        wb.ensure_selected(&pool, "rcc-main", "providers");
        assert_eq!(wb.editor_view().existing_id, Some("rcc-main"));

        wb.dispatch_ui_op("set_draft_field", "id", "mutated-id", &pool, "rcc-main", "providers");
        assert_eq!(wb.editor_view().id, "rcc-main");
        assert!(!wb.editor_view().dirty);
    }

    #[test]
    fn invalid_headers_emit_no_capability_and_delete_reassigns_default() {
        let pool = sample_pool();
        let mut wb = ProviderWorkbenchState::default();
        wb.ensure_selected(&pool, "rcc-main", "providers");

        wb.dispatch_ui_op("set_draft_field", "headers_json", "{bad", &pool, "rcc-main", "providers");
        let out = wb
            .dispatch_ui_op("save_draft", "", "", &pool, "rcc-main", "providers")
            .unwrap();
        assert!(out.http_op.is_none());
        assert!(out.status_error_notice.is_some());
        assert!(!wb.editor_view().saving);

        wb.dispatch_ui_op("remove_model", "m1", "", &pool, "rcc-main", "providers");
        assert_eq!(wb.editor_view().default_model, "m2");
        assert_eq!(wb.editor_view().models, &["m2".to_string()]);
    }
}
