use serde::{Deserialize, Serialize};

pub const DEFAULT_LOW_POWER_MAX_CONCURRENCY: usize = 2;
pub const DEFAULT_LOW_POWER_MEMORY_SOFT_LIMIT_MB: u64 = 512;
pub const DEFAULT_LOW_POWER_CPU_SOFT_LIMIT_PCT: f64 = 80.0;
pub const DEFAULT_LOW_POWER_GPU_SOFT_LIMIT_PCT: f64 = 85.0;
pub const DEFAULT_KEEP_ALIVE_HEARTBEAT_MS: u64 = 15_000;
pub const DEFAULT_ULTRA_LOW_POWER_HEARTBEAT_MS: u64 = 60_000;
pub const SMALL_EDGE_MAX_CPU_CORES: usize = 4;
pub const SMALL_EDGE_MAX_MEMORY_MB_EXCLUSIVE: u64 = 8_192;

/// Host hardware class distinguishing constrained edge/small machines from multi-core desktops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostHardwareClass {
    SmallEdge,
    DesktopMultiCore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostHardwareClassPolicy {
    pub class: HostHardwareClass,
    pub allow_auto_low_power: bool,
    pub allow_low_power_throttle: bool,
}

// @table:decisions object=HostHardwareClassPolicy module=system_metrics_op
pub const HOST_HARDWARE_CLASS_POLICY_TABLE: &[HostHardwareClassPolicy] = &[
    HostHardwareClassPolicy {
        class: HostHardwareClass::SmallEdge,
        allow_auto_low_power: true,
        allow_low_power_throttle: true,
    },
    HostHardwareClassPolicy {
        class: HostHardwareClass::DesktopMultiCore,
        allow_auto_low_power: false,
        allow_low_power_throttle: false,
    },
];

/// Classifies a host strictly from core count and total RAM (`<= 4 cores || < 8 GB` => `SmallEdge`).
/// Unknown (`0` cores or `0` MB) conservatively classifies as `SmallEdge` only when explicitly
/// constrained; when both are `0` (synthetic test snapshot without hardware fields), returns
/// `SmallEdge` so unit tests that omit hardware fields keep testing the throttling rules.
pub fn classify_host_hardware_class(cpu_cores: usize, memory_total_mb: u64) -> HostHardwareClass {
    if cpu_cores > SMALL_EDGE_MAX_CPU_CORES && memory_total_mb >= SMALL_EDGE_MAX_MEMORY_MB_EXCLUSIVE
    {
        HostHardwareClass::DesktopMultiCore
    } else if cpu_cores > SMALL_EDGE_MAX_CPU_CORES && memory_total_mb == 0 {
        HostHardwareClass::DesktopMultiCore
    } else {
        HostHardwareClass::SmallEdge
    }
}

pub fn resolve_host_hardware_class_policy(class: HostHardwareClass) -> HostHardwareClassPolicy {
    *appsdk_table_engine::find_rule(HOST_HARDWARE_CLASS_POLICY_TABLE, |row| row.class == class)
        .expect("HOST_HARDWARE_CLASS_POLICY_TABLE must be conflict-free")
        .expect("HOST_HARDWARE_CLASS_POLICY_TABLE must cover every HostHardwareClass variant")
}

/// Returns true only for small/constrained machines allowed to engage low-power throttling.
pub fn is_small_machine_for_throttling(cpu_cores: usize, memory_total_mb: u64) -> bool {
    resolve_host_hardware_class_policy(classify_host_hardware_class(cpu_cores, memory_total_mb))
        .allow_low_power_throttle
}

/// Canonical 3-tier Power & Resource Governance profile selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PowerTier {
    #[default]
    Normal,
    LowPower,
    UltraLowPower,
}

// @table:protocols object=PowerTierAlias module=system_metrics_op dir=alias protocol=power-tier
const POWER_TIER_ALIAS_TABLE: &[(&str, PowerTier)] = &[
    ("normal", PowerTier::Normal),
    ("default", PowerTier::Normal),
    ("standard", PowerTier::Normal),
    ("low_power", PowerTier::LowPower),
    ("low-power", PowerTier::LowPower),
    ("lowpower", PowerTier::LowPower),
    ("low", PowerTier::LowPower),
    ("ultra_low_power", PowerTier::UltraLowPower),
    ("ultra-low-power", PowerTier::UltraLowPower),
    ("ultralowpower", PowerTier::UltraLowPower),
    ("ultra", PowerTier::UltraLowPower),
    ("edge", PowerTier::UltraLowPower),
];

impl PowerTier {
    pub fn parse_wire(raw: &str) -> Option<Self> {
        let normalized = raw.trim().to_ascii_lowercase();
        appsdk_table_engine::find_rule(POWER_TIER_ALIAS_TABLE, |row| row.0 == normalized.as_str())
            .expect("POWER_TIER_ALIAS_TABLE aliases must be unique")
            .map(|row| row.1)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::LowPower => "low_power",
            Self::UltraLowPower => "ultra_low_power",
        }
    }
}

/// Complete declarative resource budget & loop/plugin gating profile for each [`PowerTier`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerTierProfile {
    pub tier: PowerTier,
    pub label: &'static str,
    pub min_concurrency: usize,
    pub default_max_concurrency: usize,
    pub max_concurrency_ceiling: usize,
    pub tokio_worker_threads: usize,
    pub tokio_max_blocking_threads: usize,
    pub live_turn_cache_cap: usize,
    pub sse_replay_ring_capacity: usize,
    pub broadcast_channel_cap: usize,
    pub cluster_heartbeat_ms: u64,
    pub metrics_poll_idle_secs: u64,
    pub metrics_poll_active_secs: u64,
    pub enable_background_evolution: bool,
    pub enable_midnight_memory_consolidator: bool,
    pub enable_patrol_comparator: bool,
    pub enable_wifi_ota_auto_download: bool,
    pub enable_browser_bridge: bool,
    pub allow_peripheral_plugins: bool,
    pub daily_backup_retention_days: usize,
    pub default_max_sessions_mb: u64,
    pub default_auto_archive_days: u64,
    pub default_subagent_retention_days: u64,
    pub default_global_retention_days: u64,
    pub playground_tmp_max_mb: u64,
    pub allow_success_log_spills: bool,
    pub wasm_max_cached_tables: usize,
}

// @table:decisions object=PowerTierProfile module=system_metrics_op
pub const POWER_TIER_PROFILE_TABLE: &[PowerTierProfile] = &[
    PowerTierProfile {
        tier: PowerTier::Normal,
        label: "normal",
        min_concurrency: 1,
        default_max_concurrency: 32,
        max_concurrency_ceiling: 64,
        tokio_worker_threads: 4,
        tokio_max_blocking_threads: 24,
        live_turn_cache_cap: 16,
        sse_replay_ring_capacity: 2_048,
        broadcast_channel_cap: 512,
        cluster_heartbeat_ms: 15_000,
        metrics_poll_idle_secs: 5,
        metrics_poll_active_secs: 5,
        enable_background_evolution: true,
        enable_midnight_memory_consolidator: true,
        enable_patrol_comparator: true,
        enable_wifi_ota_auto_download: true,
        enable_browser_bridge: true,
        allow_peripheral_plugins: true,
        daily_backup_retention_days: 30,
        default_max_sessions_mb: 10_240,
        default_auto_archive_days: 7,
        default_subagent_retention_days: 1,
        default_global_retention_days: 7,
        playground_tmp_max_mb: 512,
        allow_success_log_spills: true,
        wasm_max_cached_tables: 32,
    },
    PowerTierProfile {
        tier: PowerTier::LowPower,
        label: "low-power",
        min_concurrency: 2,
        default_max_concurrency: 2,
        max_concurrency_ceiling: 4,
        tokio_worker_threads: 2,
        tokio_max_blocking_threads: 4,
        live_turn_cache_cap: 2,
        sse_replay_ring_capacity: 512,
        broadcast_channel_cap: 128,
        cluster_heartbeat_ms: 15_000,
        metrics_poll_idle_secs: 60,
        metrics_poll_active_secs: 30,
        enable_background_evolution: true,
        enable_midnight_memory_consolidator: true,
        enable_patrol_comparator: true,
        enable_wifi_ota_auto_download: true,
        enable_browser_bridge: true,
        allow_peripheral_plugins: true,
        daily_backup_retention_days: 3,
        default_max_sessions_mb: 1_024,
        default_auto_archive_days: 7,
        default_subagent_retention_days: 1,
        default_global_retention_days: 7,
        playground_tmp_max_mb: 256,
        allow_success_log_spills: true,
        wasm_max_cached_tables: 8,
    },
    PowerTierProfile {
        tier: PowerTier::UltraLowPower,
        label: "ultra-low-power",
        min_concurrency: 1,
        default_max_concurrency: 1,
        max_concurrency_ceiling: 2,
        tokio_worker_threads: 1,
        tokio_max_blocking_threads: 2,
        live_turn_cache_cap: 1,
        sse_replay_ring_capacity: 64,
        broadcast_channel_cap: 64,
        cluster_heartbeat_ms: DEFAULT_ULTRA_LOW_POWER_HEARTBEAT_MS,
        metrics_poll_idle_secs: 120,
        metrics_poll_active_secs: 60,
        enable_background_evolution: false,
        enable_midnight_memory_consolidator: false,
        enable_patrol_comparator: false,
        enable_wifi_ota_auto_download: false,
        enable_browser_bridge: false,
        allow_peripheral_plugins: false,
        daily_backup_retention_days: 0,
        default_max_sessions_mb: 128,
        default_auto_archive_days: 1,
        default_subagent_retention_days: 1,
        default_global_retention_days: 2,
        playground_tmp_max_mb: 64,
        allow_success_log_spills: false,
        wasm_max_cached_tables: 4,
    },
];

/// Resolves the authoritative [`PowerTierProfile`] via `POWER_TIER_PROFILE_TABLE`.
pub fn resolve_power_tier_profile(tier: PowerTier) -> PowerTierProfile {
    *appsdk_table_engine::find_rule(POWER_TIER_PROFILE_TABLE, |row| row.tier == tier)
        .expect("POWER_TIER_PROFILE_TABLE must be conflict-free")
        .expect("POWER_TIER_PROFILE_TABLE must cover every PowerTier variant")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeripheralPluginAdmissionRule {
    pub plugin_id: &'static str,
    pub allow_normal: bool,
    pub allow_low_power: bool,
    pub allow_ultra_low_power: bool,
}

// @table:decisions object=PeripheralPluginAdmission module=system_metrics_op
pub const PERIPHERAL_PLUGIN_ADMISSION_TABLE: &[PeripheralPluginAdmissionRule] = &[
    PeripheralPluginAdmissionRule { plugin_id: "qqbot", allow_normal: true, allow_low_power: true, allow_ultra_low_power: false },
    PeripheralPluginAdmissionRule { plugin_id: "agy", allow_normal: true, allow_low_power: true, allow_ultra_low_power: false },
    PeripheralPluginAdmissionRule { plugin_id: "pi", allow_normal: true, allow_low_power: true, allow_ultra_low_power: false },
    PeripheralPluginAdmissionRule { plugin_id: "browser_bridge", allow_normal: true, allow_low_power: true, allow_ultra_low_power: false },
    PeripheralPluginAdmissionRule { plugin_id: "image_gen", allow_normal: true, allow_low_power: true, allow_ultra_low_power: false },
    PeripheralPluginAdmissionRule { plugin_id: "mcp", allow_normal: true, allow_low_power: true, allow_ultra_low_power: false },
    PeripheralPluginAdmissionRule { plugin_id: "hot_override", allow_normal: true, allow_low_power: true, allow_ultra_low_power: false },
    PeripheralPluginAdmissionRule { plugin_id: "patrol_jobs", allow_normal: true, allow_low_power: true, allow_ultra_low_power: false },
];

/// Fail-Closed peripheral plugin admission check via `PERIPHERAL_PLUGIN_ADMISSION_TABLE`.
/// Unknown plugin IDs are rejected in `UltraLowPower` mode and allowed in `Normal`/`LowPower`.
pub fn is_peripheral_plugin_allowed(tier: PowerTier, plugin_id: &str) -> bool {
    let norm = plugin_id.trim().to_ascii_lowercase();
    let row = appsdk_table_engine::find_rule(PERIPHERAL_PLUGIN_ADMISSION_TABLE, |r| {
        r.plugin_id == norm
    })
    .expect("PERIPHERAL_PLUGIN_ADMISSION_TABLE must be conflict-free");
    match (row, tier) {
        (Some(r), PowerTier::Normal) => r.allow_normal,
        (Some(r), PowerTier::LowPower) => r.allow_low_power,
        (Some(r), PowerTier::UltraLowPower) => r.allow_ultra_low_power,
        (None, PowerTier::UltraLowPower) => false,
        (None, PowerTier::Normal | PowerTier::LowPower) => true,
    }
}

fn default_low_power_max_concurrency() -> usize {
    DEFAULT_LOW_POWER_MAX_CONCURRENCY
}

fn default_low_power_memory_soft_limit_mb() -> u64 {
    DEFAULT_LOW_POWER_MEMORY_SOFT_LIMIT_MB
}

fn default_low_power_cpu_soft_limit_pct() -> f64 {
    DEFAULT_LOW_POWER_CPU_SOFT_LIMIT_PCT
}

fn default_low_power_gpu_soft_limit_pct() -> f64 {
    DEFAULT_LOW_POWER_GPU_SOFT_LIMIT_PCT
}

fn default_keep_alive_heartbeat_ms() -> u64 {
    DEFAULT_KEEP_ALIVE_HEARTBEAT_MS
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuMetric {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utilization_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_used_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_total_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature_c: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskMetric {
    pub mount: String,
    pub used_bytes: u64,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub used_pct: f64,
}

impl Default for DiskMetric {
    fn default() -> Self {
        Self {
            mount: "/".into(),
            used_bytes: 0,
            total_bytes: 0,
            available_bytes: 0,
            used_pct: 0.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SystemMetricsSnapshot {
    pub sampled_at_ms: u64,
    pub cpu_usage_pct: f64,
    pub cpu_cores: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_avg_1m: Option<f64>,
    pub process_rss_mb: f64,
    pub memory_used_mb: u64,
    pub memory_total_mb: u64,
    pub memory_used_pct: f64,
    #[serde(default)]
    pub disk: DiskMetric,
    #[serde(default)]
    pub gpus: Vec<GpuMetric>,
    #[serde(default)]
    pub active_tasks: usize,
    #[serde(default)]
    pub queued_tasks: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PowerModeConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<PowerTier>,
    #[serde(default = "default_low_power_max_concurrency")]
    pub max_concurrent_tasks: usize,
    #[serde(default = "default_low_power_memory_soft_limit_mb")]
    pub memory_soft_limit_mb: u64,
    #[serde(default = "default_low_power_cpu_soft_limit_pct")]
    pub cpu_soft_limit_pct: f64,
    #[serde(default = "default_low_power_gpu_soft_limit_pct")]
    pub gpu_soft_limit_pct: f64,
    #[serde(default = "default_keep_alive_heartbeat_ms")]
    pub keep_alive_heartbeat_ms: u64,
    #[serde(default = "default_true")]
    pub pause_background_patrols: bool,
}

impl Default for PowerModeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            tier: None,
            max_concurrent_tasks: DEFAULT_LOW_POWER_MAX_CONCURRENCY,
            memory_soft_limit_mb: DEFAULT_LOW_POWER_MEMORY_SOFT_LIMIT_MB,
            cpu_soft_limit_pct: DEFAULT_LOW_POWER_CPU_SOFT_LIMIT_PCT,
            gpu_soft_limit_pct: DEFAULT_LOW_POWER_GPU_SOFT_LIMIT_PCT,
            keep_alive_heartbeat_ms: DEFAULT_KEEP_ALIVE_HEARTBEAT_MS,
            pause_background_patrols: true,
        }
    }
}

impl PowerModeConfig {
    /// Resolves the effective [`PowerTier`] with backwards compatibility for legacy `enabled`-only configs.
    pub fn effective_tier(&self) -> PowerTier {
        if let Some(t) = self.tier {
            return if t == PowerTier::Normal && self.enabled {
                PowerTier::LowPower
            } else {
                t
            };
        }
        if self.enabled {
            PowerTier::LowPower
        } else {
            PowerTier::Normal
        }
    }

    pub fn sanitized(mut self) -> Self {
        let tier = self.effective_tier();
        let profile = resolve_power_tier_profile(tier);
        match tier {
            PowerTier::UltraLowPower => {
                self.enabled = true;
                self.tier = Some(PowerTier::UltraLowPower);
                self.max_concurrent_tasks = self
                    .max_concurrent_tasks
                    .clamp(profile.min_concurrency, profile.max_concurrency_ceiling);
                self.keep_alive_heartbeat_ms = self
                    .keep_alive_heartbeat_ms
                    .max(profile.cluster_heartbeat_ms)
                    .clamp(5_000, 120_000);
                self.pause_background_patrols = true;
            }
            PowerTier::LowPower | PowerTier::Normal => {
                // Low-power mode strictly bounds concurrency to 2..=4 (never 1 which deadlocks Explicit<->Implicit, never >4).
                self.max_concurrent_tasks = self.max_concurrent_tasks.clamp(2, 4);
                self.keep_alive_heartbeat_ms = self.keep_alive_heartbeat_ms.clamp(5_000, 120_000);
            }
        }
        self.memory_soft_limit_mb = self.memory_soft_limit_mb.clamp(64, 65_536);
        self.cpu_soft_limit_pct = self.cpu_soft_limit_pct.clamp(10.0, 100.0);
        self.gpu_soft_limit_pct = self.gpu_soft_limit_pct.clamp(10.0, 100.0);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ThrottleDecision {
    pub low_power_enabled: bool,
    pub throttled: bool,
    pub pause_new_tasks: bool,
    pub effective_max_concurrency: usize,
    pub keep_alive_preserved: bool,
    #[serde(default)]
    pub reasons: Vec<String>,
}

/// Pure policy evaluation for low-power mode & resource throttling.
/// In `LowPower` mode, concurrency is capped to `2..=4`.
/// In `UltraLowPower` mode, concurrency is capped to `1..=2` (supporting single-lane edge mode).
pub fn evaluate_power_throttle(
    power: &PowerModeConfig,
    normal_max_concurrency: usize,
    metrics: Option<&SystemMetricsSnapshot>,
) -> ThrottleDecision {
    let normal = normal_max_concurrency.max(1);
    let tier = power.effective_tier();
    if tier == PowerTier::Normal && !power.enabled {
        return ThrottleDecision {
            low_power_enabled: false,
            throttled: false,
            pause_new_tasks: false,
            effective_max_concurrency: normal,
            keep_alive_preserved: true,
            reasons: Vec::new(),
        };
    }

    // Low-power throttling is strictly for small/constrained machines (or explicit UltraLowPower).
    // Healthy multi-core desktops (> 4 cores && >= 8 GB RAM) must never be throttled.
    if tier != PowerTier::UltraLowPower {
        if let Some(m) = metrics {
            if !is_small_machine_for_throttling(m.cpu_cores, m.memory_total_mb) {
                return ThrottleDecision {
                    low_power_enabled: false,
                    throttled: false,
                    pause_new_tasks: false,
                    effective_max_concurrency: normal,
                    keep_alive_preserved: true,
                    reasons: Vec::new(),
                };
            }
        }
    }

    let profile = resolve_power_tier_profile(if tier == PowerTier::Normal {
        PowerTier::LowPower
    } else {
        tier
    });
    let cap_ceil = normal.clamp(1, profile.max_concurrency_ceiling);
    let min_floor = cap_ceil.clamp(1, profile.min_concurrency);
    let capped = power.max_concurrent_tasks.clamp(min_floor, cap_ceil);
    let mut reasons = Vec::new();

    if let Some(m) = metrics {
        let effective_mem_soft_limit_mb = if m.memory_total_mb > 0 {
            power.memory_soft_limit_mb.max(m.memory_total_mb / 64)
        } else {
            power.memory_soft_limit_mb
        };
        if m.process_rss_mb > effective_mem_soft_limit_mb as f64 {
            reasons.push(format!(
                "process_rss_exceeded:{:.1}MB>{}MB",
                m.process_rss_mb, effective_mem_soft_limit_mb
            ));
        }
        if m.cpu_usage_pct > power.cpu_soft_limit_pct {
            reasons.push(format!(
                "cpu_usage_exceeded:{:.1}%>{:.1}%",
                m.cpu_usage_pct, power.cpu_soft_limit_pct
            ));
        }
        if let Some(max_gpu) = m
            .gpus
            .iter()
            .filter_map(|g| g.utilization_pct)
            .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |a| a.max(v))))
        {
            if max_gpu > power.gpu_soft_limit_pct {
                reasons.push(format!(
                    "gpu_usage_exceeded:{:.1}%>{:.1}%",
                    max_gpu, power.gpu_soft_limit_pct
                ));
            }
        }
    }

    let throttled = !reasons.is_empty();
    // Never drop concurrency below min_floor (2) or hard-pause new tasks on soft limits,
    // otherwise an idle process whose RSS sits above memory_soft_limit_mb deadlocks forever.
    ThrottleDecision {
        low_power_enabled: true,
        throttled,
        pause_new_tasks: false,
        effective_max_concurrency: if throttled { min_floor } else { capped },
        keep_alive_preserved: true,
        reasons,
    }
}

/// Parses POSIX `df -kP <path>` output (1024-byte blocks).
pub fn parse_df_posix_kb(raw: &str, mount_fallback: &str) -> Option<DiskMetric> {
    let line = raw
        .lines()
        .skip(1)
        .map(str::trim)
        .find(|l| !l.is_empty())?;
    let cols: Vec<&str> = line.split_whitespace().collect();
    if cols.len() < 6 {
        return None;
    }
    let total_kb = cols[1].parse::<u64>().ok()?;
    let used_kb = cols[2].parse::<u64>().ok()?;
    let avail_kb = cols[3].parse::<u64>().ok()?;
    let mount = cols[5..].join(" ");
    let total_bytes = total_kb.saturating_mul(1024);
    let used_bytes = used_kb.saturating_mul(1024);
    let available_bytes = avail_kb.saturating_mul(1024);
    let used_pct = if total_bytes > 0 {
        ((used_bytes as f64 / total_bytes as f64) * 1000.0).round() / 10.0
    } else {
        0.0
    };
    Some(DiskMetric {
        mount: if mount.is_empty() {
            mount_fallback.to_string()
        } else {
            mount
        },
        used_bytes,
        total_bytes,
        available_bytes,
        used_pct,
    })
}

/// Parses `nvidia-smi --query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu --format=csv,noheader,nounits`.
pub fn parse_nvidia_smi_csv(raw: &str) -> Vec<GpuMetric> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parts: Vec<&str> = trimmed.split(',').map(str::trim).collect();
        if parts.len() < 4 {
            continue;
        }
        let name = parts[0].to_string();
        let utilization_pct = parts[1].parse::<f64>().ok().map(|v| v.clamp(0.0, 100.0));
        let memory_used_mb = parts[2].parse::<f64>().ok().map(|v| v.max(0.0) as u64);
        let memory_total_mb = parts[3].parse::<f64>().ok().map(|v| v.max(0.0) as u64);
        let temperature_c = parts.get(4).and_then(|s| s.parse::<f64>().ok());
        out.push(GpuMetric {
            name,
            utilization_pct,
            memory_used_mb,
            memory_total_mb,
            temperature_c,
        });
    }
    out
}

/// Parses `ioreg -r -d 1 -w 0 -c IOAccelerator` output on macOS (Apple Silicon & Intel).
pub fn parse_macos_ioreg_gpu(raw: &str) -> Vec<GpuMetric> {
    let mut out = Vec::new();
    let mut cur_name: Option<String> = None;
    let mut cur_util: Option<f64> = None;
    let mut cur_mem_used_mb: Option<u64> = None;
    let mut in_block = false;

    let flush = |out: &mut Vec<GpuMetric>,
                 name: &mut Option<String>,
                 util: &mut Option<f64>,
                 mem_used: &mut Option<u64>| {
        if name.is_some() || util.is_some() || mem_used.is_some() {
            out.push(GpuMetric {
                name: name.take().unwrap_or_else(|| "Apple GPU".into()),
                utilization_pct: util.take(),
                memory_used_mb: mem_used.take(),
                memory_total_mb: None,
                temperature_c: None,
            });
        }
    };

    for line in raw.lines() {
        let t = line.trim();
        if t.starts_with("+-o ") {
            if in_block {
                flush(&mut out, &mut cur_name, &mut cur_util, &mut cur_mem_used_mb);
            }
            in_block = true;
            continue;
        }
        if !in_block {
            continue;
        }
        if cur_name.is_none() && t.starts_with("\"model\"") {
            if let Some((_, rhs)) = t.split_once('=') {
                let cleaned = rhs.trim().trim_matches('"').to_string();
                if !cleaned.is_empty() {
                    cur_name = Some(cleaned);
                }
            }
        }
        if t.contains("\"PerformanceStatistics\"") {
            if let Some(v) = extract_ioreg_number(t, "\"Device Utilization %\"") {
                cur_util = Some((v as f64).clamp(0.0, 100.0));
            }
            if let Some(bytes) = extract_ioreg_number(t, "\"In use system memory\"")
                .or_else(|| extract_ioreg_number(t, "\"Alloc system memory\""))
            {
                cur_mem_used_mb = Some(bytes / (1024 * 1024));
            }
        }
    }
    if in_block {
        flush(&mut out, &mut cur_name, &mut cur_util, &mut cur_mem_used_mb);
    }
    out
}

fn extract_ioreg_number(line: &str, key: &str) -> Option<u64> {
    let idx = line.find(key)?;
    let after = &line[idx + key.len()..];
    let eq = after.find('=')?;
    let val_part = after[eq + 1..].trim_start();
    let digits: String = val_part.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<u64>().ok()
}

/// Computes CPU utilization percentage from two `/proc/stat` `cpu ...` lines.
pub fn parse_proc_stat_totals(line: &str) -> Option<(u64, u64)> {
    let mut parts = line.split_whitespace();
    if parts.next()? != "cpu" {
        return None;
    }
    let nums: Vec<u64> = parts.filter_map(|p| p.parse::<u64>().ok()).collect();
    if nums.len() < 4 {
        return None;
    }
    let idle = nums[3].saturating_add(nums.get(4).copied().unwrap_or(0));
    let total: u64 = nums.iter().copied().sum();
    Some((idle, total))
}

pub fn compute_cpu_pct_from_totals(prev: (u64, u64), curr: (u64, u64)) -> f64 {
    let delta_total = curr.1.saturating_sub(prev.1);
    if delta_total == 0 {
        return 0.0;
    }
    let delta_idle = curr.0.saturating_sub(prev.0);
    let busy = delta_total.saturating_sub(delta_idle);
    let pct = (busy as f64 / delta_total as f64) * 100.0;
    (pct.clamp(0.0, 100.0) * 10.0).round() / 10.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceImpactSummary {
    pub window_start_ms: u64,
    pub window_end_ms: u64,
    pub sample_count: usize,
    pub idle_samples: usize,
    pub active_samples: usize,
    pub max_active_tasks: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_avg_cpu_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_avg_cpu_pct: Option<f64>,
    pub peak_cpu_pct: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_agent_cpu_delta_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_avg_rss_mb: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_avg_rss_mb: Option<f64>,
    pub peak_rss_mb: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_agent_rss_delta_mb: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_avg_host_mem_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_avg_host_mem_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_host_mem_delta_mb: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_avg_gpu_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_avg_gpu_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_gpu_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_agent_gpu_delta_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_avg_gpu_mem_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_avg_gpu_mem_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_gpu_mem_delta_mb: Option<i64>,
    pub latest_disk_used_pct: f64,
    pub latest_disk_mount: String,
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn max_gpu_util(m: &SystemMetricsSnapshot) -> Option<f64> {
    m.gpus
        .iter()
        .filter_map(|g| g.utilization_pct)
        .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |a| a.max(v))))
}

fn sum_gpu_mem_mb(m: &SystemMetricsSnapshot) -> Option<u64> {
    let vals: Vec<u64> = m.gpus.iter().filter_map(|g| g.memory_used_mb).collect();
    if vals.is_empty() {
        None
    } else {
        Some(vals.into_iter().sum())
    }
}

/// Estimates the local agent's CPU, GPU, and memory usage deltas by comparing samples
/// collected during active task execution (`active_tasks > 0`) against idle baseline
/// samples (`active_tasks == 0`).
pub fn summarize_agent_resource_impact(
    samples: &[SystemMetricsSnapshot],
) -> Option<ResourceImpactSummary> {
    if samples.is_empty() {
        return None;
    }
    let window_start_ms = samples.first().map(|s| s.sampled_at_ms).unwrap_or(0);
    let last = samples.last()?;
    let window_end_ms = last.sampled_at_ms;

    let mut idle_cpu = Vec::new();
    let mut active_cpu = Vec::new();
    let mut idle_rss = Vec::new();
    let mut active_rss = Vec::new();
    let mut idle_host_mem = Vec::new();
    let mut active_host_mem = Vec::new();
    let mut idle_gpu = Vec::new();
    let mut active_gpu = Vec::new();
    let mut idle_gpu_mem = Vec::new();
    let mut active_gpu_mem = Vec::new();

    let mut peak_cpu_pct = 0.0f64;
    let mut peak_rss_mb = 0.0f64;
    let mut peak_gpu_pct: Option<f64> = None;
    let mut max_active_tasks = 0usize;

    for s in samples {
        peak_cpu_pct = peak_cpu_pct.max(s.cpu_usage_pct);
        peak_rss_mb = peak_rss_mb.max(s.process_rss_mb);
        max_active_tasks = max_active_tasks.max(s.active_tasks);
        let g_util = max_gpu_util(s);
        if let Some(gu) = g_util {
            peak_gpu_pct = Some(peak_gpu_pct.map_or(gu, |p| p.max(gu)));
        }
        let g_mem = sum_gpu_mem_mb(s);

        if s.active_tasks > 0 {
            active_cpu.push(s.cpu_usage_pct);
            active_rss.push(s.process_rss_mb);
            active_host_mem.push(s.memory_used_mb);
            if let Some(gu) = g_util {
                active_gpu.push(gu);
            }
            if let Some(gm) = g_mem {
                active_gpu_mem.push(gm);
            }
        } else {
            idle_cpu.push(s.cpu_usage_pct);
            idle_rss.push(s.process_rss_mb);
            idle_host_mem.push(s.memory_used_mb);
            if let Some(gu) = g_util {
                idle_gpu.push(gu);
            }
            if let Some(gm) = g_mem {
                idle_gpu_mem.push(gm);
            }
        }
    }

    let avg_f64 = |xs: &[f64]| -> Option<f64> {
        if xs.is_empty() {
            None
        } else {
            Some(round1(xs.iter().sum::<f64>() / xs.len() as f64))
        }
    };
    let avg_u64 = |xs: &[u64]| -> Option<u64> {
        if xs.is_empty() {
            None
        } else {
            Some((xs.iter().copied().map(u128::from).sum::<u128>() / xs.len() as u128) as u64)
        }
    };

    let idle_avg_cpu_pct = avg_f64(&idle_cpu);
    let active_avg_cpu_pct = avg_f64(&active_cpu);
    let estimated_agent_cpu_delta_pct = match (idle_avg_cpu_pct, active_avg_cpu_pct) {
        (Some(idle), Some(act)) => Some(round1(act - idle)),
        _ => None,
    };

    let idle_avg_rss_mb = avg_f64(&idle_rss);
    let active_avg_rss_mb = avg_f64(&active_rss);
    let estimated_agent_rss_delta_mb = match (idle_avg_rss_mb, active_avg_rss_mb) {
        (Some(idle), Some(act)) => Some(round1(act - idle)),
        _ => None,
    };

    let idle_avg_host_mem_mb = avg_u64(&idle_host_mem);
    let active_avg_host_mem_mb = avg_u64(&active_host_mem);
    let estimated_host_mem_delta_mb = match (idle_avg_host_mem_mb, active_avg_host_mem_mb) {
        (Some(idle), Some(act)) => Some(act as i64 - idle as i64),
        _ => None,
    };

    let idle_avg_gpu_pct = avg_f64(&idle_gpu);
    let active_avg_gpu_pct = avg_f64(&active_gpu);
    let estimated_agent_gpu_delta_pct = match (idle_avg_gpu_pct, active_avg_gpu_pct) {
        (Some(idle), Some(act)) => Some(round1(act - idle)),
        _ => None,
    };

    let idle_avg_gpu_mem_mb = avg_u64(&idle_gpu_mem);
    let active_avg_gpu_mem_mb = avg_u64(&active_gpu_mem);
    let estimated_gpu_mem_delta_mb = match (idle_avg_gpu_mem_mb, active_avg_gpu_mem_mb) {
        (Some(idle), Some(act)) => Some(act as i64 - idle as i64),
        _ => None,
    };

    Some(ResourceImpactSummary {
        window_start_ms,
        window_end_ms,
        sample_count: samples.len(),
        idle_samples: idle_cpu.len(),
        active_samples: active_cpu.len(),
        max_active_tasks,
        idle_avg_cpu_pct,
        active_avg_cpu_pct,
        peak_cpu_pct: round1(peak_cpu_pct),
        estimated_agent_cpu_delta_pct,
        idle_avg_rss_mb,
        active_avg_rss_mb,
        peak_rss_mb: round1(peak_rss_mb),
        estimated_agent_rss_delta_mb,
        idle_avg_host_mem_mb,
        active_avg_host_mem_mb,
        estimated_host_mem_delta_mb,
        idle_avg_gpu_pct,
        active_avg_gpu_pct,
        peak_gpu_pct: peak_gpu_pct.map(round1),
        estimated_agent_gpu_delta_pct,
        idle_avg_gpu_mem_mb,
        active_avg_gpu_mem_mb,
        estimated_gpu_mem_delta_mb,
        latest_disk_used_pct: round1(last.disk.used_pct),
        latest_disk_mount: last.disk.mount.clone(),
    })
}

pub fn format_resource_impact_summary_zh(
    node_id: &str,
    summary: &ResourceImpactSummary,
    power: &PowerModeConfig,
    throttle: &ThrottleDecision,
) -> String {
    let fmt_signed_f = |v: Option<f64>, unit: &str| -> String {
        match v {
            Some(x) if x >= 0.0 => format!("+{x:.1}{unit}"),
            Some(x) => format!("{x:.1}{unit}"),
            None => "样本不足（尚无空闲/活跃对比）".into(),
        }
    };
    let fmt_signed_i = |v: Option<i64>, unit: &str| -> String {
        match v {
            Some(x) if x >= 0 => format!("+{x}{unit}"),
            Some(x) => format!("{x}{unit}"),
            None => "无对比样本".into(),
        }
    };
    let cpu_line = format!(
        "- CPU：空闲均值 {} / 活跃均值 {} / 峰值 {:.1}% / 估算 Agent 占用变化 {}",
        summary.idle_avg_cpu_pct.map(|v| format!("{v:.1}%")).unwrap_or_else(|| "—".into()),
        summary.active_avg_cpu_pct.map(|v| format!("{v:.1}%")).unwrap_or_else(|| "—".into()),
        summary.peak_cpu_pct,
        fmt_signed_f(summary.estimated_agent_cpu_delta_pct, "%"),
    );
    let mem_line = format!(
        "- 内存：Agent RSS 空闲 {} / 活跃 {} / 峰值 {:.1}MB（RSS 变化 {}，整机内存变化 {}）",
        summary.idle_avg_rss_mb.map(|v| format!("{v:.1}MB")).unwrap_or_else(|| "—".into()),
        summary.active_avg_rss_mb.map(|v| format!("{v:.1}MB")).unwrap_or_else(|| "—".into()),
        summary.peak_rss_mb,
        fmt_signed_f(summary.estimated_agent_rss_delta_mb, "MB"),
        fmt_signed_i(summary.estimated_host_mem_delta_mb, "MB"),
    );
    let gpu_line = if summary.peak_gpu_pct.is_some() || summary.idle_avg_gpu_mem_mb.is_some() {
        format!(
            "- GPU：空闲均值 {} / 活跃均值 {} / 峰值 {} / 估算 Agent 占用变化 {}（显存变化 {}）",
            summary.idle_avg_gpu_pct.map(|v| format!("{v:.1}%")).unwrap_or_else(|| "—".into()),
            summary.active_avg_gpu_pct.map(|v| format!("{v:.1}%")).unwrap_or_else(|| "—".into()),
            summary.peak_gpu_pct.map(|v| format!("{v:.1}%")).unwrap_or_else(|| "—".into()),
            fmt_signed_f(summary.estimated_agent_gpu_delta_pct, "%"),
            fmt_signed_i(summary.estimated_gpu_mem_delta_mb, "MB"),
        )
    } else {
        "- GPU：本机未检测到独立 GPU 指标".into()
    };
    let mode_line = format!(
        "- 磁盘与模式：{} 已用 {:.1}% · 低功耗模式：{}（有效并发上限 {}，当前限流：{}）",
        summary.latest_disk_mount,
        summary.latest_disk_used_pct,
        if power.enabled { "开启" } else { "关闭" },
        throttle.effective_max_concurrency,
        if throttle.throttled { "是" } else { "否" },
    );
    format!(
        "节点 `{node_id}` 周期资源监控汇总（样本 {} 条：空闲 {} / 活跃 {}，峰值并发任务 {}）：\n{cpu_line}\n{mem_line}\n{gpu_line}\n{mode_line}",
        summary.sample_count,
        summary.idle_samples,
        summary.active_samples,
        summary.max_active_tasks,
    )
}

#[cfg(test)]
mod power_tier_tests {
    use super::*;

    #[test]
    fn power_tier_profile_table_covers_all_three_tiers() {
        let normal = resolve_power_tier_profile(PowerTier::Normal);
        assert_eq!(normal.sse_replay_ring_capacity, 2_048);
        assert_eq!(normal.daily_backup_retention_days, 30);
        assert!(normal.allow_peripheral_plugins);

        let low = resolve_power_tier_profile(PowerTier::LowPower);
        assert_eq!(low.min_concurrency, 2);
        assert_eq!(low.max_concurrency_ceiling, 4);
        assert_eq!(low.tokio_worker_threads, 2);
        assert_eq!(low.sse_replay_ring_capacity, 512);
        assert!(low.allow_peripheral_plugins);

        let ultra = resolve_power_tier_profile(PowerTier::UltraLowPower);
        assert_eq!(ultra.min_concurrency, 1);
        assert_eq!(ultra.max_concurrency_ceiling, 2);
        assert_eq!(ultra.tokio_worker_threads, 1);
        assert_eq!(ultra.tokio_max_blocking_threads, 2);
        assert_eq!(ultra.sse_replay_ring_capacity, 64);
        assert_eq!(ultra.broadcast_channel_cap, 64);
        assert_eq!(ultra.cluster_heartbeat_ms, 60_000);
        assert_eq!(ultra.metrics_poll_idle_secs, 120);
        assert_eq!(ultra.daily_backup_retention_days, 0);
        assert_eq!(ultra.default_max_sessions_mb, 128);
        assert_eq!(ultra.playground_tmp_max_mb, 64);
        assert!(!ultra.allow_success_log_spills);
        assert!(!ultra.allow_peripheral_plugins);
        assert!(!ultra.enable_background_evolution);
        assert!(!ultra.enable_midnight_memory_consolidator);
        assert!(!ultra.enable_patrol_comparator);
        assert!(!ultra.enable_wifi_ota_auto_download);
        assert!(!ultra.enable_browser_bridge);
    }

    #[test]
    fn peripheral_plugin_admission_fails_closed_in_ultra_low_power() {
        for pid in ["qqbot", "agy", "pi", "browser_bridge", "image_gen", "mcp", "hot_override", "patrol_jobs", "unknown_plugin"] {
            assert!(!is_peripheral_plugin_allowed(PowerTier::UltraLowPower, pid), "{pid} must be blocked in ultra_low_power");
            assert!(is_peripheral_plugin_allowed(PowerTier::LowPower, pid), "{pid} should be allowed in low_power");
            assert!(is_peripheral_plugin_allowed(PowerTier::Normal, pid), "{pid} should be allowed in normal");
        }
    }

    #[test]
    fn ultra_low_power_throttle_allows_single_lane_concurrency() {
        let cfg = PowerModeConfig {
            enabled: true,
            tier: Some(PowerTier::UltraLowPower),
            max_concurrent_tasks: 1,
            ..Default::default()
        }
        .sanitized();
        assert_eq!(cfg.max_concurrent_tasks, 1);
        assert_eq!(cfg.effective_tier(), PowerTier::UltraLowPower);
        assert_eq!(cfg.keep_alive_heartbeat_ms, 60_000);
        let th = evaluate_power_throttle(&cfg, 8, None);
        assert!(th.low_power_enabled);
        assert_eq!(th.effective_max_concurrency, 1);
    }

    #[test]
    fn memory_soft_limit_scales_with_host_ram_floor() {
        let cfg = PowerModeConfig {
            enabled: true,
            tier: Some(PowerTier::LowPower),
            max_concurrent_tasks: 4,
            memory_soft_limit_mb: 512,
            cpu_soft_limit_pct: 80.0,
            gpu_soft_limit_pct: 85.0,
            ..Default::default()
        };

        // 16 GB host keeps 512 MB floor and throttles at 600 MB.
        let small_host = SystemMetricsSnapshot {
            process_rss_mb: 600.0,
            memory_total_mb: 16_384,
            cpu_usage_pct: 10.0,
            ..Default::default()
        };
        let th_small = evaluate_power_throttle(&cfg, 8, Some(&small_host));
        assert!(th_small.throttled);
        assert!(
            th_small
                .reasons
                .iter()
                .any(|r| r == "process_rss_exceeded:600.0MB>512MB"),
            "unexpected reasons: {:?}",
            th_small.reasons
        );

        // 512 GB multi-core desktop host (>4 cores, >=8 GB RAM) never throttles in LowPower mode.
        let big_host = SystemMetricsSnapshot {
            cpu_cores: 28,
            process_rss_mb: 1_564.5,
            memory_total_mb: 524_288,
            cpu_usage_pct: 95.0,
            ..Default::default()
        };
        let th_big = evaluate_power_throttle(&cfg, 32, Some(&big_host));
        assert!(!th_big.low_power_enabled, "desktop must not enable low-power throttle");
        assert!(!th_big.throttled, "unexpected throttle: {:?}", th_big.reasons);
        assert_eq!(th_big.effective_max_concurrency, 32);

        // Single-socket / 4-core host keeps 512 MB floor and throttles at 600 MB in LowPower mode.
        let small_host_4c = SystemMetricsSnapshot {
            cpu_cores: 4,
            process_rss_mb: 600.0,
            memory_total_mb: 4_096,
            cpu_usage_pct: 10.0,
            ..Default::default()
        };
        let th_small_4c = evaluate_power_throttle(&cfg, 8, Some(&small_host_4c));
        assert!(th_small_4c.low_power_enabled);
        assert!(th_small_4c.throttled);
        assert_eq!(th_small_4c.effective_max_concurrency, 2);
    }

    #[test]
    fn host_hardware_class_restricts_throttling_to_small_machines() {
        assert_eq!(classify_host_hardware_class(1, 512), HostHardwareClass::SmallEdge);
        assert_eq!(classify_host_hardware_class(4, 16_384), HostHardwareClass::SmallEdge);
        assert_eq!(classify_host_hardware_class(8, 4_096), HostHardwareClass::SmallEdge);
        assert!(is_small_machine_for_throttling(4, 4_096));

        assert_eq!(classify_host_hardware_class(8, 8_192), HostHardwareClass::DesktopMultiCore);
        assert_eq!(classify_host_hardware_class(28, 524_288), HostHardwareClass::DesktopMultiCore);
        assert!(!is_small_machine_for_throttling(28, 524_288));
    }
}

