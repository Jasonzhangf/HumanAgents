//! Resolves kernel configuration and maintains its local configuration layout.
//! resolve_kernel_config combines defaults, files, environment, and explicit overrides
//! through the declarative `KERNEL_SCALAR_CONFIG_TABLE`.
use crate::schema::*;
use crate::skills::{install_builtin_skills, user_home};
use ha_types::{
    BrainRole, ModelEndpointConfig, ProjectConcurrencyConfig, ProviderProtocol, SandboxConfig,
    SandboxMode,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use pipeline_runtime::operators::{flag_lut, identity, lut, mux, parse_gate};

mod parse_toml;
mod persist;
mod provider_pool;

pub use parse_toml::{canonical_provider_id, parse_simple_toml, serialize_simple_toml};
pub use persist::*;

use parse_toml::expand_home_path;
use provider_pool::{hydrate_providers, load_provider_sections};

pub const SUBAGENT_ROLE_KEYS: &[&str] = &[
    "worker",
    "reviewer",
    "task_review",
    "memory_review",
    "auditor",
    "tech_master",
    "ceo",
    "explicit",
    "implicit",
    "memory",
    "patrol",
    "image_gen",
];

// @table:protocols object=SandboxModeParse module=loader protocol=sandbox_mode dir=parse
const SANDBOX_MODE_TABLE: &[(&str, SandboxMode)] = &[
    ("turbo", SandboxMode::Turbo),
    ("re-auto", SandboxMode::ReAuto),
    ("reauto", SandboxMode::ReAuto),
    ("workspace-write", SandboxMode::WorkspaceWrite),
    ("read-only", SandboxMode::ReadOnly),
    ("unrestricted", SandboxMode::Unrestricted),
];

// @table:protocols id=loader.power_tier_aliases direction=parse
const POWER_TIER_ALIASES: &[identity::AliasRow] = &[
    identity::AliasRow { alias: "ultra_low_power", canonical: "ultra_low_power" },
    identity::AliasRow { alias: "ultra-low-power", canonical: "ultra_low_power" },
    identity::AliasRow { alias: "ultra", canonical: "ultra_low_power" },
    identity::AliasRow { alias: "edge", canonical: "ultra_low_power" },
    identity::AliasRow { alias: "low_power", canonical: "low_power" },
    identity::AliasRow { alias: "low-power", canonical: "low_power" },
    identity::AliasRow { alias: "low", canonical: "low_power" },
];

const POWER_TIER_FLAGS: &[(&str, (bool, bool))] = &[
    ("ultra_low_power", (true, true)),
    ("low_power", (true, false)),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PowerProfilePolicyRow {
    default_max_sessions_mb: Option<u64>,
    max_auto_archive_days: Option<u64>,
    max_global_retention_days: Option<u64>,
    max_subagent_retention_days: Option<u64>,
    clear_mcp_sources: bool,
}

const NO_POWER_OVERRIDES: PowerProfilePolicyRow = PowerProfilePolicyRow {
    default_max_sessions_mb: None,
    max_auto_archive_days: None,
    max_global_retention_days: None,
    max_subagent_retention_days: None,
    clear_mcp_sources: false,
};

// @table:decisions id=loader.power_profile_policy hit=unique object=PowerProfilePolicyRow
/// Fact order: `[max_sessions_mb_explicit, ultra_low_power, headless, low_power]`
const POWER_PROFILE_POLICY_TABLE: &[flag_lut::FlagRow<PowerProfilePolicyRow, 4>] = &[
    flag_lut::FlagRow {
        when: [flag_lut::NOT, flag_lut::IS, flag_lut::ANY, flag_lut::ANY],
        out: PowerProfilePolicyRow {
            default_max_sessions_mb: Some(DEFAULT_ULTRA_LOW_POWER_MAX_SESSIONS_MB),
            max_auto_archive_days: Some(1),
            max_global_retention_days: Some(2),
            max_subagent_retention_days: Some(1),
            clear_mcp_sources: true,
        },
    },
    flag_lut::FlagRow {
        when: [flag_lut::IS, flag_lut::IS, flag_lut::ANY, flag_lut::ANY],
        out: PowerProfilePolicyRow {
            default_max_sessions_mb: None,
            max_auto_archive_days: Some(1),
            max_global_retention_days: Some(2),
            max_subagent_retention_days: Some(1),
            clear_mcp_sources: true,
        },
    },
    flag_lut::FlagRow {
        when: [flag_lut::NOT, flag_lut::NOT, flag_lut::IS, flag_lut::ANY],
        out: PowerProfilePolicyRow {
            default_max_sessions_mb: Some(DEFAULT_HEADLESS_MAX_SESSIONS_MB),
            ..NO_POWER_OVERRIDES
        },
    },
    flag_lut::FlagRow {
        when: [flag_lut::NOT, flag_lut::NOT, flag_lut::NOT, flag_lut::IS],
        out: PowerProfilePolicyRow {
            default_max_sessions_mb: Some(DEFAULT_HEADLESS_MAX_SESSIONS_MB),
            ..NO_POWER_OVERRIDES
        },
    },
    flag_lut::FlagRow {
        when: [flag_lut::NOT, flag_lut::NOT, flag_lut::NOT, flag_lut::NOT],
        out: NO_POWER_OVERRIDES,
    },
    flag_lut::FlagRow {
        when: [flag_lut::IS, flag_lut::NOT, flag_lut::ANY, flag_lut::ANY],
        out: NO_POWER_OVERRIDES,
    },
];

struct ScalarConfigState {
    port: u16,
    host: String,
    headless: bool,
    low_power: bool,
    ultra_low_power: bool,
    low_power_max_concurrency: Option<usize>,
    low_power_memory_soft_limit_mb: Option<u64>,
    low_power_cpu_soft_limit_pct: Option<f64>,
    low_power_gpu_soft_limit_pct: Option<f64>,
    provider_probe_enabled: bool,
    provider_probe_interval_secs: u64,
    global_fallback_providers: Vec<String>,
    ceo_url: Option<String>,
    advertise_url: Option<String>,
    max_sessions_mb: u64,
    max_sessions_mb_explicit: bool,
    auto_archive_after_days: u64,
    subagent_session_retention_days: u64,
    global_session_retention_days: u64,
    sessions_backup_dir: Option<PathBuf>,
    playground_dir: PathBuf,
    max_concurrent_tasks: usize,
    stop_timeout_ms: u64,
    memory_audit_trigger_mode: ha_types::MemoryAuditTriggerMode,
    context_window_tokens: usize,
    compact_threshold_percent: usize,
    checkpoint_interval_steps: usize,
    compact_keep_recent_steps: usize,
    default_project_high_concurrency: bool,
    default_project_max_concurrency: usize,
    default_project_berserk_mode: bool,
    sandbox: SandboxConfig,
    provider_mode: String,
    default_provider_id: Option<String>,
    default_model_id: Option<String>,
    default_fallback_provider_id: Option<String>,
    default_fallback_model_id: Option<String>,
    rcc_base_url: String,
    model: String,
    protocol: ProviderProtocol,
    timeout_ms: u64,
}

fn parse_env_bool_true(raw: &str) -> bool {
    ha_types::is_truthy_flag(raw)
}

fn parse_env_bool_not_false(raw: &str) -> bool {
    ha_types::parse_bool_flag(raw) != Some(false)
}

fn val_as_str(v: &Value) -> Option<&str> {
    parse_gate::first_non_empty(&[v.as_str()])
}

fn val_as_u64(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
}

fn val_as_usize(v: &Value) -> Option<usize> {
    val_as_u64(v).and_then(|n| usize::try_from(n).ok())
}

fn val_as_f64(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_u64().map(|u| u as f64))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
}

fn val_as_bool(v: &Value, default_true_mode: bool) -> Option<bool> {
    v.as_bool().or_else(|| {
        v.as_str().map(|s| {
            if default_true_mode {
                parse_env_bool_not_false(s)
            } else {
                parse_env_bool_true(s)
            }
        })
    })
}

fn normalize_url_opt(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

struct ScalarConfigSpec {
    env_keys: &'static [&'static str],
    toml_sections: &'static [&'static str],
    toml_keys: &'static [&'static str],
    apply_val: fn(&mut ScalarConfigState, &Value, &Path),
    apply_ov: fn(&mut ScalarConfigState, &ConfigOverrides),
}

const NO_OV: fn(&mut ScalarConfigState, &ConfigOverrides) = |_, _| {};

const fn cfg_row(
    env_keys: &'static [&'static str],
    toml_sections: &'static [&'static str],
    toml_keys: &'static [&'static str],
    apply_val: fn(&mut ScalarConfigState, &Value, &Path),
    apply_ov: fn(&mut ScalarConfigState, &ConfigOverrides),
) -> ScalarConfigSpec {
    ScalarConfigSpec { env_keys, toml_sections, toml_keys, apply_val, apply_ov }
}

const KERNEL_SCALAR_CONFIG_TABLE: &[ScalarConfigSpec] = &[
    cfg_row(&[], &["serve", "server"], &["port"],
        |s, v, _| if let Some(p) = val_as_u64(v).and_then(|n| u16::try_from(n).ok()) { s.port = p; },
        |s, ov| if let Some(p) = ov.port { s.port = p; }),
    cfg_row(&[], &["serve", "server"], &["host"],
        |s, v, _| if let Some(h) = val_as_str(v) { s.host = h.to_string(); },
        |s, ov| if let Some(ref h) = ov.host { s.host = h.clone(); }),
    cfg_row(&["HUMANAGENT_HEADLESS"], &["serve", "server"], &["headless"],
        |s, v, _| if let Some(b) = val_as_bool(v, false) { s.headless = b; },
        |s, ov| if let Some(b) = ov.headless { s.headless = b; }),
    cfg_row(&["HUMANAGENT_LOW_POWER"], &["serve", "server"], &["low_power", "lowPower"],
        |s, v, _| if let Some(b) = val_as_bool(v, false) { s.low_power = b; }, NO_OV),
    cfg_row(&["HUMANAGENT_ULTRA_LOW_POWER"], &["serve", "server"], &["ultra_low_power", "ultraLowPower"],
        |s, v, _| if let Some(b) = val_as_bool(v, false) { s.ultra_low_power = b; if b { s.low_power = true; } },
        |s, ov| if let Some(b) = ov.ultra_low_power { s.ultra_low_power = b; if b { s.low_power = true; } }),
    cfg_row(&[], &["power", "low_power"], &["tier", "mode"],
        |s, v, _| {
            if let Some((low, ultra)) = val_as_str(v)
                .and_then(|raw| identity::canonical_key(raw, POWER_TIER_ALIASES).ok())
                .and_then(|canon| lut::lookup_value(POWER_TIER_FLAGS, &canon.as_str()).ok().flatten())
            {
                s.low_power = s.low_power || low;
                s.ultra_low_power = s.ultra_low_power || ultra;
            }
        }, NO_OV),
    cfg_row(&[], &["power", "low_power"], &["enabled", "low_power"],
        |s, v, _| if let Some(b) = val_as_bool(v, false) { s.low_power = b; },
        |s, ov| if let Some(b) = ov.low_power { s.low_power = b; }),
    cfg_row(&["HUMANAGENT_LOW_POWER_MAX_CONCURRENCY"], &["power", "low_power"],
        &["max_concurrent_tasks", "maxConcurrentTasks", "max_concurrency"],
        |s, v, _| if let Some(n) = val_as_usize(v).filter(|&n| n >= 1) { s.low_power_max_concurrency = Some(n); },
        |s, ov| if let Some(n) = ov.low_power_max_concurrency { s.low_power_max_concurrency = Some(n); }),
    cfg_row(&["HUMANAGENT_LOW_POWER_MEMORY_MB"], &["power", "low_power"],
        &["memory_soft_limit_mb", "memorySoftLimitMb"],
        |s, v, _| if let Some(n) = val_as_u64(v).filter(|&n| n >= 64) { s.low_power_memory_soft_limit_mb = Some(n); },
        |s, ov| if let Some(n) = ov.low_power_memory_soft_limit_mb { s.low_power_memory_soft_limit_mb = Some(n); }),
    cfg_row(&[], &["power", "low_power"], &["cpu_soft_limit_pct", "cpuSoftLimitPct"],
        |s, v, _| if let Some(f) = val_as_f64(v) { s.low_power_cpu_soft_limit_pct = Some(f); }, NO_OV),
    cfg_row(&[], &["power", "low_power"], &["gpu_soft_limit_pct", "gpuSoftLimitPct"],
        |s, v, _| if let Some(f) = val_as_f64(v) { s.low_power_gpu_soft_limit_pct = Some(f); }, NO_OV),
    cfg_row(&["HUMANAGENT_PROVIDER_PROBE"], &["provider_health", "providerHealth"], &["enabled"],
        |s, v, _| if let Some(b) = val_as_bool(v, true) { s.provider_probe_enabled = b; }, NO_OV),
    cfg_row(&["HUMANAGENT_PROVIDER_PROBE_INTERVAL_SECS"], &["provider_health", "providerHealth"],
        &["interval_secs", "intervalSecs"],
        |s, v, _| if let Some(n) = val_as_u64(v).filter(|&n| n >= 15) { s.provider_probe_interval_secs = n; }, NO_OV),
    cfg_row(&[], &["provider_health", "providerHealth"], &["fallback_providers", "fallbackProviders"],
        |s, v, _| if let Value::Array(arr) = v {
            s.global_fallback_providers = arr.iter()
                .filter_map(|x| x.as_str().map(str::trim).filter(|t| !t.is_empty()).map(ToString::to_string))
                .collect();
        }, NO_OV),
    cfg_row(&["HUMANAGENT_CEO_URL"], &["cluster"], &["ceoUrl", "ceo_url"],
        |s, v, _| if let Some(u) = val_as_str(v).and_then(normalize_url_opt) { s.ceo_url = Some(u); },
        |s, ov| if let Some(ref u) = ov.ceo_url { s.ceo_url = normalize_url_opt(u); }),
    cfg_row(&["HUMANAGENT_ADVERTISE_URL"], &["cluster"], &["advertiseUrl", "advertise_url"],
        |s, v, _| if let Some(u) = val_as_str(v).and_then(normalize_url_opt) { s.advertise_url = Some(u); },
        |s, ov| if let Some(ref u) = ov.advertise_url { s.advertise_url = normalize_url_opt(u); }),
    cfg_row(&["HUMANAGENT_MAX_SESSIONS_MB"], &["storage", "retention"], &["max_sessions_mb", "maxSessionsMb"],
        |s, v, _| if let Some(n) = val_as_u64(v) { s.max_sessions_mb = n; s.max_sessions_mb_explicit = true; },
        |s, ov| if let Some(m) = ov.max_sessions_mb { s.max_sessions_mb = m; s.max_sessions_mb_explicit = true; }),
    cfg_row(&["HUMANAGENT_AUTO_ARCHIVE_DAYS"], &["storage", "retention"], &["auto_archive_after_days", "autoArchiveAfterDays"],
        |s, v, _| if let Some(n) = val_as_u64(v) { s.auto_archive_after_days = n; },
        |s, ov| if let Some(d) = ov.auto_archive_after_days { s.auto_archive_after_days = d; }),
    cfg_row(&["HUMANAGENT_SUBAGENT_RETENTION_DAYS"], &["storage", "retention"], &["subagent_session_retention_days", "subagentSessionRetentionDays"],
        |s, v, _| if let Some(n) = val_as_u64(v) { s.subagent_session_retention_days = n; },
        |s, ov| if let Some(d) = ov.subagent_session_retention_days { s.subagent_session_retention_days = d; }),
    cfg_row(&["HUMANAGENT_GLOBAL_RETENTION_DAYS"], &["storage", "retention"], &["global_session_retention_days", "globalSessionRetentionDays"],
        |s, v, _| if let Some(n) = val_as_u64(v) { s.global_session_retention_days = n; },
        |s, ov| if let Some(d) = ov.global_session_retention_days { s.global_session_retention_days = d; }),
    cfg_row(&["HUMANAGENT_SESSIONS_BACKUP_DIR"], &["storage", "retention"], &["sessions_backup_dir", "sessionsBackupDir"],
        |s, v, home| if let Some(d) = val_as_str(v) { s.sessions_backup_dir = Some(expand_home_path(d, home)); },
        |s, ov| if let Some(ref dir) = ov.sessions_backup_dir { s.sessions_backup_dir = Some(dir.clone()); }),
    cfg_row(&["HUMANAGENT_PLAYGROUND_DIR", "HA_PLAYGROUND_DIR"], &["storage", "retention"], &["playground_dir", "playgroundDir"],
        |s, v, home| if let Some(d) = val_as_str(v) { s.playground_dir = expand_home_path(d, home); },
        |s, ov| if let Some(ref dir) = ov.playground_dir { s.playground_dir = dir.clone(); }),
    cfg_row(&[], &["execution", ""], &["max_concurrency", "maxConcurrentTasks"],
        |s, v, _| if let Some(n) = val_as_usize(v).filter(|&n| n >= 1) { s.max_concurrent_tasks = n; }, NO_OV),
    cfg_row(&[], &["execution", ""], &["stop_timeout_ms", "stopTimeoutMs"],
        |s, v, _| if let Some(n) = val_as_u64(v).filter(|&n| n >= 50) { s.stop_timeout_ms = n; },
        |s, ov| if let Some(n) = ov.stop_timeout_ms { s.stop_timeout_ms = n; }),
    cfg_row(&[], &["memory", "execution", ""], &["memory_audit_trigger_mode", "memoryAuditTriggerMode"],
        |s, v, _| if let Some(raw) = val_as_str(v) {
            match raw.trim().to_ascii_lowercase().as_str() {
                "daily" => s.memory_audit_trigger_mode = ha_types::MemoryAuditTriggerMode::Daily,
                "per_task" | "per-task" => s.memory_audit_trigger_mode = ha_types::MemoryAuditTriggerMode::PerTask,
                _ => {}
            }
        },
        |s, ov| if let Some(m) = ov.memory_audit_trigger_mode { s.memory_audit_trigger_mode = m; }),
    cfg_row(&[], &["execution", ""], &["context_window_tokens", "contextWindowTokens"],
        |s, v, _| if let Some(w) = val_as_usize(v).filter(|&w| w >= 16_384) { s.context_window_tokens = w; }, NO_OV),
    cfg_row(&[], &["execution", ""], &["compact_threshold_percent", "compactThresholdPercent"],
        |s, v, _| if let Some(p) = val_as_usize(v) { s.compact_threshold_percent = p.clamp(50, 95); }, NO_OV),
    cfg_row(&[], &["execution", ""], &["checkpoint_interval_steps", "checkpointIntervalSteps"],
        |s, v, _| if let Some(n) = val_as_usize(v) { s.checkpoint_interval_steps = n; }, NO_OV),
    cfg_row(&[], &["execution", ""], &["compact_keep_recent_steps", "compactKeepRecentSteps"],
        |s, v, _| if let Some(n) = val_as_usize(v) { s.compact_keep_recent_steps = n; }, NO_OV),
    cfg_row(&[], &["execution"], &["default_high_concurrency", "high_concurrency"],
        |s, v, _| if let Some(b) = val_as_bool(v, false) { s.default_project_high_concurrency = b; }, NO_OV),
    cfg_row(&[], &["execution"], &["default_project_max_concurrency", "project_max_concurrency"],
        |s, v, _| if let Some(n) = val_as_usize(v).filter(|&n| n >= 1) { s.default_project_max_concurrency = n.min(s.max_concurrent_tasks); }, NO_OV),
    cfg_row(&[], &["execution"], &["default_berserk_mode", "default_project_berserk_mode", "berserk_mode"],
        |s, v, _| if let Some(b) = val_as_bool(v, false) { s.default_project_berserk_mode = b; }, NO_OV),
    cfg_row(&[], &["sandbox"], &["mode"],
        |s, v, _| if let Some(m) = val_as_str(v) {
            if let Some(mode) = pipeline_runtime::operators::lut::lookup_value(SANDBOX_MODE_TABLE, &m)
                .expect("SANDBOX_MODE_TABLE must be conflict-free")
            { s.sandbox.mode = mode; }
        }, NO_OV),
    cfg_row(&[], &["sandbox"], &["network"],
        |s, v, _| if let Some(b) = val_as_bool(v, false) { s.sandbox.network = b; }, NO_OV),
    cfg_row(&[], &["sandbox"], &["allowEnvKeys"],
        |s, v, _| if let Some(keys) = val_as_str(v) {
            s.sandbox.allow_env_keys = keys.split(',').map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).collect();
        }, NO_OV),
    cfg_row(&[], &["provider"], &["provider", "mode"],
        |s, v, _| if let Some(m) = val_as_str(v).filter(|&m| m == "fake" || m == "rcc") { s.provider_mode = m.to_string(); },
        |s, ov| if let Some(p) = ov.provider.as_ref().filter(|p| p.as_str() == "fake" || p.as_str() == "rcc") { s.provider_mode = p.clone(); }),
    cfg_row(&[], &["provider"], &["defaultProvider", "default_provider"],
        |s, v, _| if let Some(dp) = val_as_str(v) { s.default_provider_id = Some(dp.to_string()); }, NO_OV),
    cfg_row(&[], &["provider"], &["defaultModel", "default_model"],
        |s, v, _| if let Some(dm) = val_as_str(v) { s.default_model_id = Some(dm.to_string()); }, NO_OV),
    cfg_row(&[], &["provider"], &["defaultFallbackProvider", "default_fallback_provider"],
        |s, v, _| if let Some(dfp) = val_as_str(v) { s.default_fallback_provider_id = Some(dfp.to_string()); }, NO_OV),
    cfg_row(&[], &["provider"], &["defaultFallbackModel", "default_fallback_model"],
        |s, v, _| if let Some(dfm) = val_as_str(v) { s.default_fallback_model_id = Some(dfm.to_string()); }, NO_OV),
    cfg_row(&[], &["provider"], &["baseUrl"],
        |s, v, _| if let Some(u) = val_as_str(v) { s.rcc_base_url = u.to_string(); },
        |s, ov| if let Some(ref u) = ov.rcc_base_url { s.rcc_base_url = u.clone(); }),
    cfg_row(&[], &["provider"], &["model"],
        |s, v, _| if let Some(m) = val_as_str(v) { s.model = m.to_string(); },
        |s, ov| if let Some(ref m) = ov.model { s.model = m.clone(); }),
    cfg_row(&[], &["provider"], &["protocol"],
        |s, v, _| if let Some(p) = val_as_str(v).and_then(ProviderProtocol::parse_wire) {
            s.protocol = p;
        }, NO_OV),
    cfg_row(&[], &["provider"], &["timeoutMs"],
        |s, v, _| if let Some(t) = val_as_u64(v).filter(|&t| t > 0) { s.timeout_ms = t; }, NO_OV),
];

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
        .clone()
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

    let mut st = ScalarConfigState {
        port: 10_086,
        host: "127.0.0.1".to_string(),
        headless: false,
        low_power: false,
        ultra_low_power: false,
        low_power_max_concurrency: None,
        low_power_memory_soft_limit_mb: None,
        low_power_cpu_soft_limit_pct: None,
        low_power_gpu_soft_limit_pct: None,
        provider_probe_enabled: false,
        provider_probe_interval_secs: 0,
        global_fallback_providers: Vec::new(),
        ceo_url: None,
        advertise_url: None,
        max_sessions_mb: DEFAULT_MAX_SESSIONS_MB,
        max_sessions_mb_explicit: false,
        auto_archive_after_days: DEFAULT_AUTO_ARCHIVE_AFTER_DAYS,
        subagent_session_retention_days: DEFAULT_SUBAGENT_SESSION_RETENTION_DAYS,
        global_session_retention_days: DEFAULT_GLOBAL_SESSION_RETENTION_DAYS,
        sessions_backup_dir: None,
        playground_dir: data_root.join("playground"),
        max_concurrent_tasks: DEFAULT_GLOBAL_MAX_CONCURRENCY,
        stop_timeout_ms: DEFAULT_STOP_TIMEOUT_MS,
        memory_audit_trigger_mode: ha_types::MemoryAuditTriggerMode::Daily,
        context_window_tokens: DEFAULT_CONTEXT_WINDOW_TOKENS,
        compact_threshold_percent: DEFAULT_COMPACT_THRESHOLD_PERCENT,
        checkpoint_interval_steps: DEFAULT_CHECKPOINT_INTERVAL_STEPS,
        compact_keep_recent_steps: DEFAULT_COMPACT_KEEP_RECENT_STEPS,
        default_project_high_concurrency: DEFAULT_PROJECT_HIGH_CONCURRENCY,
        default_project_max_concurrency: DEFAULT_PROJECT_MAX_CONCURRENCY,
        default_project_berserk_mode: DEFAULT_PROJECT_BERSERK_MODE,
        sandbox: SandboxConfig::default(),
        provider_mode: "rcc".to_string(),
        default_provider_id: None,
        default_model_id: None,
        default_fallback_provider_id: None,
        default_fallback_model_id: None,
        rcc_base_url: String::new(),
        model: String::new(),
        protocol: ProviderProtocol::Responses,
        timeout_ms: 120_000,
    };

    // Phase 1: Environment defaults via `KERNEL_SCALAR_CONFIG_TABLE`
    for spec in KERNEL_SCALAR_CONFIG_TABLE {
        if let Some(raw) = spec.env_keys.iter().find_map(|k| std::env::var(k).ok()) {
            (spec.apply_val)(&mut st, &Value::String(raw), &home);
        }
    }

    if let Ok(raw) = fs::read_to_string(data_root.join("internal.toml")) {
        let internal = parse_simple_toml(&raw);
        for (key, slot) in [
            ("agentCwd", &mut agent_cwd),
            ("sessionRoot", &mut session_root),
            ("pluginManifest", &mut plugin_manifest),
        ] {
            if let Some(s) = internal.get(key).and_then(|v| v.as_str()) {
                *slot = expand_home_path(s, &home);
            }
        }
    }
    ensure_default_control_layout(&data_root, &session_root, &logs_root);

    let mut project_concurrency = BTreeMap::<String, ProjectConcurrencyConfig>::new();
    let mut named_providers = BTreeMap::<String, ModelEndpointConfig>::new();
    let mut provider_pool = BTreeMap::<String, ProviderPoolEntry>::new();
    let mut subagent_defaults = BTreeMap::<String, SubagentDefaultConfig>::new();
    let mut project_provider_overrides =
        BTreeMap::<String, ProjectProviderOverrideConfig>::new();
    let mut image_generation = ImageGenerationConfig::default();
    let mut safe_backup_provider = SafeBackupProviderConfig::default();
    let mut mcp_sources = crate::mcp::default_mcp_sources();

    // Phase 2: TOML sections via `KERNEL_SCALAR_CONFIG_TABLE`
    let explicit_config_path = ov
        .config_path
        .clone()
        .or_else(|| std::env::var("HUMANAGENT_CONFIG").ok().map(|s| expand_home_path(&s, &home)));
    let config_toml_path = explicit_config_path
        .clone()
        .unwrap_or_else(|| data_root.join("config.toml"));
    if let Ok(raw) = fs::read_to_string(&config_toml_path) {
        let toml = parse_simple_toml(&raw);
        for spec in KERNEL_SCALAR_CONFIG_TABLE {
            for &sec_name in spec.toml_sections {
                if sec_name.is_empty() {
                    if let Some(val) = spec.toml_keys.iter().find_map(|&k| toml.get(k)) {
                        (spec.apply_val)(&mut st, val, &home);
                    }
                } else if let Some(Value::Object(sec)) = toml.get(sec_name) {
                    if let Some(val) = spec.toml_keys.iter().find_map(|&k| sec.get(k)) {
                        (spec.apply_val)(&mut st, val, &home);
                    }
                    break;
                }
            }
        }

        if let Some(Value::Object(sec)) = toml
            .get("image_generation")
            .or_else(|| toml.get("imageGeneration"))
        {
            if let Some(raw_dir) = sec
                .get("outputDir")
                .or_else(|| sec.get("output_dir"))
                .and_then(val_as_str)
            {
                image_generation.output_dir = Some(expand_home_path(raw_dir, &home));
            }
            if let Some(auto) = sec
                .get("autoDeliverToMobile")
                .or_else(|| sec.get("auto_deliver_to_mobile"))
                .and_then(Value::as_bool)
            {
                image_generation.auto_deliver_to_mobile = auto;
            }
            if let Some(sz) = sec
                .get("defaultSize")
                .or_else(|| sec.get("default_size"))
                .and_then(val_as_str)
            {
                image_generation.default_size = Some(sz.to_string());
            }
            if let Some(q) = sec
                .get("defaultQuality")
                .or_else(|| sec.get("default_quality"))
                .and_then(val_as_str)
            {
                image_generation.default_quality = Some(q.to_string());
            }
        }
        for (sec_name, sec_val) in &toml {
            if let Some(pid) = sec_name
                .strip_prefix("image_generation.providers.")
                .or_else(|| sec_name.strip_prefix("imageGeneration.providers."))
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Some(proto) = sec_val
                    .as_object()
                    .and_then(|m| m.get("protocol"))
                    .and_then(val_as_str)
                {
                    image_generation
                        .provider_protocols
                        .insert(pid.to_string(), proto.to_string());
                }
            } else if sec_name == "image_generation.providerProtocols"
                || sec_name == "image_generation.provider_protocols"
            {
                if let Some(map) = sec_val.as_object() {
                    for (pid, v) in map {
                        if let Some(proto) = val_as_str(v) {
                            image_generation
                                .provider_protocols
                                .insert(pid.trim().to_string(), proto.to_string());
                        }
                    }
                }
            }
        }

        if let Some(Value::Object(sec)) = toml
            .get("safe_backup_provider")
            .or_else(|| toml.get("safeBackupProvider"))
        {
            if let Some(v) = sec
                .get("providerId")
                .or_else(|| sec.get("provider_id"))
                .and_then(val_as_str)
            {
                safe_backup_provider.provider_id = Some(v.to_string());
            }
            if let Some(v) = sec
                .get("baseUrl")
                .or_else(|| sec.get("base_url"))
                .and_then(val_as_str)
            {
                safe_backup_provider.base_url = Some(v.to_string());
            }
            if let Some(v) = sec.get("protocol").and_then(val_as_str) {
                safe_backup_provider.protocol = Some(v.to_string());
            }
            if let Some(v) = sec.get("model").and_then(val_as_str) {
                safe_backup_provider.model = Some(v.to_string());
            }
            if let Some(v) = sec
                .get("apiKey")
                .or_else(|| sec.get("api_key"))
                .and_then(val_as_str)
            {
                safe_backup_provider.api_key = Some(v.to_string());
            }
            if let Some(v) = sec.get("label").and_then(val_as_str) {
                safe_backup_provider.label = Some(v.to_string());
            }
            if let Some(v) = sec
                .get("maxTokens")
                .or_else(|| sec.get("max_tokens"))
                .and_then(val_as_u64)
                .filter(|&n| n > 0)
            {
                safe_backup_provider.max_tokens = Some(v);
            }
        }

        if let Some(mcp_sec) = toml.get("mcp").and_then(Value::as_object) {
            if let Some(arr) = mcp_sec.get("sources").and_then(Value::as_array) {
                let parsed: Vec<String> = arr
                    .iter()
                    .filter_map(val_as_str)
                    .map(|s| s.to_string())
                    .collect();
                if !parsed.is_empty() {
                    mcp_sources = parsed;
                }
            }
        } else if let Some(arr) = toml.get("mcp_sources").and_then(Value::as_array) {
            let parsed: Vec<String> = arr
                .iter()
                .filter_map(val_as_str)
                .map(|s| s.to_string())
                .collect();
            if !parsed.is_empty() {
                mcp_sources = parsed;
            }
        }

        load_provider_sections(
            &toml,
            st.protocol,
            &st.rcc_base_url,
            &st.model,
            st.timeout_ms,
            st.default_project_high_concurrency,
            st.default_project_max_concurrency,
            st.default_project_berserk_mode,
            st.max_concurrent_tasks,
            &mut named_providers,
            &mut provider_pool,
            &mut subagent_defaults,
            &mut project_concurrency,
            &mut project_provider_overrides,
        );
    }

    // Read-only RCC ~/.rcc/config.json defaultModel probe when no explicit override is set
    if ov.model.is_none() && std::env::var("HUMANAGENT_MODEL").is_err() {
        if let Ok(raw) = fs::read_to_string(home.join(".rcc").join("config.json")) {
            if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&raw) {
                if let Some(m) = obj.get("defaultModel").and_then(val_as_str) {
                    st.model = m.to_string();
                }
            }
        }
    }

    // Phase 3: Explicit CLI / caller `ConfigOverrides` via `KERNEL_SCALAR_CONFIG_TABLE`
    for spec in KERNEL_SCALAR_CONFIG_TABLE {
        (spec.apply_ov)(&mut st, &ov);
    }
    let power_profile = flag_lut::FlagRowPolicy {
        rules: POWER_PROFILE_POLICY_TABLE,
    }
    .decide([
        st.max_sessions_mb_explicit,
        st.ultra_low_power,
        st.headless,
        st.low_power,
    ])
    .expect("POWER_PROFILE_POLICY_TABLE must be disjoint and exhaustive");
    st.max_sessions_mb = power_profile
        .default_max_sessions_mb
        .unwrap_or(st.max_sessions_mb);
    st.auto_archive_after_days = power_profile
        .max_auto_archive_days
        .map_or(st.auto_archive_after_days, |cap| {
            st.auto_archive_after_days.min(cap)
        });
    st.global_session_retention_days = power_profile
        .max_global_retention_days
        .map_or(st.global_session_retention_days, |cap| {
            st.global_session_retention_days.min(cap)
        });
    st.subagent_session_retention_days = power_profile
        .max_subagent_retention_days
        .map_or(st.subagent_session_retention_days, |cap| {
            st.subagent_session_retention_days.min(cap)
        });
    // Fail-Closed: disable external MCP auto-import in ultra-low-power mode.
    mcp_sources.truncate(mux::mux2(
        power_profile.clear_mcp_sources,
        0,
        mcp_sources.len(),
    ));

    if let Some(v) = std::env::var("HUMANAGENT_SAFE_BACKUP_PROVIDER")
        .ok()
        .as_deref()
        .and_then(|s| parse_gate::first_non_empty(&[Some(s)]))
    {
        safe_backup_provider.provider_id = Some(v.to_string());
    }
    if let Some(v) = std::env::var("HUMANAGENT_SAFE_BACKUP_BASE_URL")
        .ok()
        .as_deref()
        .and_then(|s| parse_gate::first_non_empty(&[Some(s)]))
    {
        safe_backup_provider.base_url = Some(v.to_string());
    }
    if let Some(v) = std::env::var("HUMANAGENT_SAFE_BACKUP_MODEL")
        .ok()
        .as_deref()
        .and_then(|s| parse_gate::first_non_empty(&[Some(s)]))
    {
        safe_backup_provider.model = Some(v.to_string());
    }
    if let Some(v) = std::env::var("HUMANAGENT_SAFE_BACKUP_PROTOCOL")
        .ok()
        .as_deref()
        .and_then(|s| parse_gate::first_non_empty(&[Some(s)]))
    {
        safe_backup_provider.protocol = Some(v.to_string());
    }

    if !safe_backup_provider.is_empty() {
        let pid = safe_backup_provider
            .provider_id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "safe-backup".to_string());
        safe_backup_provider.provider_id = Some(pid.clone());
        if let Some(existing) = provider_pool.get(&pid) {
            if safe_backup_provider.base_url.is_none() {
                safe_backup_provider.base_url = existing.base_url.clone();
            }
            if safe_backup_provider.protocol.is_none() {
                safe_backup_provider.protocol = existing.protocol.clone();
            }
            if safe_backup_provider.model.is_none() {
                safe_backup_provider.model = existing.model.clone();
            }
            if safe_backup_provider.api_key.is_none() {
                safe_backup_provider.api_key = existing.api_key.clone();
            }
            if safe_backup_provider.label.is_none() {
                safe_backup_provider.label = existing.label.clone();
            }
            if safe_backup_provider.max_tokens.is_none() {
                safe_backup_provider.max_tokens = Some(existing.max_tokens);
            }
        } else if let Some(ref base_url) = safe_backup_provider.base_url {
            let model_opt = safe_backup_provider.model.clone();
            let models = model_opt.clone().into_iter().collect::<Vec<_>>();
            provider_pool.insert(
                pid.clone(),
                ProviderPoolEntry {
                    id: pid.clone(),
                    kind: "http".to_string(),
                    label: safe_backup_provider
                        .label
                        .clone()
                        .or_else(|| Some("Safe Backup Provider".to_string())),
                    enabled: true,
                    protocol: safe_backup_provider
                        .protocol
                        .clone()
                        .or_else(|| Some("responses".to_string())),
                    base_url: Some(base_url.clone()),
                    api_key: safe_backup_provider.api_key.clone(),
                    profile: None,
                    model: model_opt,
                    models,
                    headers: BTreeMap::new(),
                    effort: None,
                    prompt_mode: None,
                    custom_system_prompt: None,
                    timeout_ms: None,
                    first_response_timeout_ms: DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
                    max_tokens: safe_backup_provider
                        .max_tokens
                        .unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS),
                    send_prompt_cache_key: None,
                    prompt_cache_retention: None,
                    anthropic_cache_ttl: None,
                },
            );
        }
        if let Some(tag) = safe_backup_provider.summary_tag() {
            if !st.global_fallback_providers.iter().any(|x| x == &tag) {
                st.global_fallback_providers.push(tag);
            }
        }
        if st.default_fallback_provider_id.is_none() {
            st.default_fallback_provider_id = Some(pid);
        }
        if st.default_fallback_model_id.is_none() {
            st.default_fallback_model_id = safe_backup_provider.model.clone();
        }
    }

    let mut default_endpoint = ModelEndpointConfig {
        protocol: st.protocol,
        base_url: st.rcc_base_url,
        api_key: None,
        model: st.model,
        timeout_ms: Some(st.timeout_ms),
        first_response_timeout_ms: crate::schema::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
        max_tokens: crate::schema::DEFAULT_MAX_OUTPUT_TOKENS,
        extra_headers: BTreeMap::new(),
        reasoning_effort: None,
        send_prompt_cache_key: None,
        prompt_cache_retention: None,
        anthropic_cache_ttl: None,
    };
    let providers = hydrate_providers(
        &mut default_endpoint,
        &st.default_provider_id,
        &st.default_model_id,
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

    KernelRuntimeConfig {
        data_root,
        agent_cwd,
        session_root,
        logs_root,
        plugin_manifest,
        port: st.port,
        host: st.host,
        headless: st.headless,
        low_power: st.low_power,
        ultra_low_power: st.ultra_low_power,
        low_power_max_concurrency: st.low_power_max_concurrency,
        low_power_memory_soft_limit_mb: st.low_power_memory_soft_limit_mb,
        low_power_cpu_soft_limit_pct: st.low_power_cpu_soft_limit_pct,
        low_power_gpu_soft_limit_pct: st.low_power_gpu_soft_limit_pct,
        cli_low_power_override: ov.low_power,
        cli_ultra_low_power_override: ov.ultra_low_power,
        config_path: explicit_config_path,
        provider_probe_enabled: st.provider_probe_enabled,
        provider_probe_interval_secs: st.provider_probe_interval_secs,
        global_fallback_providers: st.global_fallback_providers,
        ceo_url: st.ceo_url,
        advertise_url: st.advertise_url,
        max_sessions_mb: st.max_sessions_mb,
        auto_archive_after_days: st.auto_archive_after_days,
        subagent_session_retention_days: st.subagent_session_retention_days,
        global_session_retention_days: st.global_session_retention_days,
        sessions_backup_dir: st.sessions_backup_dir,
        playground_dir: st.playground_dir,
        max_concurrent_tasks: st.max_concurrent_tasks,
        stop_timeout_ms: st.stop_timeout_ms,
        memory_audit_trigger_mode: st.memory_audit_trigger_mode,
        context_window_tokens: st.context_window_tokens,
        compact_threshold_percent: st.compact_threshold_percent,
        checkpoint_interval_steps: st.checkpoint_interval_steps,
        compact_keep_recent_steps: st.compact_keep_recent_steps,
        default_project_high_concurrency: st.default_project_high_concurrency,
        default_project_max_concurrency: st
            .default_project_max_concurrency
            .min(st.max_concurrent_tasks),
        default_project_berserk_mode: st.default_project_berserk_mode,
        project_concurrency,
        sandbox: st.sandbox,
        provider_mode: st.provider_mode,
        default_provider_id: st.default_provider_id,
        default_model_id: st.default_model_id,
        default_fallback_provider_id: st.default_fallback_provider_id,
        default_fallback_model_id: st.default_fallback_model_id,
        default_endpoint,
        endpoints,
        providers,
        provider_pool,
        subagent_defaults,
        project_provider_overrides,
        image_generation,
        safe_backup_provider,
        mcp_sources,
    }
}
