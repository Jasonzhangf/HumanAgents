// @chip:circuit-pure
use pipeline_runtime::operators::{cmp, logic, mux};
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProviderPrimarySource {
    TaskFirstThenRole,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ProviderSelectPriorityRule {
    pub(crate) mode: ProviderSelectMode,
    pub(crate) is_subagent: Option<bool>,
    pub(crate) source: ProviderPrimarySource,
}

// @table:decisions object=ProviderSelectPriority module=s10_provider_routing
pub(crate) const PROVIDER_SELECT_PRIORITY_TABLE: &[ProviderSelectPriorityRule] = &[
    ProviderSelectPriorityRule {
        mode: ProviderSelectMode::TaskTurn,
        is_subagent: Some(true),
        source: ProviderPrimarySource::TaskFirstThenRole,
    },
    ProviderSelectPriorityRule {
        mode: ProviderSelectMode::TaskTurn,
        is_subagent: Some(false),
        source: ProviderPrimarySource::TaskFirstThenRole,
    },
    ProviderSelectPriorityRule {
        mode: ProviderSelectMode::Intake,
        is_subagent: None,
        source: ProviderPrimarySource::TaskFirstThenRole,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct IntakeAgentRoleRoutingRule {
    pub(crate) agent_role: ConsoleAgentRole,
    pub(crate) role_key: &'static str,
}

// @table:decisions object=IntakeAgentRoleRouting module=s10_provider_routing
pub(crate) const INTAKE_AGENT_ROLE_ROUTING_TABLE: &[IntakeAgentRoleRoutingRule] = &[
    IntakeAgentRoleRoutingRule {
        agent_role: ConsoleAgentRole::Ceo,
        role_key: "ceo",
    },
    IntakeAgentRoleRoutingRule {
        agent_role: ConsoleAgentRole::Explicit,
        role_key: "explicit",
    },
    IntakeAgentRoleRoutingRule {
        agent_role: ConsoleAgentRole::Implicit,
        role_key: "implicit",
    },
    IntakeAgentRoleRoutingRule {
        agent_role: ConsoleAgentRole::TechMaster,
        role_key: "tech_master",
    },
    IntakeAgentRoleRoutingRule {
        agent_role: ConsoleAgentRole::Auditor,
        role_key: "auditor",
    },
    IntakeAgentRoleRoutingRule {
        agent_role: ConsoleAgentRole::Memory,
        role_key: "memory",
    },
    IntakeAgentRoleRoutingRule {
        agent_role: ConsoleAgentRole::Patrol,
        role_key: "patrol",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct IntakeFailoverRoleRoutingRule {
    pub agent_role: ConsoleAgentRole,
    pub role_key: &'static str,
}

// @table:decisions object=IntakeFailoverRoleRouting module=s10_provider_routing
pub(crate) const INTAKE_FAILOVER_ROLE_ROUTING_TABLE: &[IntakeFailoverRoleRoutingRule] = &[
    IntakeFailoverRoleRoutingRule { agent_role: ConsoleAgentRole::Ceo, role_key: "ceo" },
    IntakeFailoverRoleRoutingRule { agent_role: ConsoleAgentRole::Explicit, role_key: "explicit" },
    IntakeFailoverRoleRoutingRule { agent_role: ConsoleAgentRole::Implicit, role_key: "explicit" },
    IntakeFailoverRoleRoutingRule { agent_role: ConsoleAgentRole::TechMaster, role_key: "explicit" },
    IntakeFailoverRoleRoutingRule { agent_role: ConsoleAgentRole::Auditor, role_key: "explicit" },
    IntakeFailoverRoleRoutingRule { agent_role: ConsoleAgentRole::Memory, role_key: "explicit" },
    IntakeFailoverRoleRoutingRule { agent_role: ConsoleAgentRole::Patrol, role_key: "explicit" },
];

pub fn resolve_intake_failover_role_key(role: ConsoleAgentRole) -> Result<&'static str, String> {
    appsdk_table_engine::find_rule(INTAKE_FAILOVER_ROLE_ROUTING_TABLE, |r| r.agent_role == role)
        .map_err(str::to_string)?
        .map(|r| r.role_key)
        .ok_or_else(|| "INTAKE_FAILOVER_ROLE_ROUTING_TABLE missing agent role".to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FallbackProbePolicyRule {
    pub role_key: &'static str,
    pub max_probes: usize,
    pub on_resolve_error: FallbackResolutionErrorAction,
}

// @table:decisions object=FallbackProbePolicy module=s10_provider_routing
pub const FALLBACK_PROBE_POLICY_TABLE: &[FallbackProbePolicyRule] = &[
    FallbackProbePolicyRule {
        role_key: "ceo",
        max_probes: 16,
        on_resolve_error: FallbackResolutionErrorAction::SkipCandidateAndContinue,
    },
    FallbackProbePolicyRule {
        role_key: "explicit",
        max_probes: 1,
        on_resolve_error: FallbackResolutionErrorAction::ReturnError,
    },
    FallbackProbePolicyRule {
        role_key: "implicit",
        max_probes: 1,
        on_resolve_error: FallbackResolutionErrorAction::ReturnError,
    },
    FallbackProbePolicyRule {
        role_key: "tech_master",
        max_probes: 1,
        on_resolve_error: FallbackResolutionErrorAction::ReturnError,
    },
    FallbackProbePolicyRule {
        role_key: "auditor",
        max_probes: 1,
        on_resolve_error: FallbackResolutionErrorAction::ReturnError,
    },
    FallbackProbePolicyRule {
        role_key: "memory",
        max_probes: 1,
        on_resolve_error: FallbackResolutionErrorAction::ReturnError,
    },
    FallbackProbePolicyRule {
        role_key: "patrol",
        max_probes: 1,
        on_resolve_error: FallbackResolutionErrorAction::ReturnError,
    },
    FallbackProbePolicyRule {
        role_key: "task_review",
        max_probes: 1,
        on_resolve_error: FallbackResolutionErrorAction::ReturnError,
    },
    FallbackProbePolicyRule {
        role_key: "memory_review",
        max_probes: 1,
        on_resolve_error: FallbackResolutionErrorAction::ReturnError,
    },
    FallbackProbePolicyRule {
        role_key: "worker",
        max_probes: 1,
        on_resolve_error: FallbackResolutionErrorAction::ReturnError,
    },
    FallbackProbePolicyRule {
        role_key: "reviewer",
        max_probes: 1,
        on_resolve_error: FallbackResolutionErrorAction::ReturnError,
    },
    FallbackProbePolicyRule {
        role_key: "design",
        max_probes: 1,
        on_resolve_error: FallbackResolutionErrorAction::ReturnError,
    },
];

pub fn resolve_fallback_probe_policy_with_rules(
    rules: &[FallbackProbePolicyRule],
    role_key: &str,
) -> Result<FallbackProbePolicyRule, &'static str> {
    appsdk_table_engine::find_rule(rules, |r| r.role_key == role_key)?
        .copied()
        .ok_or("TABLE_NO_MATCH")
}

pub fn resolve_fallback_probe_policy(
    role_key: &str,
) -> Result<FallbackProbePolicyRule, &'static str> {
    resolve_fallback_probe_policy_with_rules(FALLBACK_PROBE_POLICY_TABLE, role_key)
}

/// Evaluates whether a `ProviderCandidateSpec` satisfies enabled, OAuth credential, and
/// circuit-breaker routability requirements.
pub fn is_candidate_auth_and_probe_routable(
    spec: &ProviderCandidateSpec,
    provider_mode: &str,
) -> bool {
    let enabled_ok = spec.enabled;
    let oauth_ok = logic::implies(
        cmp::eq(
            resolve_provider_transport_mode(&spec.kind),
            ProviderTransportMode::CodexOauth,
        ),
        spec.oauth_authorized,
    );
    let circuit_ok = logic::or(cmp::eq(provider_mode, "fake"), spec.circuit_routable);
    logic::and3(enabled_ok, oauth_ok, circuit_ok)
}

pub(crate) fn clean_opt(v: Option<&str>) -> Option<String> {
    v.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

pub(crate) fn to_pool_entry(spec: &ProviderCandidateSpec) -> ProviderPoolEntry {
    ProviderPoolEntry {
        id: spec.id.clone(),
        kind: spec.kind.clone(),
        label: None,
        enabled: spec.enabled,
        protocol: spec.protocol.clone(),
        base_url: spec.base_url.clone(),
        api_key: None,
        profile: None,
        model: spec.model.clone(),
        models: spec.models.clone(),
        headers: BTreeMap::new(),
        effort: spec.effort.clone(),
        prompt_mode: spec.prompt_mode.clone(),
        custom_system_prompt: None,
        timeout_ms: None,
        first_response_timeout_ms: DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
        max_tokens: ha_config::DEFAULT_MAX_OUTPUT_TOKENS,
    }
}

pub(crate) fn to_pool_map(pool: &[ProviderCandidateSpec]) -> BTreeMap<String, ProviderPoolEntry> {
    pool.iter()
        .map(|spec| {
            (
                canonical_provider_id(&spec.id).to_string(),
                to_pool_entry(spec),
            )
        })
        .collect()
}

pub(crate) fn to_subagent_defaults_map(specs: &[RoleRoutingSpec]) -> BTreeMap<String, SubagentDefaultConfig> {
    specs
        .iter()
        .map(|r| {
            (
                r.role_key.clone(),
                SubagentDefaultConfig {
                    provider: r.provider.clone(),
                    model: r.model.clone(),
                    effort: r.effort.clone(),
                    fallback_provider: r.fallback_provider.clone(),
                    fallback_model: r.fallback_model.clone(),
                    fallback_providers: r.fallback_providers.clone(),
                    failover_strategy: r.failover_strategy.clone(),
                },
            )
        })
        .collect()
}

pub(crate) fn lookup_pool_spec<'a>(
    pool: &'a [ProviderCandidateSpec],
    raw_pid: &str,
) -> Option<&'a ProviderCandidateSpec> {
    let trimmed = raw_pid.trim();
    mux::mux2_lazy(
        trimmed.is_empty(),
        (),
        |_| None,
        |_| {
            let canon = canonical_provider_id(trimmed);
            pool.iter()
                .find(|e| e.id == trimmed)
                .or_else(|| pool.iter().find(|e| canonical_provider_id(&e.id) == canon))
        },
    )
}
