//! S10 Provider Routing (`S10_PROVIDER_ROUTING`, layer `L0Base`):
//! pure compile-time-typed `CompositeChip` pipelines.
//!
//! Two chips cover the S10 subject:
//! - `S10_PROVIDER_SELECT`: `ValidateProviderSelectInput -> ResolveProviderEndpointPlan`
//!   -> `AdmittedProviderSelect`
//! - `S10_PROVIDER_FAILOVER`: `ValidateProviderFailoverScope -> AdjudicateProviderFailoverPlan`
//!   -> `AdmittedProviderFailover`
//!
//! All discrete decisions compose `provider_routing_op`, `provider_health_op`, and
//! `appsdk_table_engine::find_rule` tables. Zero IO and zero wall-clock/RNG side effects.

use crate::codex_oauth_op::CODEX_DEFAULT_BASE_URL;
use crate::fsm::ErrorKind;
use crate::provider_health_op::{
    resolve_ordered_fallback_chain, select_default_provider, CircuitState,
    DefaultProviderCandidateFact, ProviderHealthState,
};
use crate::provider_routing_op::{
    map_agy_thinking_effort, resolve_effective_thinking_effort, resolve_model_for_provider_entry,
    resolve_next_fallback_provider_spec, resolve_role_default_config,
};
use crate::retry_op::{
    compute_effective_retry_delay_ms, evaluate_provider_congestion_transition,
    ProviderCongestionSignal, ProviderCongestionState,
};
use appsdk_chip_compiler::compile_chips;
use ha_config::{
    canonical_provider_id, ProviderPoolEntry, SubagentDefaultConfig,
    DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
};
use ha_types::{
    AdmittedProviderFailover, AdmittedProviderSelect, ConsoleAgentRole,
    FallbackResolutionErrorAction, ProviderCandidateSpec, ProviderFailoverCandidate,
    ProviderFailoverMode, ProviderFailoverRequest, ProviderProtocol, ProviderRoutingContext,
    ProviderSelectMode, ProviderSelectRequest, ProviderSelectionSource, ProviderTransportMode,
    RoleRoutingSpec, ValidatedProviderFailover, ValidatedProviderSelect,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProviderProtocolWireRow {
    wire: &'static str,
    protocol: ProviderProtocol,
    fallback_provider_id: &'static str,
    fallback_kind: &'static str,
}

// @table:protocols object=ProviderProtocolWire module=s10_provider_routing
const PROVIDER_PROTOCOL_WIRE_TABLE: &[ProviderProtocolWireRow] = &[
    ProviderProtocolWireRow {
        wire: "anthropic",
        protocol: ProviderProtocol::Anthropic,
        fallback_provider_id: "rcc-anthropic",
        fallback_kind: "http",
    },
    ProviderProtocolWireRow {
        wire: "codex-responses",
        protocol: ProviderProtocol::CodexResponses,
        fallback_provider_id: "codex-oauth",
        fallback_kind: "codex-oauth",
    },
    ProviderProtocolWireRow {
        wire: "responses",
        protocol: ProviderProtocol::Responses,
        fallback_provider_id: "rcc-responses",
        fallback_kind: "http",
    },
    ProviderProtocolWireRow {
        wire: "openai-chat",
        protocol: ProviderProtocol::OpenAiChat,
        fallback_provider_id: "rcc-openai-chat",
        fallback_kind: "http",
    },
];

pub fn resolve_wire_protocol(
    wire: Option<&str>,
    default_protocol: ProviderProtocol,
) -> ProviderProtocol {
    wire.map(str::trim)
        .and_then(|w| {
            appsdk_table_engine::find_rule(PROVIDER_PROTOCOL_WIRE_TABLE, |r| {
                r.wire.eq_ignore_ascii_case(w)
            })
            .expect("unambiguous wire protocol")
            .map(|r| r.protocol)
        })
        .unwrap_or(default_protocol)
}

pub fn fallback_provider_meta_for_protocol(
    protocol: ProviderProtocol,
) -> (&'static str, &'static str) {
    appsdk_table_engine::find_rule(PROVIDER_PROTOCOL_WIRE_TABLE, |r| r.protocol == protocol)
        .expect("unambiguous provider protocol")
        .map(|r| (r.fallback_provider_id, r.fallback_kind))
        .expect("registered provider protocol")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProviderTransportRow {
    kind: &'static str,
    mode: ProviderTransportMode,
}

// @table:protocols object=ProviderTransport module=s10_provider_routing
const PROVIDER_TRANSPORT_TABLE: &[ProviderTransportRow] = &[
    ProviderTransportRow {
        kind: "codex-oauth",
        mode: ProviderTransportMode::CodexOauth,
    },
    ProviderTransportRow {
        kind: "agy",
        mode: ProviderTransportMode::AgyCli,
    },
    ProviderTransportRow {
        kind: "pi",
        mode: ProviderTransportMode::PiCli,
    },
    ProviderTransportRow {
        kind: "http",
        mode: ProviderTransportMode::HttpEndpoint,
    },
];

pub fn resolve_provider_transport_mode(kind: &str) -> ProviderTransportMode {
    let trimmed = kind.trim();
    appsdk_table_engine::find_rule(PROVIDER_TRANSPORT_TABLE, |r| r.kind == trimmed)
        .expect("unambiguous provider transport")
        .map(|r| r.mode)
        .unwrap_or(ProviderTransportMode::HttpEndpoint)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProviderPrimarySource {
    RoleFirstThenTask,
    TaskFirstThenRole,
    RoleOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProviderSelectPriorityRule {
    mode: ProviderSelectMode,
    is_subagent: Option<bool>,
    source: ProviderPrimarySource,
}

// @table:decisions object=ProviderSelectPriority module=s10_provider_routing
const PROVIDER_SELECT_PRIORITY_TABLE: &[ProviderSelectPriorityRule] = &[
    ProviderSelectPriorityRule {
        mode: ProviderSelectMode::TaskTurn,
        is_subagent: Some(true),
        source: ProviderPrimarySource::RoleFirstThenTask,
    },
    ProviderSelectPriorityRule {
        mode: ProviderSelectMode::TaskTurn,
        is_subagent: Some(false),
        source: ProviderPrimarySource::TaskFirstThenRole,
    },
    ProviderSelectPriorityRule {
        mode: ProviderSelectMode::Intake,
        is_subagent: None,
        source: ProviderPrimarySource::RoleOnly,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FallbackProbePolicyRule {
    pub is_ceo: bool,
    pub max_probes: usize,
    pub on_resolve_error: FallbackResolutionErrorAction,
}

// @table:decisions object=FallbackProbePolicy module=s10_provider_routing
pub const FALLBACK_PROBE_POLICY_TABLE: &[FallbackProbePolicyRule] = &[
    FallbackProbePolicyRule {
        is_ceo: true,
        max_probes: 16,
        on_resolve_error: FallbackResolutionErrorAction::SkipCandidateAndContinue,
    },
    FallbackProbePolicyRule {
        is_ceo: false,
        max_probes: 1,
        on_resolve_error: FallbackResolutionErrorAction::ReturnError,
    },
];

pub fn resolve_fallback_probe_policy_with_rules(
    rules: &[FallbackProbePolicyRule],
    role_key: &str,
) -> Result<FallbackProbePolicyRule, &'static str> {
    let is_ceo = role_key == "ceo";
    appsdk_table_engine::find_rule(rules, |r| r.is_ceo == is_ceo)?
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
    if !spec.enabled {
        return false;
    }
    if resolve_provider_transport_mode(&spec.kind) == ProviderTransportMode::CodexOauth
        && !spec.oauth_authorized
    {
        return false;
    }
    if provider_mode != "fake" && !spec.circuit_routable {
        return false;
    }
    true
}

fn clean_opt(v: Option<&str>) -> Option<String> {
    v.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn to_pool_entry(spec: &ProviderCandidateSpec) -> ProviderPoolEntry {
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
    }
}

fn to_pool_map(pool: &[ProviderCandidateSpec]) -> BTreeMap<String, ProviderPoolEntry> {
    pool.iter()
        .map(|spec| {
            (
                canonical_provider_id(&spec.id).to_string(),
                to_pool_entry(spec),
            )
        })
        .collect()
}

fn to_subagent_defaults_map(specs: &[RoleRoutingSpec]) -> BTreeMap<String, SubagentDefaultConfig> {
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

fn lookup_pool_spec<'a>(
    pool: &'a [ProviderCandidateSpec],
    raw_pid: &str,
) -> Option<&'a ProviderCandidateSpec> {
    let trimmed = raw_pid.trim();
    if trimmed.is_empty() {
        return None;
    }
    let canon = canonical_provider_id(trimmed);
    pool.iter()
        .find(|e| e.id == trimmed)
        .or_else(|| pool.iter().find(|e| canonical_provider_id(&e.id) == canon))
}

// ---------------------------------------------------------------------------
// 1. S10ProviderSelectChip: ValidateProviderSelectInput -> ResolveProviderEndpointPlan
// ---------------------------------------------------------------------------

/// Step 1 (`s10_provider_select`): validates mode-specific inputs, resolves `role_key`,
/// and normalizes request fields.
fn validate_provider_select_input(
    ctx: &ProviderRoutingContext,
    req: ProviderSelectRequest,
) -> Result<ValidatedProviderSelect, String> {
    let (role_key, is_subagent, snap_provider_id, snap_model_override) = match req.mode {
        ProviderSelectMode::TaskTurn => {
            let rk = clean_opt(ctx.task_role_key.as_deref()).ok_or_else(|| {
                "task_role_key is required in ProviderRoutingContext for TaskTurn selection"
                    .to_string()
            })?;
            (
                rk,
                req.is_subagent,
                clean_opt(req.task_provider_id.as_deref()),
                clean_opt(req.task_model_override.as_deref()),
            )
        }
        ProviderSelectMode::Intake => {
            let agent_key = clean_opt(req.agent_key.as_deref())
                .ok_or_else(|| "agentKey must not be empty for Intake selection".to_string())?;
            let rk = if ConsoleAgentRole::from_agent_key(&agent_key) == ConsoleAgentRole::Ceo {
                "ceo"
            } else {
                "explicit"
            };
            (rk.to_string(), false, None, None)
        }
        ProviderSelectMode::DefaultPoolOnly => ("default".to_string(), false, None, None),
        ProviderSelectMode::ExplicitCandidate | ProviderSelectMode::RoutingValidation => {
            let pid = clean_opt(req.explicit_provider_id.as_deref())
                .ok_or_else(|| "providerId must not be empty".to_string())?;
            let rk = clean_opt(ctx.task_role_key.as_deref())
                .or_else(|| clean_opt(req.agent_key.as_deref()))
                .unwrap_or_else(|| "explicit".to_string());
            (
                rk,
                false,
                Some(pid),
                clean_opt(req.explicit_model_override.as_deref()),
            )
        }
    };

    let role_key = ValidatedProviderSelect::validate_role_key(&role_key)?;
    let provider_mode = clean_opt(Some(&req.provider_mode)).unwrap_or_else(|| "rcc".to_string());

    Ok(ValidatedProviderSelect {
        mode: req.mode,
        role_key,
        is_subagent,
        snap_provider_id,
        snap_model_override,
        default_provider_id: clean_opt(req.default_provider_id.as_deref()),
        default_model_id: clean_opt(req.default_model_id.as_deref()),
        default_endpoint: req.default_endpoint,
        provider_mode,
        allow_default_fallback: req.allow_default_fallback,
        require_enabled: req.require_enabled,
        require_auth_and_circuit: req.require_auth_and_circuit,
    })
}

fn build_admitted_for_pool_spec(
    validated: &ValidatedProviderSelect,
    spec: &ProviderCandidateSpec,
    chosen_model: Option<String>,
    role_cfg: Option<&SubagentDefaultConfig>,
) -> Result<AdmittedProviderSelect, String> {
    let transport_mode = resolve_provider_transport_mode(&spec.kind);
    let routable = is_candidate_auth_and_probe_routable(spec, &validated.provider_mode);

    if validated.mode == ProviderSelectMode::RoutingValidation {
        let canon = canonical_provider_id(&spec.id);
        if !spec.enabled {
            return Err(format!(
                "路由 Provider `{canon}` 已停用，请先启用后再设为路由目标。"
            ));
        }
        if transport_mode == ProviderTransportMode::CodexOauth && !spec.oauth_authorized {
            return Err(format!(
                "路由 Provider `{canon}` (Codex OAuth / ChatGPT) 尚未完成认证，禁止生效；请先完成 OAuth 授权或改用其他可用 Provider。"
            ));
        }
        let health_warning = if spec.consecutive_failures > 0 || spec.circuit_open {
            let detail = spec
                .last_error
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("最近探针或调用失败");
            Some(format!(
                "Provider `{canon}` 当前健康检查存在异常（{detail}），已保存但建议检查或配置可用备用节点。"
            ))
        } else {
            None
        };
        let wire_protocol = match transport_mode {
            ProviderTransportMode::CodexOauth => ProviderProtocol::CodexResponses,
            ProviderTransportMode::AgyCli | ProviderTransportMode::PiCli => {
                ProviderProtocol::Responses
            }
            ProviderTransportMode::HttpEndpoint => resolve_wire_protocol(
                spec.protocol.as_deref(),
                validated.default_endpoint.protocol,
            ),
        };
        return Ok(AdmittedProviderSelect {
            mode: validated.mode,
            role_key: validated.role_key.clone(),
            source: ProviderSelectionSource::PoolEntry,
            selected_provider_id: spec.id.clone(),
            transport_mode,
            wire_protocol,
            selected_model: chosen_model.or_else(|| spec.model.clone()),
            effective_effort: None,
            resolved_base_url: spec.base_url.clone(),
            requires_oauth_token: transport_mode == ProviderTransportMode::CodexOauth,
            auth_and_probe_routable: routable,
            static_config_lookup_id: None,
            fallback_kind_for_default: None,
            health_warning,
        });
    }

    if validated.require_enabled && !spec.enabled {
        return Err(format!(
            "Provider '{}' 已被停用，请在系统设置中启用或切换默认 Provider。",
            spec.id
        ));
    }
    if validated.require_auth_and_circuit && !routable {
        return Err(format!(
            "Provider '{}' 当前不可路由（已停用、未完成认证或熔断打开）。",
            spec.id
        ));
    }

    let entry = to_pool_entry(spec);
    let effective_effort =
        resolve_effective_thinking_effort(&validated.role_key, role_cfg, &entry);
    let primary_model = chosen_model
        .or_else(|| clean_opt(spec.model.as_deref()))
        .or_else(|| spec.models.first().cloned());

    match transport_mode {
        ProviderTransportMode::CodexOauth => {
            let model = primary_model.ok_or_else(|| {
                format!(
                    "Codex OAuth provider '{}' 未配置默认模型（model / models 为空），拒绝回退到硬编码模型。",
                    spec.id
                )
            })?;
            let base_url =
                clean_opt(spec.base_url.as_deref()).unwrap_or_else(|| CODEX_DEFAULT_BASE_URL.into());
            Ok(AdmittedProviderSelect {
                mode: validated.mode,
                role_key: validated.role_key.clone(),
                source: ProviderSelectionSource::PoolEntry,
                selected_provider_id: spec.id.clone(),
                transport_mode,
                wire_protocol: ProviderProtocol::CodexResponses,
                selected_model: Some(model),
                effective_effort,
                resolved_base_url: Some(base_url),
                requires_oauth_token: true,
                auth_and_probe_routable: routable,
                static_config_lookup_id: None,
                fallback_kind_for_default: None,
                health_warning: None,
            })
        }
        ProviderTransportMode::AgyCli => {
            let model = primary_model.ok_or_else(|| {
                format!(
                    "AGY provider '{}' 未配置模型，请先拉取 `agy models` 并选择模型",
                    spec.id
                )
            })?;
            let pm = clean_opt(spec.prompt_mode.as_deref()).unwrap_or_else(|| "humanagent".into());
            let agy_eff = effective_effort
                .as_deref()
                .and_then(map_agy_thinking_effort);
            let base_url = match agy_eff {
                Some(eff) => format!("agy://{pm}?effort={eff}"),
                None => format!("agy://{pm}"),
            };
            Ok(AdmittedProviderSelect {
                mode: validated.mode,
                role_key: validated.role_key.clone(),
                source: ProviderSelectionSource::PoolEntry,
                selected_provider_id: spec.id.clone(),
                transport_mode,
                wire_protocol: ProviderProtocol::Responses,
                selected_model: Some(model),
                effective_effort: agy_eff.map(ToString::to_string),
                resolved_base_url: Some(base_url),
                requires_oauth_token: false,
                auth_and_probe_routable: routable,
                static_config_lookup_id: None,
                fallback_kind_for_default: None,
                health_warning: None,
            })
        }
        ProviderTransportMode::PiCli => {
            let model = primary_model.ok_or_else(|| {
                format!(
                    "Pi provider '{}' 未配置模型，请先拉取 `pi --list-models` 并选择模型",
                    spec.id
                )
            })?;
            let pm = clean_opt(spec.prompt_mode.as_deref()).unwrap_or_else(|| "humanagent".into());
            let pi_eff = effective_effort
                .as_deref()
                .and_then(crate::pi_cli_op::map_pi_thinking_effort);
            let base_url = match pi_eff {
                Some(eff) => format!("pi://{pm}?effort={eff}"),
                None => format!("pi://{pm}"),
            };
            Ok(AdmittedProviderSelect {
                mode: validated.mode,
                role_key: validated.role_key.clone(),
                source: ProviderSelectionSource::PoolEntry,
                selected_provider_id: spec.id.clone(),
                transport_mode,
                wire_protocol: ProviderProtocol::Responses,
                selected_model: Some(model),
                effective_effort: pi_eff.map(ToString::to_string),
                resolved_base_url: Some(base_url),
                requires_oauth_token: false,
                auth_and_probe_routable: routable,
                static_config_lookup_id: None,
                fallback_kind_for_default: None,
                health_warning: None,
            })
        }
        ProviderTransportMode::HttpEndpoint => {
            let wire_protocol = resolve_wire_protocol(
                spec.protocol.as_deref(),
                validated.default_endpoint.protocol,
            );
            let base_url = clean_opt(spec.base_url.as_deref())
                .unwrap_or_else(|| validated.default_endpoint.base_url.clone());
            if base_url.trim().is_empty() && validated.provider_mode != "fake" {
                return Err(format!(
                    "Provider '{}' 未配置有效 baseUrl，请在系统设置中填写地址并通过 Probe 检测。",
                    spec.id
                ));
            }
            let model = primary_model.unwrap_or_else(|| validated.default_endpoint.model.clone());
            Ok(AdmittedProviderSelect {
                mode: validated.mode,
                role_key: validated.role_key.clone(),
                source: ProviderSelectionSource::PoolEntry,
                selected_provider_id: spec.id.clone(),
                transport_mode,
                wire_protocol,
                selected_model: Some(model),
                effective_effort,
                resolved_base_url: Some(base_url),
                requires_oauth_token: false,
                auth_and_probe_routable: routable,
                static_config_lookup_id: None,
                fallback_kind_for_default: None,
                health_warning: None,
            })
        }
    }
}

fn select_default_pool_spec<'a>(
    ctx: &'a ProviderRoutingContext,
    validated: &ValidatedProviderSelect,
) -> Result<Option<&'a ProviderCandidateSpec>, String> {
    let configured_default = validated
        .default_provider_id
        .as_deref()
        .map(canonical_provider_id);
    let facts: Vec<DefaultProviderCandidateFact> = ctx
        .pool
        .iter()
        .map(|spec| DefaultProviderCandidateFact {
            provider_id: spec.id.clone(),
            kind: spec.kind.clone(),
            is_configured_default: configured_default == Some(spec.id.as_str())
                || configured_default == Some(canonical_provider_id(&spec.id)),
            routable: is_candidate_auth_and_probe_routable(spec, &validated.provider_mode),
        })
        .collect();
    let selected_id = select_default_provider(&facts).map_err(str::to_string)?;
    Ok(selected_id.and_then(|id| ctx.pool.iter().find(|spec| spec.id == id)))
}

fn admit_default_endpoint_fallback(
    validated: &ValidatedProviderSelect,
    selected_provider_id: String,
    static_config_lookup_id: Option<String>,
) -> AdmittedProviderSelect {
    let (fallback_pid, fallback_kind) =
        fallback_provider_meta_for_protocol(validated.default_endpoint.protocol);
    let pid = if selected_provider_id.trim().is_empty() {
        fallback_pid.to_string()
    } else {
        selected_provider_id
    };
    let source = if static_config_lookup_id.is_some() {
        ProviderSelectionSource::StaticConfigProvider
    } else {
        ProviderSelectionSource::DefaultEndpointFallback
    };
    AdmittedProviderSelect {
        mode: validated.mode,
        role_key: validated.role_key.clone(),
        source,
        selected_provider_id: pid,
        transport_mode: resolve_provider_transport_mode(fallback_kind),
        wire_protocol: validated.default_endpoint.protocol,
        selected_model: Some(validated.default_endpoint.model.clone()),
        effective_effort: validated.default_endpoint.reasoning_effort.clone(),
        resolved_base_url: Some(validated.default_endpoint.base_url.clone()),
        requires_oauth_token: false,
        auth_and_probe_routable: true,
        static_config_lookup_id,
        fallback_kind_for_default: Some(fallback_kind),
        health_warning: None,
    }
}

/// Step 2 (`s10_provider_select`): adjudicates provider/model/protocol/effort selection
/// across `PROVIDER_SELECT_PRIORITY_TABLE`, `DEFAULT_PROVIDER_SELECTION_TABLE`,
/// `resolve_model_for_provider_entry`, `resolve_effective_thinking_effort`,
/// `PROVIDER_TRANSPORT_TABLE`, and `PROVIDER_PROTOCOL_WIRE_TABLE`.
fn resolve_provider_endpoint_plan(
    ctx: &ProviderRoutingContext,
    validated: ValidatedProviderSelect,
) -> Result<AdmittedProviderSelect, String> {
    let defaults_map = to_subagent_defaults_map(&ctx.role_defaults);
    let role_cfg = resolve_role_default_config(&validated.role_key, &defaults_map).cloned();
    let role_provider = clean_opt(role_cfg.as_ref().and_then(|c| c.provider.as_deref()));
    let role_model = clean_opt(role_cfg.as_ref().and_then(|c| c.model.as_deref()));

    match validated.mode {
        ProviderSelectMode::DefaultPoolOnly => {
            let spec = select_default_pool_spec(ctx, &validated)?
                .ok_or_else(|| "no routable default provider in pool".to_string())?;
            let model = clean_opt(spec.model.as_deref())
                .or_else(|| spec.models.first().cloned());
            build_admitted_for_pool_spec(&validated, spec, model, role_cfg.as_ref())
        }
        ProviderSelectMode::ExplicitCandidate | ProviderSelectMode::RoutingValidation => {
            let pid = validated
                .snap_provider_id
                .as_deref()
                .ok_or_else(|| "explicit providerId is required".to_string())?;
            let canon = canonical_provider_id(pid);
            let spec = lookup_pool_spec(&ctx.pool, pid).ok_or_else(|| {
                if validated.mode == ProviderSelectMode::RoutingValidation {
                    format!("路由 Provider `{canon}` 不在当前节点的 Provider Pool 中，无法生效。")
                } else {
                    format!("provider `{canon}` not found in provider pool")
                }
            })?;
            let entry = to_pool_entry(spec);
            let chosen_model = resolve_model_for_provider_entry(
                &entry,
                validated.snap_model_override.as_deref(),
                role_model.as_deref(),
                role_provider.as_deref(),
                validated.default_provider_id.as_deref(),
                validated.default_model_id.as_deref(),
                Some(pid),
            );
            build_admitted_for_pool_spec(&validated, spec, chosen_model, role_cfg.as_ref())
        }
        ProviderSelectMode::Intake => {
            let priority_rule = appsdk_table_engine::find_rule(PROVIDER_SELECT_PRIORITY_TABLE, |r| {
                r.mode == ProviderSelectMode::Intake
            })
            .map_err(str::to_string)?
            .ok_or_else(|| "PROVIDER_SELECT_PRIORITY_TABLE missing Intake rule".to_string())?;
            let _ = priority_rule;

            let effective_pid = role_provider
                .as_deref()
                .or(validated.default_provider_id.as_deref());
            let candidate_with_model = effective_pid
                .and_then(|pid| lookup_pool_spec(&ctx.pool, pid))
                .map(|spec| {
                    let entry = to_pool_entry(spec);
                    let chosen = resolve_model_for_provider_entry(
                        &entry,
                        None,
                        role_model.as_deref(),
                        role_provider.as_deref(),
                        validated.default_provider_id.as_deref(),
                        validated.default_model_id.as_deref(),
                        None,
                    );
                    (spec, chosen)
                })
                .or_else(|| {
                    select_default_pool_spec(ctx, &validated).ok().flatten().map(|spec| {
                        let chosen = clean_opt(spec.model.as_deref())
                            .or_else(|| spec.models.first().cloned());
                        (spec, chosen)
                    })
                });

            if let Some((spec, chosen_model)) = candidate_with_model {
                match build_admitted_for_pool_spec(
                    &validated,
                    spec,
                    chosen_model,
                    role_cfg.as_ref(),
                ) {
                    Ok(admitted) => {
                        if admitted.transport_mode == ProviderTransportMode::CodexOauth
                            && !spec.oauth_authorized
                            && validated.allow_default_fallback
                        {
                            // Unauthenticated OAuth in Intake falls through to default_endpoint check.
                        } else {
                            return Ok(admitted);
                        }
                    }
                    Err(err)
                        if resolve_provider_transport_mode(&spec.kind)
                            == ProviderTransportMode::CodexOauth
                            && validated.allow_default_fallback =>
                    {
                        let _ = err;
                    }
                    Err(err) => return Err(err),
                }
            }

            if validated.provider_mode == "fake"
                || !validated.default_endpoint.base_url.trim().is_empty()
            {
                let fallback_pid = validated
                    .default_provider_id
                    .clone()
                    .unwrap_or_else(|| "default".to_string());
                return Ok(admit_default_endpoint_fallback(
                    &validated,
                    fallback_pid,
                    None,
                ));
            }

            Err("未配置全局默认 Provider，请在系统设置中配置全局默认 Provider。".to_string())
        }
        ProviderSelectMode::TaskTurn => {
            let priority_rule = appsdk_table_engine::find_rule(PROVIDER_SELECT_PRIORITY_TABLE, |r| {
                r.mode == ProviderSelectMode::TaskTurn
                    && r.is_subagent == Some(validated.is_subagent)
            })
            .map_err(str::to_string)?
            .ok_or_else(|| "PROVIDER_SELECT_PRIORITY_TABLE missing TaskTurn rule".to_string())?;

            let effective_pid = match priority_rule.source {
                ProviderPrimarySource::RoleFirstThenTask => role_provider
                    .as_deref()
                    .or(validated.snap_provider_id.as_deref()),
                ProviderPrimarySource::TaskFirstThenRole => validated
                    .snap_provider_id
                    .as_deref()
                    .or(role_provider.as_deref()),
                ProviderPrimarySource::RoleOnly => role_provider.as_deref(),
            }
            .or(validated.default_provider_id.as_deref());

            if let Some(spec) = effective_pid.and_then(|pid| lookup_pool_spec(&ctx.pool, pid))
            {
                let entry = to_pool_entry(spec);
                let chosen_model = resolve_model_for_provider_entry(
                    &entry,
                    validated.snap_model_override.as_deref(),
                    role_model.as_deref(),
                    role_provider.as_deref(),
                    validated.default_provider_id.as_deref(),
                    validated.default_model_id.as_deref(),
                    validated.snap_provider_id.as_deref(),
                );
                return build_admitted_for_pool_spec(
                    &validated,
                    spec,
                    chosen_model,
                    role_cfg.as_ref(),
                );
            }

            if validated.provider_mode != "fake"
                && validated.default_endpoint.base_url.trim().is_empty()
            {
                return Err(
                    "未配置全局默认 Provider，请在系统设置中配置全局默认 Provider。".to_string()
                );
            }

            let static_lookup = validated.snap_provider_id.as_deref().and_then(|pid| {
                let canon = canonical_provider_id(pid);
                ctx.static_provider_ids
                    .iter()
                    .find(|id| id.as_str() == pid || id.as_str() == canon)
                    .cloned()
            });
            let (fallback_pid, _) =
                fallback_provider_meta_for_protocol(validated.default_endpoint.protocol);
            let selected_pid = effective_pid
                .map(canonical_provider_id)
                .map(ToString::to_string)
                .unwrap_or_else(|| fallback_pid.to_string());
            Ok(admit_default_endpoint_fallback(
                &validated,
                selected_pid,
                static_lookup,
            ))
        }
    }
}

/// Single authoritative S10 provider/model/protocol selection chip.
#[compile_chips(typed)]
pub fn s10_provider_select(
) -> impl CompositeChip<ProviderRoutingContext, ProviderSelectRequest, AdmittedProviderSelect> {
    StaticChain::bind_chips(
        "S10ProviderSelect",
        "provider_select_request",
        "admitted_provider_select",
        [
            Chip::new(
                "ValidateProviderSelectInput",
                "provider_select_request",
                "validated_provider_select",
                Effect::Pure,
                validate_provider_select_input,
            ),
            Chip::new(
                "ResolveProviderEndpointPlan",
                "validated_provider_select",
                "admitted_provider_select",
                Effect::Pure,
                resolve_provider_endpoint_plan,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 2. S10ProviderFailoverChip:
//    ValidateProviderFailoverScope -> AdjudicateProviderFailoverPlan
// ---------------------------------------------------------------------------

/// Step 1 (`s10_provider_failover`): validates scope, resolves `role_key`, and enforces
/// `design:` member isolation.
fn validate_provider_failover_scope(
    ctx: &ProviderRoutingContext,
    req: ProviderFailoverRequest,
) -> Result<ValidatedProviderFailover, String> {
    let (role_key, design_member_blocked) = match req.mode {
        ProviderFailoverMode::TaskRoleFallback | ProviderFailoverMode::OrderedHealthyTaskChain => {
            let rk = clean_opt(ctx.task_role_key.as_deref()).ok_or_else(|| {
                "task_role_key is required in ProviderRoutingContext for task failover".to_string()
            })?;
            (rk, req.design_member_blocked)
        }
        ProviderFailoverMode::OrderedHealthyIntakeChain => {
            let agent_key = clean_opt(req.agent_key.as_deref())
                .ok_or_else(|| "agentKey must not be empty for intake failover".to_string())?;
            let rk = if ConsoleAgentRole::from_agent_key(&agent_key) == ConsoleAgentRole::Ceo {
                "ceo"
            } else {
                "explicit"
            };
            (rk.to_string(), false)
        }
    };

    let provider_mode = clean_opt(Some(&req.provider_mode)).unwrap_or_else(|| "rcc".to_string());
    Ok(ValidatedProviderFailover {
        mode: req.mode,
        role_key,
        design_member_blocked,
        exclude_providers: req.exclude_providers,
        default_provider_id: clean_opt(req.default_provider_id.as_deref()),
        default_model_id: clean_opt(req.default_model_id.as_deref()),
        provider_mode,
    })
}

/// Step 2 (`s10_provider_failover`): evaluates `FALLBACK_PROBE_POLICY_TABLE` and builds
/// the ordered failover candidate list via `resolve_next_fallback_provider_spec` or
/// `resolve_ordered_fallback_chain`.
fn adjudicate_provider_failover_plan(
    ctx: &ProviderRoutingContext,
    validated: ValidatedProviderFailover,
) -> Result<AdmittedProviderFailover, String> {
    let probe_policy = resolve_fallback_probe_policy(&validated.role_key)
        .map_err(|code| format!("fallback probe policy table error: {code}"))?;

    if validated.design_member_blocked {
        return Ok(AdmittedProviderFailover {
            mode: validated.mode,
            role_key: validated.role_key,
            design_member_blocked: true,
            max_probes: probe_policy.max_probes,
            on_resolve_error: probe_policy.on_resolve_error,
            candidates: Vec::new(),
        });
    }

    let defaults_map = to_subagent_defaults_map(&ctx.role_defaults);
    let pool_map = to_pool_map(&ctx.pool);

    let candidates = match validated.mode {
        ProviderFailoverMode::TaskRoleFallback => {
            let mut tried: HashSet<String> = validated
                .exclude_providers
                .iter()
                .map(|p| canonical_provider_id(p).to_string())
                .filter(|s| !s.is_empty())
                .collect();
            let mut list = Vec::new();
            for _ in 0..probe_policy.max_probes {
                let Some((fb_provider, fb_model)) = resolve_next_fallback_provider_spec(
                    &validated.role_key,
                    &tried,
                    &defaults_map,
                    &pool_map,
                    validated.default_provider_id.as_deref(),
                    validated.default_model_id.as_deref(),
                ) else {
                    break;
                };
                tried.insert(canonical_provider_id(&fb_provider).to_string());
                let routable = lookup_pool_spec(&ctx.pool, &fb_provider)
                    .is_some_and(|spec| {
                        is_candidate_auth_and_probe_routable(spec, &validated.provider_mode)
                    });
                list.push(ProviderFailoverCandidate {
                    provider_id: fb_provider,
                    model: fb_model,
                    auth_and_probe_routable: routable,
                });
            }
            list
        }
        ProviderFailoverMode::OrderedHealthyTaskChain
        | ProviderFailoverMode::OrderedHealthyIntakeChain => {
            const SYNTHETIC_NOW_MS: u64 = 10_000;
            let mut health_map: BTreeMap<String, ProviderHealthState> = BTreeMap::new();
            for spec in &ctx.pool {
                if !spec.circuit_routable {
                    let canon = canonical_provider_id(&spec.id).to_string();
                    let mut h = ProviderHealthState::new(&canon);
                    h.circuit = CircuitState::Open;
                    h.last_probe_at_ms = Some(1_000);
                    h.cooldown_until_ms = Some(60_000);
                    health_map.insert(canon, h);
                }
            }
            let chain = resolve_ordered_fallback_chain(
                &validated.role_key,
                &validated.exclude_providers,
                &defaults_map,
                &pool_map,
                &ctx.global_fallback_providers,
                validated.default_provider_id.as_deref(),
                validated.default_model_id.as_deref(),
                &health_map,
                SYNTHETIC_NOW_MS,
            );
            chain
                .into_iter()
                .map(|(provider_id, model)| {
                    let routable = lookup_pool_spec(&ctx.pool, &provider_id)
                        .is_some_and(|spec| {
                            is_candidate_auth_and_probe_routable(spec, &validated.provider_mode)
                        });
                    ProviderFailoverCandidate {
                        provider_id,
                        model,
                        auth_and_probe_routable: routable,
                    }
                })
                .collect()
        }
    };

    Ok(AdmittedProviderFailover {
        mode: validated.mode,
        role_key: validated.role_key,
        design_member_blocked: false,
        max_probes: probe_policy.max_probes,
        on_resolve_error: probe_policy.on_resolve_error,
        candidates,
    })
}

/// Single authoritative S10 provider failover & probe-policy chip.
#[compile_chips(typed)]
pub fn s10_provider_failover(
) -> impl CompositeChip<ProviderRoutingContext, ProviderFailoverRequest, AdmittedProviderFailover> {
    StaticChain::bind_chips(
        "S10ProviderFailover",
        "provider_failover_request",
        "admitted_provider_failover",
        [
            Chip::new(
                "ValidateProviderFailoverScope",
                "provider_failover_request",
                "validated_provider_failover",
                Effect::Pure,
                validate_provider_failover_scope,
            ),
            Chip::new(
                "AdjudicateProviderFailoverPlan",
                "validated_provider_failover",
                "admitted_provider_failover",
                Effect::Pure,
                adjudicate_provider_failover_plan,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 3. S10ProviderCongestionAdmit & S10ProviderCongestionFeedback:
//    Pure table-driven congestion admission, AIMD cap, cooldown & feedback chips
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderCongestionGateAction {
    Admit,
    WaitCooldown,
    WaitInflightSlot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderCongestionGateRule {
    pub cooldown_active: Option<bool>,
    pub slot_exhausted: Option<bool>,
    pub action: ProviderCongestionGateAction,
}

// @table:decisions object=ProviderCongestionGate module=s10_provider_routing
pub const PROVIDER_CONGESTION_GATE_TABLE: &[ProviderCongestionGateRule] = &[
    ProviderCongestionGateRule {
        cooldown_active: Some(true),
        slot_exhausted: None,
        action: ProviderCongestionGateAction::WaitCooldown,
    },
    ProviderCongestionGateRule {
        cooldown_active: Some(false),
        slot_exhausted: Some(true),
        action: ProviderCongestionGateAction::WaitInflightSlot,
    },
    ProviderCongestionGateRule {
        cooldown_active: Some(false),
        slot_exhausted: Some(false),
        action: ProviderCongestionGateAction::Admit,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderCongestionSignalRule {
    pub is_success: bool,
    pub error_kind: Option<ErrorKind>,
    pub signal: ProviderCongestionSignal,
    pub is_congestion: bool,
    pub notify_waiters: bool,
}

// @table:decisions object=ProviderCongestionSignal module=s10_provider_routing
pub const PROVIDER_CONGESTION_SIGNAL_TABLE: &[ProviderCongestionSignalRule] = &[
    ProviderCongestionSignalRule {
        is_success: true,
        error_kind: None,
        signal: ProviderCongestionSignal::Success,
        is_congestion: false,
        notify_waiters: true,
    },
    ProviderCongestionSignalRule {
        is_success: false,
        error_kind: Some(ErrorKind::RateLimited),
        signal: ProviderCongestionSignal::RateLimited,
        is_congestion: true,
        notify_waiters: false,
    },
    ProviderCongestionSignalRule {
        is_success: false,
        error_kind: Some(ErrorKind::HeaderTimeout),
        signal: ProviderCongestionSignal::TimeoutOrOverload,
        is_congestion: true,
        notify_waiters: false,
    },
    ProviderCongestionSignalRule {
        is_success: false,
        error_kind: Some(ErrorKind::StreamIdleTimeout),
        signal: ProviderCongestionSignal::TimeoutOrOverload,
        is_congestion: true,
        notify_waiters: false,
    },
    ProviderCongestionSignalRule {
        is_success: false,
        error_kind: Some(ErrorKind::Upstream5xx),
        signal: ProviderCongestionSignal::TimeoutOrOverload,
        is_congestion: true,
        notify_waiters: false,
    },
    ProviderCongestionSignalRule {
        is_success: false,
        error_kind: Some(ErrorKind::StreamDecode),
        signal: ProviderCongestionSignal::TimeoutOrOverload,
        is_congestion: true,
        notify_waiters: false,
    },
    ProviderCongestionSignalRule {
        is_success: false,
        error_kind: Some(ErrorKind::Aborted),
        signal: ProviderCongestionSignal::NonCongestion,
        is_congestion: false,
        notify_waiters: false,
    },
    ProviderCongestionSignalRule {
        is_success: false,
        error_kind: Some(ErrorKind::Network),
        signal: ProviderCongestionSignal::NonCongestion,
        is_congestion: false,
        notify_waiters: false,
    },
    ProviderCongestionSignalRule {
        is_success: false,
        error_kind: Some(ErrorKind::Client4xx),
        signal: ProviderCongestionSignal::NonCongestion,
        is_congestion: false,
        notify_waiters: false,
    },
    ProviderCongestionSignalRule {
        is_success: false,
        error_kind: Some(ErrorKind::NonRetryableConfig),
        signal: ProviderCongestionSignal::NonCongestion,
        is_congestion: false,
        notify_waiters: false,
    },
    ProviderCongestionSignalRule {
        is_success: false,
        error_kind: Some(ErrorKind::ToolFailure),
        signal: ProviderCongestionSignal::NonCongestion,
        is_congestion: false,
        notify_waiters: false,
    },
    ProviderCongestionSignalRule {
        is_success: false,
        error_kind: Some(ErrorKind::Unknown),
        signal: ProviderCongestionSignal::NonCongestion,
        is_congestion: false,
        notify_waiters: false,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderCongestionGateRequest {
    pub congestion: ProviderCongestionState,
    pub inflight: usize,
    pub now_ms: u64,
    pub stagger_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmittedProviderCongestionGate {
    Admit,
    WaitCooldown { wait_ms: u64 },
    WaitInflightSlot,
}

/// Table-driven S10 congestion admission & AIMD slot gate lookup (demoted from empty-cold-slot shell).
pub fn evaluate_provider_congestion_gate_with_table(
    table: &[ProviderCongestionGateRule],
    req: ProviderCongestionGateRequest,
) -> Result<AdmittedProviderCongestionGate, String> {
    let cooldown_active = req.congestion.cooldown_until_ms > req.now_ms;
    let cooldown_wait_ms = req
        .congestion
        .cooldown_until_ms
        .saturating_sub(req.now_ms)
        .saturating_add(req.stagger_ms);
    let slot_exhausted =
        req.congestion.max_inflight_cap > 0 && req.inflight >= req.congestion.max_inflight_cap;
    let row = appsdk_table_engine::find_rule(table, |r| {
        r.cooldown_active.map_or(true, |c| c == cooldown_active)
            && r.slot_exhausted.map_or(true, |s| s == slot_exhausted)
    })
    .map_err(|code| format!("PROVIDER_CONGESTION_GATE_TABLE conflict: {code}"))?
    .ok_or_else(|| {
        format!(
            "PROVIDER_CONGESTION_GATE_TABLE missing rule for (cooldown_active={cooldown_active}, slot_exhausted={slot_exhausted})"
        )
    })?;
    Ok(match row.action {
        ProviderCongestionGateAction::Admit => AdmittedProviderCongestionGate::Admit,
        ProviderCongestionGateAction::WaitCooldown => {
            AdmittedProviderCongestionGate::WaitCooldown {
                wait_ms: cooldown_wait_ms,
            }
        }
        ProviderCongestionGateAction::WaitInflightSlot => {
            AdmittedProviderCongestionGate::WaitInflightSlot
        }
    })
}

pub fn evaluate_provider_congestion_gate(
    req: ProviderCongestionGateRequest,
) -> Result<AdmittedProviderCongestionGate, String> {
    evaluate_provider_congestion_gate_with_table(PROVIDER_CONGESTION_GATE_TABLE, req)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderCongestionFeedbackRequest {
    pub prev_state: ProviderCongestionState,
    pub is_success: bool,
    pub error_kind: ErrorKind,
    pub attempt: usize,
    pub base_delay_ms: u64,
    pub now_ms: u64,
    pub jitter_seed: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClassifiedProviderCongestionSignal {
    pub prev_state: ProviderCongestionState,
    pub signal: ProviderCongestionSignal,
    pub is_congestion: bool,
    pub notify_waiters: bool,
    pub attempt: usize,
    pub base_delay_ms: u64,
    pub now_ms: u64,
    pub jitter_seed: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdmittedProviderCongestionFeedback {
    pub next_state: ProviderCongestionState,
    pub shared_cooldown_remaining_ms: u64,
    pub effective_retry_delay_ms: u64,
    pub notify_waiters: bool,
}

/// Cold policy table injected into `s10_provider_congestion_feedback` via `&S10ProviderCongestionPolicyTable`.
#[derive(Debug, Clone, Copy)]
pub struct S10ProviderCongestionPolicyTable {
    pub signal_rules: &'static [ProviderCongestionSignalRule],
}

pub const DEFAULT_S10_PROVIDER_CONGESTION_POLICY_TABLE: S10ProviderCongestionPolicyTable =
    S10ProviderCongestionPolicyTable {
        signal_rules: PROVIDER_CONGESTION_SIGNAL_TABLE,
    };

fn classify_provider_congestion_signal(
    policy: &S10ProviderCongestionPolicyTable,
    req: ProviderCongestionFeedbackRequest,
) -> Result<ClassifiedProviderCongestionSignal, String> {
    let row = appsdk_table_engine::find_rule(policy.signal_rules, |r| {
        r.is_success == req.is_success
            && r.error_kind.map_or(true, |k| k == req.error_kind)
    })
    .map_err(|code| format!("PROVIDER_CONGESTION_SIGNAL_TABLE conflict: {code}"))?
    .ok_or_else(|| {
        format!(
            "PROVIDER_CONGESTION_SIGNAL_TABLE missing rule for (is_success={}, error_kind={:?})",
            req.is_success, req.error_kind
        )
    })?;
    Ok(ClassifiedProviderCongestionSignal {
        prev_state: req.prev_state,
        signal: row.signal,
        is_congestion: row.is_congestion,
        notify_waiters: row.notify_waiters,
        attempt: req.attempt,
        base_delay_ms: req.base_delay_ms,
        now_ms: req.now_ms,
        jitter_seed: req.jitter_seed,
    })
}

fn transition_provider_congestion_and_delay(
    _policy: &S10ProviderCongestionPolicyTable,
    classified: ClassifiedProviderCongestionSignal,
) -> Result<AdmittedProviderCongestionFeedback, String> {
    let next_state = evaluate_provider_congestion_transition(
        classified.prev_state,
        classified.signal,
        classified.now_ms,
        classified.jitter_seed,
    )?;
    let shared_cooldown_remaining_ms = next_state
        .cooldown_until_ms
        .saturating_sub(classified.now_ms);
    let effective_retry_delay_ms = if classified.attempt > 0 {
        compute_effective_retry_delay_ms(
            classified.attempt,
            classified.base_delay_ms,
            shared_cooldown_remaining_ms,
            classified.is_congestion,
            classified.jitter_seed,
        )
    } else {
        0
    };
    let notify_waiters = classified.notify_waiters
        && (next_state.max_inflight_cap != classified.prev_state.max_inflight_cap
            || next_state.level < classified.prev_state.level
            || next_state.cooldown_until_ms < classified.prev_state.cooldown_until_ms);
    Ok(AdmittedProviderCongestionFeedback {
        next_state,
        shared_cooldown_remaining_ms,
        effective_retry_delay_ms,
        notify_waiters,
    })
}

/// Pure compile-time-typed S10 congestion feedback & backoff-delay chip.
#[compile_chips(typed)]
pub fn s10_provider_congestion_feedback(
) -> impl CompositeChip<
    S10ProviderCongestionPolicyTable,
    ProviderCongestionFeedbackRequest,
    AdmittedProviderCongestionFeedback,
>
{
    StaticChain::bind_chips(
        "S10ProviderCongestionFeedback",
        "provider_congestion_feedback_request",
        "admitted_provider_congestion_feedback",
        [
            Chip::new(
                "ClassifyProviderCongestionSignal",
                "provider_congestion_feedback_request",
                "classified_provider_congestion_signal",
                Effect::Pure,
                classify_provider_congestion_signal,
            ),
            Chip::new(
                "TransitionProviderCongestionAndDelay",
                "classified_provider_congestion_signal",
                "admitted_provider_congestion_feedback",
                Effect::Pure,
                transition_provider_congestion_and_delay,
            ),
        ],
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SingleTurnTransportRoute {
    AgyCli {
        prompt_mode: String,
        effort: Option<String>,
    },
    PiCli {
        prompt_mode: String,
        effort: Option<String>,
    },
    HttpCodec,
    RejectInvalidEndpoint {
        reason: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SingleTurnTransportKind {
    AgyCli,
    PiCli,
    HttpCodec,
    RejectInvalidEndpoint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SingleTurnTransportRule {
    pub is_agy_marker: bool,
    pub is_pi_marker: bool,
    pub has_http_scheme: Option<bool>,
    pub kind: SingleTurnTransportKind,
}

// @table:decisions object=SingleTurnTransport module=s10_provider_routing
pub const SINGLE_TURN_TRANSPORT_TABLE: &[SingleTurnTransportRule] = &[
    SingleTurnTransportRule {
        is_agy_marker: true,
        is_pi_marker: false,
        has_http_scheme: None,
        kind: SingleTurnTransportKind::AgyCli,
    },
    SingleTurnTransportRule {
        is_agy_marker: false,
        is_pi_marker: true,
        has_http_scheme: None,
        kind: SingleTurnTransportKind::PiCli,
    },
    SingleTurnTransportRule {
        is_agy_marker: false,
        is_pi_marker: false,
        has_http_scheme: Some(true),
        kind: SingleTurnTransportKind::HttpCodec,
    },
    SingleTurnTransportRule {
        is_agy_marker: false,
        is_pi_marker: false,
        has_http_scheme: Some(false),
        kind: SingleTurnTransportKind::RejectInvalidEndpoint,
    },
];

/// Table-driven single-turn transport lookup (`agy://` vs `pi://` vs HTTP codec vs invalid scheme; borrows `&str` without cloning `base_url`).
pub fn resolve_single_turn_transport_with_table(
    table: &[SingleTurnTransportRule],
    raw_base_url: &str,
) -> Result<SingleTurnTransportRoute, String> {
    let trimmed = raw_base_url.trim();
    let agy_marker = crate::stream_fold_op::parse_agy_endpoint_marker(trimmed);
    let pi_marker = crate::pi_cli_op::parse_pi_endpoint_marker(trimmed);
    let has_http_scheme = trimmed.starts_with("http://") || trimmed.starts_with("https://");
    let is_agy_marker = agy_marker.is_some();
    let is_pi_marker = pi_marker.is_some();
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let rule = appsdk_table_engine::find_rule(table, |r| {
        r.is_agy_marker == is_agy_marker
            && r.is_pi_marker == is_pi_marker
            && m(r.has_http_scheme, has_http_scheme)
    })
    .map_err(|code| format!("SINGLE_TURN_TRANSPORT_TABLE conflict: {code}"))?
    .ok_or_else(|| "SINGLE_TURN_TRANSPORT_TABLE missing rule".to_string())?;

    Ok(match rule.kind {
        SingleTurnTransportKind::AgyCli => {
            let (prompt_mode, effort) = agy_marker.expect("is_agy_marker guarantees Some");
            SingleTurnTransportRoute::AgyCli {
                prompt_mode,
                effort,
            }
        }
        SingleTurnTransportKind::PiCli => {
            let (prompt_mode, effort) = pi_marker.expect("is_pi_marker guarantees Some");
            SingleTurnTransportRoute::PiCli {
                prompt_mode,
                effort,
            }
        }
        SingleTurnTransportKind::HttpCodec => SingleTurnTransportRoute::HttpCodec,
        SingleTurnTransportKind::RejectInvalidEndpoint => {
            let shown = if trimmed.is_empty() {
                "<empty>"
            } else {
                trimmed
            };
            SingleTurnTransportRoute::RejectInvalidEndpoint {
                reason: format!("Provider baseUrl 无效或缺少协议前缀: {shown}"),
            }
        }
    })
}

pub fn resolve_single_turn_transport(raw_base_url: &str) -> Result<SingleTurnTransportRoute, String> {
    resolve_single_turn_transport_with_table(SINGLE_TURN_TRANSPORT_TABLE, raw_base_url)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrimaryTurnEntryRequest {
    pub primary_resolved_ok: bool,
    pub is_design_pinned: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrimaryTurnEntryAction {
    /// Always enter the turn on the primary provider; transient failover is ephemeral
    /// and must never skip or forget primary on subsequent turns or restarts.
    UseResolvedPrimary,
    FallbackOnPrimaryUnavailable,
    FailDesignPinnedUnavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrimaryTurnEntryRule {
    pub primary_resolved_ok: bool,
    pub is_design_pinned: Option<bool>,
    pub action: PrimaryTurnEntryAction,
}

// @table:decisions object=PrimaryTurnEntryPolicy module=s10_provider_routing
pub const PRIMARY_TURN_ENTRY_POLICY_TABLE: &[PrimaryTurnEntryRule] = &[
    PrimaryTurnEntryRule {
        primary_resolved_ok: true,
        is_design_pinned: None,
        action: PrimaryTurnEntryAction::UseResolvedPrimary,
    },
    PrimaryTurnEntryRule {
        primary_resolved_ok: false,
        is_design_pinned: Some(false),
        action: PrimaryTurnEntryAction::FallbackOnPrimaryUnavailable,
    },
    PrimaryTurnEntryRule {
        primary_resolved_ok: false,
        is_design_pinned: Some(true),
        action: PrimaryTurnEntryAction::FailDesignPinnedUnavailable,
    },
];

/// Table-driven primary-first turn entry policy lookup (demoted from single-lookup empty-cold-slot shell).
pub fn evaluate_primary_turn_entry_with_table(
    table: &[PrimaryTurnEntryRule],
    req: PrimaryTurnEntryRequest,
) -> Result<PrimaryTurnEntryAction, String> {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let rule = appsdk_table_engine::find_rule(table, |r| {
        r.primary_resolved_ok == req.primary_resolved_ok
            && m(r.is_design_pinned, req.is_design_pinned)
    })
    .map_err(|code| format!("PRIMARY_TURN_ENTRY_POLICY_TABLE conflict: {code}"))?
    .ok_or_else(|| "PRIMARY_TURN_ENTRY_POLICY_TABLE missing rule".to_string())?;
    Ok(rule.action)
}

pub fn evaluate_primary_turn_entry_policy(
    req: PrimaryTurnEntryRequest,
) -> Result<PrimaryTurnEntryAction, String> {
    evaluate_primary_turn_entry_with_table(PRIMARY_TURN_ENTRY_POLICY_TABLE, req)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider_routing_op::role_routing_key_for_task;
    use ha_types::{ModelEndpointConfig, SubagentRole, TaskSnapshot};
    use pipeline_runtime::ontology::CompositeChip;

    fn mk_candidate(id: &str, kind: &str, model: Option<&str>, models: &[&str]) -> ProviderCandidateSpec {
        ProviderCandidateSpec {
            id: id.to_string(),
            kind: kind.to_string(),
            enabled: true,
            protocol: Some("responses".to_string()),
            base_url: Some("http://127.0.0.1:4444".to_string()),
            model: model.map(ToString::to_string),
            models: models.iter().map(|s| s.to_string()).collect(),
            effort: None,
            prompt_mode: None,
            has_api_key: false,
            oauth_authorized: kind != "codex-oauth",
            circuit_routable: true,
            consecutive_failures: 0,
            circuit_open: false,
            last_error: None,
        }
    }

    fn mk_default_endpoint() -> ModelEndpointConfig {
        ModelEndpointConfig {
            protocol: ProviderProtocol::Responses,
            base_url: String::new(),
            api_key: None,
            model: "gpt-5.4".to_string(),
            timeout_ms: None,
            first_response_timeout_ms: 60_000,
            extra_headers: BTreeMap::new(),
            reasoning_effort: None,
        }
    }

    fn mk_task(subagent_role: Option<SubagentRole>, provider_id: Option<&str>) -> TaskSnapshot {
        let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "t-s10",
            "title": "s10 routing",
            "directive": "route",
            "ownerEpoch": 1,
            "status": "queued",
            "turnCount": 0,
            "createdAt": "2026-12-15T00:00:00Z",
            "updatedAt": "2026-12-15T00:00:00Z",
        }))
        .expect("valid TaskSnapshot");
        snap.subagent_role = subagent_role;
        snap.provider_id = provider_id.map(ToString::to_string);
        snap
    }

    #[test]
    fn inspect_and_port_wiring_match_for_all_s10_chips() {
        let sel_insp = s10_provider_select().inspect();
        assert_eq!(
            sel_insp
                .execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            ["ValidateProviderSelectInput", "ResolveProviderEndpointPlan"]
        );
        pipeline_runtime::graph_topology(&sel_insp.graph).unwrap();
        assert_eq!(sel_insp.graph.id, "S10ProviderSelect");

        let fb_insp = s10_provider_failover().inspect();
        assert_eq!(
            fb_insp
                .execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            [
                "ValidateProviderFailoverScope",
                "AdjudicateProviderFailoverPlan",
            ]
        );
        pipeline_runtime::graph_topology(&fb_insp.graph).unwrap();
        assert_eq!(fb_insp.graph.id, "S10ProviderFailover");
    }

    #[test]
    fn s10_provider_select_enforces_subagent_role_priority_protocol_and_auth_eligibility() {
        let mut codex = mk_candidate(
            "codex-oauth",
            "codex-oauth",
            Some("gpt-6.2-sol"),
            &["gpt-6.2-sol", "gpt-6.1-terra"],
        );
        codex.oauth_authorized = true;

        let mut anth = mk_candidate(
            "rcc-anthropic",
            "http",
            Some("claude-sonnet-4"),
            &["claude-sonnet-4"],
        );
        anth.protocol = Some("anthropic".to_string());

        let agy = mk_candidate("agy-native", "agy", Some("gemini-4-neon-medium"), &[]);

        // Subagent reviewer (`task_review`) forces role_provider (`codex-oauth`) ahead of ad-hoc snap provider (`rcc-anthropic`).
        let review_snap = mk_task(Some(SubagentRole::Reviewer), Some("rcc-anthropic"));
        let review_ctx = ProviderRoutingContext {
            role_defaults: vec![RoleRoutingSpec {
                role_key: "task_review".into(),
                provider: Some("codex-oauth".into()),
                model: Some("gpt-6.1-terra".into()),
                ..Default::default()
            }],
            pool: vec![codex.clone(), anth.clone(), agy.clone()],
            task_role_key: Some(role_routing_key_for_task(&review_snap).to_string()),
            ..Default::default()
        };
        let req = ProviderSelectRequest {
            mode: ProviderSelectMode::TaskTurn,
            is_subagent: review_snap.subagent_role.is_some(),
            task_provider_id: review_snap.provider_id.clone(),
            task_model_override: review_snap.model_override.clone(),
            agent_key: None,
            explicit_provider_id: None,
            explicit_model_override: None,
            default_provider_id: Some("rcc-anthropic".into()),
            default_model_id: Some("claude-sonnet-4".into()),
            default_endpoint: mk_default_endpoint(),
            provider_mode: "rcc".into(),
            allow_default_fallback: false,
            require_enabled: true,
            require_auth_and_circuit: false,
        };
        let admitted = s10_provider_select().run(&review_ctx, req).unwrap();
        assert_eq!(admitted.role_key, "task_review");
        assert_eq!(admitted.selected_provider_id, "codex-oauth");
        assert_eq!(admitted.transport_mode, ProviderTransportMode::CodexOauth);
        assert_eq!(admitted.wire_protocol, ProviderProtocol::CodexResponses);
        assert_eq!(admitted.selected_model.as_deref(), Some("gpt-6.1-terra"));
        assert_eq!(admitted.effective_effort.as_deref(), Some("medium"));
        assert!(admitted.requires_oauth_token);
        assert!(admitted.auth_and_probe_routable);

        // AGY transport builds `agy://humanagent?effort=high` for worker default effort.
        let worker_snap = mk_task(Some(SubagentRole::Worker), None);
        let agy_ctx = ProviderRoutingContext {
            pool: vec![agy],
            task_role_key: Some(role_routing_key_for_task(&worker_snap).to_string()),
            ..Default::default()
        };
        let agy_admitted = s10_provider_select()
            .run(
                &agy_ctx,
                ProviderSelectRequest {
                    mode: ProviderSelectMode::TaskTurn,
                    is_subagent: worker_snap.subagent_role.is_some(),
                    task_provider_id: worker_snap.provider_id,
                    task_model_override: worker_snap.model_override,
                    agent_key: None,
                    explicit_provider_id: None,
                    explicit_model_override: None,
                    default_provider_id: Some("agy-native".into()),
                    default_model_id: None,
                    default_endpoint: mk_default_endpoint(),
                    provider_mode: "rcc".into(),
                    allow_default_fallback: false,
                    require_enabled: true,
                    require_auth_and_circuit: false,
                },
            )
            .unwrap();
        assert_eq!(agy_admitted.transport_mode, ProviderTransportMode::AgyCli);
        assert_eq!(agy_admitted.wire_protocol, ProviderProtocol::Responses);
        assert_eq!(
            agy_admitted.resolved_base_url.as_deref(),
            Some("agy://humanagent?effort=high")
        );

        // Anthropic wire protocol resolves cleanly.
        let anth_ctx = ProviderRoutingContext {
            pool: vec![anth],
            ..Default::default()
        };
        let anth_admitted = s10_provider_select()
            .run(
                &anth_ctx,
                ProviderSelectRequest {
                    mode: ProviderSelectMode::ExplicitCandidate,
                    is_subagent: false,
                    task_provider_id: None,
                    task_model_override: None,
                    agent_key: None,
                    explicit_provider_id: Some("rcc-anthropic".into()),
                    explicit_model_override: None,
                    default_provider_id: None,
                    default_model_id: None,
                    default_endpoint: mk_default_endpoint(),
                    provider_mode: "rcc".into(),
                    allow_default_fallback: false,
                    require_enabled: true,
                    require_auth_and_circuit: true,
                },
            )
            .unwrap();
        assert_eq!(anth_admitted.wire_protocol, ProviderProtocol::Anthropic);
        assert_eq!(anth_admitted.transport_mode, ProviderTransportMode::HttpEndpoint);
    }

    #[test]
    fn s10_provider_select_default_pool_and_validation_reject_disabled_or_unauthed() {
        let mut unauthed = mk_candidate("codex-oauth", "codex-oauth", Some("gpt-6.2-sol"), &[]);
        unauthed.oauth_authorized = false;
        let mut disabled = mk_candidate("disabled-http", "http", Some("m1"), &[]);
        disabled.enabled = false;
        let mut rcc = mk_candidate("rcc-responses", "http", Some("gpt-5.4"), &[]);
        rcc.consecutive_failures = 1;
        rcc.last_error = Some("timeout".into());

        let pool_ctx = ProviderRoutingContext {
            pool: vec![unauthed, disabled, rcc.clone()],
            ..Default::default()
        };

        // DefaultPoolOnly picks routable rcc-responses over unauthed codex-oauth & disabled http.
        let def = s10_provider_select()
            .run(
                &pool_ctx,
                ProviderSelectRequest {
                    mode: ProviderSelectMode::DefaultPoolOnly,
                    is_subagent: false,
                    task_provider_id: None,
                    task_model_override: None,
                    agent_key: None,
                    explicit_provider_id: None,
                    explicit_model_override: None,
                    default_provider_id: None,
                    default_model_id: None,
                    default_endpoint: mk_default_endpoint(),
                    provider_mode: "rcc".into(),
                    allow_default_fallback: false,
                    require_enabled: true,
                    require_auth_and_circuit: true,
                },
            )
            .unwrap();
        assert_eq!(def.selected_provider_id, "rcc-responses");

        // RoutingValidation rejects unauthed codex-oauth and disabled provider, warns on degraded rcc.
        let val_err = s10_provider_select()
            .run(
                &pool_ctx,
                ProviderSelectRequest {
                    mode: ProviderSelectMode::RoutingValidation,
                    is_subagent: false,
                    task_provider_id: None,
                    task_model_override: None,
                    agent_key: None,
                    explicit_provider_id: Some("codex-oauth".into()),
                    explicit_model_override: None,
                    default_provider_id: None,
                    default_model_id: None,
                    default_endpoint: mk_default_endpoint(),
                    provider_mode: "rcc".into(),
                    allow_default_fallback: false,
                    require_enabled: true,
                    require_auth_and_circuit: false,
                },
            )
            .unwrap_err();
        assert!(val_err.contains("尚未完成认证"), "{val_err}");

        let warn_ctx = ProviderRoutingContext {
            pool: vec![rcc],
            ..Default::default()
        };
        let warn_ok = s10_provider_select()
            .run(
                &warn_ctx,
                ProviderSelectRequest {
                    mode: ProviderSelectMode::RoutingValidation,
                    is_subagent: false,
                    task_provider_id: None,
                    task_model_override: None,
                    agent_key: None,
                    explicit_provider_id: Some("rcc-responses".into()),
                    explicit_model_override: None,
                    default_provider_id: None,
                    default_model_id: None,
                    default_endpoint: mk_default_endpoint(),
                    provider_mode: "rcc".into(),
                    allow_default_fallback: false,
                    require_enabled: true,
                    require_auth_and_circuit: false,
                },
            )
            .unwrap();
        assert!(warn_ok
            .health_warning
            .as_deref()
            .is_some_and(|w| w.contains("timeout")));
    }

    #[test]
    fn s10_provider_failover_applies_probe_policy_design_block_and_circuit_order() {
        let mut p1 = mk_candidate("p1", "http", Some("m1"), &[]);
        let mut p2 = mk_candidate("p2", "http", Some("m2"), &[]);
        p2.circuit_routable = false;
        p2.circuit_open = true;
        let p3 = mk_candidate("p3", "http", Some("m3"), &[]);
        p1.enabled = true;

        // CEO gets max_probes = 16 and SkipCandidateAndContinue.
        let mut ceo_snap = mk_task(None, Some("p1"));
        ceo_snap.agent_key = Some("global:ceo".into());
        let ceo_ctx = ProviderRoutingContext {
            role_defaults: vec![RoleRoutingSpec {
                role_key: "ceo".into(),
                provider: Some("p1".into()),
                fallback_providers: vec!["p2/m2".into(), "p3/m3".into()],
                ..Default::default()
            }],
            pool: vec![p1.clone(), p2.clone(), p3.clone()],
            task_role_key: Some(role_routing_key_for_task(&ceo_snap).to_string()),
            ..Default::default()
        };
        let ceo_fb = s10_provider_failover()
            .run(
                &ceo_ctx,
                ProviderFailoverRequest {
                    mode: ProviderFailoverMode::TaskRoleFallback,
                    design_member_blocked: ceo_snap.is_design_member(),
                    agent_key: None,
                    exclude_providers: vec!["p1".into()],
                    default_provider_id: Some("p1".into()),
                    default_model_id: None,
                    provider_mode: "rcc".into(),
                },
            )
            .unwrap();
        assert_eq!(ceo_fb.max_probes, 16);
        assert_eq!(
            ceo_fb.on_resolve_error,
            FallbackResolutionErrorAction::SkipCandidateAndContinue
        );
        assert_eq!(ceo_fb.candidates.len(), 2);

        // OrderedHealthyTaskChain prioritizes healthy p3 ahead of circuit-open p2.
        let worker_snap = mk_task(Some(SubagentRole::Worker), Some("p1"));
        let worker_ctx = ProviderRoutingContext {
            role_defaults: vec![RoleRoutingSpec {
                role_key: "worker".into(),
                provider: Some("p1".into()),
                fallback_providers: vec!["p2/m2".into(), "p3/m3".into()],
                ..Default::default()
            }],
            pool: vec![p1.clone(), p2.clone(), p3.clone()],
            task_role_key: Some(role_routing_key_for_task(&worker_snap).to_string()),
            ..Default::default()
        };
        let ordered = s10_provider_failover()
            .run(
                &worker_ctx,
                ProviderFailoverRequest {
                    mode: ProviderFailoverMode::OrderedHealthyTaskChain,
                    design_member_blocked: worker_snap.is_design_member(),
                    agent_key: None,
                    exclude_providers: vec!["p1".into()],
                    default_provider_id: Some("p1".into()),
                    default_model_id: None,
                    provider_mode: "rcc".into(),
                },
            )
            .unwrap();
        assert_eq!(ordered.max_probes, 1);
        assert_eq!(
            ordered.on_resolve_error,
            FallbackResolutionErrorAction::ReturnError
        );
        assert_eq!(ordered.candidates.len(), 2);
        assert_eq!(ordered.candidates[0].provider_id, "p3");
        assert!(ordered.candidates[0].auth_and_probe_routable);
        assert_eq!(ordered.candidates[1].provider_id, "p2");
        assert!(!ordered.candidates[1].auth_and_probe_routable);

        // Design member tasks are strictly isolated from failover.
        let mut design_snap = mk_task(None, Some("p1"));
        design_snap.agent_key = Some("design:sess-1:m1".into());
        let design_ctx = ProviderRoutingContext {
            global_fallback_providers: vec!["p3/m3".into()],
            pool: vec![p1, p2, p3],
            task_role_key: Some(role_routing_key_for_task(&design_snap).to_string()),
            ..Default::default()
        };
        let design_fb = s10_provider_failover()
            .run(
                &design_ctx,
                ProviderFailoverRequest {
                    mode: ProviderFailoverMode::OrderedHealthyTaskChain,
                    design_member_blocked: design_snap.is_design_member(),
                    agent_key: None,
                    exclude_providers: vec![],
                    default_provider_id: None,
                    default_model_id: None,
                    provider_mode: "rcc".into(),
                },
            )
            .unwrap();
        assert!(design_fb.design_member_blocked);
        assert!(design_fb.candidates.is_empty());
    }

    #[test]
    fn fallback_probe_policy_table_rejects_conflicts_and_no_match() {
        let mut conflicting = FALLBACK_PROBE_POLICY_TABLE.to_vec();
        conflicting.push(FallbackProbePolicyRule {
            is_ceo: true,
            max_probes: 2,
            on_resolve_error: FallbackResolutionErrorAction::ReturnError,
        });
        assert_eq!(
            resolve_fallback_probe_policy_with_rules(&conflicting, "ceo"),
            Err("TABLE_RULE_AMBIGUOUS")
        );
        assert_eq!(
            resolve_fallback_probe_policy_with_rules(&[], "ceo"),
            Err("TABLE_NO_MATCH")
        );
    }

    #[test]
    fn provider_congestion_tables_and_chips_are_exhaustive_and_compact() {
        assert!(core::mem::size_of::<ProviderCongestionGateRequest>() <= 96);
        assert!(core::mem::size_of::<AdmittedProviderCongestionGate>() <= 96);
        assert!(core::mem::size_of::<ProviderCongestionFeedbackRequest>() <= 96);
        assert!(core::mem::size_of::<ClassifiedProviderCongestionSignal>() <= 96);
        assert!(core::mem::size_of::<AdmittedProviderCongestionFeedback>() <= 96);

        // Gate table: all 4 combinations of (cooldown_active, slot_exhausted)
        for cooldown_active in [false, true] {
            for slot_exhausted in [false, true] {
                let d = evaluate_provider_congestion_gate(
                        ProviderCongestionGateRequest {
                            congestion: ProviderCongestionState {
                                level: if cooldown_active || slot_exhausted { 2 } else { 0 },
                                recovery_success_streak: 0,
                                cooldown_until_ms: if cooldown_active { 5_000 } else { 1_000 },
                                max_inflight_cap: if slot_exhausted { 1 } else { 0 },
                            },
                            inflight: usize::from(slot_exhausted),
                            now_ms: 2_000,
                            stagger_ms: 300,
                        },
                    )
                    .unwrap();
                let expected = if cooldown_active {
                    AdmittedProviderCongestionGate::WaitCooldown { wait_ms: 3_300 }
                } else if slot_exhausted {
                    AdmittedProviderCongestionGate::WaitInflightSlot
                } else {
                    AdmittedProviderCongestionGate::Admit
                };
                assert_eq!(d, expected);
            }
        }

        // Signal table: all 11 ErrorKinds + is_success=true
        let all_kinds = [
            ErrorKind::Aborted,
            ErrorKind::StreamDecode,
            ErrorKind::StreamIdleTimeout,
            ErrorKind::HeaderTimeout,
            ErrorKind::RateLimited,
            ErrorKind::Network,
            ErrorKind::Upstream5xx,
            ErrorKind::Client4xx,
            ErrorKind::NonRetryableConfig,
            ErrorKind::ToolFailure,
            ErrorKind::Unknown,
        ];
        for kind in all_kinds {
            let out = s10_provider_congestion_feedback()
                .run(
                    &DEFAULT_S10_PROVIDER_CONGESTION_POLICY_TABLE,
                    ProviderCongestionFeedbackRequest {
                        prev_state: ProviderCongestionState::default(),
                        is_success: false,
                        error_kind: kind,
                        attempt: 1,
                        base_delay_ms: 2_000,
                        now_ms: 1_000,
                        jitter_seed: 20,
                    },
                )
                .unwrap();
            let expect_cong = matches!(
                kind,
                ErrorKind::RateLimited
                    | ErrorKind::HeaderTimeout
                    | ErrorKind::StreamIdleTimeout
                    | ErrorKind::Upstream5xx
                    | ErrorKind::StreamDecode
            );
            assert_eq!(out.next_state.level, u32::from(expect_cong));
            assert!(!out.notify_waiters);
        }
        let streak_only = s10_provider_congestion_feedback()
            .run(
                &DEFAULT_S10_PROVIDER_CONGESTION_POLICY_TABLE,
                ProviderCongestionFeedbackRequest {
                    prev_state: ProviderCongestionState {
                        level: 1,
                        recovery_success_streak: 0,
                        cooldown_until_ms: 5_000,
                        max_inflight_cap: 6,
                    },
                    is_success: true,
                    error_kind: ErrorKind::Unknown,
                    attempt: 0,
                    base_delay_ms: 0,
                    now_ms: 6_000,
                    jitter_seed: 0,
                },
            )
            .unwrap();
        assert_eq!(streak_only.next_state.level, 1);
        assert_eq!(streak_only.next_state.recovery_success_streak, 1);
        assert_eq!(streak_only.next_state.max_inflight_cap, 6);
        assert!(!streak_only.notify_waiters);

        let recover = s10_provider_congestion_feedback()
            .run(
                &DEFAULT_S10_PROVIDER_CONGESTION_POLICY_TABLE,
                ProviderCongestionFeedbackRequest {
                    prev_state: ProviderCongestionState {
                        level: 1,
                        recovery_success_streak: 7,
                        cooldown_until_ms: 5_000,
                        max_inflight_cap: 6,
                    },
                    is_success: true,
                    error_kind: ErrorKind::Unknown,
                    attempt: 0,
                    base_delay_ms: 0,
                    now_ms: 6_000,
                    jitter_seed: 0,
                },
            )
            .unwrap();
        assert_eq!(recover.next_state.level, 0);
        assert_eq!(recover.next_state.recovery_success_streak, 0);
        assert_eq!(recover.next_state.max_inflight_cap, 0);
        assert!(recover.notify_waiters);
    }

    #[test]
    fn s10_single_turn_transport_and_primary_entry_policy_cover_all_routes() {
        assert_eq!(
            resolve_single_turn_transport("agy://native?effort=medium").unwrap(),
            SingleTurnTransportRoute::AgyCli {
                prompt_mode: "native".to_string(),
                effort: Some("medium".to_string()),
            }
        );
        assert_eq!(
            resolve_single_turn_transport("pi://humanagent?effort=high").unwrap(),
            SingleTurnTransportRoute::PiCli {
                prompt_mode: "humanagent".to_string(),
                effort: Some("high".to_string()),
            }
        );
        assert_eq!(
            resolve_single_turn_transport("http://127.0.0.1:4444").unwrap(),
            SingleTurnTransportRoute::HttpCodec
        );
        assert_eq!(
            resolve_single_turn_transport("https://chatgpt.com/backend-api").unwrap(),
            SingleTurnTransportRoute::HttpCodec
        );
        assert!(matches!(
            resolve_single_turn_transport("ftp://bad.example").unwrap(),
            SingleTurnTransportRoute::RejectInvalidEndpoint { .. }
        ));
        assert!(matches!(
            resolve_single_turn_transport("   ").unwrap(),
            SingleTurnTransportRoute::RejectInvalidEndpoint { .. }
        ));

        assert_eq!(
            evaluate_primary_turn_entry_policy(PrimaryTurnEntryRequest {
                primary_resolved_ok: true,
                is_design_pinned: false,
            })
            .unwrap(),
            PrimaryTurnEntryAction::UseResolvedPrimary
        );
        assert_eq!(
            evaluate_primary_turn_entry_policy(PrimaryTurnEntryRequest {
                primary_resolved_ok: true,
                is_design_pinned: true,
            })
            .unwrap(),
            PrimaryTurnEntryAction::UseResolvedPrimary
        );
        assert_eq!(
            evaluate_primary_turn_entry_policy(PrimaryTurnEntryRequest {
                primary_resolved_ok: false,
                is_design_pinned: false,
            })
            .unwrap(),
            PrimaryTurnEntryAction::FallbackOnPrimaryUnavailable
        );
        assert_eq!(
            evaluate_primary_turn_entry_policy(PrimaryTurnEntryRequest {
                primary_resolved_ok: false,
                is_design_pinned: true,
            })
            .unwrap(),
            PrimaryTurnEntryAction::FailDesignPinnedUnavailable
        );
    }
}
