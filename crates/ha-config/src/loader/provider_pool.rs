use crate::schema::{ProviderPoolEntry, SubagentDefaultConfig};
use ha_types::{ModelEndpointConfig, ProjectConcurrencyConfig, ProviderProtocol};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

use super::parse_toml::{canonical_provider_id, get_bool, get_str, get_usize};

pub(super) fn load_provider_sections(
    toml: &BTreeMap<String, Value>,
    protocol: ProviderProtocol,
    rcc_base_url: &str,
    model: &str,
    timeout_ms: u64,
    default_project_high_concurrency: bool,
    default_project_max_concurrency: usize,
    max_concurrent_tasks: usize,
    named_providers: &mut BTreeMap<String, ModelEndpointConfig>,
    provider_pool: &mut BTreeMap<String, ProviderPoolEntry>,
    subagent_defaults: &mut BTreeMap<String, SubagentDefaultConfig>,
    project_concurrency: &mut BTreeMap<String, ProjectConcurrencyConfig>,
) {
    for (sec_name, sec_val) in toml {
        let Value::Object(sec) = sec_val else {
            continue;
        };
        if let Some(pid) = sec_name
            .strip_prefix("providers.")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let raw_kind = get_str(sec, "kind")
                .or_else(|| get_str(sec, "backend"))
                .unwrap_or("");
            let kind = if raw_kind.eq_ignore_ascii_case("codex-oauth")
                || raw_kind.eq_ignore_ascii_case("codex")
                || (raw_kind.is_empty() && pid.to_ascii_lowercase().starts_with("codex"))
            {
                "codex-oauth".to_string()
            } else if raw_kind.eq_ignore_ascii_case("agy")
                || (raw_kind.is_empty() && pid.to_ascii_lowercase().starts_with("agy"))
            {
                "agy".to_string()
            } else {
                "http".to_string()
            };
            let enabled = get_bool(sec, "enabled").unwrap_or(true);
            let resolved_protocol =
                get_str(sec, "protocol")
                    .map(ToString::to_string)
                    .or_else(|| {
                        if kind == "codex-oauth" {
                            Some("codex-responses".to_string())
                        } else {
                            None
                        }
                    });
            let resolved_base_url =
                get_str(sec, "baseUrl")
                    .map(ToString::to_string)
                    .or_else(|| {
                        if kind == "codex-oauth" {
                            Some("https://chatgpt.com/backend-api".to_string())
                        } else {
                            None
                        }
                    });
            let parsed_models: Vec<String> = match sec.get("models") {
                Some(Value::Array(arr)) => arr
                    .iter()
                    .filter_map(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect(),
                Some(Value::String(s)) => s
                    .split(',')
                    .map(str::trim)
                    .filter(|x| !x.is_empty())
                    .map(ToString::to_string)
                    .collect(),
                _ => Vec::new(),
            };
            let parsed_headers: BTreeMap<String, String> = get_str(sec, "headersJson")
                .and_then(|raw| serde_json::from_str::<BTreeMap<String, String>>(raw).ok())
                .unwrap_or_default();
            let parsed_custom_prompt = get_str(sec, "customSystemPromptJson")
                .and_then(|raw| serde_json::from_str::<String>(raw).ok())
                .or_else(|| {
                    get_str(sec, "customSystemPrompt")
                        .or_else(|| get_str(sec, "custom_system_prompt"))
                        .map(ToString::to_string)
                })
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let pool_entry = ProviderPoolEntry {
                id: pid.to_string(),
                kind: kind.clone(),
                label: get_str(sec, "label").map(ToString::to_string),
                enabled,
                protocol: resolved_protocol,
                base_url: resolved_base_url,
                api_key: get_str(sec, "apiKey").map(ToString::to_string),
                profile: get_str(sec, "profile").map(ToString::to_string),
                model: get_str(sec, "model").map(ToString::to_string),
                models: parsed_models,
                headers: parsed_headers.clone(),
                effort: get_str(sec, "effort").map(ToString::to_string),
                prompt_mode: get_str(sec, "promptMode")
                    .or_else(|| get_str(sec, "prompt_mode"))
                    .map(ToString::to_string),
                custom_system_prompt: parsed_custom_prompt,
                timeout_ms: sec
                    .get("timeoutMs")
                    .and_then(|v| v.as_u64())
                    .filter(|&t| t > 0),
            };
            provider_pool.insert(pid.to_string(), pool_entry);

            if kind == "http" {
                let p_proto = match get_str(sec, "protocol") {
                    Some("anthropic") => ProviderProtocol::Anthropic,
                    Some("responses") => ProviderProtocol::Responses,
                    Some("codex-responses") => ProviderProtocol::CodexResponses,
                    _ => protocol,
                };
                named_providers.insert(
                    pid.to_string(),
                    ModelEndpointConfig {
                        protocol: p_proto,
                        base_url: get_str(sec, "baseUrl").unwrap_or(&rcc_base_url).to_string(),
                        api_key: get_str(sec, "apiKey").map(ToString::to_string),
                        model: get_str(sec, "model").unwrap_or(&model).to_string(),
                        timeout_ms: Some(
                            sec.get("timeoutMs")
                                .and_then(|v| v.as_u64())
                                .filter(|&t| t > 0)
                                .unwrap_or(timeout_ms),
                        ),
                        extra_headers: parsed_headers,
                        reasoning_effort: get_str(sec, "effort").map(ToString::to_string),
                    },
                );
            }
        } else if let Some(s_role) = sec_name.strip_prefix("subagents.").map(str::trim) {
            if matches!(
                s_role,
                "planner"
                    | "reviewer"
                    | "task_review"
                    | "memory_review"
                    | "worker"
                    | "auditor"
                    | "ceo"
                    | "explicit"
                    | "implicit"
                    | "memory"
                    | "patrol"
            ) {
                let fallback_providers = sec
                    .get("fallbackProviders")
                    .or_else(|| sec.get("fallback_providers"))
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| {
                                x.as_str()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .map(ToString::to_string)
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                subagent_defaults.insert(
                    s_role.to_string(),
                    SubagentDefaultConfig {
                        provider: get_str(sec, "provider").map(ToString::to_string),
                        model: get_str(sec, "model").map(ToString::to_string),
                        effort: get_str(sec, "effort").map(ToString::to_string),
                        fallback_provider: get_str(sec, "fallbackProvider")
                            .or_else(|| get_str(sec, "fallback_provider"))
                            .map(ToString::to_string),
                        fallback_model: get_str(sec, "fallbackModel")
                            .or_else(|| get_str(sec, "fallback_model"))
                            .map(ToString::to_string),
                        fallback_providers,
                        failover_strategy: get_str(sec, "failoverStrategy")
                            .or_else(|| get_str(sec, "failover_strategy"))
                            .map(ToString::to_string),
                    },
                );
            }
        } else if let Some(p_key) = sec_name
            .strip_prefix("projects.")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let p_high = get_bool(sec, "high_concurrency")
                .or_else(|| get_bool(sec, "highConcurrency"))
                .unwrap_or(default_project_high_concurrency);
            let p_max = get_usize(sec, "max_concurrency")
                .or_else(|| get_usize(sec, "maxConcurrency"))
                .filter(|&n| n >= 1)
                .unwrap_or(default_project_max_concurrency)
                .min(max_concurrent_tasks);
            project_concurrency.insert(
                p_key.to_string(),
                ProjectConcurrencyConfig {
                    high_concurrency: p_high,
                    max_concurrency: p_max,
                },
            );
        }
    }
}

pub(super) fn hydrate_providers(
    default_endpoint: &mut ModelEndpointConfig,
    default_provider_id: &Option<String>,
    default_model_id: &Option<String>,
    provider_pool: &mut BTreeMap<String, ProviderPoolEntry>,
    named_providers: BTreeMap<String, ModelEndpointConfig>,
    home: &Path,
) -> BTreeMap<String, ModelEndpointConfig> {
    // Hydrate `default_endpoint` from the configured `default_provider_id` in `provider_pool`
    // (or `rcc-responses` if explicitly configured in `[providers.*]`), so remote nodes that
    // configure Tailscale RCC under `[providers.rcc-responses]` never fall back to 127.0.0.1:4444.
    let preferred_pool_entry = default_provider_id
        .as_deref()
        .map(canonical_provider_id)
        .and_then(|pid| provider_pool.get(pid))
        .or_else(|| provider_pool.get("rcc-responses"));
    if let Some(entry) = preferred_pool_entry {
        if entry.enabled && entry.kind == "http" {
            if let Some(ref bu) = entry.base_url {
                if !bu.trim().is_empty() {
                    default_endpoint.base_url = bu.trim().to_string();
                }
            }
            if let Some(dm) = default_model_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    entry
                        .model
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
            {
                default_endpoint.model = dm.to_string();
            }
            if let Some(ref proto) = entry.protocol {
                if proto.eq_ignore_ascii_case("anthropic") {
                    default_endpoint.protocol = ProviderProtocol::Anthropic;
                } else if proto.eq_ignore_ascii_case("responses") {
                    default_endpoint.protocol = ProviderProtocol::Responses;
                }
            }
            if entry.api_key.is_some() {
                default_endpoint.api_key = entry.api_key.clone();
            }
            if entry.timeout_ms.is_some() {
                default_endpoint.timeout_ms = entry.timeout_ms;
            }
            if !entry.headers.is_empty() {
                default_endpoint.extra_headers = entry.headers.clone();
            }
        }
    }
    let rcc_anthropic_ep = ModelEndpointConfig {
        protocol: ProviderProtocol::Anthropic,
        ..default_endpoint.clone()
    };
    let rcc_responses_ep = ModelEndpointConfig {
        protocol: ProviderProtocol::Responses,
        ..default_endpoint.clone()
    };
    let mut providers = BTreeMap::new();
    providers.insert("default".to_string(), default_endpoint.clone());
    providers.insert("rcc-anthropic".to_string(), rcc_anthropic_ep.clone());
    providers.insert("rcc-responses".to_string(), rcc_responses_ep.clone());
    // Legacy aliases for backwards-compatible task snapshots / config lookups
    providers.insert("anthropic".to_string(), rcc_anthropic_ep);
    providers.insert("rcc".to_string(), rcc_responses_ep);
    for (k, v) in named_providers {
        providers.insert(k, v);
    }

    // Only seed built-in RCC entries into provider_pool when an explicit RCC base_url was configured
    // via config.toml or environment variable — NEVER inject hardcoded localhost fallback addresses.
    if !default_endpoint.base_url.trim().is_empty() {
        let seeded_models = if default_endpoint.model.trim().is_empty() {
            Vec::new()
        } else {
            vec![default_endpoint.model.clone()]
        };
        let seeded_model = if default_endpoint.model.trim().is_empty() {
            None
        } else {
            Some(default_endpoint.model.clone())
        };
        provider_pool
            .entry("rcc-anthropic".to_string())
            .or_insert_with(|| ProviderPoolEntry {
                id: "rcc-anthropic".into(),
                kind: "http".into(),
                label: Some("RCC Anthropic".into()),
                enabled: true,
                protocol: Some("anthropic".into()),
                base_url: Some(default_endpoint.base_url.clone()),
                api_key: None,
                profile: None,
                model: seeded_model.clone(),
                models: seeded_models.clone(),
                headers: BTreeMap::new(),
                effort: None,
                prompt_mode: None,
                custom_system_prompt: None,
                timeout_ms: default_endpoint.timeout_ms,
            });
        provider_pool
            .entry("rcc-responses".to_string())
            .or_insert_with(|| ProviderPoolEntry {
                id: "rcc-responses".into(),
                kind: "http".into(),
                label: Some("RCC Responses".into()),
                enabled: true,
                protocol: Some("responses".into()),
                base_url: Some(default_endpoint.base_url.clone()),
                api_key: None,
                profile: None,
                model: seeded_model,
                models: seeded_models,
                headers: BTreeMap::new(),
                effort: None,
                prompt_mode: None,
                custom_system_prompt: None,
                timeout_ms: default_endpoint.timeout_ms,
            });
    }

    // Auto-seed coexisting built-in AGY entries (both deeply-customized HumanAgent prompt mode
    // and AGY native prompt mode) whenever local `agy` CLI is installed, unless already defined.
    let local_agy_present = home.join(".local").join("bin").join("agy").is_file()
        || Path::new("/opt/homebrew/bin/agy").is_file()
        || Path::new("/usr/local/bin/agy").is_file();
    if local_agy_present {
        let agy_default_models = vec![
            "gemini-4-neon-medium".to_string(),
            "gemini-4-neon-high".to_string(),
            "gemini-4-carbon-medium".to_string(),
            "claude-opus-5-5-medium".to_string(),
            "claude-sonnet-5-5-medium".to_string(),
        ];
        provider_pool
            .entry("agy-humanagent".to_string())
            .or_insert_with(|| ProviderPoolEntry {
                id: "agy-humanagent".into(),
                kind: "agy".into(),
                label: Some("AGY · 深度客制化提示词".into()),
                enabled: true,
                protocol: None,
                base_url: None,
                api_key: None,
                profile: None,
                model: Some("gemini-4-neon-medium".into()),
                models: agy_default_models.clone(),
                headers: BTreeMap::new(),
                effort: Some("medium".into()),
                prompt_mode: Some("humanagent".into()),
                custom_system_prompt: None,
                timeout_ms: None,
            });
        provider_pool
            .entry("agy-native".to_string())
            .or_insert_with(|| ProviderPoolEntry {
                id: "agy-native".into(),
                kind: "agy".into(),
                label: Some("AGY · 原生默认模式".into()),
                enabled: true,
                protocol: None,
                base_url: None,
                api_key: None,
                profile: None,
                model: Some("gemini-4-neon-medium".into()),
                models: agy_default_models,
                headers: BTreeMap::new(),
                effort: Some("medium".into()),
                prompt_mode: Some("native".into()),
                custom_system_prompt: None,
                timeout_ms: None,
            });
    }
    providers
}
