//! Strongly-typed L0 Base ontology ports for Subject `S10_PROVIDER_ROUTING`
//! (provider/model/protocol selection and failover/probe policy adjudication).

use super::non_empty;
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
    /// Live endpoint resolution for a Task turn (`resolve_live_endpoint_with_meta_for_task`).
    TaskTurn,
    /// Two-Tier Intake endpoint resolution (`resolve_live_intake_endpoint_with_meta`).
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

/// Cold read-only routing pool, role defaults, and precomputed task role key injected
/// via `&ProviderRoutingContext` into `S10_PROVIDER_SELECT` and `S10_PROVIDER_FAILOVER`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderRoutingContext {
    pub static_provider_ids: Vec<String>,
    pub global_fallback_providers: Vec<String>,
    pub role_defaults: Vec<RoleRoutingSpec>,
    pub pool: Vec<ProviderCandidateSpec>,
    pub task_role_key: Option<String>,
}

/// Raw request entering `S10_PROVIDER_SELECT`.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderSelectRequest {
    pub mode: ProviderSelectMode,
    pub is_subagent: bool,
    pub task_provider_id: Option<String>,
    pub task_model_override: Option<String>,
    pub agent_key: Option<String>,
    pub explicit_provider_id: Option<String>,
    pub explicit_model_override: Option<String>,
    pub default_provider_id: Option<String>,
    pub default_model_id: Option<String>,
    pub default_endpoint: ModelEndpointConfig,
    pub provider_mode: String,
    pub allow_default_fallback: bool,
    pub require_enabled: bool,
    pub require_auth_and_circuit: bool,
}

/// Port emitted by `ValidateProviderSelectInput` after normalizing mode, role routing key,
/// task/agent overrides, and boundary invariants.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidatedProviderSelect {
    pub mode: ProviderSelectMode,
    pub role_key: String,
    pub is_subagent: bool,
    pub snap_provider_id: Option<String>,
    pub snap_model_override: Option<String>,
    pub default_provider_id: Option<String>,
    pub default_model_id: Option<String>,
    pub default_endpoint: ModelEndpointConfig,
    pub provider_mode: String,
    pub allow_default_fallback: bool,
    pub require_enabled: bool,
    pub require_auth_and_circuit: bool,
}

impl ValidatedProviderSelect {
    pub fn validate_role_key(raw: &str) -> Result<String, String> {
        non_empty(raw, "roleKey")
    }
}

/// Final admitted provider/model/protocol selection plan emitted by `S10_PROVIDER_SELECT`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedProviderSelect {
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

/// Failover resolution mode entering `S10_PROVIDER_FAILOVER`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderFailoverMode {
    /// Legacy/task role fallback (`resolve_next_fallback_endpoint_with_meta_for_task`).
    TaskRoleFallback,
    /// Ordered healthy fallback chain for a Task turn (`resolve_next_healthy_fallback_endpoint`).
    OrderedHealthyTaskChain,
    /// Ordered healthy fallback chain for Two-Tier Intake (`resolve_next_healthy_intake_fallback_endpoint`).
    OrderedHealthyIntakeChain,
}

/// One ordered failover candidate resolved by `S10_PROVIDER_FAILOVER`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderFailoverCandidate {
    pub provider_id: String,
    pub model: Option<String>,
    pub auth_and_probe_routable: bool,
}

/// Raw request entering `S10_PROVIDER_FAILOVER`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderFailoverRequest {
    pub mode: ProviderFailoverMode,
    pub design_member_blocked: bool,
    pub agent_key: Option<String>,
    pub exclude_providers: Vec<String>,
    pub default_provider_id: Option<String>,
    pub default_model_id: Option<String>,
    pub provider_mode: String,
}

/// Port emitted by `ValidateProviderFailoverScope` after validating target scope and role key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedProviderFailover {
    pub mode: ProviderFailoverMode,
    pub role_key: String,
    pub design_member_blocked: bool,
    pub exclude_providers: Vec<String>,
    pub default_provider_id: Option<String>,
    pub default_model_id: Option<String>,
    pub provider_mode: String,
}

/// Final admitted failover probe policy & ordered candidate list emitted by `S10_PROVIDER_FAILOVER`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedProviderFailover {
    pub mode: ProviderFailoverMode,
    pub role_key: String,
    pub design_member_blocked: bool,
    pub max_probes: usize,
    pub on_resolve_error: FallbackResolutionErrorAction,
    pub candidates: Vec<ProviderFailoverCandidate>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validated_provider_select_requires_non_empty_role_key() {
        assert!(ValidatedProviderSelect::validate_role_key("   ").is_err());
        assert_eq!(
            ValidatedProviderSelect::validate_role_key(" task_review ").unwrap(),
            "task_review"
        );
    }

    #[test]
    fn provider_transport_and_failover_action_serde_roundtrip() {
        assert_eq!(
            serde_json::to_string(&ProviderTransportMode::CodexOauth).unwrap(),
            "\"codex_oauth\""
        );
        assert_eq!(
            serde_json::to_string(&FallbackResolutionErrorAction::SkipCandidateAndContinue)
                .unwrap(),
            "\"skip_candidate_and_continue\""
        );
        assert_eq!(
            serde_json::to_string(&ProviderSelectMode::TaskTurn).unwrap(),
            "\"task_turn\""
        );
        assert_eq!(
            serde_json::to_string(&ProviderFailoverMode::OrderedHealthyTaskChain).unwrap(),
            "\"ordered_healthy_task_chain\""
        );
    }

    #[test]
    fn hot_ports_are_compact_without_heavy_context_collections() {
        let sel_req = std::mem::size_of::<ProviderSelectRequest>();
        let sel_val = std::mem::size_of::<ValidatedProviderSelect>();
        let fb_req = std::mem::size_of::<ProviderFailoverRequest>();
        let fb_val = std::mem::size_of::<ValidatedProviderFailover>();
        let snap = std::mem::size_of::<crate::TaskSnapshot>();
        println!(
            "S10 sizes: ProviderSelectRequest={sel_req}, ValidatedProviderSelect={sel_val}, ProviderFailoverRequest={fb_req}, ValidatedProviderFailover={fb_val}, TaskSnapshot={snap}"
        );
        assert!(sel_req < snap);
        assert!(sel_val < snap);
        assert!(fb_req <= 128, "ProviderFailoverRequest={fb_req}");
        assert!(fb_val <= 128, "ValidatedProviderFailover={fb_val}");
    }
}
