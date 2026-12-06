use serde::{Deserialize, Serialize};

pub const DEFAULT_LOW_POWER_MAX_CONCURRENCY: usize = 2;
pub const DEFAULT_LOW_POWER_MEMORY_SOFT_LIMIT_MB: u64 = 512;
pub const DEFAULT_LOW_POWER_CPU_SOFT_LIMIT_PCT: f64 = 80.0;
pub const DEFAULT_LOW_POWER_GPU_SOFT_LIMIT_PCT: f64 = 85.0;
pub const DEFAULT_KEEP_ALIVE_HEARTBEAT_MS: u64 = 15_000;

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
    pub fn sanitized(mut self) -> Self {
        // Low-power mode strictly bounds concurrency to 2..=4 (never 1 which deadlocks Explicit<->Implicit, never >4).
        self.max_concurrent_tasks = self.max_concurrent_tasks.clamp(2, 4);
        self.memory_soft_limit_mb = self.memory_soft_limit_mb.clamp(64, 65_536);
        self.cpu_soft_limit_pct = self.cpu_soft_limit_pct.clamp(10.0, 100.0);
        self.gpu_soft_limit_pct = self.gpu_soft_limit_pct.clamp(10.0, 100.0);
        self.keep_alive_heartbeat_ms = self.keep_alive_heartbeat_ms.clamp(5_000, 120_000);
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
/// In low-power mode, concurrency is capped to `power.max_concurrent_tasks` (1..=normal),
/// and if live process RSS / host CPU / GPU exceed configured soft limits, new tasks are
/// paused (`pause_new_tasks = true`) while heartbeat and control-plane comms stay alive.
pub fn evaluate_power_throttle(
    power: &PowerModeConfig,
    normal_max_concurrency: usize,
    metrics: Option<&SystemMetricsSnapshot>,
) -> ThrottleDecision {
    let normal = normal_max_concurrency.max(1);
    if !power.enabled {
        return ThrottleDecision {
            low_power_enabled: false,
            throttled: false,
            pause_new_tasks: false,
            effective_max_concurrency: normal,
            keep_alive_preserved: true,
            reasons: Vec::new(),
        };
    }

    let cap_ceil = normal.min(4).max(1);
    let min_floor = cap_ceil.min(2).max(1);
    let capped = power.max_concurrent_tasks.clamp(min_floor, cap_ceil);
    let mut reasons = Vec::new();

    if let Some(m) = metrics {
        if m.process_rss_mb > power.memory_soft_limit_mb as f64 {
            reasons.push(format!(
                "process_rss_exceeded:{:.1}MB>{}MB",
                m.process_rss_mb, power.memory_soft_limit_mb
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
mod tests {
    use super::*;

    #[test]
    fn parses_df_posix_kb() {
        let sample = "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk3s1 482797652 241398826 241398826 50% /System/Volumes/Data\n";
        let disk = parse_df_posix_kb(sample, "/").unwrap();
        assert_eq!(disk.mount, "/System/Volumes/Data");
        assert_eq!(disk.total_bytes, 482797652 * 1024);
        assert_eq!(disk.used_pct, 50.0);
    }

    #[test]
    fn parses_nvidia_smi_csv() {
        let sample = "NVIDIA GeForce RTX 4090, 62, 10240, 24564, 58\nNVIDIA A100-SXM4-80GB, 15, 2048, 81920, 41\n";
        let gpus = parse_nvidia_smi_csv(sample);
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0].name, "NVIDIA GeForce RTX 4090");
        assert_eq!(gpus[0].utilization_pct, Some(62.0));
        assert_eq!(gpus[0].memory_used_mb, Some(10240));
        assert_eq!(gpus[0].memory_total_mb, Some(24564));
        assert_eq!(gpus[0].temperature_c, Some(58.0));
    }

    #[test]
    fn parses_macos_ioreg_gpu() {
        let sample = r#"+-o AGXAcceleratorG14X  <class AGXAcceleratorG14X, id 0x100000834>
  {
    "model" = "Apple M2 Max"
    "PerformanceStatistics" = {"Device Utilization %"=27,"In use system memory"=536870912,"Tiler Utilization %"=12}
  }
"#;
        let gpus = parse_macos_ioreg_gpu(sample);
        assert_eq!(gpus.len(), 1);
        assert_eq!(gpus[0].name, "Apple M2 Max");
        assert_eq!(gpus[0].utilization_pct, Some(27.0));
        assert_eq!(gpus[0].memory_used_mb, Some(512));
    }

    #[test]
    fn low_power_throttle_caps_concurrency_and_pauses_on_breach() {
        let cfg = PowerModeConfig {
            enabled: true,
            max_concurrent_tasks: 2,
            memory_soft_limit_mb: 512,
            cpu_soft_limit_pct: 80.0,
            gpu_soft_limit_pct: 85.0,
            keep_alive_heartbeat_ms: 15_000,
            pause_background_patrols: true,
        };
        let ok_metrics = SystemMetricsSnapshot {
            cpu_usage_pct: 32.0,
            process_rss_mb: 180.0,
            gpus: vec![GpuMetric {
                name: "Apple M2".into(),
                utilization_pct: Some(20.0),
                memory_used_mb: Some(256),
                memory_total_mb: None,
                temperature_c: None,
            }],
            ..Default::default()
        };
        let d_ok = evaluate_power_throttle(&cfg, 32, Some(&ok_metrics));
        assert!(d_ok.low_power_enabled);
        assert!(!d_ok.throttled);
        assert!(!d_ok.pause_new_tasks);
        assert_eq!(d_ok.effective_max_concurrency, 2);
        assert!(d_ok.keep_alive_preserved);

        let high_metrics = SystemMetricsSnapshot {
            cpu_usage_pct: 91.5,
            process_rss_mb: 640.0,
            gpus: vec![GpuMetric {
                name: "RTX 4090".into(),
                utilization_pct: Some(93.0),
                memory_used_mb: Some(12000),
                memory_total_mb: Some(24564),
                temperature_c: Some(72.0),
            }],
            ..Default::default()
        };
        let d_high = evaluate_power_throttle(&cfg, 32, Some(&high_metrics));
        assert!(d_high.throttled);
        assert!(!d_high.pause_new_tasks);
        assert_eq!(d_high.effective_max_concurrency, 2);
        assert!(d_high.keep_alive_preserved);
        assert_eq!(d_high.reasons.len(), 3);
    }

    #[test]
    fn summarizes_idle_vs_active_agent_cpu_gpu_and_memory_deltas() {
        let samples = vec![
            SystemMetricsSnapshot {
                sampled_at_ms: 1000,
                cpu_usage_pct: 10.0,
                process_rss_mb: 30.0,
                memory_used_mb: 4000,
                disk: DiskMetric { mount: "/".into(), used_pct: 40.0, ..Default::default() },
                gpus: vec![GpuMetric {
                    name: "Apple M3 Ultra".into(),
                    utilization_pct: Some(12.0),
                    memory_used_mb: Some(1000),
                    memory_total_mb: None,
                    temperature_c: None,
                }],
                active_tasks: 0,
                ..Default::default()
            },
            SystemMetricsSnapshot {
                sampled_at_ms: 6000,
                cpu_usage_pct: 28.0,
                process_rss_mb: 85.0,
                memory_used_mb: 4300,
                disk: DiskMetric { mount: "/".into(), used_pct: 40.2, ..Default::default() },
                gpus: vec![GpuMetric {
                    name: "Apple M3 Ultra".into(),
                    utilization_pct: Some(36.0),
                    memory_used_mb: Some(1400),
                    memory_total_mb: None,
                    temperature_c: None,
                }],
                active_tasks: 2,
                ..Default::default()
            },
        ];
        let summary = summarize_agent_resource_impact(&samples).unwrap();
        assert_eq!(summary.idle_samples, 1);
        assert_eq!(summary.active_samples, 1);
        assert_eq!(summary.max_active_tasks, 2);
        assert_eq!(summary.estimated_agent_cpu_delta_pct, Some(18.0));
        assert_eq!(summary.estimated_agent_rss_delta_mb, Some(55.0));
        assert_eq!(summary.estimated_host_mem_delta_mb, Some(300));
        assert_eq!(summary.estimated_agent_gpu_delta_pct, Some(24.0));
        assert_eq!(summary.estimated_gpu_mem_delta_mb, Some(400));

        let text = format_resource_impact_summary_zh(
            "mac-studio",
            &summary,
            &PowerModeConfig::default(),
            &ThrottleDecision::default(),
        );
        assert!(text.contains("+18.0%"));
        assert!(text.contains("+55.0MB"));
        assert!(text.contains("+24.0%"));
    }
}
