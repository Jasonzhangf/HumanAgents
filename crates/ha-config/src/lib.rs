use ha_types::{
    BrainRole, ConsoleAgentRole, ModelEndpointConfig, ProjectConcurrencyConfig, ProviderProtocol,
    SandboxConfig, SandboxMode, SubagentRole,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const DEFAULT_CONTEXT_WINDOW_TOKENS: usize = 262_144;
pub const DEFAULT_GLOBAL_MAX_CONCURRENCY: usize = 32;
pub const DEFAULT_PROJECT_HIGH_CONCURRENCY: bool = true;
pub const DEFAULT_PROJECT_MAX_CONCURRENCY: usize = 8;
pub const DEFAULT_MAX_SESSIONS_MB: u64 = 1024;
pub const DEFAULT_AUTO_ARCHIVE_AFTER_DAYS: u64 = 7;

fn default_max_sessions_mb() -> u64 {
    DEFAULT_MAX_SESSIONS_MB
}

fn default_auto_archive_after_days() -> u64 {
    DEFAULT_AUTO_ARCHIVE_AFTER_DAYS
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderPoolEntry {
    pub id: String,
    /// "http" | "codex-oauth" | "agy"
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// For `kind = "agy"`: "humanagent" (inject HumanAgent role prompt & compressed context)
    /// or "native" (use AGY default prompt + expose HumanAgent kernel tools via HTTP bridge).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_mode: Option<String>,
    /// Optional deep custom system prompt appended into AGY / provider prompts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_system_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

/// Normalizes legacy built-in provider aliases (`anthropic` -> `rcc-anthropic`, `rcc` -> `rcc-responses`).
pub fn canonical_provider_id(raw: &str) -> &str {
    match raw.trim() {
        "anthropic" => "rcc-anthropic",
        "rcc" => "rcc-responses",
        other => other,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentDefaultConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_model: Option<String>,
    /// Ordered multi-level backup provider chain (each entry is `"providerId"` or `"providerId/model"`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback_providers: Vec<String>,
    /// Failover strategy: "on_failure" (default when fallback_provider is set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failover_strategy: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KernelRuntimeConfig {
    pub data_root: PathBuf,
    pub agent_cwd: PathBuf,
    pub session_root: PathBuf,
    pub logs_root: PathBuf,
    pub plugin_manifest: PathBuf,
    pub port: u16,
    pub host: String,
    #[serde(default)]
    pub headless: bool,
    #[serde(default)]
    pub low_power: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_power_max_concurrency: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_power_memory_soft_limit_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_power_cpu_soft_limit_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_power_gpu_soft_limit_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_low_power_override: Option<bool>,
    #[serde(default = "default_true")]
    pub provider_probe_enabled: bool,
    #[serde(default = "default_provider_probe_interval_secs")]
    pub provider_probe_interval_secs: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub global_fallback_providers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ceo_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advertise_url: Option<String>,
    #[serde(default = "default_max_sessions_mb")]
    pub max_sessions_mb: u64,
    #[serde(default = "default_auto_archive_after_days")]
    pub auto_archive_after_days: u64,
    pub max_concurrent_tasks: usize,
    pub context_window_tokens: usize,
    pub default_project_high_concurrency: bool,
    pub default_project_max_concurrency: usize,
    pub project_concurrency: BTreeMap<String, ProjectConcurrencyConfig>,
    pub sandbox: SandboxConfig,
    pub provider_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model_id: Option<String>,
    pub default_endpoint: ModelEndpointConfig,
    pub endpoints: BTreeMap<String, ModelEndpointConfig>,
    pub providers: BTreeMap<String, ModelEndpointConfig>,
    pub provider_pool: BTreeMap<String, ProviderPoolEntry>,
    pub subagent_defaults: BTreeMap<String, SubagentDefaultConfig>,
}

fn default_provider_probe_interval_secs() -> u64 {
    120
}

#[derive(Debug, Default, Clone)]
pub struct ConfigOverrides {
    pub data_root: Option<PathBuf>,
    pub rcc_base_url: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub port: Option<u16>,
    pub host: Option<String>,
    pub headless: Option<bool>,
    pub low_power: Option<bool>,
    pub low_power_max_concurrency: Option<usize>,
    pub low_power_memory_soft_limit_mb: Option<u64>,
    pub ceo_url: Option<String>,
    pub advertise_url: Option<String>,
    pub max_sessions_mb: Option<u64>,
    pub auto_archive_after_days: Option<u64>,
}

/// Lightweight TOML key-value & [section] parser compatible with ~/.humanagent/config.toml.
pub fn parse_simple_toml(raw: &str) -> BTreeMap<String, Value> {
    let mut root = BTreeMap::<String, Value>::new();
    let mut current_section: Option<String> = None;

    for raw_line in raw.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let name = line[1..line.len() - 1].trim().to_string();
            root.entry(name.clone())
                .or_insert_with(|| Value::Object(serde_json::Map::new()));
            current_section = Some(name);
            continue;
        }
        let Some(eq) = line.find('=') else {
            continue;
        };
        if eq == 0 {
            continue;
        }
        let key = line[..eq].trim().to_string();
        let val_raw = line[eq + 1..].trim();
        let val = if (val_raw.starts_with('"') && val_raw.ends_with('"') && val_raw.len() >= 2)
            || (val_raw.starts_with('\'') && val_raw.ends_with('\'') && val_raw.len() >= 2)
        {
            let inner = &val_raw[1..val_raw.len() - 1];
            if val_raw.starts_with('"') {
                serde_json::from_str::<String>(val_raw).unwrap_or_else(|_| inner.to_string())
            } else {
                inner.to_string()
            }
            .into()
        } else if val_raw.starts_with('[') && val_raw.ends_with(']') {
            serde_json::from_str::<Value>(val_raw).unwrap_or_else(|_| Value::String(val_raw.to_string()))
        } else if val_raw == "true" {
            Value::Bool(true)
        } else if val_raw == "false" {
            Value::Bool(false)
        } else if let Ok(n) = val_raw.parse::<i64>() {
            Value::Number(n.into())
        } else if let Ok(f) = val_raw.parse::<f64>() {
            serde_json::Number::from_f64(f)
                .map(Value::Number)
                .unwrap_or_else(|| Value::String(val_raw.to_string()))
        } else {
            Value::String(val_raw.to_string())
        };

        if let Some(sec_name) = &current_section {
            if let Some(Value::Object(map)) = root.get_mut(sec_name) {
                map.insert(key, val);
            }
        } else {
            root.insert(key, val);
        }
    }
    root
}

fn expand_home_path(raw: &str, home: &Path) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        return home.join(rest);
    }
    PathBuf::from(trimmed)
}

fn user_home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn get_str<'a>(map: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key).and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty())
}

fn get_usize(map: &serde_json::Map<String, Value>, key: &str) -> Option<usize> {
    map.get(key)
        .and_then(|v| v.as_u64())
        .and_then(|n| usize::try_from(n).ok())
}

fn get_bool(map: &serde_json::Map<String, Value>, key: &str) -> Option<bool> {
    map.get(key).and_then(|v| v.as_bool())
}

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

/// Installs/refreshes built-in HumanAgent skills into `<data_root>/skills/` and
/// `~/.agents/skills/` (when running against the user's real HOME) so both HumanAgent
/// agents and external host agents on the installed machine can immediately discover them.
pub fn builtin_skill_entries() -> &'static [(&'static str, &'static str)] {
    &[
        ("ceo-explicit-routing", BUILTIN_SKILL_CEO_EXPLICIT_ROUTING),
        ("concurrent-dag-scheduling", BUILTIN_SKILL_CONCURRENT_DAG_SCHEDULING),
        ("humanagent-cli", BUILTIN_SKILL_HUMANAGENT_CLI),
        ("internal-collaboration-ticket", BUILTIN_SKILL_INTERNAL_COLLABORATION_TICKET),
        ("internal-tools", BUILTIN_SKILL_INTERNAL_TOOLS),
        ("memory-curation", BUILTIN_SKILL_MEMORY_CURATION),
        ("multi-machine-ota", BUILTIN_SKILL_MULTI_MACHINE_OTA),
        ("qqbot-channel", BUILTIN_SKILL_QQBOT_CHANNEL),
        ("skill-creator", BUILTIN_SKILL_SKILL_CREATOR),
        ("web-search", BUILTIN_SKILL_WEB_SEARCH),
    ]
}

pub fn install_builtin_skills(data_root: &Path) {
    let builtin_skills = builtin_skill_entries();
    let home = user_home();
    let default_data_root = home.join(".humanagent");
    for (name, content) in builtin_skills {
        let mut targets = vec![data_root.join("skills").join(name)];
        if data_root == default_data_root {
            targets.push(home.join(".agents").join("skills").join(name));
        }
        for dir in targets {
            if fs::create_dir_all(&dir).is_ok() {
                let skill_path = dir.join("SKILL.md");
                let needs_write = fs::read_to_string(&skill_path)
                    .map(|cur| cur != *content)
                    .unwrap_or(true);
                if needs_write {
                    let _ = fs::write(skill_path, content);
                }
            }
        }
    }
}

pub fn resolve_kernel_config(overrides: Option<ConfigOverrides>) -> KernelRuntimeConfig {
    let ov = overrides.unwrap_or_default();
    let home = user_home();
    let data_root = ov
        .data_root
        .or_else(|| std::env::var("HUMANAGENT_HOME").ok().map(|s| expand_home_path(&s, &home)))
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
    let mut low_power_max_concurrency: Option<usize> = std::env::var("HUMANAGENT_LOW_POWER_MAX_CONCURRENCY")
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .filter(|&n| n >= 1);
    let mut low_power_memory_soft_limit_mb: Option<u64> = std::env::var("HUMANAGENT_LOW_POWER_MEMORY_MB")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&n| n >= 64);
    let mut low_power_cpu_soft_limit_pct: Option<f64> = None;
    let mut low_power_gpu_soft_limit_pct: Option<f64> = None;
    let mut provider_probe_enabled = std::env::var("HUMANAGENT_PROVIDER_PROBE")
        .ok()
        .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no" | "off"))
        .unwrap_or(true);
    let mut provider_probe_interval_secs: u64 = std::env::var("HUMANAGENT_PROVIDER_PROBE_INTERVAL_SECS")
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
    let mut max_sessions_mb = std::env::var("HUMANAGENT_MAX_SESSIONS_MB")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_MAX_SESSIONS_MB);
    let mut auto_archive_after_days = std::env::var("HUMANAGENT_AUTO_ARCHIVE_DAYS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_AUTO_ARCHIVE_AFTER_DAYS);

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
        if let Some(Value::Object(ph)) = toml.get("provider_health").or_else(|| toml.get("providerHealth")) {
            if let Some(en) = get_bool(ph, "enabled") {
                provider_probe_enabled = en;
            }
            if let Some(n) = get_usize(ph, "interval_secs").or_else(|| get_usize(ph, "intervalSecs")) {
                if n >= 15 {
                    provider_probe_interval_secs = n as u64;
                }
            }
            if let Some(Value::Array(arr)) = ph.get("fallback_providers").or_else(|| ph.get("fallbackProviders")) {
                global_fallback_providers = arr
                    .iter()
                    .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(ToString::to_string))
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
            if let Some(u) = get_str(cluster, "advertiseUrl").or_else(|| get_str(cluster, "advertise_url")) {
                let trimmed = u.trim().trim_end_matches('/');
                if !trimmed.is_empty() {
                    advertise_url = Some(trimmed.to_string());
                }
            }
        }
        if let Some(Value::Object(storage)) = toml.get("storage").or_else(|| toml.get("retention")) {
            if let Some(n) = get_usize(storage, "max_sessions_mb").or_else(|| get_usize(storage, "maxSessionsMb")) {
                max_sessions_mb = n as u64;
            }
            if let Some(n) = get_usize(storage, "auto_archive_after_days").or_else(|| get_usize(storage, "autoArchiveAfterDays")) {
                auto_archive_after_days = n as u64;
            }
        }
        if let Some(Value::Object(exec)) = toml.get("execution") {
            if let Some(n) = get_usize(exec, "max_concurrency").or_else(|| get_usize(exec, "maxConcurrentTasks")) {
                if n >= 1 {
                    max_concurrent_tasks = n;
                }
            }
            if let Some(w) = get_usize(exec, "context_window_tokens").or_else(|| get_usize(exec, "contextWindowTokens")) {
                if w >= 16_384 {
                    context_window_tokens = w;
                }
            }
            if let Some(b) = get_bool(exec, "default_high_concurrency").or_else(|| get_bool(exec, "high_concurrency")) {
                default_project_high_concurrency = b;
            }
            if let Some(n) = get_usize(exec, "default_project_max_concurrency").or_else(|| get_usize(exec, "project_max_concurrency")) {
                if n >= 1 {
                    default_project_max_concurrency = n.min(max_concurrent_tasks);
                }
            }
        }
        if let Some(n) = toml.get("max_concurrency").and_then(|v| v.as_u64()).and_then(|n| usize::try_from(n).ok()) {
            if n >= 1 {
                max_concurrent_tasks = n;
            }
        }
        if let Some(w) = toml.get("context_window_tokens").and_then(|v| v.as_u64()).and_then(|n| usize::try_from(n).ok()) {
            if w >= 16_384 {
                context_window_tokens = w;
            }
        }
        if let Some(Value::Object(sb)) = toml.get("sandbox") {
            if let Some(m) = get_str(sb, "mode") {
                sandbox.mode = match m {
                    "turbo" => SandboxMode::Turbo,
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
                sandbox.allow_env_keys = keys.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            }
        }
        if let Some(Value::Object(prov)) = toml.get("provider") {
            if let Some(m) = get_str(prov, "provider").or_else(|| get_str(prov, "mode")) {
                if m == "fake" || m == "rcc" {
                    provider_mode = m.to_string();
                }
            }
            if let Some(dp) = get_str(prov, "defaultProvider").or_else(|| get_str(prov, "default_provider")) {
                default_provider_id = Some(dp.to_string());
            }
            if let Some(dm) = get_str(prov, "defaultModel").or_else(|| get_str(prov, "default_model")) {
                default_model_id = Some(dm.to_string());
            }
            if let Some(u) = get_str(prov, "baseUrl") {
                rcc_base_url = u.to_string();
            }
            if let Some(m) = get_str(prov, "model") {
                model = m.to_string();
            }
            if let Some(p) = get_str(prov, "protocol") {
                protocol = if p == "anthropic" { ProviderProtocol::Anthropic } else { ProviderProtocol::Responses };
            }
            if let Some(t) = prov.get("timeoutMs").and_then(|v| v.as_u64()) {
                if t > 0 {
                    timeout_ms = t;
                }
            }
        }

        for (sec_name, sec_val) in &toml {
            let Value::Object(sec) = sec_val else { continue };
            if let Some(pid) = sec_name.strip_prefix("providers.").map(str::trim).filter(|s| !s.is_empty()) {
                let raw_kind = get_str(sec, "kind").or_else(|| get_str(sec, "backend")).unwrap_or("");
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
                let resolved_protocol = get_str(sec, "protocol").map(ToString::to_string).or_else(|| {
                    if kind == "codex-oauth" {
                        Some("codex-responses".to_string())
                    } else {
                        None
                    }
                });
                let resolved_base_url = get_str(sec, "baseUrl").map(ToString::to_string).or_else(|| {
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
                    timeout_ms: sec.get("timeoutMs").and_then(|v| v.as_u64()).filter(|&t| t > 0),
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
                            timeout_ms: Some(sec.get("timeoutMs").and_then(|v| v.as_u64()).filter(|&t| t > 0).unwrap_or(timeout_ms)),
                            extra_headers: parsed_headers,
                        },
                    );
                }
            } else if let Some(s_role) = sec_name.strip_prefix("subagents.").map(str::trim) {
                if matches!(
                    s_role,
                    "planner" | "reviewer" | "worker" | "ceo" | "explicit" | "implicit" | "memory"
                ) {
                    let fallback_providers = sec
                        .get("fallbackProviders")
                        .or_else(|| sec.get("fallback_providers"))
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|x| x.as_str().map(str::trim).filter(|s| !s.is_empty()).map(ToString::to_string))
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    subagent_defaults.insert(
                        s_role.to_string(),
                        SubagentDefaultConfig {
                            provider: get_str(sec, "provider").map(ToString::to_string),
                            model: get_str(sec, "model").map(ToString::to_string),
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
            } else if let Some(p_key) = sec_name.strip_prefix("projects.").map(str::trim).filter(|s| !s.is_empty()) {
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

    // Read-only RCC ~/.rcc/config.json defaultModel probe when no explicit override is set
    if ov.model.is_none() && std::env::var("HUMANAGENT_MODEL").is_err() {
        if let Ok(raw) = fs::read_to_string(home.join(".rcc").join("config.json")) {
            if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&raw) {
                if let Some(m) = obj.get("defaultModel").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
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
        ceo_url = if trimmed.is_empty() { None } else { Some(trimmed) };
    }
    if let Some(u) = ov.advertise_url {
        let trimmed = u.trim().trim_end_matches('/').to_string();
        advertise_url = if trimmed.is_empty() { None } else { Some(trimmed) };
    }
    if let Some(m) = ov.max_sessions_mb {
        max_sessions_mb = m;
    }
    if let Some(d) = ov.auto_archive_after_days {
        auto_archive_after_days = d;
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
    };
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
                .or_else(|| entry.model.as_deref().map(str::trim).filter(|s| !s.is_empty()))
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
        provider_pool.entry("rcc-anthropic".to_string()).or_insert_with(|| ProviderPoolEntry {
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
        provider_pool.entry("rcc-responses".to_string()).or_insert_with(|| ProviderPoolEntry {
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

    let mut endpoints = BTreeMap::new();
    for role in [BrainRole::Interaction, BrainRole::Orchestration, BrainRole::Execution] {
        endpoints.insert(format!("{:?}", role).to_lowercase(), default_endpoint.clone());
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

fn format_toml_value(val: &Value) -> String {
    match val {
        Value::String(s) => format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Array(arr) => {
            let items: Vec<String> = arr.iter().map(format_toml_value).collect();
            format!("[{}]", items.join(", "))
        }
        _ => format!("\"{}\"", val.to_string().replace('\\', "\\\\").replace('"', "\\\"")),
    }
}

/// Serializes a parsed `[section]` TOML map cleanly back into deterministic TOML text.
pub fn serialize_simple_toml(root: &BTreeMap<String, Value>) -> String {
    let mut out = String::new();
    for (k, v) in root {
        if !v.is_object() {
            out.push_str(&format!("{k} = {}\n", format_toml_value(v)));
        }
    }
    for (sec, v) in root {
        let Value::Object(map) = v else { continue };
        if map.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!("[{sec}]\n"));
        for (k, fv) in map {
            out.push_str(&format!("{k} = {}\n", format_toml_value(fv)));
        }
    }
    out
}

fn write_config_toml_atomic(data_root: &Path, root: &BTreeMap<String, Value>) -> Result<(), String> {
    let _ = fs::create_dir_all(data_root);
    let path = data_root.join("config.toml");
    let tmp = data_root.join(format!("config.toml.tmp.{}", std::process::id()));
    let body = serialize_simple_toml(root);
    fs::write(&tmp, body).map_err(|e| format!("failed to write temp config.toml: {e}"))?;
    fs::rename(&tmp, &path).map_err(|e| format!("failed to commit config.toml: {e}"))
}

pub fn sanitize_provider_id(raw: &str) -> Result<String, String> {
    let id = raw.trim();
    if id.is_empty() || id.len() > 64 {
        return Err("provider id must be 1..64 characters".into());
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':'))
    {
        return Err("provider id may only contain ASCII letters, digits, '-', '_', ':'".into());
    }
    Ok(id.to_string())
}

/// Upserts a `[providers.<id>]` entry into `<data_root>/config.toml` while preserving all other sections.
pub fn upsert_provider_in_config_toml(
    data_root: &Path,
    entry: &ProviderPoolEntry,
) -> Result<ProviderPoolEntry, String> {
    let clean_id = sanitize_provider_id(&entry.id)?;
    let kind = match entry.kind.trim().to_ascii_lowercase().as_str() {
        "codex-oauth" | "codex" => "codex-oauth".to_string(),
        "agy" => "agy".to_string(),
        "http" | "rcc" => "http".to_string(),
        other => return Err(format!("unsupported provider kind: {other} (expected http|codex-oauth|agy)")),
    };
    let mut root = fs::read_to_string(data_root.join("config.toml"))
        .map(|raw| parse_simple_toml(&raw))
        .unwrap_or_default();

    let sec_key = format!("providers.{clean_id}");
    // Preserve existing apiKey if caller omitted apiKey while editing an existing HTTP entry
    let existing_api_key = root
        .get(&sec_key)
        .and_then(|v| v.as_object())
        .and_then(|m| m.get("apiKey"))
        .and_then(|v| v.as_str())
        .map(ToString::to_string);

    let final_api_key = entry
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or(existing_api_key);

    let mut sec = serde_json::Map::new();
    sec.insert("kind".into(), Value::String(kind.clone()));
    sec.insert("enabled".into(), Value::Bool(entry.enabled));
    if let Some(ref lbl) = entry.label.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        sec.insert("label".into(), Value::String((*lbl).to_string()));
    }
    if kind == "codex-oauth" {
        let proto = entry
            .protocol
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("codex-responses");
        sec.insert("protocol".into(), Value::String(proto.to_string()));
        let url = entry
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("https://chatgpt.com/backend-api");
        sec.insert("baseUrl".into(), Value::String(url.to_string()));
    } else {
        if let Some(ref proto) = entry.protocol.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            sec.insert("protocol".into(), Value::String((*proto).to_string()));
        }
        if let Some(ref url) = entry.base_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            sec.insert("baseUrl".into(), Value::String((*url).to_string()));
        }
    }
    if let Some(ref key) = final_api_key {
        sec.insert("apiKey".into(), Value::String(key.clone()));
    }
    if let Some(ref prof) = entry.profile.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        sec.insert("profile".into(), Value::String((*prof).to_string()));
    }
    if let Some(ref model) = entry.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        sec.insert("model".into(), Value::String((*model).to_string()));
    }
    let clean_models: Vec<String> = entry
        .models
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect();
    if !clean_models.is_empty() {
        sec.insert(
            "models".into(),
            Value::Array(clean_models.iter().cloned().map(Value::String).collect()),
        );
    }
    if !entry.headers.is_empty() {
        if let Ok(hj) = serde_json::to_string(&entry.headers) {
            sec.insert("headersJson".into(), Value::String(hj));
        }
    }
    if let Some(ref effort) = entry.effort.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        sec.insert("effort".into(), Value::String((*effort).to_string()));
    }
    if let Some(ref pm) = entry.prompt_mode.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        sec.insert("promptMode".into(), Value::String((*pm).to_string()));
    }
    if let Some(ref csp) = entry
        .custom_system_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Ok(encoded) = serde_json::to_string(csp) {
            sec.insert("customSystemPromptJson".into(), Value::String(encoded));
        }
    }
    if let Some(t) = entry.timeout_ms.filter(|&x| x > 0) {
        sec.insert("timeoutMs".into(), Value::Number(t.into()));
    }

    root.insert(sec_key, Value::Object(sec));
    write_config_toml_atomic(data_root, &root)?;

    let mut saved = entry.clone();
    saved.id = clean_id;
    saved.kind = kind;
    saved.api_key = final_api_key;
    Ok(saved)
}

/// Deletes a `[providers.<id>]` section from `<data_root>/config.toml`.
pub fn delete_provider_from_config_toml(data_root: &Path, provider_id: &str) -> Result<bool, String> {
    let clean_id = sanitize_provider_id(provider_id)?;
    let mut root = fs::read_to_string(data_root.join("config.toml"))
        .map(|raw| parse_simple_toml(&raw))
        .unwrap_or_default();
    let removed = root.remove(&format!("providers.{clean_id}")).is_some();
    if removed {
        write_config_toml_atomic(data_root, &root)?;
    }
    Ok(removed)
}

/// Updates `[provider] defaultProvider` / `defaultModel` and `[subagents.<role>]` in `<data_root>/config.toml`.
pub fn update_provider_defaults_in_config_toml(
    data_root: &Path,
    default_provider: Option<&str>,
    default_model: Option<&str>,
    subagent_defaults: &BTreeMap<String, SubagentDefaultConfig>,
) -> Result<(), String> {
    let mut root = fs::read_to_string(data_root.join("config.toml"))
        .map(|raw| parse_simple_toml(&raw))
        .unwrap_or_default();

    if default_provider.is_some() || default_model.is_some() {
        let entry = root
            .entry("provider".to_string())
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
        if let Value::Object(map) = entry {
            if let Some(dp) = default_provider {
                let trimmed = dp.trim();
                if trimmed.is_empty() {
                    map.remove("defaultProvider");
                } else {
                    map.insert("defaultProvider".into(), Value::String(trimmed.to_string()));
                }
            }
            if let Some(dm) = default_model {
                let trimmed = dm.trim();
                if trimmed.is_empty() {
                    map.remove("defaultModel");
                } else {
                    map.insert("defaultModel".into(), Value::String(trimmed.to_string()));
                }
            }
        }
    }

    for role in ["worker", "planner", "reviewer", "ceo", "explicit", "implicit", "memory"] {
        let sec_key = format!("subagents.{role}");
        if let Some(cfg) = subagent_defaults.get(role) {
            let mut map = serde_json::Map::new();
            if let Some(ref p) = cfg.provider.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                map.insert("provider".into(), Value::String((*p).to_string()));
            }
            if let Some(ref m) = cfg.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                map.insert("model".into(), Value::String((*m).to_string()));
            }
            if let Some(ref fp) = cfg.fallback_provider.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                map.insert("fallbackProvider".into(), Value::String((*fp).to_string()));
            }
            if let Some(ref fm) = cfg.fallback_model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                map.insert("fallbackModel".into(), Value::String((*fm).to_string()));
            }
            if !cfg.fallback_providers.is_empty() {
                let arr: Vec<Value> = cfg
                    .fallback_providers
                    .iter()
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(|s| Value::String(s.to_string()))
                    .collect();
                if !arr.is_empty() {
                    map.insert("fallbackProviders".into(), Value::Array(arr));
                }
            }
            if let Some(ref fs) = cfg.failover_strategy.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                map.insert("failoverStrategy".into(), Value::String((*fs).to_string()));
            }
            if map.is_empty() {
                root.remove(&sec_key);
            } else {
                root.insert(sec_key, Value::Object(map));
            }
        }
    }

    write_config_toml_atomic(data_root, &root)
}

const PROMPT_BASE: &str = include_str!("../prompts/base.md");
const PROMPT_CEO: &str = include_str!("../prompts/ceo.md");
const PROMPT_EXPLICIT: &str = include_str!("../prompts/explicit.md");
const PROMPT_IMPLICIT: &str = include_str!("../prompts/implicit.md");
const PROMPT_MEMORY: &str = include_str!("../prompts/memory.md");
const BUILTIN_SKILL_CEO_EXPLICIT_ROUTING: &str = include_str!("../skills/ceo-explicit-routing/SKILL.md");
const BUILTIN_SKILL_CONCURRENT_DAG_SCHEDULING: &str = include_str!("../skills/concurrent-dag-scheduling/SKILL.md");
const BUILTIN_SKILL_HUMANAGENT_CLI: &str = include_str!("../skills/humanagent-cli/SKILL.md");
const BUILTIN_SKILL_INTERNAL_COLLABORATION_TICKET: &str = include_str!("../skills/internal-collaboration-ticket/SKILL.md");
const BUILTIN_SKILL_INTERNAL_TOOLS: &str = include_str!("../skills/internal-tools/SKILL.md");
const BUILTIN_SKILL_MEMORY_CURATION: &str = include_str!("../skills/memory-curation/SKILL.md");
const BUILTIN_SKILL_MULTI_MACHINE_OTA: &str = include_str!("../skills/multi-machine-ota/SKILL.md");
const BUILTIN_SKILL_QQBOT_CHANNEL: &str = include_str!("../skills/qqbot-channel/SKILL.md");
const BUILTIN_SKILL_SKILL_CREATOR: &str = include_str!("../skills/skill-creator/SKILL.md");
const BUILTIN_SKILL_WEB_SEARCH: &str = include_str!("../skills/web-search/SKILL.md");

pub fn role_system_prompt(role: ConsoleAgentRole) -> String {
    let base = PROMPT_BASE.trim();
    let role_part = match role {
        ConsoleAgentRole::Ceo => PROMPT_CEO.trim(),
        ConsoleAgentRole::Explicit => PROMPT_EXPLICIT.trim(),
        ConsoleAgentRole::Implicit => PROMPT_IMPLICIT.trim(),
        ConsoleAgentRole::Memory => PROMPT_MEMORY.trim(),
    };
    format!("{base}\n\n{role_part}")
}

pub const QQBOT_BRIDGE_SCRIPT: &str = include_str!("../scripts/qqbot-bridge.mjs");

pub fn default_allowed_tools(role: ConsoleAgentRole) -> &'static [&'static str] {
    match role {
        ConsoleAgentRole::Ceo => &[
            "read_file", "exec_command",
            "file.read", "shell",
            "code.search", "code.symbols", "code.calls", "code.value_flow", "code.query",
            "web.search", "web.fetch", "workspace.create", "task.create", "task.update", "task.handoff", "task.close",
            "task.inspect", "task.resume", "comm.send", "comm.inbox", "board.read",
            "ticket.create", "ticket.list", "ticket.update", "ticket.resolve", "ticket.reject",
            "bug.search", "bug.create", "bug.reopen", "bug.update",
            "session.list", "scope.status", "runtime.close", "runtime.load_session",
            "checkpoint.read", "checkpoint.search", "checkpoint.edit", "checkpoint.prune",
            "timer.schedule", "patrol.status", "patrol.subscribe", "patrol.unsubscribe",
            "patrol.create", "patrol.list", "patrol.update", "patrol.delete", "patrol.trigger",
            "permission.request", "approval.approve",
            "approval.reject", "approval.escalate", "plan.update", "ask.user", "remote.machines", "remote.exec", "browser.nodes", "browser.op", "browser.takeover", "node.upgrade", "vault.request_credential", "qqbot.send", "turn.end",
        ],
        ConsoleAgentRole::Explicit => &[
            "read_file", "write_file", "edit_file", "exec_command",
            "file.read", "file.write", "file.edit", "shell",
            "code.search", "code.symbols", "code.calls", "code.value_flow", "code.query",
            "web.search", "web.fetch", "task.create", "task.update", "task.handoff", "task.close",
            "qqbot.send",
            "task.inspect", "task.resume", "comm.send", "comm.inbox", "board.read",
            "ticket.create", "ticket.list", "ticket.update", "ticket.resolve", "ticket.reject",
            "bug.search", "bug.create", "bug.reopen", "bug.update",
            "session.list", "scope.status", "runtime.close", "runtime.load_session",
            "checkpoint.read", "checkpoint.search", "checkpoint.edit", "checkpoint.prune",
            "timer.schedule", "patrol.status", "patrol.subscribe", "patrol.unsubscribe",
            "patrol.create", "patrol.list", "patrol.update", "patrol.delete", "patrol.trigger",
            "permission.request", "approval.approve",
            "approval.reject", "approval.escalate", "plan.update", "ask.user", "remote.machines", "remote.exec", "browser.nodes", "browser.op", "browser.takeover", "node.upgrade", "vault.request_credential", "turn.end",
        ],
        ConsoleAgentRole::Implicit => &[
            "read_file", "write_file", "edit_file", "exec_command",
            "file.read", "file.write", "file.edit", "shell",
            "code.search", "code.symbols", "code.calls", "code.value_flow", "code.query",
            "web.search", "web.fetch", "task.create", "task.update", "task.handoff",
            "comm.send", "comm.inbox", "board.read", "ticket.create", "ticket.list", "ticket.update", "ticket.resolve", "ticket.reject",
            "bug.search", "bug.create", "bug.reopen", "bug.update",
            "scope.status", "checkpoint.read", "timer.schedule", "patrol.status", "patrol.subscribe", "patrol.unsubscribe", "patrol.list",
            "permission.request", "ask.agent", "plan.update", "remote.machines", "remote.exec", "browser.nodes", "browser.op", "browser.takeover", "vault.request_credential", "turn.end",
        ],
        ConsoleAgentRole::Memory => &[
            "read_file", "file.read", "code.search", "code.symbols", "code.calls", "code.query",
            "task.inspect", "session.list", "board.read", "ticket.create", "ticket.list",
            "bug.search", "bug.create", "bug.reopen", "bug.update",
            "scope.status", "checkpoint.read",
            "memory.commit_default", "memory.propose_approval", "comm.send", "comm.inbox",
            "permission.request", "turn.end",
        ],
    }
}

pub fn read_only_subagent_tools(role: SubagentRole) -> Option<&'static [&'static str]> {
    match role {
        SubagentRole::Planner | SubagentRole::Reviewer => Some(&[
            "read_file", "file.read", "exec_command", "shell",
            "code.search", "code.symbols", "code.calls", "code.value_flow",
            "code.query", "board.read", "scope.status", "checkpoint.read",
            "bug.search", "bug.create", "bug.reopen", "bug.update",
            "turn.end",
        ]),
        // Leaf Worker receives execution tools ONLY — no task.create / ticket.create / patrol.subscribe.
        SubagentRole::Worker => Some(&[
            "read_file", "write_file", "edit_file", "exec_command",
            "file.read", "file.write", "file.edit", "shell",
            "code.search", "code.symbols", "code.calls", "code.value_flow", "code.query",
            "web.search", "web.fetch", "board.read", "checkpoint.read",
            "bug.search", "bug.create", "bug.reopen", "bug.update",
            "plan.update", "permission.request", "ask.agent",
            "remote.machines", "remote.exec", "browser.nodes", "browser.op", "browser.takeover",
            "vault.request_credential", "turn.end",
        ]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_skills_have_valid_frontmatter_and_no_legacy_gp_mvp() {
        let entries = builtin_skill_entries();
        assert_eq!(entries.len(), 10);
        for (name, content) in entries {
            assert!(
                content.starts_with("---\n"),
                "builtin skill `{name}` missing YAML frontmatter"
            );
            assert!(
                content.contains(&format!("name: {name}")),
                "builtin skill `{name}` frontmatter name mismatch"
            );
            assert!(
                content.contains("description:"),
                "builtin skill `{name}` missing description"
            );
            assert!(
                !content.contains("gp-mvp"),
                "builtin skill `{name}` still contains legacy `gp-mvp` identity"
            );
        }
    }

    #[test]
    fn leaf_worker_tool_allowlist_excludes_orchestration_and_subworker_spawning() {
        let worker_tools = read_only_subagent_tools(SubagentRole::Worker)
            .expect("Worker must have an explicit leaf tool allowlist");
        for forbidden in ["task.create", "task.handoff", "ticket.create", "patrol.subscribe"] {
            assert!(
                !worker_tools.contains(&forbidden),
                "leaf Worker tool allowlist MUST NOT expose `{forbidden}`"
            );
        }
        assert!(worker_tools.contains(&"write_file"));
        assert!(worker_tools.contains(&"edit_file"));
        assert!(worker_tools.contains(&"exec_command"));
        assert!(worker_tools.contains(&"turn.end"));
    }

    #[test]
    fn resolves_256k_and_per_project_concurrency_from_toml() {
        let dir = std::env::temp_dir().join(format!("ha-cfg-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("config.toml"),
            r#"
[execution]
max_concurrency = 24
context_window_tokens = 262144

[projects.routecodex]
high_concurrency = true
max_concurrency = 12

[providers.reviewer_claude]
protocol = "anthropic"
model = "claude-sonnet-4-6"

[subagents.reviewer]
provider = "reviewer_claude"
model = "claude-sonnet-4-6"
"#,
        )
        .unwrap();

        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        assert_eq!(cfg.max_concurrent_tasks, 24);
        assert_eq!(cfg.context_window_tokens, 262_144);
        assert!(cfg.default_project_high_concurrency);
        assert_eq!(cfg.default_project_max_concurrency, 8);
        assert_eq!(
            cfg.project_concurrency.get("routecodex"),
            Some(&ProjectConcurrencyConfig {
                high_concurrency: true,
                max_concurrency: 12
            })
        );
        assert_eq!(cfg.endpoints.get("review").unwrap().model, "claude-sonnet-4-6");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn round_trips_provider_pool_codex_agy_http_in_config_toml() {
        let dir = std::env::temp_dir().join(format!("ha-cfg-pool-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let mut custom_headers = BTreeMap::new();
        custom_headers.insert("X-Tenant".into(), "demo".into());
        upsert_provider_in_config_toml(
            &dir,
            &ProviderPoolEntry {
                id: "codex-oauth-main".into(),
                kind: "codex-oauth".into(),
                label: Some("Codex OAuth 订阅".into()),
                enabled: true,
                protocol: None,
                base_url: None,
                api_key: None,
                profile: None,
                model: None,
                models: vec!["gpt-5.4".into(), "gpt-5.4-mini".into(), "gpt-5.5".into()],
                headers: custom_headers,
                effort: None,
                prompt_mode: None,
                custom_system_prompt: None,
                timeout_ms: None,
            },
        )
        .unwrap();
        upsert_provider_in_config_toml(
            &dir,
            &ProviderPoolEntry {
                id: "agy-flash".into(),
                kind: "agy".into(),
                label: Some("AGY Flash".into()),
                enabled: true,
                protocol: None,
                base_url: None,
                api_key: None,
                profile: None,
                model: Some("gemini-3.8-flash".into()),
                models: vec!["gemini-3.8-flash".into()],
                headers: BTreeMap::new(),
                effort: Some("medium".into()),
                prompt_mode: Some("native".into()),
                custom_system_prompt: Some("Always verify with live tests.\nKeep output concise.".into()),
                timeout_ms: None,
            },
        )
        .unwrap();

        let mut subs = BTreeMap::new();
        subs.insert(
            "worker".into(),
            SubagentDefaultConfig {
                provider: Some("codex-oauth-main".into()),
                model: Some("gpt-5.4-mini".into()),
                fallback_provider: Some("rcc-responses".into()),
                fallback_model: Some("deepseek-v4.1-flash".into()),
                fallback_providers: vec!["rcc-anthropic".into()],
                failover_strategy: Some("on_failure".into()),
            },
        );
        update_provider_defaults_in_config_toml(&dir, Some("codex-oauth-main"), Some("gpt-5.4"), &subs).unwrap();

        let reloaded = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        assert!(!reloaded.provider_pool.contains_key("rcc-anthropic"));
        assert!(!reloaded.provider_pool.contains_key("rcc-responses"));
        assert_eq!(reloaded.default_provider_id.as_deref(), Some("codex-oauth-main"));
        assert_eq!(reloaded.default_model_id.as_deref(), Some("gpt-5.4"));
        let codex = reloaded.provider_pool.get("codex-oauth-main").unwrap();
        assert_eq!(codex.kind, "codex-oauth");
        assert_eq!(codex.protocol.as_deref(), Some("codex-responses"));
        assert_eq!(codex.base_url.as_deref(), Some("https://chatgpt.com/backend-api"));
        assert_eq!(codex.models, vec!["gpt-5.4", "gpt-5.4-mini", "gpt-5.5"]);
        assert_eq!(codex.headers.get("X-Tenant").map(String::as_str), Some("demo"));
        let agy = reloaded.provider_pool.get("agy-flash").unwrap();
        assert_eq!(agy.kind, "agy");
        assert_eq!(agy.effort.as_deref(), Some("medium"));
        assert_eq!(
            reloaded.subagent_defaults.get("worker").and_then(|s| s.provider.as_deref()),
            Some("codex-oauth-main")
        );

        assert!(delete_provider_from_config_toml(&dir, "agy-flash").unwrap());
        let after_del = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        assert!(!after_del.provider_pool.contains_key("agy-flash"));
        let _ = fs::remove_dir_all(&dir);
    }
}
