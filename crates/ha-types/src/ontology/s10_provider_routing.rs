//! Strongly-typed L0 Base ontology ports for Subject `S10_PROVIDER_ROUTING`
//! (provider/model/protocol selection and failover/probe policy adjudication).

use super::{non_empty, SubjectMintSeal};
use crate::{ModelEndpointConfig, ProviderProtocol};
use serde::{Deserialize, Serialize};

/// Transport adapter kind resolved from `ProviderPoolEntry.kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderTransportMode {
    CodexOauth,
    AgyCli,
    PiCli,
    HttpEndpoint,
}

/// Failover error handling disposition resolved from `FALLBACK_PROBE_POLICY_TABLE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FallbackResolutionErrorAction {
    SkipCandidateAndContinue,
    ReturnError,
}

/// Target mode entering `S10_PROVIDER_SELECT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderSelectMode {
    /// Live endpoint resolution for a Task turn (`resolve_live_task_endpoint_via_chip`).
    TaskTurn,
    /// Two-Tier Intake endpoint resolution (`resolve_live_intake_endpoint_via_chip`).
    Intake,
    /// First routable default provider selection from pool (`resolve_first_routable_default_provider`).
    DefaultPoolOnly,
    /// Direct pool candidate selection & auth/circuit eligibility check.
    ExplicitCandidate,
    /// Save-time routing target validation & health warning synthesis.
    RoutingValidation,
}

/// Source tier that satisfied `S10_PROVIDER_SELECT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderSelectionSource {
    PoolEntry,
    StaticConfigProvider,
    DefaultEndpointFallback,
}

/// Pure routing & eligibility snapshot of one `ProviderPoolEntry` + live auth/health state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderCandidateSpec {
    pub id: String,
    pub kind: String,
    pub enabled: bool,
    pub protocol: Option<String>,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub models: Vec<String>,
    pub effort: Option<String>,
    pub prompt_mode: Option<String>,
    pub has_api_key: bool,
    pub oauth_authorized: bool,
    pub circuit_routable: bool,
    pub consecutive_failures: u32,
    pub circuit_open: bool,
    pub last_error: Option<String>,
}

/// Pure role routing defaults snapshot (`subagents.<role>`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RoleRoutingSpec {
    pub role_key: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub fallback_provider: Option<String>,
    pub fallback_model: Option<String>,
    pub fallback_providers: Vec<String>,
    pub failover_strategy: Option<String>,
}

/// Cold read-only routing pool, role defaults, global defaults, and precomputed task role key
/// injected via `&ProviderRoutingContext` into `S10_PROVIDER_SELECT` and `S10_PROVIDER_FAILOVER`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProviderRoutingContext {
    pub static_provider_ids: Vec<String>,
    pub global_fallback_providers: Vec<String>,
    pub role_defaults: Vec<RoleRoutingSpec>,
    pub pool: Vec<ProviderCandidateSpec>,
    pub task_role_key: Option<String>,
    pub default_provider_id: Option<String>,
    pub default_model_id: Option<String>,
    pub default_endpoint: Option<ModelEndpointConfig>,
    pub provider_mode: String,
}

impl ProviderRoutingContext {
    pub fn effective_provider_mode(&self) -> &str {
        let trimmed = self.provider_mode.trim();
        if trimmed.is_empty() {
            "rcc"
        } else {
            trimmed
        }
    }

    pub fn clean_default_provider_id(&self) -> Option<&str> {
        self.default_provider_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub fn clean_default_model_id(&self) -> Option<&str> {
        self.default_model_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub fn default_protocol(&self) -> ProviderProtocol {
        self.default_endpoint
            .as_ref()
            .map(|e| e.protocol)
            .unwrap_or(ProviderProtocol::Responses)
    }

    pub fn default_base_url(&self) -> &str {
        self.default_endpoint
            .as_ref()
            .map(|e| e.base_url.as_str())
            .unwrap_or("")
    }

    pub fn default_model(&self) -> &str {
        self.default_endpoint
            .as_ref()
            .map(|e| e.model.as_str())
            .unwrap_or("")
    }

    pub fn default_reasoning_effort(&self) -> Option<String> {
        self.default_endpoint
            .as_ref()
            .and_then(|e| e.reasoning_effort.clone())
    }
}

/// Compact hot-port request (`<= 64B`) entering `S10_PROVIDER_SELECT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderSelectRequest<'a> {
    pub mode: ProviderSelectMode,
    pub is_subagent: bool,
    pub allow_default_fallback: bool,
    pub require_enabled: bool,
    pub require_auth_and_circuit: bool,
    pub provider_id: Option<&'a str>,
    pub model_override: Option<&'a str>,
    pub agent_key: Option<&'a str>,
}

/// Inputs for minting a `ValidatedProviderSelect` inside `ha-operators/src/subjects/`.
pub struct ValidatedProviderSelectInput {
    pub mode: ProviderSelectMode,
    pub role_key: String,
    pub is_subagent: bool,
    pub snap_provider_id: Option<String>,
    pub snap_model_override: Option<String>,
    pub allow_default_fallback: bool,
    pub require_enabled: bool,
    pub require_auth_and_circuit: bool,
}

/// Port emitted by `ValidateProviderSelectInput` after normalizing mode, role routing key,
/// task/agent overrides, and boundary invariants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedProviderSelect {
    mode: ProviderSelectMode,
    role_key: String,
    is_subagent: bool,
    snap_provider_id: Option<String>,
    snap_model_override: Option<String>,
    allow_default_fallback: bool,
    require_enabled: bool,
    require_auth_and_circuit: bool,
}

impl ValidatedProviderSelect {
    pub fn validate_role_key(raw: &str) -> Result<String, String> {
        non_empty(raw, "roleKey")
    }

    pub fn mint(_seal: SubjectMintSeal, input: ValidatedProviderSelectInput) -> Self {
        Self {
            mode: input.mode,
            role_key: input.role_key,
            is_subagent: input.is_subagent,
            snap_provider_id: input.snap_provider_id,
            snap_model_override: input.snap_model_override,
            allow_default_fallback: input.allow_default_fallback,
            require_enabled: input.require_enabled,
            require_auth_and_circuit: input.require_auth_and_circuit,
        }
    }

    pub fn mode(&self) -> ProviderSelectMode {
        self.mode
    }

    pub fn role_key(&self) -> &str {
        &self.role_key
    }

    pub fn is_subagent(&self) -> bool {
        self.is_subagent
    }

    pub fn snap_provider_id(&self) -> Option<&str> {
        self.snap_provider_id.as_deref()
    }

    pub fn snap_model_override(&self) -> Option<&str> {
        self.snap_model_override.as_deref()
    }

    pub fn allow_default_fallback(&self) -> bool {
        self.allow_default_fallback
    }

    pub fn require_enabled(&self) -> bool {
        self.require_enabled
    }

    pub fn require_auth_and_circuit(&self) -> bool {
        self.require_auth_and_circuit
    }
}

/// Inputs for minting an `AdmittedProviderSelect` inside `ha-operators/src/subjects/`.
pub struct AdmittedProviderSelectInput {
    pub mode: ProviderSelectMode,
    pub role_key: String,
    pub source: ProviderSelectionSource,
    pub selected_provider_id: String,
    pub transport_mode: ProviderTransportMode,
    pub wire_protocol: ProviderProtocol,
    pub selected_model: Option<String>,
    pub effective_effort: Option<String>,
    pub resolved_base_url: Option<String>,
    pub requires_oauth_token: bool,
    pub auth_and_probe_routable: bool,
    pub static_config_lookup_id: Option<String>,
    pub fallback_kind_for_default: Option<&'static str>,
    pub health_warning: Option<String>,
}

/// Final admitted provider/model/protocol selection plan emitted by `S10_PROVIDER_SELECT`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedProviderSelect {
    mode: ProviderSelectMode,
    role_key: String,
    source: ProviderSelectionSource,
    selected_provider_id: String,
    transport_mode: ProviderTransportMode,
    wire_protocol: ProviderProtocol,
    selected_model: Option<String>,
    effective_effort: Option<String>,
    resolved_base_url: Option<String>,
    requires_oauth_token: bool,
    auth_and_probe_routable: bool,
    static_config_lookup_id: Option<String>,
    fallback_kind_for_default: Option<&'static str>,
    health_warning: Option<String>,
}

impl AdmittedProviderSelect {
    pub fn mint(_seal: SubjectMintSeal, input: AdmittedProviderSelectInput) -> Self {
        Self {
            mode: input.mode,
            role_key: input.role_key,
            source: input.source,
            selected_provider_id: input.selected_provider_id,
            transport_mode: input.transport_mode,
            wire_protocol: input.wire_protocol,
            selected_model: input.selected_model,
            effective_effort: input.effective_effort,
            resolved_base_url: input.resolved_base_url,
            requires_oauth_token: input.requires_oauth_token,
            auth_and_probe_routable: input.auth_and_probe_routable,
            static_config_lookup_id: input.static_config_lookup_id,
            fallback_kind_for_default: input.fallback_kind_for_default,
            health_warning: input.health_warning,
        }
    }

    pub fn mode(&self) -> ProviderSelectMode {
        self.mode
    }

    pub fn role_key(&self) -> &str {
        &self.role_key
    }

    pub fn source(&self) -> ProviderSelectionSource {
        self.source
    }

    pub fn selected_provider_id(&self) -> &str {
        &self.selected_provider_id
    }

    pub fn transport_mode(&self) -> ProviderTransportMode {
        self.transport_mode
    }

    pub fn wire_protocol(&self) -> ProviderProtocol {
        self.wire_protocol
    }

    pub fn selected_model(&self) -> Option<&str> {
        self.selected_model.as_deref()
    }

    pub fn effective_effort(&self) -> Option<&str> {
        self.effective_effort.as_deref()
    }

    pub fn resolved_base_url(&self) -> Option<&str> {
        self.resolved_base_url.as_deref()
    }

    pub fn requires_oauth_token(&self) -> bool {
        self.requires_oauth_token
    }

    pub fn auth_and_probe_routable(&self) -> bool {
        self.auth_and_probe_routable
    }

    pub fn static_config_lookup_id(&self) -> Option<&str> {
        self.static_config_lookup_id.as_deref()
    }

    pub fn fallback_kind_for_default(&self) -> Option<&'static str> {
        self.fallback_kind_for_default
    }

    pub fn health_warning(&self) -> Option<&str> {
        self.health_warning.as_deref()
    }
}

/// Failover resolution mode entering `S10_PROVIDER_FAILOVER`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderFailoverMode {
    /// Legacy/task role fallback (`resolve_next_fallback_via_chip`).
    TaskRoleFallback,
    /// Ordered healthy fallback chain for a Task turn (`resolve_next_healthy_fallback_endpoint`).
    OrderedHealthyTaskChain,
    /// Ordered healthy fallback chain for Two-Tier Intake (`resolve_next_healthy_intake_fallback_via_chip`).
    OrderedHealthyIntakeChain,
}

/// One ordered failover candidate resolved by `S10_PROVIDER_FAILOVER`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderFailoverCandidate {
    pub provider_id: String,
    pub model: Option<String>,
    pub auth_and_probe_routable: bool,
}

/// Compact hot-port request (`<= 64B`) entering `S10_PROVIDER_FAILOVER`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderFailoverRequest<'a> {
    pub mode: ProviderFailoverMode,
    pub design_member_blocked: bool,
    pub agent_key: Option<&'a str>,
    pub exclude_providers: &'a [String],
}

/// Port emitted by `ValidateProviderFailoverScope` after validating target scope and role key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedProviderFailover {
    mode: ProviderFailoverMode,
    role_key: String,
    design_member_blocked: bool,
    exclude_providers: Vec<String>,
}

impl ValidatedProviderFailover {
    pub fn mint(
        _seal: SubjectMintSeal,
        mode: ProviderFailoverMode,
        role_key: String,
        design_member_blocked: bool,
        exclude_providers: Vec<String>,
    ) -> Self {
        Self {
            mode,
            role_key,
            design_member_blocked,
            exclude_providers,
        }
    }

    pub fn mode(&self) -> ProviderFailoverMode {
        self.mode
    }

    pub fn role_key(&self) -> &str {
        &self.role_key
    }

    pub fn design_member_blocked(&self) -> bool {
        self.design_member_blocked
    }

    pub fn exclude_providers(&self) -> &[String] {
        &self.exclude_providers
    }

    pub fn into_parts(self) -> (ProviderFailoverMode, String, bool, Vec<String>) {
        (
            self.mode,
            self.role_key,
            self.design_member_blocked,
            self.exclude_providers,
        )
    }
}

/// Final admitted failover probe policy & ordered candidate list emitted by `S10_PROVIDER_FAILOVER`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedProviderFailover {
    mode: ProviderFailoverMode,
    role_key: String,
    design_member_blocked: bool,
    max_probes: usize,
    on_resolve_error: FallbackResolutionErrorAction,
    candidates: Vec<ProviderFailoverCandidate>,
}

impl AdmittedProviderFailover {
    pub fn mint(
        _seal: SubjectMintSeal,
        mode: ProviderFailoverMode,
        role_key: String,
        design_member_blocked: bool,
        max_probes: usize,
        on_resolve_error: FallbackResolutionErrorAction,
        candidates: Vec<ProviderFailoverCandidate>,
    ) -> Self {
        Self {
            mode,
            role_key,
            design_member_blocked,
            max_probes,
            on_resolve_error,
            candidates,
        }
    }

    pub fn mode(&self) -> ProviderFailoverMode {
        self.mode
    }

    pub fn role_key(&self) -> &str {
        &self.role_key
    }

    pub fn design_member_blocked(&self) -> bool {
        self.design_member_blocked
    }

    pub fn max_probes(&self) -> usize {
        self.max_probes
    }

    pub fn on_resolve_error(&self) -> FallbackResolutionErrorAction {
        self.on_resolve_error
    }

    pub fn candidates(&self) -> &[ProviderFailoverCandidate] {
        &self.candidates
    }

    pub fn into_parts(
        self,
    ) -> (
        ProviderFailoverMode,
        String,
        bool,
        usize,
        FallbackResolutionErrorAction,
        Vec<ProviderFailoverCandidate>,
    ) {
        (
            self.mode,
            self.role_key,
            self.design_member_blocked,
            self.max_probes,
            self.on_resolve_error,
            self.candidates,
        )
    }
}

