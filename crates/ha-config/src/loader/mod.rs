//! Resolves kernel configuration and maintains its local configuration layout.
//! resolve_kernel_config combines defaults, files, environment, and explicit overrides.
//! Parsing, persistence, and provider hydration use parse_toml, persist, and provider_pool.
//! Produces schema and ha-types values; does not start the runtime or invoke providers.
use crate::schema::*;
use crate::skills::{install_builtin_skills, user_home};
use ha_types::{
    BrainRole, ModelEndpointConfig, ProjectConcurrencyConfig, ProviderProtocol, SandboxConfig,
    SandboxMode,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

mod parse_toml;
mod persist;
mod provider_pool;

pub use parse_toml::{canonical_provider_id, parse_simple_toml, serialize_simple_toml};
pub use persist::*;

use parse_toml::{expand_home_path, get_bool, get_str, get_usize};
use provider_pool::{hydrate_providers, load_provider_sections};

pub fn ensure_default_control_layout(data_root: &Path, session_root: &Path, logs_root: &Path) {
    for dir in [
        data_root.to_path_buf(),
        session_root.to_path_buf(),
        logs_root.to_path_buf(),
        data_root.join("main"),
        data_root.join("plugins"),
        data_root.join("security"),
        data_root.join("user"),
    ] {
        let _ = fs::create_dir_all(dir);
    }
    let internal_path = data_root.join("internal.toml");
    if !internal_path.exists() {
        let content = format!(
            "schemaVersion = 1\ncontrolRoot = \"{}\"\nagentCwd = \"{}\"\nsessionRoot = \"{}\"\npluginManifest = \"{}\"\nreleaseChannel = \"stable\"\nconfigPolicy = \"internal-overrides-user\"\n",
            data_root.display(),
            data_root.display(),
            session_root.display(),
            data_root.join("plugins").join("manifest.json").display()
        );
        let _ = fs::write(internal_path, content);
    }
    install_builtin_skills(data_root);
}

pub fn resolve_kernel_config(overrides: Option<ConfigOverrides>) -> KernelRuntimeConfig {
    let ov = overrides.unwrap_or_default();
    let home = user_home();
    let data_root = ov
        .data_root
        .or_else(|| {
            std::env::var("HUMANAGENT_HOME")
                .ok()
                .map(|s| expand_home_path(&s, &home))
        })
        .unwrap_or_else(|| home.join(".humanagent"));
    let mut agent_cwd = data_root.clone();
    let mut session_root = data_root.join("sessions");
    let logs_root = data_root.join("logs");
    let mut plugin_manifest = data_root.join("plugins").join("manifest.json");

    let mut port: u16 = 10086;
    let mut host = "127.0.0.1".to_string();
    let mut max_concurrent_tasks = DEFAULT_GLOBAL_MAX_CONCURRENCY;
    let mut context_window_tokens = DEFAULT_CONTEXT_WINDOW_TOKENS;
    let mut default_project_high_concurrency = DEFAULT_PROJECT_HIGH_CONCURRENCY;
    let mut default_project_max_concurrency = DEFAULT_PROJECT_MAX_CONCURRENCY;
    let mut project_concurrency = BTreeMap::<String, ProjectConcurrencyConfig>::new();
    let mut sandbox = SandboxConfig::default();
    let mut rcc_base_url = String::new();
    let mut model = String::new();
    let mut protocol = ProviderProtocol::Responses;
    let mut timeout_ms: u64 = 120_000;
    let mut provider_mode = "rcc".to_string();
    let mut named_providers = BTreeMap::<String, ModelEndpointConfig>::new();
    let mut provider_pool = BTreeMap::<String, ProviderPoolEntry>::new();
    let mut default_provider_id: Option<String> = None;
    let mut default_model_id: Option<String> = None;
    let mut subagent_defaults = BTreeMap::<String, SubagentDefaultConfig>::new();
    let mut headless = std::env::var("HUMANAGENT_HEADLESS")
        .ok()
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(false);
    let mut low_power = std::env::var("HUMANAGENT_LOW_POWER")
        .ok()
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(false);
    let mut low_power_max_concurrency: Option<usize> =
        std::env::var("HUMANAGENT_LOW_POWER_MAX_CONCURRENCY")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .filter(|&n| n >= 1);
    let mut low_power_memory_soft_limit_mb: Option<u64> =
        std::env::var("HUMANAGENT_LOW_POWER_MEMORY_MB")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .filter(|&n| n >= 64);
    let mut low_power_cpu_soft_limit_pct: Option<f64> = None;
    let mut low_power_gpu_soft_limit_pct: Option<f64> = None;
    let mut provider_probe_enabled = std::env::var("HUMANAGENT_PROVIDER_PROBE")
        .ok()
        .map(|v| {
            !matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "no" | "off"
            )
        })
        .unwrap_or(true);
    let mut provider_probe_interval_secs: u64 =
        std::env::var("HUMANAGENT_PROVIDER_PROBE_INTERVAL_SECS")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .filter(|&n| n >= 15)
            .unwrap_or(120);
    let mut global_fallback_providers: Vec<String> = Vec::new();
    let mut ceo_url = std::env::var("HUMANAGENT_CEO_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty());
    let mut advertise_url = std::env::var("HUMANAGENT_ADVERTISE_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty());
    let env_max_sessions_mb = std::env::var("HUMANAGENT_MAX_SESSIONS_MB")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok());
    let mut max_sessions_mb_explicit = env_max_sessions_mb.is_some();
    let mut max_sessions_mb = env_max_sessions_mb.unwrap_or(DEFAULT_MAX_SESSIONS_MB);
    let mut auto_archive_after_days = std::env::var("HUMANAGENT_AUTO_ARCHIVE_DAYS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_AUTO_ARCHIVE_AFTER_DAYS);
    let mut sessions_backup_dir = std::env::var("HUMANAGENT_SESSIONS_BACKUP_DIR")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| expand_home_path(&s, &home));
    let mut playground_dir = std::env::var("HUMANAGENT_PLAYGROUND_DIR")
        .or_else(|_| std::env::var("HA_PLAYGROUND_DIR"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| expand_home_path(&s, &home))
        .unwrap_or_else(|| data_root.join("playground"));

    if let Ok(raw) = fs::read_to_string(data_root.join("internal.toml")) {
        let internal = parse_simple_toml(&raw);
        if let Some(s) = internal.get("agentCwd").and_then(|v| v.as_str()) {
            agent_cwd = expand_home_path(s, &home);
        }
        if let Some(s) = internal.get("sessionRoot").and_then(|v| v.as_str()) {
            session_root = expand_home_path(s, &home);
        }
        if let Some(s) = internal.get("pluginManifest").and_then(|v| v.as_str()) {
            plugin_manifest = expand_home_path(s, &home);
        }
    }
    ensure_default_control_layout(&data_root, &session_root, &logs_root);

    if let Ok(raw) = fs::read_to_string(data_root.join("config.toml")) {
        let toml = parse_simple_toml(&raw);
        if let Some(Value::Object(serve)) = toml.get("serve").or_else(|| toml.get("server")) {
            if let Some(p) = get_usize(serve, "port").and_then(|n| u16::try_from(n).ok()) {
                port = p;
            }
            if let Some(h) = get_str(serve, "host") {
                host = h.to_string();
            }
            if let Some(hl) = get_bool(serve, "headless") {
                headless = hl;
            }
            if let Some(lp) = get_bool(serve, "low_power").or_else(|| get_bool(serve, "lowPower")) {
                low_power = lp;
            }
        }
        if let Some(Value::Object(power)) = toml.get("power").or_else(|| toml.get("low_power")) {
            if let Some(lp) = get_bool(power, "enabled").or_else(|| get_bool(power, "low_power")) {
                low_power = lp;
            }
            if let Some(n) = get_usize(power, "max_concurrent_tasks")
                .or_else(|| get_usize(power, "maxConcurrentTasks"))
                .or_else(|| get_usize(power, "max_concurrency"))
            {
                if n >= 1 {
                    low_power_max_concurrency = Some(n);
                }
            }
            if let Some(n) = get_usize(power, "memory_soft_limit_mb")
                .or_else(|| get_usize(power, "memorySoftLimitMb"))
            {
                if n >= 64 {
                    low_power_memory_soft_limit_mb = Some(n as u64);
                }
            }
            if let Some(v) = power
                .get("cpu_soft_limit_pct")
                .or_else(|| power.get("cpuSoftLimitPct"))
                .and_then(|x| x.as_f64().or_else(|| x.as_u64().map(|u| u as f64)))
            {
                low_power_cpu_soft_limit_pct = Some(v);
            }
            if let Some(v) = power
                .get("gpu_soft_limit_pct")
                .or_else(|| power.get("gpuSoftLimitPct"))
                .and_then(|x| x.as_f64().or_else(|| x.as_u64().map(|u| u as f64)))
            {
                low_power_gpu_soft_limit_pct = Some(v);
            }
        }
        if let Some(Value::Object(ph)) = toml
            .get("provider_health")
            .or_else(|| toml.get("providerHealth"))
        {
            if let Some(en) = get_bool(ph, "enabled") {
                provider_probe_enabled = en;
            }
            if let Some(n) =
                get_usize(ph, "interval_secs").or_else(|| get_usize(ph, "intervalSecs"))
            {
                if n >= 15 {
                    provider_probe_interval_secs = n as u64;
                }
            }
            if let Some(Value::Array(arr)) = ph
                .get("fallback_providers")
                .or_else(|| ph.get("fallbackProviders"))
            {
                global_fallback_providers = arr
                    .iter()
                    .filter_map(|v| {
                        v.as_str()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                    })
                    .collect();
            }
        }
        if let Some(Value::Object(cluster)) = toml.get("cluster") {
            if let Some(u) = get_str(cluster, "ceoUrl").or_else(|| get_str(cluster, "ceo_url")) {
                let trimmed = u.trim().trim_end_matches('/');
                if !trimmed.is_empty() {
                    ceo_url = Some(trimmed.to_string());
                }
            }
            if let Some(u) =
                get_str(cluster, "advertiseUrl").or_else(|| get_str(cluster, "advertise_url"))
            {
                let trimmed = u.trim().trim_end_matches('/');
                if !trimmed.is_empty() {
                    advertise_url = Some(trimmed.to_string());
                }
            }
        }
        if let Some(Value::Object(storage)) = toml.get("storage").or_else(|| toml.get("retention"))
        {
            if let Some(n) = get_usize(storage, "max_sessions_mb")
                .or_else(|| get_usize(storage, "maxSessionsMb"))
            {
                max_sessions_mb = n as u64;
                max_sessions_mb_explicit = true;
            }
            if let Some(n) = get_usize(storage, "auto_archive_after_days")
                .or_else(|| get_usize(storage, "autoArchiveAfterDays"))
            {
                auto_archive_after_days = n as u64;
            }
            if let Some(raw_dir) = get_str(storage, "sessions_backup_dir")
                .or_else(|| get_str(storage, "sessionsBackupDir"))
            {
                let trimmed = raw_dir.trim();
                if !trimmed.is_empty() {
                    sessions_backup_dir = Some(expand_home_path(trimmed, &home));
                }
            }
            if let Some(raw_pg) = get_str(storage, "playground_dir")
                .or_else(|| get_str(storage, "playgroundDir"))
            {
                let trimmed = raw_pg.trim();
                if !trimmed.is_empty() {
                    playground_dir = expand_home_path(trimmed, &home);
                }
            }
        }
        if let Some(Value::Object(exec)) = toml.get("execution") {
            if let Some(n) =
                get_usize(exec, "max_concurrency").or_else(|| get_usize(exec, "maxConcurrentTasks"))
            {
                if n >= 1 {
                    max_concurrent_tasks = n;
                }
            }
            if let Some(w) = get_usize(exec, "context_window_tokens")
                .or_else(|| get_usize(exec, "contextWindowTokens"))
            {
                if w >= 16_384 {
                    context_window_tokens = w;
                }
            }
            if let Some(b) = get_bool(exec, "default_high_concurrency")
                .or_else(|| get_bool(exec, "high_concurrency"))
            {
                default_project_high_concurrency = b;
            }
            if let Some(n) = get_usize(exec, "default_project_max_concurrency")
                .or_else(|| get_usize(exec, "project_max_concurrency"))
            {
                if n >= 1 {
                    default_project_max_concurrency = n.min(max_concurrent_tasks);
                }
            }
        }
        if let Some(n) = toml
            .get("max_concurrency")
            .and_then(|v| v.as_u64())
            .and_then(|n| usize::try_from(n).ok())
        {
            if n >= 1 {
                max_concurrent_tasks = n;
            }
        }
        if let Some(w) = toml
            .get("context_window_tokens")
            .and_then(|v| v.as_u64())
            .and_then(|n| usize::try_from(n).ok())
        {
            if w >= 16_384 {
                context_window_tokens = w;
            }
        }
        if let Some(Value::Object(sb)) = toml.get("sandbox") {
            if let Some(m) = get_str(sb, "mode") {
                sandbox.mode = match m {
                    "turbo" => SandboxMode::Turbo,
                    "re-auto" | "reauto" => SandboxMode::ReAuto,
                    "workspace-write" => SandboxMode::WorkspaceWrite,
                    "read-only" => SandboxMode::ReadOnly,
                    "unrestricted" => SandboxMode::Unrestricted,
                    _ => sandbox.mode,
                };
            }
            if let Some(net) = get_bool(sb, "network") {
                sandbox.network = net;
            }
            if let Some(keys) = get_str(sb, "allowEnvKeys") {
                sandbox.allow_env_keys = keys
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
        }
        if let Some(Value::Object(prov)) = toml.get("provider") {
            if let Some(m) = get_str(prov, "provider").or_else(|| get_str(prov, "mode")) {
                if m == "fake" || m == "rcc" {
                    provider_mode = m.to_string();
                }
            }
            if let Some(dp) =
                get_str(prov, "defaultProvider").or_else(|| get_str(prov, "default_provider"))
            {
                default_provider_id = Some(dp.to_string());
            }
            if let Some(dm) =
                get_str(prov, "defaultModel").or_else(|| get_str(prov, "default_model"))
            {
                default_model_id = Some(dm.to_string());
            }
            if let Some(u) = get_str(prov, "baseUrl") {
                rcc_base_url = u.to_string();
            }
            if let Some(m) = get_str(prov, "model") {
                model = m.to_string();
            }
            if let Some(p) = get_str(prov, "protocol") {
                protocol = if p == "anthropic" {
                    ProviderProtocol::Anthropic
                } else {
                    ProviderProtocol::Responses
                };
            }
            if let Some(t) = prov.get("timeoutMs").and_then(|v| v.as_u64()) {
                if t > 0 {
                    timeout_ms = t;
                }
            }
        }

        load_provider_sections(
            &toml,
            protocol,
            &rcc_base_url,
            &model,
            timeout_ms,
            default_project_high_concurrency,
            default_project_max_concurrency,
            max_concurrent_tasks,
            &mut named_providers,
            &mut provider_pool,
            &mut subagent_defaults,
            &mut project_concurrency,
        );
    }

    // Read-only RCC ~/.rcc/config.json defaultModel probe when no explicit override is set
    if ov.model.is_none() && std::env::var("HUMANAGENT_MODEL").is_err() {
        if let Ok(raw) = fs::read_to_string(home.join(".rcc").join("config.json")) {
            if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&raw) {
                if let Some(m) = obj
                    .get("defaultModel")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    model = m.to_string();
                }
            }
        }
    }

    if let Some(p) = ov.port {
        port = p;
    }
    if let Some(h) = ov.host {
        host = h;
    }
    if let Some(hl) = ov.headless {
        headless = hl;
    }
    if let Some(u) = ov.ceo_url {
        let trimmed = u.trim().trim_end_matches('/').to_string();
        ceo_url = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        };
    }
    if let Some(u) = ov.advertise_url {
        let trimmed = u.trim().trim_end_matches('/').to_string();
        advertise_url = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        };
    }
    if let Some(m) = ov.max_sessions_mb {
        max_sessions_mb = m;
        max_sessions_mb_explicit = true;
    }
    if !max_sessions_mb_explicit && (headless || low_power) {
        max_sessions_mb = DEFAULT_HEADLESS_MAX_SESSIONS_MB;
    }
    if let Some(d) = ov.auto_archive_after_days {
        auto_archive_after_days = d;
    }
    if let Some(dir) = ov.sessions_backup_dir {
        sessions_backup_dir = Some(dir);
    }
    if let Some(dir) = ov.playground_dir {
        playground_dir = dir;
    }
    if let Some(u) = ov.rcc_base_url {
        rcc_base_url = u;
    }
    if let Some(m) = ov.model {
        model = m;
    }
    if let Some(p) = ov.provider {
        if p == "fake" || p == "rcc" {
            provider_mode = p;
        }
    }

    let mut default_endpoint = ModelEndpointConfig {
        protocol,
        base_url: rcc_base_url,
        api_key: None,
        model,
        timeout_ms: Some(timeout_ms),
        extra_headers: BTreeMap::new(),
        reasoning_effort: None,
    };
    let providers = hydrate_providers(
        &mut default_endpoint,
        &default_provider_id,
        &default_model_id,
        &mut provider_pool,
        named_providers,
        &home,
    );

    if !subagent_defaults.contains_key("patrol") {
        if let Some(rcc) = provider_pool.get("rcc-responses").filter(|e| e.enabled) {
            subagent_defaults.insert(
                "patrol".to_string(),
                SubagentDefaultConfig {
                    provider: Some("rcc-responses".to_string()),
                    model: rcc.model.clone(),
                    ..Default::default()
                },
            );
        }
    }

    let mut endpoints = BTreeMap::new();
    for role in [
        BrainRole::Interaction,
        BrainRole::Orchestration,
        BrainRole::Execution,
    ] {
        endpoints.insert(
            format!("{:?}", role).to_lowercase(),
            default_endpoint.clone(),
        );
    }
    let review_ep = subagent_defaults
        .get("reviewer")
        .and_then(|s| s.provider.as_ref())
        .and_then(|pid| providers.get(pid))
        .cloned()
        .unwrap_or_else(|| ModelEndpointConfig {
            protocol: ProviderProtocol::Anthropic,
            ..default_endpoint.clone()
        });
    endpoints.insert("review".to_string(), review_ep);
    endpoints.insert(
        "memory".to_string(),
        ModelEndpointConfig {
            protocol: ProviderProtocol::Anthropic,
            ..default_endpoint.clone()
        },
    );

    if let Some(lp) = ov.low_power {
        low_power = lp;
    }
    if let Some(mc) = ov.low_power_max_concurrency {
        low_power_max_concurrency = Some(mc);
    }
    if let Some(mem) = ov.low_power_memory_soft_limit_mb {
        low_power_memory_soft_limit_mb = Some(mem);
    }

    KernelRuntimeConfig {
        data_root,
        agent_cwd,
        session_root,
        logs_root,
        plugin_manifest,
        port,
        host,
        headless,
        low_power,
        low_power_max_concurrency,
        low_power_memory_soft_limit_mb,
        low_power_cpu_soft_limit_pct,
        low_power_gpu_soft_limit_pct,
        cli_low_power_override: ov.low_power,
        provider_probe_enabled,
        provider_probe_interval_secs,
        global_fallback_providers,
        ceo_url,
        advertise_url,
        max_sessions_mb,
        auto_archive_after_days,
        sessions_backup_dir,
        playground_dir,
        max_concurrent_tasks,
        context_window_tokens,
        default_project_high_concurrency,
        default_project_max_concurrency: default_project_max_concurrency.min(max_concurrent_tasks),
        project_concurrency,
        sandbox,
        provider_mode,
        default_provider_id,
        default_model_id,
        default_endpoint,
        endpoints,
        providers,
        provider_pool,
        subagent_defaults,
    }
}
