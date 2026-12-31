use crate::cluster::now_epoch_ms;
use ha_store::write_file_atomic;
use crate::KernelRuntime;
#[cfg(any(target_os = "linux", target_os = "android"))]
use ha_operators::system_metrics_op::{compute_cpu_pct_from_totals, parse_proc_stat_totals};
#[cfg(target_os = "macos")]
use ha_operators::system_metrics_op::parse_macos_ioreg_gpu;
#[cfg(not(target_os = "android"))]
use ha_operators::system_metrics_op::parse_nvidia_smi_csv;
use ha_operators::system_metrics_op::{
    evaluate_power_throttle, format_resource_impact_summary_zh, is_peripheral_plugin_allowed,
    resolve_power_tier_profile,
    summarize_agent_resource_impact, DiskMetric, GpuMetric, PowerModeConfig, PowerTier,
    PowerTierProfile, ResourceImpactSummary, SystemMetricsSnapshot, ThrottleDecision,
};
#[cfg(not(unix))]
use ha_operators::system_metrics_op::parse_df_posix_kb;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
#[cfg(not(target_os = "android"))]
use std::process::Command;
use std::sync::Arc;
#[cfg(any(target_os = "linux", target_os = "android"))]
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

#[cfg(any(target_os = "linux", target_os = "android"))]
static PREV_LINUX_CPU: OnceLock<Mutex<Option<(u64, u64)>>> = OnceLock::new();

pub(crate) fn power_mode_path(data_root: &Path) -> PathBuf {
    data_root.join("power-mode.json")
}

/// Low-power CPU throttling only engages after total compute capacity usage exceeds 90%.
///
/// `SystemMetricsSnapshot::cpu_usage_pct` is already normalized by logical core count
/// (total busy time / total capacity), so a 32-core host at 45.9% still has >17 free cores
/// and must not be throttled; load-1m queued threads are not a valid reason to cap concurrency.
pub const TOTAL_CAPACITY_CPU_THROTTLE_LIMIT_PCT: f64 = 90.0;

pub fn normalize_low_power_cpu_limit_pct(configured: f64) -> f64 {
    configured.max(TOTAL_CAPACITY_CPU_THROTTLE_LIMIT_PCT)
}

/// GPU utilization must not trigger low-power throttling (macOS ioreg GPU counters are
/// aggregate/noisy and would otherwise cap concurrency even when CPU has spare cores).
/// Keep GPU samples in reported metrics but clear them from the throttle policy input.
fn throttle_metrics_view(metrics: Option<&SystemMetricsSnapshot>) -> Option<SystemMetricsSnapshot> {
    metrics.map(|m| {
        let mut view = m.clone();
        view.gpus.clear();
        view
    })
}

pub(crate) struct InitialPowerModeOverrides {
    pub default_enabled: bool,
    pub ultra_low_power: bool,
    pub max_concurrency: Option<usize>,
    pub memory_soft_limit_mb: Option<u64>,
    pub cpu_soft_limit_pct: Option<f64>,
    pub gpu_soft_limit_pct: Option<f64>,
    pub cli_force_low_power: Option<bool>,
    pub cli_force_ultra_low_power: Option<bool>,
}

pub(crate) fn load_initial_power_mode(
    data_root: &Path,
    overrides: InitialPowerModeOverrides,
) -> PowerModeConfig {
    let InitialPowerModeOverrides {
        default_enabled: cfg_default_enabled,
        ultra_low_power: cfg_ultra_low_power,
        max_concurrency: cfg_max_concurrency,
        memory_soft_limit_mb: cfg_memory_soft_limit_mb,
        cpu_soft_limit_pct: cfg_cpu_soft_limit_pct,
        gpu_soft_limit_pct: cfg_gpu_soft_limit_pct,
        cli_force_low_power,
        cli_force_ultra_low_power,
    } = overrides;
    let mut cfg = std::fs::read_to_string(power_mode_path(data_root))
        .ok()
        .and_then(|raw| serde_json::from_str::<PowerModeConfig>(&raw).ok())
        .unwrap_or_else(|| {
            let mut d = PowerModeConfig {
                enabled: cfg_default_enabled || cfg_ultra_low_power,
                tier: if cfg_ultra_low_power {
                    Some(PowerTier::UltraLowPower)
                } else if cfg_default_enabled {
                    Some(PowerTier::LowPower)
                } else {
                    None
                },
                ..Default::default()
            };
            if let Some(m) = cfg_max_concurrency {
                d.max_concurrent_tasks = m;
            }
            if let Some(mem) = cfg_memory_soft_limit_mb {
                d.memory_soft_limit_mb = mem;
            }
            if let Some(cpu) = cfg_cpu_soft_limit_pct {
                d.cpu_soft_limit_pct = cpu;
            }
            if let Some(gpu) = cfg_gpu_soft_limit_pct {
                d.gpu_soft_limit_pct = gpu;
            }
            d
        });

    if let Some(forced_ultra) = cli_force_ultra_low_power {
        if forced_ultra {
            cfg.enabled = true;
            cfg.tier = Some(PowerTier::UltraLowPower);
        } else if cfg.tier == Some(PowerTier::UltraLowPower) {
            cfg.tier = Some(if cli_force_low_power == Some(true) {
                PowerTier::LowPower
            } else {
                PowerTier::Normal
            });
        }
    } else if cfg_ultra_low_power && cfg.tier.is_none() {
        cfg.enabled = true;
        cfg.tier = Some(PowerTier::UltraLowPower);
    }

    if let Some(forced) = cli_force_low_power {
        cfg.enabled = forced;
        if !forced && cli_force_ultra_low_power != Some(true) {
            cfg.tier = Some(PowerTier::Normal);
        }
        if let Some(m) = cfg_max_concurrency {
            cfg.max_concurrent_tasks = m;
        }
        if let Some(mem) = cfg_memory_soft_limit_mb {
            cfg.memory_soft_limit_mb = mem;
        }
    }
    let mut cfg = cfg.sanitized();
    cfg.cpu_soft_limit_pct = normalize_low_power_cpu_limit_pct(cfg.cpu_soft_limit_pct);
    // Healthy multi-core desktops must never remain stuck in stale disk `low_power` across restarts.
    if cli_force_low_power.is_none()
        && cli_force_ultra_low_power.is_none()
        && !cfg_default_enabled
        && !cfg_ultra_low_power
        && cfg.effective_tier() == PowerTier::LowPower
    {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        let mem_mb = crate::detect_host_memory_mb();
        if !ha_operators::system_metrics_op::is_small_machine_for_throttling(cores, mem_mb) {
            cfg.enabled = false;
            cfg.tier = Some(PowerTier::Normal);
            cfg.pause_background_patrols = false;
            if let Ok(body) = serde_json::to_string_pretty(&cfg) {
                if let Err(err) = write_file_atomic(&power_mode_path(data_root), &body) {
                    eprintln!("[ha-runtime][power_mode] normalize desktop power-mode.json failed: {err}");
                }
            }
        }
    }
    cfg
}

#[cfg(not(target_os = "android"))]
fn run_cmd_stdout(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

fn sample_cpu_cores() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

fn sample_load_avg_1m() -> Option<f64> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        if let Ok(raw) = std::fs::read_to_string("/proc/loadavg") {
            return raw
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<f64>().ok());
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(out) = run_cmd_stdout("sysctl", &["-n", "vm.loadavg"]) {
            // Format: "{ 2.15 1.98 1.85 }"
            return out
                .trim()
                .trim_matches(|c| c == '{' || c == '}')
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<f64>().ok());
        }
    }
    None
}

fn sample_cpu_usage_pct(cores: usize) -> f64 {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let _ignored = cores;
        if let Ok(raw) = std::fs::read_to_string("/proc/stat") {
            if let Some(first) = raw.lines().next() {
                if let Some(curr) = parse_proc_stat_totals(first) {
                    let lock = PREV_LINUX_CPU.get_or_init(|| Mutex::new(None));
                    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    let pct = if let Some(prev) = *guard {
                        compute_cpu_pct_from_totals(prev, curr)
                    } else {
                        0.0
                    };
                    *guard = Some(curr);
                    return pct;
                }
            }
        }
        return 0.0;
    }
    #[cfg(target_os = "macos")]
    {
        // Fast non-blocking sum of process %CPU normalized by logical core count
        if let Some(out) = run_cmd_stdout("ps", &["-A", "-o", "%cpu="]) {
            let sum: f64 = out
                .lines()
                .filter_map(|l| l.trim().parse::<f64>().ok())
                .sum();
            let pct = (sum / (cores.max(1) as f64)).clamp(0.0, 100.0);
            return (pct * 10.0).round() / 10.0;
        }
        0.0
    }
    #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "macos")))]
    {
        let _ignored = cores;
        0.0
    }
}

fn sample_process_rss_mb() -> f64 {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        if let Ok(raw) = std::fs::read_to_string("/proc/self/status") {
            for line in raw.lines() {
                if let Some(rest) = line.strip_prefix("VmRSS:") {
                    if let Some(kb_str) = rest.split_whitespace().next() {
                        if let Ok(kb) = kb_str.parse::<f64>() {
                            return ((kb / 1024.0) * 10.0).round() / 10.0;
                        }
                    }
                }
            }
        }
        0.0
    }
    #[cfg(target_os = "macos")]
    {
        let pid = std::process::id().to_string();
        if let Some(out) = run_cmd_stdout("ps", &["-o", "rss=", "-p", &pid]) {
            if let Ok(kb) = out.trim().parse::<f64>() {
                return ((kb / 1024.0) * 10.0).round() / 10.0;
            }
        }
        0.0
    }
    #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "macos")))]
    {
        0.0
    }
}

fn sample_host_memory_mb() -> (u64, u64, f64) {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        if let Ok(raw) = std::fs::read_to_string("/proc/meminfo") {
            let mut total_kb = 0u64;
            let mut avail_kb = 0u64;
            for line in raw.lines() {
                if let Some(rest) = line.strip_prefix("MemTotal:") {
                    total_kb = rest
                        .split_whitespace()
                        .next()
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(0);
                } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
                    avail_kb = rest
                        .split_whitespace()
                        .next()
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(0);
                }
            }
            if total_kb > 0 {
                let used_kb = total_kb.saturating_sub(avail_kb);
                let total_mb = total_kb / 1024;
                let used_mb = used_kb / 1024;
                let pct = ((used_kb as f64 / total_kb as f64) * 1000.0).round() / 10.0;
                return (used_mb, total_mb, pct);
            }
        }
        return (0, 0, 0.0);
    }
    #[cfg(target_os = "macos")]
    {
        let total_bytes = run_cmd_stdout("sysctl", &["-n", "hw.memsize"])
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let total_mb = total_bytes / (1024 * 1024);
        if total_mb == 0 {
            return (0, 0, 0.0);
        }
        if let Some(vm) = run_cmd_stdout("vm_stat", &[]) {
            let page_size = vm
                .lines()
                .next()
                .and_then(|l| {
                    let marker = "page size of ";
                    let idx = l.find(marker)?;
                    let rest = &l[idx + marker.len()..];
                    rest.split_whitespace().next()?.parse::<u64>().ok()
                })
                .unwrap_or(16384);
            let mut active = 0u64;
            let mut wired = 0u64;
            let mut compressed = 0u64;
            for line in vm.lines() {
                let parse_pages = |l: &str| -> u64 {
                    l.split(':')
                        .nth(1)
                        .map(|v| v.trim().trim_end_matches('.'))
                        .and_then(|v| v.parse::<u64>().ok())
                        .unwrap_or(0)
                };
                if line.starts_with("Pages active:") {
                    active = parse_pages(line);
                } else if line.starts_with("Pages wired down:") {
                    wired = parse_pages(line);
                } else if line.starts_with("Pages occupied by compressor:") {
                    compressed = parse_pages(line);
                }
            }
            let used_bytes = active
                .saturating_add(wired)
                .saturating_add(compressed)
                .saturating_mul(page_size);
            let used_mb = (used_bytes / (1024 * 1024)).min(total_mb);
            let pct = ((used_mb as f64 / total_mb as f64) * 1000.0).round() / 10.0;
            return (used_mb, total_mb, pct);
        }
        (0, total_mb, 0.0)
    }
    #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "macos")))]
    {
        (0, 0, 0.0)
    }
}

fn sample_disk_metric(data_root: &Path) -> DiskMetric {
    let target = if data_root.exists() {
        data_root
    } else {
        Path::new("/")
    };
    #[cfg(unix)]
    {
        return sample_disk_metric_statvfs(target).unwrap_or_default();
    }
    #[cfg(not(unix))]
    {
        let target_str = target.to_string_lossy().to_string();
        if let Some(out) = run_cmd_stdout("df", &["-kP", &target_str]) {
            if let Some(m) = parse_df_posix_kb(&out, &target_str) {
                return m;
            }
        }
        DiskMetric::default()
    }
}

#[cfg(unix)]
fn sample_disk_metric_statvfs(target: &Path) -> Option<DiskMetric> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    #[repr(C)]
    #[cfg(target_os = "macos")]
    struct Statvfs {
        f_bsize: std::ffi::c_ulong,
        f_frsize: std::ffi::c_ulong,
        f_blocks: u32,
        f_bfree: u32,
        f_bavail: u32,
        f_files: u32,
        f_ffree: u32,
        f_favail: u32,
        f_fsid: std::ffi::c_ulong,
        f_flag: std::ffi::c_ulong,
        f_namemax: std::ffi::c_ulong,
    }

    #[repr(C)]
    #[cfg(any(target_os = "linux", target_os = "android"))]
    struct Statvfs {
        f_bsize: std::ffi::c_ulong,
        f_frsize: std::ffi::c_ulong,
        f_blocks: u64,
        f_bfree: u64,
        f_bavail: u64,
        f_files: u64,
        f_ffree: u64,
        f_favail: u64,
        f_fsid: std::ffi::c_ulong,
        #[cfg(all(target_os = "linux", target_pointer_width = "32"))]
        __f_unused: std::ffi::c_int,
        f_flag: std::ffi::c_ulong,
        f_namemax: std::ffi::c_ulong,
        __f_spare: [u64; 8],
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "android"))]
    {
        extern "C" {
            fn statvfs(path: *const std::ffi::c_char, buf: *mut Statvfs) -> std::ffi::c_int;
        }
        let c_path = CString::new(target.as_os_str().as_bytes()).ok()?;
        let mut st = std::mem::MaybeUninit::<Statvfs>::zeroed();
        // SAFETY: `c_path` is NUL-terminated and `st` is valid writable storage for `statvfs`.
        let rc = unsafe { statvfs(c_path.as_ptr(), st.as_mut_ptr()) };
        if rc != 0 {
            return None;
        }
        let st = unsafe { st.assume_init() };
        let frsize = if st.f_frsize > 0 {
            st.f_frsize
        } else {
            st.f_bsize
        };
        let total_bytes = (st.f_blocks as u64).saturating_mul(frsize);
        let avail_bytes = (st.f_bavail as u64).saturating_mul(frsize);
        let used_bytes = total_bytes.saturating_sub(avail_bytes);
        if total_bytes == 0 {
            return None;
        }
        let used_pct = ((used_bytes as f64 / total_bytes as f64) * 1000.0).round() / 10.0;
        Some(DiskMetric {
            mount: target.to_string_lossy().to_string(),
            used_bytes,
            total_bytes,
            available_bytes: avail_bytes,
            used_pct,
        })
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
    {
        let _ignored = target;
        None
    }
}

fn sample_gpus() -> Vec<GpuMetric> {
    #[cfg(target_os = "android")]
    {
        return Vec::new();
    }
    #[cfg(not(target_os = "android"))]
    {
    use std::sync::OnceLock;
    static NVIDIA_SMI_AVAILABLE: OnceLock<bool> = OnceLock::new();
    let has_nvidia = *NVIDIA_SMI_AVAILABLE.get_or_init(|| {
        Path::new("/dev/nvidia0").exists()
            || run_cmd_stdout("nvidia-smi", &["--version"]).is_some()
    });
    // 1. Try nvidia-smi only when NVIDIA device/binary was detected at startup
    if has_nvidia {
        if let Some(out) = run_cmd_stdout(
            "nvidia-smi",
            &[
                "--query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu",
                "--format=csv,noheader,nounits",
            ],
        ) {
            let gpus = parse_nvidia_smi_csv(&out);
            if !gpus.is_empty() {
                return gpus;
            }
        }
    }

    // 2. macOS Apple Silicon / Intel GPU via ioreg (fast, zero-sudo)
    #[cfg(target_os = "macos")]
    {
        if let Some(out) = run_cmd_stdout("ioreg", &["-r", "-d", "1", "-w", "0", "-c", "IOAccelerator"]) {
            let gpus = parse_macos_ioreg_gpu(&out);
            if !gpus.is_empty() {
                return gpus;
            }
        }
    }

    Vec::new()
    }
}

pub fn collect_system_metrics_blocking(
    data_root: &Path,
    active_tasks: usize,
    queued_tasks: usize,
) -> SystemMetricsSnapshot {
    let cpu_cores = sample_cpu_cores();
    let cpu_usage_pct = sample_cpu_usage_pct(cpu_cores);
    let load_avg_1m = sample_load_avg_1m();
    let process_rss_mb = sample_process_rss_mb();
    let (memory_used_mb, memory_total_mb, memory_used_pct) = sample_host_memory_mb();
    let disk = sample_disk_metric(data_root);
    let gpus = sample_gpus();
    SystemMetricsSnapshot {
        sampled_at_ms: now_epoch_ms(),
        cpu_usage_pct,
        cpu_cores,
        load_avg_1m,
        process_rss_mb,
        memory_used_mb,
        memory_total_mb,
        memory_used_pct,
        disk,
        gpus,
        active_tasks,
        queued_tasks,
    }
}

impl KernelRuntime {
    pub fn power_mode_config(&self) -> PowerModeConfig {
        self.read_config()
            .power_mode
            .clone()
    }

    pub fn power_tier(&self) -> PowerTier {
        let pm = self.power_mode_config();
        let t = pm.effective_tier();
        if self.config.ultra_low_power && t == PowerTier::Normal {
            PowerTier::UltraLowPower
        } else {
            t
        }
    }

    pub fn power_tier_profile(&self) -> PowerTierProfile {
        resolve_power_tier_profile(self.power_tier())
    }

    pub fn is_peripheral_plugin_allowed(&self, plugin_id: &str) -> bool {
        is_peripheral_plugin_allowed(self.power_tier(), plugin_id)
    }

    pub fn latest_system_metrics(&self) -> Option<SystemMetricsSnapshot> {
        self.read_config()
            .latest_system_metrics
            .clone()
    }

    pub fn current_power_throttle(&self) -> ThrottleDecision {
        let st = self.read_config();
        evaluate_power_throttle(
            &st.power_mode,
            self.config.max_concurrent_tasks,
            throttle_metrics_view(st.latest_system_metrics.as_ref()).as_ref(),
        )
    }

    pub fn effective_max_concurrency(&self) -> usize {
        self.current_power_throttle().effective_max_concurrency
    }

    pub fn should_pause_background_patrols(&self) -> bool {
        let st = self.read_config();
        st.power_mode.enabled && st.power_mode.pause_background_patrols
    }

    pub async fn sample_and_update_system_metrics(self: &Arc<Self>) -> SystemMetricsSnapshot {
        let (active_tasks, queued_tasks) = {
            let st = self.read_scheduler();
            (st.active.len(), st.queue.len())
        };
        let data_root = self.config.data_root.clone();
        let snap = tokio::task::spawn_blocking(move || {
            collect_system_metrics_blocking(&data_root, active_tasks, queued_tasks)
        })
        .await
        .unwrap_or_default();

        let should_drain = {
            let unthrottled = {
                let mut st = self.write_config();
                let prev_throttled = evaluate_power_throttle(
                    &st.power_mode,
                    self.config.max_concurrent_tasks,
                    throttle_metrics_view(st.latest_system_metrics.as_ref()).as_ref(),
                )
                .pause_new_tasks;
                st.latest_system_metrics = Some(snap.clone());
                st.system_metrics_history.push_back(snap.clone());
                while st.system_metrics_history.len() > 720 {
                    st.system_metrics_history.pop_front();
                }
                let now_throttled = evaluate_power_throttle(
                    &st.power_mode,
                    self.config.max_concurrent_tasks,
                    throttle_metrics_view(st.latest_system_metrics.as_ref()).as_ref(),
                )
                .pause_new_tasks;
                prev_throttled && !now_throttled
            };
            unthrottled && !self.read_scheduler().queue.is_empty()
        };
        if should_drain {
            self.drain_queue();
        }
        snap
    }

    pub fn compute_resource_impact_summary(&self) -> Option<ResourceImpactSummary> {
        let st = self.read_config();
        let samples: Vec<SystemMetricsSnapshot> = st.system_metrics_history.iter().cloned().collect();
        if samples.is_empty() {
            return st
                .latest_system_metrics
                .as_ref()
                .and_then(|m| summarize_agent_resource_impact(std::slice::from_ref(m)));
        }
        summarize_agent_resource_impact(&samples)
    }

    /// Persists a periodic host status & estimated agent CPU/GPU/Memory delta summary
    /// under `<data_root>/memory/host-resource-summary.{jsonl,md}` and returns the formatted
    /// summary block for Memory Agent patrol context.
    pub fn record_periodic_host_resource_summary(&self, trigger: &str) -> Option<String> {
        let summary = self.compute_resource_impact_summary()?;
        let (node_id, power, throttle) = {
            let st = self.read_config();
            let th = evaluate_power_throttle(
                &st.power_mode,
                self.config.max_concurrent_tasks,
                throttle_metrics_view(st.latest_system_metrics.as_ref()).as_ref(),
            );
            (st.cluster.local_node_id.clone(), st.power_mode.clone(), th)
        };
        let text = format_resource_impact_summary_zh(&node_id, &summary, &power, &throttle);
        let ts = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let mem_dir = self.config.data_root.join("memory");
        let jsonl_path = mem_dir.join("host-resource-summary.jsonl");
        let md_path = mem_dir.join("host-resource-summary.md");

        let mut records: Vec<Value> = std::fs::read_to_string(&jsonl_path)
            .ok()
            .map(|raw| {
                raw.lines()
                    .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                    .collect()
            })
            .unwrap_or_default();
        records.push(json!({
            "ts": ts,
            "trigger": trigger,
            "nodeId": node_id,
            "lowPowerEnabled": power.enabled,
            "throttled": throttle.throttled,
            "summary": summary,
        }));
        if records.len() > 200 {
            let drain_n = records.len() - 200;
            records.drain(0..drain_n);
        }
        let jsonl_body = records
            .iter()
            .filter_map(|v| serde_json::to_string(v).ok())
            .collect::<Vec<_>>()
            .join("\n");
        if let Err(e) = ha_store::write_file_atomic(&jsonl_path, &(jsonl_body + "\n")) {
            eprintln!("[ha-runtime] persist system metrics jsonl failed: {e}");
        }

        let mut md = format!(
            "# 本机周期资源监控与 Agent 占用变化汇总\n\n最近更新：{ts}（触发源：`{trigger}`）\n\n{text}\n\n## 近期周期记录（最近 12 条）\n\n| 时间 (UTC) | 触发源 | 样本(闲/忙) | CPU 变化 / 峰值 | 内存 RSS 变化 / 峰值 | GPU 变化 / 峰值 | 磁盘 | 低功耗 |\n| --- | --- | --- | --- | --- | --- | --- | --- |\n"
        );
        for rec in records.iter().rev().take(12) {
            let s = &rec["summary"];
            let fmt_d = |v: &Value, u: &str| match v.as_f64() {
                Some(x) if x >= 0.0 => format!("+{x:.1}{u}"),
                Some(x) => format!("{x:.1}{u}"),
                None => "—".into(),
            };
            let cpu_col = format!(
                "{} / {:.1}%",
                fmt_d(&s["estimatedAgentCpuDeltaPct"], "%"),
                s["peakCpuPct"].as_f64().unwrap_or(0.0)
            );
            let rss_col = format!(
                "{} / {:.1}MB",
                fmt_d(&s["estimatedAgentRssDeltaMb"], "MB"),
                s["peakRssMb"].as_f64().unwrap_or(0.0)
            );
            let gpu_col = if s["peakGpuPct"].is_number() {
                format!(
                    "{} / {:.1}%",
                    fmt_d(&s["estimatedAgentGpuDeltaPct"], "%"),
                    s["peakGpuPct"].as_f64().unwrap_or(0.0)
                )
            } else {
                "—".into()
            };
            md.push_str(&format!(
                "| {} | {} | {}/{} | {} | {} | {} | {:.1}% | {} |\n",
                rec["ts"].as_str().unwrap_or(""),
                rec["trigger"].as_str().unwrap_or(""),
                s["idleSamples"].as_u64().unwrap_or(0),
                s["activeSamples"].as_u64().unwrap_or(0),
                cpu_col,
                rss_col,
                gpu_col,
                s["latestDiskUsedPct"].as_f64().unwrap_or(0.0),
                if rec["lowPowerEnabled"].as_bool().unwrap_or(false) { "开" } else { "关" },
            ));
        }
        if let Err(e) = ha_store::write_file_atomic(&md_path, &md) {
            eprintln!("[ha-runtime] persist system metrics markdown failed: {e}");
        }
        Some(text)
    }

    pub async fn get_system_metrics_report(self: &Arc<Self>) -> Value {
        let cached = self.latest_system_metrics();
        let now = now_epoch_ms();
        let metrics = match cached {
            Some(m) if now.saturating_sub(m.sampled_at_ms) <= 4_000 => m,
            _ => self.sample_and_update_system_metrics().await,
        };
        let resource_summary = self.compute_resource_impact_summary();
        let (node_id, power_mode, throttle) = {
            let st = self.read_config();
            let throttle = evaluate_power_throttle(
                &st.power_mode,
                self.config.max_concurrent_tasks,
                throttle_metrics_view(Some(&metrics)).as_ref(),
            );
            (
                st.cluster.local_node_id.clone(),
                st.power_mode.clone(),
                throttle,
            )
        };
        json!({
            "ok": true,
            "nodeId": node_id,
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "uptimeSecs": self.started_at.elapsed().as_secs(),
            "normalMaxConcurrency": self.config.max_concurrent_tasks,
            "metrics": metrics,
            "resourceSummary": resource_summary,
            "powerMode": power_mode,
            "throttle": throttle,
        })
    }

    pub fn update_power_mode(
        self: &Arc<Self>,
        next: PowerModeConfig,
    ) -> Result<(PowerModeConfig, ThrottleDecision), String> {
        let mut clean = next.sanitized();
        clean.cpu_soft_limit_pct = normalize_low_power_cpu_limit_pct(clean.cpu_soft_limit_pct);
        let body = serde_json::to_string_pretty(&clean)
            .map_err(|e| format!("failed to serialize power-mode.json: {e}"))?;
        write_file_atomic(&power_mode_path(&self.config.data_root), &body)
            .map_err(|e| e.to_string())?;
        let throttle = {
            let mut st = self.write_config();
            st.power_mode = clean.clone();
            evaluate_power_throttle(
                &st.power_mode,
                self.config.max_concurrent_tasks,
                throttle_metrics_view(st.latest_system_metrics.as_ref()).as_ref(),
            )
        };
        self.broadcast_update(
            "system.power_mode",
            json!({
                "powerMode": clean,
                "throttle": throttle,
            }),
        );
        self.drain_queue();
        if !throttle.low_power_enabled || !throttle.throttled {
            self.provider_recovery_notify.notify_one();
        }
        Ok((clean, throttle))
    }

    /// Read-only passive health snapshot of the sealed Bedrock kernel.
    /// Aggregates telemetry from live memory, bounded usage ledger tail, plugin registry,
    /// and `<data_root>/releases/bedrock/bedrock.json` with ZERO mutations or restarts.
    pub fn bedrock_health_snapshot(&self) -> ha_types::BedrockHealthSnapshot {
        use std::io::{Read, Seek, SeekFrom};

        let mut kv_cache_prefix_hit_rate_pct = 0.0;
        let ledger_path = self.usage_ledger_path();
        if let Ok(mut file) = std::fs::File::open(&ledger_path) {
            if let Ok(meta) = file.metadata() {
                const TAIL_BYTES: u64 = 128 * 1024;
                let len = meta.len();
                let start = len.saturating_sub(TAIL_BYTES);
                if file.seek(SeekFrom::Start(start)).is_ok() {
                    let mut buf = Vec::with_capacity((len - start) as usize);
                    if file.read_to_end(&mut buf).is_ok() {
                        let raw = String::from_utf8_lossy(&buf);
                        let lines: Vec<&str> = raw.lines().collect();
                        let skip_first = usize::from(start > 0 && !lines.is_empty());
                        let mut sum_in = 0u64;
                        let mut sum_cached = 0u64;
                        for line in &lines[skip_first..] {
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            if let Ok(rec) = serde_json::from_str::<
                                ha_operators::stats_op::UsageLedgerRecord,
                            >(trimmed)
                            {
                                if rec.ok {
                                    sum_in = sum_in.saturating_add(rec.input_tokens);
                                    sum_cached = sum_cached.saturating_add(rec.cached_input_tokens);
                                }
                            }
                        }
                        if sum_in > 0 {
                            let pct = (sum_cached as f64 / sum_in as f64) * 100.0;
                            kv_cache_prefix_hit_rate_pct = (pct * 10.0).round() / 10.0;
                        }
                    }
                }
            }
        }

        let mut compaction_trigger_count = 0u64;
        let mut turn_stall_or_timeout_count = 0u64;
        let mut boot_recovery_quarantine_count = 0u64;
        let mut lease_epoch_conflict_count = 0u64;
        {
            let st = self.read_scheduler();
            for task in st.tasks.values() {
                if task.checkpoint.is_some() || !task.checkpoints.is_empty() {
                    compaction_trigger_count = compaction_trigger_count
                        .saturating_add(task.checkpoints.len().max(1) as u64);
                }
                if let Some(ref err) = task.error {
                    let code_lower = err.code.to_ascii_lowercase();
                    let msg_lower = err.message.to_ascii_lowercase();
                    if code_lower.contains("poison_pill_quarantined")
                        || msg_lower.contains("poison_pill_quarantined")
                    {
                        boot_recovery_quarantine_count =
                            boot_recovery_quarantine_count.saturating_add(1);
                    }
                    if code_lower.contains("timeout")
                        || code_lower.contains("stall")
                        || msg_lower.contains("timed out")
                        || msg_lower.contains("stalled")
                    {
                        turn_stall_or_timeout_count =
                            turn_stall_or_timeout_count.saturating_add(1);
                    }
                    if code_lower.contains("epoch")
                        || code_lower.contains("lease_conflict")
                        || msg_lower.contains("owner_epoch")
                        || msg_lower.contains("lease conflict")
                    {
                        lease_epoch_conflict_count = lease_epoch_conflict_count.saturating_add(1);
                    }
                }
            }
        }

        let observing_plugins_count = self
            .plugin_host
            .registry
            .load_state()
            .map(|s| {
                s.plugins
                    .values()
                    .filter(|e| e.status == ha_types::PluginLifecycleStatus::Observing)
                    .count()
            })
            .unwrap_or(0);

        let sealed_bedrock_version = [
            self.config.data_root.join("releases").join("bedrock").join("bedrock.json"),
            self.config.data_root.join("bedrock").join("bedrock.json"),
        ]
        .iter()
        .find_map(|p| {
            std::fs::read_to_string(p)
                .ok()
                .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                .and_then(|v| {
                    v.get("version")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                })
        });

        let mut anomalies = Vec::new();
        if boot_recovery_quarantine_count > 0 {
            anomalies.push(format!(
                "boot_recovery quarantined {boot_recovery_quarantine_count} poison-pill task(s)"
            ));
        }
        if lease_epoch_conflict_count > 0 {
            anomalies.push(format!(
                "detected {lease_epoch_conflict_count} lease epoch conflict(s)"
            ));
        }
        let healthy = anomalies.is_empty();

        ha_types::BedrockHealthSnapshot {
            kv_cache_prefix_hit_rate_pct,
            compaction_trigger_count,
            turn_stall_or_timeout_count,
            boot_recovery_quarantine_count,
            lease_epoch_conflict_count,
            observing_plugins_count,
            sealed_bedrock_version,
            healthy,
            anomalies,
            captured_at_ms: now_epoch_ms(),
        }
    }

    pub(crate) fn spawn_system_metrics_loop(self: &Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            let mut last_summary_at = std::time::Instant::now();
            loop {
                drop(rt.sample_and_update_system_metrics().await);
                if last_summary_at.elapsed() >= Duration::from_secs(1800) {
                    drop(rt.record_periodic_host_resource_summary("periodic_30m"));
                    last_summary_at = std::time::Instant::now();
                }
                let profile = rt.power_tier_profile();
                let has_active_tasks = !rt.read_scheduler().active.is_empty();
                let interval = Duration::from_secs(if has_active_tasks {
                    profile.metrics_poll_active_secs
                } else {
                    profile.metrics_poll_idle_secs
                });
                tokio::time::sleep(interval).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_power_cpu_throttle_requires_total_capacity_over_90pct() {
        // Persisted/legacy 80% soft limit is raised to the 90% total-capacity floor.
        assert_eq!(normalize_low_power_cpu_limit_pct(80.0), 90.0);
        assert_eq!(normalize_low_power_cpu_limit_pct(95.0), 95.0);

        let pm = PowerModeConfig {
            enabled: true,
            tier: Some(PowerTier::LowPower),
            max_concurrent_tasks: 4,
            cpu_soft_limit_pct: normalize_low_power_cpu_limit_pct(80.0),
            ..Default::default()
        }
        .sanitized();

        // 4-core small edge host at 45.9% total capacity usage (even with load-1m 48) must not throttle.
        let small_half_idle = SystemMetricsSnapshot {
            cpu_usage_pct: 45.9,
            cpu_cores: 4,
            memory_total_mb: 4_096,
            load_avg_1m: Some(48.0),
            ..Default::default()
        };
        let th = evaluate_power_throttle(&pm, 8, Some(&small_half_idle));
        assert!(
            th.reasons.iter().all(|r| !r.starts_with("cpu_usage_exceeded")),
            "unexpected CPU throttle: {:?}",
            th.reasons
        );

        // Total compute capacity above 90% throttles on a small edge host.
        let saturated_small = SystemMetricsSnapshot {
            cpu_usage_pct: 91.0,
            cpu_cores: 4,
            memory_total_mb: 4_096,
            load_avg_1m: Some(8.0),
            ..Default::default()
        };
        let th_hot = evaluate_power_throttle(&pm, 8, Some(&saturated_small));
        assert!(
            th_hot
                .reasons
                .iter()
                .any(|r| r.starts_with("cpu_usage_exceeded:91.0%>90.0%")),
            "unexpected reasons: {:?}",
            th_hot.reasons
        );
        assert_eq!(th_hot.effective_max_concurrency, 2);

        // Healthy multi-core desktop host (>4 cores, >=8 GB) must never throttle even at 95% CPU.
        let saturated_desktop = SystemMetricsSnapshot {
            cpu_usage_pct: 95.0,
            cpu_cores: 32,
            memory_total_mb: 65_536,
            load_avg_1m: Some(30.0),
            ..Default::default()
        };
        let th_desktop = evaluate_power_throttle(&pm, 32, Some(&saturated_desktop));
        assert!(!th_desktop.low_power_enabled);
        assert!(!th_desktop.throttled);
        assert_eq!(th_desktop.effective_max_concurrency, 32);

        // Exactly 90% is not "> 90%".
        let boundary = SystemMetricsSnapshot {
            cpu_usage_pct: 90.0,
            cpu_cores: 4,
            memory_total_mb: 4_096,
            ..Default::default()
        };
        let th_boundary = evaluate_power_throttle(&pm, 8, Some(&boundary));
        assert!(
            th_boundary.reasons.iter().all(|r| !r.starts_with("cpu_usage_exceeded")),
            "unexpected reasons: {:?}",
            th_boundary.reasons
        );

        // GPU utilization (e.g. macOS ioreg 98%) must not trigger throttling even on small hosts.
        let gpu_busy = SystemMetricsSnapshot {
            cpu_usage_pct: 20.0,
            cpu_cores: 4,
            memory_total_mb: 4_096,
            gpus: vec![GpuMetric {
                name: "Apple GPU".into(),
                utilization_pct: Some(98.0),
                memory_used_mb: None,
                memory_total_mb: None,
                temperature_c: None,
            }],
            ..Default::default()
        };
        let th_gpu = evaluate_power_throttle(
            &pm,
            8,
            throttle_metrics_view(Some(&gpu_busy)).as_ref(),
        );
        assert!(
            th_gpu.reasons.iter().all(|r| !r.starts_with("gpu_usage_exceeded")),
            "unexpected GPU throttle: {:?}",
            th_gpu.reasons
        );
        assert!(!th_gpu.throttled, "unexpected throttle: {:?}", th_gpu.reasons);
    }

    #[test]
    fn desktop_host_never_starves_threads_or_persists_auto_low_power() {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        let mem_mb = crate::detect_host_memory_mb();
        if ha_operators::system_metrics_op::is_small_machine_for_throttling(cores, mem_mb) {
            return;
        }
        let (_label, workers, _blocking, _cap) = crate::adaptive_host_profile(true);
        assert!(workers >= 4, "desktop must never drop to 1 tokio worker, got {workers}");

        let dir = std::path::PathBuf::from(format!(
            "/Volumes/extension/tmp/humanagent/pm-desktop-norm-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let stale = json!({
            "enabled": true,
            "tier": "low_power",
            "maxConcurrentTasks": 2,
            "memorySoftLimitMb": 512,
            "cpuSoftLimitPct": 80.0,
            "gpuSoftLimitPct": 85.0,
            "keepAliveHeartbeatMs": 15000,
            "pauseBackgroundPatrols": true
        });
        std::fs::write(power_mode_path(&dir), serde_json::to_string(&stale).unwrap()).unwrap();
        let loaded = load_initial_power_mode(
            &dir,
            InitialPowerModeOverrides {
                default_enabled: false,
                ultra_low_power: false,
                max_concurrency: None,
                memory_soft_limit_mb: None,
                cpu_soft_limit_pct: None,
                gpu_soft_limit_pct: None,
                cli_force_low_power: None,
                cli_force_ultra_low_power: None,
            },
        );
        assert!(!loaded.enabled);
        assert_eq!(loaded.effective_tier(), PowerTier::Normal);
        let persisted: PowerModeConfig =
            serde_json::from_str(&std::fs::read_to_string(power_mode_path(&dir)).unwrap()).unwrap();
        assert!(!persisted.enabled);
        assert_eq!(persisted.effective_tier(), PowerTier::Normal);

        let rt = crate::KernelRuntime::new(
            ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            })),
            true,
        );
        let receipt = rt.apply_disconnected_local_self_protection("test_desktop_overload");
        assert_eq!(receipt["throttlingApplied"], false);
        assert_eq!(rt.power_tier(), PowerTier::Normal);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
