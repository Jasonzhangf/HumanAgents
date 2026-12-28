use crate::schema::{ProjectProviderOverrideConfig, ProviderPoolEntry, SubagentDefaultConfig};
use ha_types::{ModelEndpointConfig, ProjectConcurrencyConfig, ProviderProtocol};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

use super::parse_toml::{canonical_provider_id, get_bool, get_str, get_usize};
use super::SUBAGENT_ROLE_KEYS;

// @table:protocols object=BuiltinRccSeed module=provider_pool protocol=rcc_provider dir=seed
use pipeline_runtime::operators::parse_gate;
const BUILTIN_RCC_SEED_TABLE: &[(&str, &str, &str)] = &[
    ("rcc-anthropic", "RCC Anthropic", "anthropic"),
    ("rcc-responses", "RCC Responses", "responses"),
    ("rcc-openai-chat", "RCC OpenAI Chat", "openai-chat"),
];

// @table:protocols object=BuiltinAgySeed module=provider_pool protocol=agy_provider dir=seed
const BUILTIN_AGY_SEED_TABLE: &[(&str, &str, &str)] = &[
    ("agy-humanagent", "AGY · 深度客制化提示词", "humanagent"),
    ("agy-native", "AGY · 原生默认模式", "native"),
];

// @table:protocols object=BuiltinPiSeed module=provider_pool protocol=pi_provider dir=seed
const BUILTIN_PI_SEED_TABLE: &[(&str, &str, &str)] = &[
    ("pi-humanagent", "Pi · 长程 Checkpoint 托管模式", "humanagent"),
    ("pi-native", "Pi · 原生直接执行模式", "native"),
];

const PI_DEFAULT_MODELS: &[&str] = &[
    "rcc/gpt-5.5",
    "google-ai-ultra/gemini-4-neon",
    "google-ai-ultra/gemini-4-carbon",
    "deepseek/deepseek-v4-pro",
];

const AGY_DEFAULT_MODELS: &[&str] = &[
    "gemini-4-neon-medium",
    "gemini-4-neon-high",
    "gemini-4-carbon-medium",
    "claude-opus-5-5-medium",
    "claude-sonnet-5-5-medium",
];

fn parse_subagent_default_section(
    sec: &serde_json::Map<String, Value>,
) -> SubagentDefaultConfig {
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
    }
}

/// Inputs and mutable output maps for loading provider sections.
pub(super) struct ProviderSectionsLoadInput<'a> {
    pub toml: &'a BTreeMap<String, Value>,
    pub protocol: ProviderProtocol,
    pub rcc_base_url: &'a str,
    pub model: &'a str,
    pub timeout_ms: u64,
    pub default_project_high_concurrency: bool,
    pub default_project_max_concurrency: usize,
    pub default_project_berserk_mode: bool,
    pub max_concurrent_tasks: usize,
    pub named_providers: &'a mut BTreeMap<String, ModelEndpointConfig>,
    pub provider_pool: &'a mut BTreeMap<String, ProviderPoolEntry>,
    pub provider_max_inflight: &'a mut BTreeMap<String, usize>,
    pub subagent_defaults: &'a mut BTreeMap<String, SubagentDefaultConfig>,
    pub project_concurrency: &'a mut BTreeMap<String, ProjectConcurrencyConfig>,
    pub project_provider_overrides: &'a mut BTreeMap<String, ProjectProviderOverrideConfig>,
}

pub(super) fn load_provider_sections(input: ProviderSectionsLoadInput<'_>) {
    let ProviderSectionsLoadInput {
        toml,
        protocol,
        rcc_base_url,
        model,
        timeout_ms,
        default_project_high_concurrency,
        default_project_max_concurrency,
        default_project_berserk_mode,
        max_concurrent_tasks,
        named_providers,
        provider_pool,
        provider_max_inflight,
        subagent_defaults,
        project_concurrency,
        project_provider_overrides,
    } = input;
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
            } else if raw_kind.eq_ignore_ascii_case("pi")
                || (raw_kind.is_empty()
                    && (pid.eq_ignore_ascii_case("pi") || pid.to_ascii_lowercase().starts_with("pi-")))
            {
                "pi".to_string()
            } else {
                "http".to_string()
            };
            let enabled = get_bool(sec, "enabled").unwrap_or(true);
            let resolved_protocol = get_str(sec, "protocol")
                .map(ToString::to_string)
                .or_else(|| (kind == "codex-oauth").then(|| "codex-responses".to_string()));
            let resolved_base_url = get_str(sec, "baseUrl")
                .map(ToString::to_string)
                .or_else(|| {
                    (kind == "codex-oauth").then(|| "https://chatgpt.com/backend-api".to_string())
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
            let sec_timeout = sec
                .get("timeoutMs")
                .and_then(|v| v.as_u64())
                .filter(|&t| t > 0);
            let first_response_timeout_ms = sec
                .get("firstResponseTimeoutMs")
                .and_then(|v| v.as_u64())
                .unwrap_or(crate::schema::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS);
            let max_tokens = sec
                .get("maxTokens")
                .or_else(|| sec.get("max_tokens"))
                .and_then(|v| v.as_u64())
                .filter(|&n| n > 0)
                .unwrap_or(crate::schema::DEFAULT_MAX_OUTPUT_TOKENS);
            let send_prompt_cache_key = get_bool(sec, "sendPromptCacheKey")
                .or_else(|| get_bool(sec, "send_prompt_cache_key"));
            let prompt_cache_retention = get_str(sec, "promptCacheRetention")
                .or_else(|| get_str(sec, "prompt_cache_retention"))
                .map(ToString::to_string);
            let anthropic_cache_ttl = get_str(sec, "anthropicCacheTtl")
                .or_else(|| get_str(sec, "anthropic_cache_ttl"))
                .map(ToString::to_string);
            if let Some(cap) = sec
                .get("maxInFlight")
                .or_else(|| sec.get("max_in_flight"))
                .and_then(|v| v.as_u64())
                .map(|v| v as usize)
            {
                let canon_pid = crate::canonical_provider_id(pid).to_string();
                provider_max_inflight.insert(canon_pid, cap);
                provider_max_inflight.insert(pid.to_string(), cap);
            }
            provider_pool.insert(
                pid.to_string(),
                ProviderPoolEntry {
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
                    timeout_ms: sec_timeout,
                    first_response_timeout_ms,
                    max_tokens,
                    send_prompt_cache_key,
                    prompt_cache_retention: prompt_cache_retention.clone(),
                    anthropic_cache_ttl: anthropic_cache_ttl.clone(),
                },
            );

            if kind == "http" {
                let p_proto = get_str(sec, "protocol")
                    .and_then(ProviderProtocol::parse_wire)
                    .unwrap_or(protocol);
                named_providers.insert(
                    pid.to_string(),
                    ModelEndpointConfig {
                        protocol: p_proto,
                        base_url: get_str(sec, "baseUrl").unwrap_or(rcc_base_url).to_string(),
                        api_key: get_str(sec, "apiKey").map(ToString::to_string),
                        model: get_str(sec, "model").unwrap_or(model).to_string(),
                        timeout_ms: Some(sec_timeout.unwrap_or(timeout_ms)),
                        first_response_timeout_ms,
                        max_tokens,
                        extra_headers: parsed_headers,
                        reasoning_effort: get_str(sec, "effort").map(ToString::to_string),
                        send_prompt_cache_key,
                        prompt_cache_retention,
                        anthropic_cache_ttl,
                    },
                );
            }
        } else if let Some(s_role) = sec_name.strip_prefix("subagents.").map(str::trim) {
            if SUBAGENT_ROLE_KEYS.contains(&s_role) {
                subagent_defaults.insert(s_role.to_string(), parse_subagent_default_section(sec));
            }
        } else if let Some(p_rest) = sec_name
            .strip_prefix("projects.")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some((p_key, s_role)) = p_rest
                .split_once(".subagents.")
                .map(|(p, r)| (p.trim(), r.trim()))
                .filter(|(p, r)| !p.is_empty() && SUBAGENT_ROLE_KEYS.contains(r))
            {
                let cfg = parse_subagent_default_section(sec);
                if !cfg.is_empty() {
                    project_provider_overrides
                        .entry(p_key.to_string())
                        .or_default()
                        .subagent_defaults
                        .insert(s_role.to_string(), cfg);
                }
                continue;
            }
            let has_concurrency_keys = sec.contains_key("high_concurrency")
                || sec.contains_key("highConcurrency")
                || sec.contains_key("max_concurrency")
                || sec.contains_key("maxConcurrency")
                || sec.contains_key("berserk_mode")
                || sec.contains_key("berserkMode");
            if has_concurrency_keys {
                let p_high = get_bool(sec, "high_concurrency")
                    .or_else(|| get_bool(sec, "highConcurrency"))
                    .unwrap_or(default_project_high_concurrency);
                let p_max = get_usize(sec, "max_concurrency")
                    .or_else(|| get_usize(sec, "maxConcurrency"))
                    .filter(|&n| n >= 1)
                    .unwrap_or(default_project_max_concurrency)
                    .min(max_concurrent_tasks);
                let p_berserk = get_bool(sec, "berserk_mode")
                    .or_else(|| get_bool(sec, "berserkMode"))
                    .unwrap_or(default_project_berserk_mode);
                project_concurrency.insert(
                    p_rest.to_string(),
                    ProjectConcurrencyConfig {
                        high_concurrency: p_high,
                        max_concurrency: p_max,
                        berserk_mode: p_berserk,
                    },
                );
            }
            let p_def_prov = get_str(sec, "defaultProvider")
                .or_else(|| get_str(sec, "default_provider"))
                .or_else(|| get_str(sec, "provider"))
                .map(ToString::to_string);
            let p_def_model = get_str(sec, "defaultModel")
                .or_else(|| get_str(sec, "default_model"))
                .or_else(|| get_str(sec, "model"))
                .map(ToString::to_string);
            let p_def_fb_prov = get_str(sec, "defaultFallbackProvider")
                .or_else(|| get_str(sec, "default_fallback_provider"))
                .map(ToString::to_string);
            let p_def_fb_model = get_str(sec, "defaultFallbackModel")
                .or_else(|| get_str(sec, "default_fallback_model"))
                .map(ToString::to_string);
            let p_def_fb_strat = get_str(sec, "defaultFailoverStrategy")
                .or_else(|| get_str(sec, "default_failover_strategy"))
                .map(ToString::to_string);
            if p_def_prov.is_some()
                || p_def_model.is_some()
                || p_def_fb_prov.is_some()
                || p_def_fb_model.is_some()
                || p_def_fb_strat.is_some()
            {
                let entry = project_provider_overrides
                    .entry(p_rest.to_string())
                    .or_default();
                if p_def_prov.is_some() {
                    entry.default_provider = p_def_prov;
                }
                if p_def_model.is_some() {
                    entry.default_model = p_def_model;
                }
                if p_def_fb_prov.is_some() {
                    entry.default_fallback_provider = p_def_fb_prov;
                }
                if p_def_fb_model.is_some() {
                    entry.default_fallback_model = p_def_fb_model;
                }
                if p_def_fb_strat.is_some() {
                    entry.default_failover_strategy = p_def_fb_strat;
                }
            }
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
    let preferred_pool_entry = default_provider_id
        .as_deref()
        .map(canonical_provider_id)
        .and_then(|pid| provider_pool.get(pid))
        .or_else(|| provider_pool.get("rcc-responses"));
    if let Some(entry) = preferred_pool_entry.filter(|e| e.enabled && e.kind == "http") {
        if let Some(bu) = parse_gate::first_non_empty(&[entry.base_url.as_deref()]) {
            default_endpoint.base_url = bu.to_string();
        }
        if let Some(dm) = default_model_id
            .as_deref()
            .or(entry.model.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            default_endpoint.model = dm.to_string();
        }
        if let Some(parsed) = entry.protocol.as_deref().and_then(ProviderProtocol::parse_wire) {
            default_endpoint.protocol = parsed;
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
        if entry.send_prompt_cache_key.is_some() {
            default_endpoint.send_prompt_cache_key = entry.send_prompt_cache_key;
        }
        if entry.prompt_cache_retention.is_some() {
            default_endpoint.prompt_cache_retention = entry.prompt_cache_retention.clone();
        }
        if entry.anthropic_cache_ttl.is_some() {
            default_endpoint.anthropic_cache_ttl = entry.anthropic_cache_ttl.clone();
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
    let rcc_openai_chat_ep = ModelEndpointConfig {
        protocol: ProviderProtocol::OpenAiChat,
        ..default_endpoint.clone()
    };
    let mut providers = BTreeMap::from([
        ("default".to_string(), default_endpoint.clone()),
        ("rcc-anthropic".to_string(), rcc_anthropic_ep.clone()),
        ("rcc-responses".to_string(), rcc_responses_ep.clone()),
        ("rcc-openai-chat".to_string(), rcc_openai_chat_ep),
        ("anthropic".to_string(), rcc_anthropic_ep),
        ("rcc".to_string(), rcc_responses_ep),
    ]);
    providers.extend(named_providers);

    if !default_endpoint.base_url.trim().is_empty() {
        let seeded_model = (!default_endpoint.model.trim().is_empty())
            .then(|| default_endpoint.model.clone());
        let seeded_models: Vec<String> = seeded_model.iter().cloned().collect();
        for &(id, label, proto) in BUILTIN_RCC_SEED_TABLE {
            provider_pool
                .entry(id.to_string())
                .or_insert_with(|| ProviderPoolEntry {
                    id: id.into(),
                    kind: "http".into(),
                    label: Some(label.into()),
                    enabled: true,
                    protocol: Some(proto.into()),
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
                    first_response_timeout_ms: default_endpoint.first_response_timeout_ms,
                    max_tokens: default_endpoint.max_tokens,
                    send_prompt_cache_key: default_endpoint.send_prompt_cache_key,
                    prompt_cache_retention: default_endpoint.prompt_cache_retention.clone(),
                    anthropic_cache_ttl: default_endpoint.anthropic_cache_ttl.clone(),
                });
        }
    }

    let local_agy_present = [
        home.join(".local").join("bin").join("agy"),
        Path::new("/opt/homebrew/bin/agy").to_path_buf(),
        Path::new("/usr/local/bin/agy").to_path_buf(),
    ]
    .iter()
    .any(|p| p.is_file());
    if local_agy_present {
        let agy_models: Vec<String> = AGY_DEFAULT_MODELS.iter().map(|s| (*s).to_string()).collect();
        for &(id, label, prompt_mode) in BUILTIN_AGY_SEED_TABLE {
            provider_pool
                .entry(id.to_string())
                .or_insert_with(|| ProviderPoolEntry {
                    id: id.into(),
                    kind: "agy".into(),
                    label: Some(label.into()),
                    enabled: true,
                    protocol: None,
                    base_url: None,
                    api_key: None,
                    profile: None,
                    model: Some(AGY_DEFAULT_MODELS[0].into()),
                    models: agy_models.clone(),
                    headers: BTreeMap::new(),
                    effort: Some("medium".into()),
                    prompt_mode: Some(prompt_mode.into()),
                    custom_system_prompt: None,
                    timeout_ms: None,
                    first_response_timeout_ms: crate::schema::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
                    max_tokens: crate::schema::DEFAULT_MAX_OUTPUT_TOKENS,
                    send_prompt_cache_key: None,
                    prompt_cache_retention: None,
                    anthropic_cache_ttl: None,
                });
        }
    }

    let local_pi_present = [
        home.join("bin").join("pi"),
        home.join(".pi").join("agent").join("bin").join("pi"),
        Path::new("/opt/homebrew/bin/pi").to_path_buf(),
        Path::new("/usr/local/bin/pi").to_path_buf(),
    ]
    .iter()
    .any(|p| p.is_file());
    if local_pi_present {
        let pi_models: Vec<String> = PI_DEFAULT_MODELS.iter().map(|s| (*s).to_string()).collect();
        for &(id, label, prompt_mode) in BUILTIN_PI_SEED_TABLE {
            provider_pool
                .entry(id.to_string())
                .or_insert_with(|| ProviderPoolEntry {
                    id: id.into(),
                    kind: "pi".into(),
                    label: Some(label.into()),
                    enabled: true,
                    protocol: None,
                    base_url: None,
                    api_key: None,
                    profile: None,
                    model: Some(PI_DEFAULT_MODELS[0].into()),
                    models: pi_models.clone(),
                    headers: BTreeMap::new(),
                    effort: Some("medium".into()),
                    prompt_mode: Some(prompt_mode.into()),
                    custom_system_prompt: None,
                    timeout_ms: None,
                    first_response_timeout_ms: crate::schema::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
                    max_tokens: crate::schema::DEFAULT_MAX_OUTPUT_TOKENS,
                    send_prompt_cache_key: None,
                    prompt_cache_retention: None,
                    anthropic_cache_ttl: None,
                });
        }
    }
    providers
}
