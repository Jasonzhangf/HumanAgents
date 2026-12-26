//! Process supervisor, Phase A sandbox canary, Phase B Commit-Confirmed probation,
//! deterministic fallback chain, idle candidate reaper, and disk hygiene for Guardian.

use super::audit::{
    append_audit_event, bedrock_binary_path, bedrock_config_path, bedrock_dir, canary_root,
    dir_size_bytes, notify_ceo_async, now_iso, prepare_canary_sandbox, releases_root,
    restore_control_plane, snapshot_control_plane,
};
use crate::daemon::atomic_replace_symlink_pub;
use ha_operators::guardian_op::{
    evaluate_guardian_fallback_chain, evaluate_guardian_probation, is_config_toml_valid,
    resolve_guardian_canary_mode, GuardianCanaryMode, GuardianEventRecord, GuardianFailureAction,
    GuardianProbationDecision, GuardianSlot, GuardianStatusSnapshot,
};
use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_STDERR_TAIL_BYTES: usize = 4_096;
const HEALTH_CONSECUTIVE_FAIL_LIMIT: u32 = 3;
const CRASH_WINDOW_SECS: u64 = 60;
const CRASH_LIMIT_IN_WINDOW: usize = 3;

#[derive(Debug, Clone)]
pub struct GuardianConfig {
    pub host: String,
    pub port: u16,
    pub active_port: u16,
    pub canary_port: u16,
    pub data_root: PathBuf,
    pub ultra_low_power: bool,
    pub headless: bool,
    pub probation_secs: u64,
    pub canary_ttl_secs: u64,
    pub health_timeout_secs: u64,
    pub active_rss_limit_mb: u64,
}

impl Default for GuardianConfig {
    fn default() -> Self {
        Self {
            host: "0.0.0.0".to_string(),
            port: 10_086,
            active_port: 10_087,
            canary_port: 10_088,
            data_root: PathBuf::from(".humanagent"),
            ultra_low_power: true,
            headless: true,
            probation_secs: 120,
            canary_ttl_secs: 300,
            health_timeout_secs: 15,
            active_rss_limit_mb: 220,
        }
    }
}

pub struct ManagedChild {
    child: Child,
    pub pid: u32,
    pub binary_path: PathBuf,
    pub release_id: String,
    pub port: u16,
    pub using_bedrock_config: bool,
    pub started_at: Instant,
    stderr_tail: Arc<Mutex<VecDeque<u8>>>,
    stderr_done: Arc<AtomicBool>,
}

impl ManagedChild {
    pub fn spawn(
        binary_path: &Path,
        release_id: String,
        port: u16,
        data_root: &Path,
        ultra_low_power: bool,
        headless: bool,
        explicit_config: Option<&Path>,
    ) -> Result<Self, String> {
        if !binary_path.exists() {
            return Err(format!("binary does not exist: {}", binary_path.display()));
        }
        let mut cmd = Command::new(binary_path);
        cmd.arg("serve")
            .arg("--host")
            .arg("127.0.0.1")
            .arg("--port")
            .arg(port.to_string())
            .arg("--data-root")
            .arg(data_root);
        if headless {
            cmd.arg("--headless");
        }
        if ultra_low_power {
            cmd.arg("--ultra-low-power");
        }
        if let Some(cfg_path) = explicit_config {
            cmd.arg("--config").arg(cfg_path);
        }
        let sealed_chips = bedrock_dir(data_root).join("sealed-chips");
        if sealed_chips.is_dir() {
            cmd.env("APPSDK_SEALED_CHIPS_DIR", &sealed_chips);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to spawn {}: {e}", binary_path.display()))?;
        let pid = child.id();
        let stderr_tail = Arc::new(Mutex::new(VecDeque::with_capacity(MAX_STDERR_TAIL_BYTES)));
        let stderr_done = Arc::new(AtomicBool::new(false));
        if let Some(stderr) = child.stderr.take() {
            let tail_buf = Arc::clone(&stderr_tail);
            let done_flag = Arc::clone(&stderr_done);
            std::thread::spawn(move || {
                let reader = BufReader::new(stderr);
                for line_res in reader.lines() {
                    let Ok(mut line) = line_res else { break };
                    line.push('\n');
                    let mut guard = tail_buf.lock().unwrap_or_else(|e| e.into_inner());
                    for b in line.bytes() {
                        if guard.len() >= MAX_STDERR_TAIL_BYTES {
                            guard.pop_front();
                        }
                        guard.push_back(b);
                    }
                }
                done_flag.store(true, Ordering::Release);
            });
        } else {
            stderr_done.store(true, Ordering::Release);
        }

        Ok(Self {
            child,
            pid,
            binary_path: binary_path.to_path_buf(),
            release_id,
            port,
            using_bedrock_config: explicit_config.is_some(),
            started_at: Instant::now(),
            stderr_tail,
            stderr_done,
        })
    }

    pub fn try_exit_status(&mut self) -> Option<String> {
        match self.child.try_wait() {
            Ok(Some(status)) => Some(format!("{status}")),
            Ok(None) => None,
            Err(e) => Some(format!("wait_error:{e}")),
        }
    }

    /// Briefly waits (up to 120ms) for the stderr reader thread to finish draining EOF
    /// after a fast process exit so `stderrTail` is reliably captured in audit logs.
    pub fn flush_stderr_briefly(&self) {
        let deadline = Instant::now() + Duration::from_millis(120);
        while !self.stderr_done.load(Ordering::Acquire) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn stderr_snapshot(&self) -> Option<String> {
        let guard = self.stderr_tail.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_empty() {
            return None;
        }
        let bytes: Vec<u8> = guard.iter().copied().collect();
        let s = String::from_utf8_lossy(&bytes).trim().to_string();
        (!s.is_empty()).then_some(s)
    }

    pub fn stop(&mut self) {
        #[cfg(unix)]
        {
            extern "C" {
                fn kill(pid: i32, sig: i32) -> i32;
            }
            if let Ok(pid_i32) = i32::try_from(self.pid) {
                // SAFETY: SIGTERM requests graceful shutdown of our own child PID.
                unsafe {
                    let _rc = kill(pid_i32, 15);
                }
            }
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_)) | Err(_)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(80));
        }
        if let Err(err) = self.child.kill() {
            if err.kind() != std::io::ErrorKind::InvalidInput {
                eprintln!("[guardian] kill pid {} failed: {err}", self.pid);
            }
        }
        let _status = self.child.wait();
    }
}

impl Drop for ManagedChild {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct ProbationState {
    pub release_id: String,
    pub binary_path: PathBuf,
    pub started_at: Instant,
    pub duration_secs: u64,
    pub snapshot_dir: Option<PathBuf>,
    pub prev_committed_binary: Option<PathBuf>,
    pub prev_committed_release_id: Option<String>,
}

pub struct CandidateState {
    pub release_id: String,
    pub binary_path: PathBuf,
    pub sandbox_dir: PathBuf,
    pub child: ManagedChild,
    pub last_used: Instant,
}

pub struct GuardianState {
    pub cfg: GuardianConfig,
    pub http_client: reqwest::Client,
    pub active: Option<ManagedChild>,
    pub active_slot: GuardianSlot,
    pub active_healthy: bool,
    pub consecutive_health_fails: u32,
    pub recent_crashes: Vec<Instant>,
    pub probation: Option<ProbationState>,
    pub candidate: Option<CandidateState>,
    pub committed_release_id: Option<String>,
    pub committed_binary_path: Option<PathBuf>,
    pub rollback_count: u64,
    pub last_stderr_tail: Option<String>,
}

pub fn sample_host_available_mem_mb() -> u64 {
    #[cfg(target_os = "linux")]
    {
        if let Ok(raw) = fs::read_to_string("/proc/meminfo") {
            for line in raw.lines() {
                if let Some(rest) = line.strip_prefix("MemAvailable:") {
                    if let Some(kb) = rest
                        .split_whitespace()
                        .next()
                        .and_then(|s| s.parse::<u64>().ok())
                    {
                        return kb / 1024;
                    }
                }
            }
        }
    }
    ha_runtime::detect_host_memory_mb()
}

pub fn sample_pid_rss_mb(pid: u32) -> Option<f64> {
    #[cfg(target_os = "linux")]
    {
        let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                let kb = rest.split_whitespace().next()?.parse::<f64>().ok()?;
                return Some(((kb / 1024.0) * 10.0).round() / 10.0);
            }
        }
        None
    }
    #[cfg(not(target_os = "linux"))]
    {
        let out = Command::new("ps")
            .args(["-o", "rss=", "-p", &pid.to_string()])
            .output()
            .ok()?;
        let kb = String::from_utf8_lossy(&out.stdout).trim().parse::<f64>().ok()?;
        Some(((kb / 1024.0) * 10.0).round() / 10.0)
    }
}

pub async fn wait_for_health(
    client: &reqwest::Client,
    port: u16,
    timeout_secs: u64,
    child_check: Option<&mut ManagedChild>,
) -> Result<serde_json::Value, String> {
    let url = format!("http://127.0.0.1:{port}/api/health");
    let deadline = Instant::now() + Duration::from_secs(timeout_secs.max(1));
    let mut child_opt = child_check;
    let mut last_err = "timeout".to_string();
    while Instant::now() < deadline {
        if let Some(ch) = child_opt.as_deref_mut() {
            if let Some(exit_code) = ch.try_exit_status() {
                ch.flush_stderr_briefly();
                let tail = ch.stderr_snapshot().unwrap_or_default();
                return Err(format!("process exited early ({exit_code}): {tail}"));
            }
        }
        match client
            .get(&url)
            .timeout(Duration::from_secs(2))
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                let body = resp.json::<serde_json::Value>().await.unwrap_or_else(|_| {
                    serde_json::json!({ "ok": true })
                });
                return Ok(body);
            }
            Ok(resp) => last_err = format!("HTTP {}", resp.status()),
            Err(err) => last_err = err.to_string(),
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Err(format!("health check timeout after {timeout_secs}s: {last_err}"))
}

fn read_manifest_current_and_lkg(
    data_root: &Path,
) -> (Option<String>, Option<PathBuf>, Option<String>, Option<PathBuf>) {
    let rel_dir = releases_root(data_root);
    let current_link = rel_dir.join("current");
    let current_target = fs::read_link(&current_link)
        .ok()
        .map(|p| if p.is_absolute() { p } else { rel_dir.join(p) })
        .filter(|p| p.exists())
        .or_else(|| {
            current_link
                .is_file()
                .then_some(current_link)
        });
    let manifest_raw = fs::read_to_string(rel_dir.join("manifest.json")).ok();
    let manifest_json: Option<serde_json::Value> =
        manifest_raw.and_then(|s| serde_json::from_str(&s).ok());
    let cur_id = manifest_json
        .as_ref()
        .and_then(|m| m.get("currentReleaseId").and_then(|x| x.as_str()).map(ToString::to_string))
        .or_else(|| {
            current_target.as_ref().and_then(|p| {
                p.parent()
                    .and_then(|d| d.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
            })
        });
    let mut lkg_id = None;
    let mut lkg_path = None;
    if let Some(arr) = manifest_json
        .as_ref()
        .and_then(|m| m.get("lkgBackups").and_then(|x| x.as_array()))
    {
        for entry in arr {
            let Some(bp) = entry.get("binaryPath").and_then(|x| x.as_str()) else {
                continue;
            };
            let p = PathBuf::from(bp);
            if p.exists() && current_target.as_deref() != Some(p.as_path()) {
                lkg_id = entry
                    .get("releaseId")
                    .and_then(|x| x.as_str())
                    .map(ToString::to_string);
                lkg_path = Some(p);
                break;
            }
        }
    }
    if lkg_path.is_none() {
        let prev_link = rel_dir.join("previous");
        if let Ok(prev_t) = fs::read_link(&prev_link) {
            let resolved = if prev_t.is_absolute() {
                prev_t
            } else {
                rel_dir.join(prev_t)
            };
            if resolved.exists() && current_target.as_deref() != Some(resolved.as_path()) {
                lkg_id = resolved
                    .parent()
                    .and_then(|d| d.file_name())
                    .map(|n| n.to_string_lossy().into_owned());
                lkg_path = Some(resolved);
            }
        }
    }
    (cur_id, current_target, lkg_id, lkg_path)
}

fn persist_committed_release(
    data_root: &Path,
    release_id: &str,
    new_binary: &Path,
) -> Result<(), String> {
    let rel_dir = releases_root(data_root);
    let current_link = rel_dir.join("current");
    let previous_link = rel_dir.join("previous");
    let old_target = fs::read_link(&current_link).ok();
    atomic_replace_symlink_pub(&current_link, new_binary)?;
    if let Some(old_t) = old_target {
        if old_t != new_binary {
            if let Err(err) = atomic_replace_symlink_pub(&previous_link, &old_t) {
                eprintln!("[guardian] update previous symlink failed: {err}");
            }
        }
    }
    let manifest_path = rel_dir.join("manifest.json");
    let mut manifest = fs::read_to_string(&manifest_path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    if let Some(obj) = manifest.as_object_mut() {
        let prev_id = obj.get("currentReleaseId").cloned();
        if let Some(pid) = prev_id {
            obj.insert("previousReleaseId".into(), pid);
        }
        obj.insert("currentReleaseId".into(), serde_json::json!(release_id));
        obj.insert("updatedAt".into(), serde_json::json!(now_iso()));
    }
    let body = serde_json::to_string_pretty(&manifest)
        .map_err(|e| format!("serialize manifest failed: {e}"))?;
    ha_types::atomic_write_str(&manifest_path, &body)
        .map_err(|e| format!("write manifest failed: {e}"))?;
    prune_old_releases(data_root);
    Ok(())
}

/// Keeps strictly `bedrock`, `current`, `previous`, and `snapshots` in `releases/`,
/// pruning stale `rel-*` directories to minimize disk usage on VPS/routers.
pub fn prune_old_releases(data_root: &Path) {
    let rel_dir = releases_root(data_root);
    let mut keep_dirs = std::collections::HashSet::new();
    for link_name in ["current", "previous"] {
        if let Ok(t) = fs::read_link(rel_dir.join(link_name)) {
            if let Some(parent) = t.parent().and_then(|d| d.file_name()) {
                keep_dirs.insert(parent.to_string_lossy().into_owned());
            }
        }
    }
    if let Ok(raw) = fs::read_to_string(rel_dir.join("manifest.json")) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(arr) = v.get("lkgBackups").and_then(|x| x.as_array()) {
                if let Some(first_bp) = arr.first().and_then(|e| e.get("binaryPath")).and_then(|x| x.as_str()) {
                    if let Some(parent) = Path::new(first_bp).parent().and_then(|d| d.file_name()) {
                        keep_dirs.insert(parent.to_string_lossy().into_owned());
                    }
                }
            }
        }
    }
    let Ok(entries) = fs::read_dir(&rel_dir) else {
        return;
    };
    for ent in entries.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        if name.starts_with("rel-") && !keep_dirs.contains(&name) && ent.path().is_dir() {
            if let Err(err) = fs::remove_dir_all(ent.path()) {
                eprintln!("[guardian] prune stale release {} failed: {err}", ent.path().display());
            }
        }
    }
}

pub fn resolve_release_binary(data_root: &Path, release_id: &str) -> Option<PathBuf> {
    let rel_dir = releases_root(data_root);
    let direct = rel_dir.join(release_id).join("humanagent-rs");
    if direct.exists() {
        return Some(direct);
    }
    let canary = canary_root(data_root).join(release_id).join("humanagent-rs");
    if canary.exists() {
        return Some(canary);
    }
    let lkg = rel_dir.join("lkg").join(release_id).join("humanagent-rs");
    if lkg.exists() {
        return Some(lkg);
    }
    None
}

impl GuardianState {
    pub fn new(cfg: GuardianConfig) -> Self {
        let http_client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .pool_idle_timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let (cur_id, cur_path, _, _) = read_manifest_current_and_lkg(&cfg.data_root);
        Self {
            cfg,
            http_client,
            active: None,
            active_slot: GuardianSlot::Active,
            active_healthy: false,
            consecutive_health_fails: 0,
            recent_crashes: Vec::new(),
            probation: None,
            candidate: None,
            committed_release_id: cur_id,
            committed_binary_path: cur_path,
            rollback_count: 0,
            last_stderr_tail: None,
        }
    }

    pub fn record_event(
        &self,
        event: &str,
        slot: Option<GuardianSlot>,
        release_id: Option<String>,
        target_release_id: Option<String>,
        status_code: Option<u16>,
        latency_ms: Option<u64>,
        detail: Option<String>,
        stderr_tail: Option<String>,
    ) {
        append_audit_event(
            &self.cfg.data_root,
            &GuardianEventRecord {
                ts: now_iso(),
                event: event.to_string(),
                slot: slot.map(|s| s.as_str().to_string()),
                release_id,
                target_release_id,
                status_code,
                latency_ms,
                detail,
                stderr_tail,
            },
        );
    }

    pub fn status_snapshot(&self) -> GuardianStatusSnapshot {
        let avail_mem = sample_host_available_mem_mb();
        let bedrock_bin = bedrock_binary_path(&self.cfg.data_root);
        let bedrock_cfg = bedrock_config_path(&self.cfg.data_root);
        let bedrock_meta = fs::read_to_string(bedrock_dir(&self.cfg.data_root).join("bedrock.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
        let bedrock_version = bedrock_meta
            .as_ref()
            .and_then(|v| v.get("version").and_then(|x| x.as_str()).map(ToString::to_string));
        let bedrock_sealed_at = bedrock_meta
            .as_ref()
            .and_then(|v| v.get("sealedAt").and_then(|x| x.as_str()).map(ToString::to_string));
        let safe_backup_provider = bedrock_meta
            .as_ref()
            .and_then(|v| v.get("safeBackupProvider").and_then(|x| x.as_str()).map(ToString::to_string))
            .or_else(|| {
                let raw = fs::read_to_string(self.cfg.data_root.join("config.toml")).ok()?;
                let parsed = ha_config::parse_simple_toml(&raw);
                let sec = parsed
                    .get("safe_backup_provider")
                    .or_else(|| parsed.get("safeBackupProvider"))
                    .and_then(|v| v.as_object())?;
                let pid = sec
                    .get("providerId")
                    .or_else(|| sec.get("provider_id"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?;
                let model = sec
                    .get("model")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                Some(match model {
                    Some(m) => format!("{pid}/{m}"),
                    None => pid.to_string(),
                })
            });
        let probation_remaining = self.probation.as_ref().map(|p| {
            p.duration_secs.saturating_sub(p.started_at.elapsed().as_secs())
        });
        GuardianStatusSnapshot {
            ok: self.active_healthy,
            active_slot: self.active_slot.as_str().to_string(),
            active_release_id: self.active.as_ref().map(|c| c.release_id.clone()),
            active_binary_path: self
                .active
                .as_ref()
                .map(|c| c.binary_path.display().to_string()),
            active_using_bedrock_config: self
                .active
                .as_ref()
                .is_some_and(|c| c.using_bedrock_config),
            active_pid: self.active.as_ref().map(|c| c.pid),
            active_rss_mb: self.active.as_ref().and_then(|c| sample_pid_rss_mb(c.pid)),
            active_healthy: self.active_healthy,
            committed_release_id: self.committed_release_id.clone(),
            committed_binary_path: self
                .committed_binary_path
                .as_ref()
                .map(|p| p.display().to_string()),
            in_probation: self.probation.is_some(),
            probation_remaining_secs: probation_remaining,
            probation_release_id: self.probation.as_ref().map(|p| p.release_id.clone()),
            candidate_release_id: self.candidate.as_ref().map(|c| c.release_id.clone()),
            candidate_pid: self.candidate.as_ref().map(|c| c.child.pid),
            bedrock_available: bedrock_bin.exists(),
            bedrock_config_available: bedrock_cfg.exists(),
            bedrock_version,
            bedrock_sealed_at,
            safe_backup_provider,
            guardian_pid: std::process::id(),
            guardian_rss_mb: sample_pid_rss_mb(std::process::id()),
            rollback_count: self.rollback_count,
            canary_mode: resolve_guardian_canary_mode(avail_mem),
            host_available_mem_mb: avail_mem,
            releases_disk_bytes: dir_size_bytes(&releases_root(&self.cfg.data_root)),
            canary_disk_bytes: dir_size_bytes(&canary_root(&self.cfg.data_root)),
            power_tier: if self.cfg.ultra_low_power {
                "ultra_low_power".to_string()
            } else {
                "low_power".to_string()
            },
        }
    }

    /// Bootstraps Active with deterministic fallback:
    /// `committed -> lkg -> bedrock (main config) -> bedrock (config.bedrock.toml)`.
    pub async fn boot_active_with_fallback(&mut self) -> Result<(), String> {
        let (cur_id, cur_path, lkg_id, lkg_path) =
            read_manifest_current_and_lkg(&self.cfg.data_root);
        self.committed_release_id = cur_id.clone();
        self.committed_binary_path = cur_path.clone();

        let bedrock_bin = bedrock_binary_path(&self.cfg.data_root);
        let bedrock_cfg = bedrock_config_path(&self.cfg.data_root);

        let main_cfg_path = self.cfg.data_root.join("config.toml");
        let main_cfg_corrupt = if main_cfg_path.exists() {
            match fs::read_to_string(&main_cfg_path) {
                Ok(raw) => !is_config_toml_valid(&raw),
                Err(_) => true,
            }
        } else {
            false
        };

        let mut attempts: Vec<(GuardianSlot, String, PathBuf, Option<PathBuf>)> = Vec::new();
        if main_cfg_corrupt && bedrock_bin.exists() && bedrock_cfg.exists() {
            self.record_event(
                "config_corrupt_bedrock_fallback",
                Some(GuardianSlot::Bedrock),
                Some("bedrock-safe-config".to_string()),
                None,
                None,
                None,
                Some("main config.toml failed validation; prioritizing config.bedrock.toml".to_string()),
                None,
            );
            attempts.push((
                GuardianSlot::Bedrock,
                "bedrock-safe-config".to_string(),
                bedrock_bin.clone(),
                Some(bedrock_cfg.clone()),
            ));
        }
        if let Some(p) = cur_path {
            attempts.push((
                GuardianSlot::Active,
                cur_id.unwrap_or_else(|| "current".to_string()),
                p,
                None,
            ));
        }
        if let Some(p) = lkg_path {
            attempts.push((
                GuardianSlot::Lkg,
                lkg_id.unwrap_or_else(|| "lkg".to_string()),
                p,
                None,
            ));
        }
        if bedrock_bin.exists() {
            attempts.push((
                GuardianSlot::Bedrock,
                "bedrock".to_string(),
                bedrock_bin.clone(),
                None,
            ));
            if bedrock_cfg.exists() {
                attempts.push((
                    GuardianSlot::Bedrock,
                    "bedrock-safe-config".to_string(),
                    bedrock_bin,
                    Some(bedrock_cfg),
                ));
            }
        }

        let mut last_err = "no bootable binary found (neither current, lkg, nor bedrock)".to_string();
        for (idx, (slot, rel_id, bin, explicit_cfg)) in attempts.into_iter().enumerate() {
            if let Some(mut prev) = self.active.take() {
                prev.stop();
            }
            let spawn_res = ManagedChild::spawn(
                &bin,
                rel_id.clone(),
                self.cfg.active_port,
                &self.cfg.data_root,
                self.cfg.ultra_low_power || slot == GuardianSlot::Bedrock,
                self.cfg.headless || slot == GuardianSlot::Bedrock,
                explicit_cfg.as_deref(),
            );
            let mut child = match spawn_res {
                Ok(c) => c,
                Err(err) => {
                    self.record_event(
                        "boot_attempt_failed",
                        Some(slot),
                        Some(rel_id),
                        None,
                        None,
                        None,
                        Some(err.clone()),
                        None,
                    );
                    last_err = err;
                    continue;
                }
            };
            match wait_for_health(
                &self.http_client,
                self.cfg.active_port,
                self.cfg.health_timeout_secs,
                Some(&mut child),
            )
            .await
            {
                Ok(_) => {
                    self.active = Some(child);
                    self.active_slot = slot;
                    self.active_healthy = true;
                    self.consecutive_health_fails = 0;
                    self.recent_crashes.clear();
                    if idx > 0 || main_cfg_corrupt {
                        self.rollback_count += 1;
                    }
                    self.record_event(
                        if idx == 0 && !main_cfg_corrupt {
                            "boot_active_ok"
                        } else {
                            "boot_fallback_ok"
                        },
                        Some(slot),
                        Some(rel_id.clone()),
                        None,
                        Some(200),
                        None,
                        Some(format!(
                            "binary={} bedrock_config={}",
                            bin.display(),
                            explicit_cfg.is_some()
                        )),
                        None,
                    );
                    if idx > 0 {
                        notify_ceo_async(
                            self.http_client.clone(),
                            self.cfg.data_root.clone(),
                            "Guardian 启动自动降级".to_string(),
                            format!(
                                "节点启动时已自动降级到槽位 `{}` (`{rel_id}`)，原因：{last_err}",
                                slot.as_str()
                            ),
                        );
                    }
                    return Ok(());
                }
                Err(err) => {
                    let tail = child.stderr_snapshot();
                    child.stop();
                    self.last_stderr_tail = tail.clone();
                    self.record_event(
                        "boot_health_failed",
                        Some(slot),
                        Some(rel_id),
                        None,
                        None,
                        None,
                        Some(err.clone()),
                        tail,
                    );
                    last_err = err;
                }
            }
        }
        self.active_healthy = false;
        Err(last_err)
    }

    pub fn stop_candidate(&mut self, remove_sandbox: bool) {
        if let Some(mut cand) = self.candidate.take() {
            cand.child.stop();
            if remove_sandbox && cand.sandbox_dir.exists() {
                if let Err(err) = fs::remove_dir_all(&cand.sandbox_dir) {
                    eprintln!(
                        "[guardian] remove canary sandbox {} failed: {err}",
                        cand.sandbox_dir.display()
                    );
                }
            }
        }
    }

    /// Runs Phase A sandbox canary on `:canary_port`.
    /// When `promote == true` and Phase A succeeds, enters Phase B ephemeral probation on
    /// `:active_port` (in-memory only; `releases/current` is NOT modified until commit!).
    pub async fn run_canary(
        &mut self,
        source_binary: &Path,
        version: Option<&str>,
        promote: bool,
        probation_secs: Option<u64>,
    ) -> Result<serde_json::Value, String> {
        if !source_binary.exists() {
            let msg = format!("candidate binary missing: {}", source_binary.display());
            self.record_event("canary_rejected", Some(GuardianSlot::Candidate), None, None, None, None, Some(msg.clone()), None);
            return Err(msg);
        }
        let ts = now_iso();
        let ver_slug = version.unwrap_or("canary").trim().replace('/', "_");
        let release_id = format!("rel-{ver_slug}-{ts}");
        let avail_mem = sample_host_available_mem_mb();
        let canary_mode = resolve_guardian_canary_mode(avail_mem);

        // Clean any prior idle candidate first.
        self.stop_candidate(true);

        let sandbox_dir = prepare_canary_sandbox(&self.cfg.data_root, &release_id)?;
        let staged_dir = releases_root(&self.cfg.data_root).join(&release_id);
        fs::create_dir_all(&staged_dir)
            .map_err(|e| format!("failed to create release dir {}: {e}", staged_dir.display()))?;
        let staged_bin = staged_dir.join("humanagent-rs");
        fs::copy(source_binary, &staged_bin)
            .map_err(|e| format!("failed to copy candidate binary: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _err = fs::set_permissions(&staged_bin, fs::Permissions::from_mode(0o755));
        }

        // Memory-adaptive serial mode: stop Active briefly on <512 MiB hosts to avoid OOM.
        let paused_active_for_serial = canary_mode == GuardianCanaryMode::Serial && self.active.is_some();
        if paused_active_for_serial {
            if let Some(mut ch) = self.active.take() {
                ch.stop();
            }
            self.active_healthy = false;
            self.record_event(
                "canary_serial_active_paused",
                Some(GuardianSlot::Active),
                None,
                Some(release_id.clone()),
                None,
                None,
                Some(format!("avail_mem_mb={avail_mem} < 512")),
                None,
            );
        }

        let started = Instant::now();
        let spawn_res = ManagedChild::spawn(
            &staged_bin,
            release_id.clone(),
            self.cfg.canary_port,
            &sandbox_dir,
            true,
            true,
            None,
        );
        let mut child = match spawn_res {
            Ok(c) => c,
            Err(err) => {
                let _err = fs::remove_dir_all(&sandbox_dir);
                let _err = fs::remove_dir_all(&staged_dir);
                self.record_event(
                    "canary_rejected",
                    Some(GuardianSlot::Candidate),
                    Some(release_id),
                    None,
                    None,
                    Some(started.elapsed().as_millis() as u64),
                    Some(err.clone()),
                    None,
                );
                if paused_active_for_serial {
                    let _res = self.boot_active_with_fallback().await;
                }
                return Err(err);
            }
        };

        let health_res = wait_for_health(
            &self.http_client,
            self.cfg.canary_port,
            self.cfg.health_timeout_secs,
            Some(&mut child),
        )
        .await;
        let latency_ms = started.elapsed().as_millis() as u64;

        match health_res {
            Ok(_) => {
                self.record_event(
                    "canary_passed",
                    Some(GuardianSlot::Candidate),
                    Some(release_id.clone()),
                    None,
                    Some(200),
                    Some(latency_ms),
                    Some(format!("mode={canary_mode:?}")),
                    None,
                );
                if !promote {
                    self.candidate = Some(CandidateState {
                        release_id: release_id.clone(),
                        binary_path: staged_bin.clone(),
                        sandbox_dir,
                        child,
                        last_used: Instant::now(),
                    });
                    if paused_active_for_serial {
                        let _res = self.boot_active_with_fallback().await;
                    }
                    return Ok(serde_json::json!({
                        "ok": true,
                        "phase": "canary",
                        "releaseId": release_id,
                        "binaryPath": staged_bin.display().to_string(),
                        "canaryMode": canary_mode,
                        "latencyMs": latency_ms,
                        "promoted": false,
                    }));
                }

                // Promote -> Phase B Commit-Confirmed ephemeral probation (do NOT persist `releases/current` yet!).
                child.stop();
                let _err = fs::remove_dir_all(&sandbox_dir);
                let snap_dir = snapshot_control_plane(&self.cfg.data_root, &release_id).ok();
                if let Some(mut old) = self.active.take() {
                    old.stop();
                }
                let mut new_active = ManagedChild::spawn(
                    &staged_bin,
                    release_id.clone(),
                    self.cfg.active_port,
                    &self.cfg.data_root,
                    self.cfg.ultra_low_power,
                    self.cfg.headless,
                    None,
                )?;
                match wait_for_health(
                    &self.http_client,
                    self.cfg.active_port,
                    self.cfg.health_timeout_secs,
                    Some(&mut new_active),
                )
                .await
                {
                    Ok(_) => {
                        let dur = probation_secs.unwrap_or(self.cfg.probation_secs).max(5);
                        self.probation = Some(ProbationState {
                            release_id: release_id.clone(),
                            binary_path: staged_bin.clone(),
                            started_at: Instant::now(),
                            duration_secs: dur,
                            snapshot_dir: snap_dir,
                            prev_committed_binary: self.committed_binary_path.clone(),
                            prev_committed_release_id: self.committed_release_id.clone(),
                        });
                        self.active = Some(new_active);
                        self.active_slot = GuardianSlot::Active;
                        self.active_healthy = true;
                        self.consecutive_health_fails = 0;
                        self.recent_crashes.clear();
                        self.record_event(
                            "probation_started",
                            Some(GuardianSlot::Active),
                            Some(release_id.clone()),
                            self.committed_release_id.clone(),
                            Some(200),
                            Some(latency_ms),
                            Some(format!("ephemeral_not_persisted probation_secs={dur}")),
                            None,
                        );
                        Ok(serde_json::json!({
                            "ok": true,
                            "phase": "probation",
                            "releaseId": release_id,
                            "binaryPath": staged_bin.display().to_string(),
                            "persisted": false,
                            "probationSecs": dur,
                            "canaryMode": canary_mode,
                        }))
                    }
                    Err(err) => {
                        let tail = new_active.stderr_snapshot();
                        new_active.stop();
                        self.last_stderr_tail = tail.clone();
                        if let Some(ref sd) = snap_dir {
                            let _err = restore_control_plane(&self.cfg.data_root, sd);
                        }
                        self.record_event(
                            "probation_boot_failed",
                            Some(GuardianSlot::Active),
                            Some(release_id),
                            self.committed_release_id.clone(),
                            None,
                            None,
                            Some(err.clone()),
                            tail,
                        );
                        let _res = self.boot_active_with_fallback().await;
                        Err(format!("probation boot failed; reverted: {err}"))
                    }
                }
            }
            Err(err) => {
                let tail = child.stderr_snapshot();
                child.stop();
                let _err = fs::remove_dir_all(&sandbox_dir);
                let _err = fs::remove_dir_all(&staged_dir);
                self.record_event(
                    "canary_rejected",
                    Some(GuardianSlot::Candidate),
                    Some(release_id),
                    None,
                    None,
                    Some(latency_ms),
                    Some(err.clone()),
                    tail,
                );
                if paused_active_for_serial {
                    let _res = self.boot_active_with_fallback().await;
                }
                Err(format!("canary health check failed: {err}"))
            }
        }
    }

    /// Commits the currently running ephemeral probation release onto disk (`releases/current`).
    pub fn commit_probation(&mut self) -> Result<serde_json::Value, String> {
        let Some(prob) = self.probation.take() else {
            return Err("no active probation release to commit".to_string());
        };
        persist_committed_release(&self.cfg.data_root, &prob.release_id, &prob.binary_path)?;
        if let Some(sd) = prob.snapshot_dir {
            let _err = fs::remove_dir_all(sd);
        }
        self.committed_release_id = Some(prob.release_id.clone());
        self.committed_binary_path = Some(prob.binary_path.clone());
        self.record_event(
            "probation_committed",
            Some(GuardianSlot::Active),
            Some(prob.release_id.clone()),
            None,
            Some(200),
            Some(prob.started_at.elapsed().as_millis() as u64),
            Some(prob.binary_path.display().to_string()),
            None,
        );
        Ok(serde_json::json!({
            "ok": true,
            "committed": true,
            "releaseId": prob.release_id,
            "binaryPath": prob.binary_path.display().to_string(),
        }))
    }

    /// Rolls back Active immediately to `committed`, `lkg`, or `bedrock`.
    pub async fn rollback_active(
        &mut self,
        requested_target: Option<&str>,
        reason: &str,
    ) -> Result<serde_json::Value, String> {
        let failed_rel = self.active.as_ref().map(|c| c.release_id.clone());
        let failed_tail = self
            .active
            .as_ref()
            .and_then(|c| c.stderr_snapshot())
            .or_else(|| self.last_stderr_tail.clone());
        if let Some(mut old) = self.active.take() {
            old.stop();
        }
        let prob = self.probation.take();
        if let Some(ref p) = prob {
            if let Some(ref sd) = p.snapshot_dir {
                let _err = restore_control_plane(&self.cfg.data_root, sd);
            }
        }

        let bedrock_bin = bedrock_binary_path(&self.cfg.data_root);
        let bedrock_cfg = bedrock_config_path(&self.cfg.data_root);
        let (_, _, lkg_id, lkg_path) = read_manifest_current_and_lkg(&self.cfg.data_root);

        let action = match requested_target.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("bedrock") => GuardianFailureAction::FallbackToBedrock,
            Some("lkg") => GuardianFailureAction::RollbackToLkg,
            Some("committed") => GuardianFailureAction::RollbackToCommitted,
            _ => evaluate_guardian_fallback_chain(
                prob.is_some(),
                self.committed_binary_path.as_ref().is_some_and(|p| p.exists()),
                lkg_path.as_ref().is_some_and(|p| p.exists()),
                bedrock_bin.exists(),
            ),
        };

        let mut targets: Vec<(GuardianSlot, String, PathBuf, Option<PathBuf>)> = Vec::new();
        match action {
            GuardianFailureAction::RollbackToCommitted => {
                if let Some(p) = self.committed_binary_path.clone() {
                    targets.push((
                        GuardianSlot::Active,
                        self.committed_release_id.clone().unwrap_or_else(|| "committed".into()),
                        p,
                        None,
                    ));
                }
                if let Some(p) = lkg_path.clone() {
                    targets.push((
                        GuardianSlot::Lkg,
                        lkg_id.clone().unwrap_or_else(|| "lkg".into()),
                        p,
                        None,
                    ));
                }
            }
            GuardianFailureAction::RollbackToLkg => {
                if let Some(p) = lkg_path.clone() {
                    targets.push((
                        GuardianSlot::Lkg,
                        lkg_id.clone().unwrap_or_else(|| "lkg".into()),
                        p,
                        None,
                    ));
                }
            }
            GuardianFailureAction::FallbackToBedrock | GuardianFailureAction::RestartActive => {}
        }
        if bedrock_bin.exists() {
            targets.push((
                GuardianSlot::Bedrock,
                "bedrock".into(),
                bedrock_bin.clone(),
                None,
            ));
            if bedrock_cfg.exists() {
                targets.push((
                    GuardianSlot::Bedrock,
                    "bedrock-safe-config".into(),
                    bedrock_bin,
                    Some(bedrock_cfg),
                ));
            }
        }

        let mut last_err = "no rollback target available".to_string();
        for (slot, rel_id, bin, explicit_cfg) in targets {
            let mut ch = match ManagedChild::spawn(
                &bin,
                rel_id.clone(),
                self.cfg.active_port,
                &self.cfg.data_root,
                self.cfg.ultra_low_power || slot == GuardianSlot::Bedrock,
                self.cfg.headless || slot == GuardianSlot::Bedrock,
                explicit_cfg.as_deref(),
            ) {
                Ok(c) => c,
                Err(e) => {
                    last_err = e;
                    continue;
                }
            };
            match wait_for_health(
                &self.http_client,
                self.cfg.active_port,
                self.cfg.health_timeout_secs,
                Some(&mut ch),
            )
            .await
            {
                Ok(_) => {
                    self.active = Some(ch);
                    self.active_slot = slot;
                    self.active_healthy = true;
                    self.consecutive_health_fails = 0;
                    self.recent_crashes.clear();
                    self.rollback_count += 1;
                    self.record_event(
                        if prob.is_some() {
                            "probation_rollback"
                        } else {
                            "rollback_completed"
                        },
                        Some(slot),
                        failed_rel,
                        Some(rel_id.clone()),
                        Some(200),
                        None,
                        Some(reason.to_string()),
                        failed_tail.clone(),
                    );
                    notify_ceo_async(
                        self.http_client.clone(),
                        self.cfg.data_root.clone(),
                        "Guardian 已执行自动回退".to_string(),
                        format!(
                            "原因：{reason}；已回退至槽位 `{}` (`{rel_id}`)；stderr_tail={}",
                            slot.as_str(),
                            failed_tail.as_deref().unwrap_or("(empty)")
                        ),
                    );
                    return Ok(serde_json::json!({
                        "ok": true,
                        "rolledBack": true,
                        "slot": slot.as_str(),
                        "releaseId": rel_id,
                        "reason": reason,
                    }));
                }
                Err(e) => {
                    ch.stop();
                    last_err = e;
                }
            }
        }
        self.active_healthy = false;
        Err(last_err)
    }

    /// Ensures a requested versioned binary (`candidate` | `bedrock` | `<release_id>`) is
    /// running on `:canary_port` inside its isolated sandbox for single-request dispatch.
    pub async fn ensure_dispatch_port(&mut self, target: &str) -> Result<(u16, String), String> {
        let lower = target.trim().to_ascii_lowercase();
        if lower == "active" {
            return Ok((
                self.cfg.active_port,
                self.active
                    .as_ref()
                    .map(|c| c.release_id.clone())
                    .unwrap_or_else(|| "active".into()),
            ));
        }
        if lower == "candidate" {
            if let Some(ref mut cand) = self.candidate {
                if cand.child.try_exit_status().is_none() {
                    cand.last_used = Instant::now();
                    return Ok((self.cfg.canary_port, cand.release_id.clone()));
                }
            }
            return Err("no live candidate runtime running".to_string());
        }

        let (release_id, bin_path) = if lower == "bedrock" {
            let bp = bedrock_binary_path(&self.cfg.data_root);
            if !bp.exists() {
                return Err("bedrock binary is not sealed".to_string());
            }
            ("bedrock-dispatch".to_string(), bp)
        } else {
            let bp = resolve_release_binary(&self.cfg.data_root, target.trim())
                .ok_or_else(|| format!("release binary `{target}` not found"))?;
            (target.trim().to_string(), bp)
        };

        if let Some(ref mut cand) = self.candidate {
            if cand.release_id == release_id && cand.child.try_exit_status().is_none() {
                cand.last_used = Instant::now();
                return Ok((self.cfg.canary_port, cand.release_id.clone()));
            }
        }

        self.stop_candidate(true);
        let sandbox_dir = prepare_canary_sandbox(&self.cfg.data_root, &release_id)?;
        let mut child = ManagedChild::spawn(
            &bin_path,
            release_id.clone(),
            self.cfg.canary_port,
            &sandbox_dir,
            true,
            true,
            None,
        )?;
        match wait_for_health(
            &self.http_client,
            self.cfg.canary_port,
            self.cfg.health_timeout_secs,
            Some(&mut child),
        )
        .await
        {
            Ok(_) => {
                self.candidate = Some(CandidateState {
                    release_id: release_id.clone(),
                    binary_path: bin_path,
                    sandbox_dir,
                    child,
                    last_used: Instant::now(),
                });
                Ok((self.cfg.canary_port, release_id))
            }
            Err(err) => {
                let tail = child.stderr_snapshot();
                child.stop();
                let _err = fs::remove_dir_all(&sandbox_dir);
                self.record_event(
                    "dispatch_boot_failed",
                    Some(GuardianSlot::Candidate),
                    Some(release_id),
                    None,
                    None,
                    None,
                    Some(err.clone()),
                    tail,
                );
                Err(err)
            }
        }
    }

    /// Periodic 5-second watchdog & Commit-Confirmed probation adjudicator.
    pub async fn tick_watchdog(&mut self) {
        // Reap idle on-demand candidate to save RAM & disk.
        if let Some(ref cand) = self.candidate {
            if cand.last_used.elapsed() >= Duration::from_secs(self.cfg.canary_ttl_secs) {
                let rid = cand.release_id.clone();
                self.stop_candidate(true);
                self.record_event(
                    "candidate_reaped_idle",
                    Some(GuardianSlot::Candidate),
                    Some(rid),
                    None,
                    None,
                    None,
                    Some("idle TTL reached".to_string()),
                    None,
                );
            }
        }

        let mut exited_info: Option<String> = None;
        let mut rss_exceeded = false;
        if let Some(ref mut ch) = self.active {
            if let Some(status) = ch.try_exit_status() {
                ch.flush_stderr_briefly();
                exited_info = Some(status);
                self.last_stderr_tail = ch.stderr_snapshot();
            } else if let Some(rss) = sample_pid_rss_mb(ch.pid) {
                if self.cfg.active_rss_limit_mb > 0 && rss > self.cfg.active_rss_limit_mb as f64 {
                    rss_exceeded = true;
                }
            }
        } else {
            exited_info = Some("missing_active_child".to_string());
        }

        let mut health_ok = false;
        if exited_info.is_none() {
            let url = format!("http://127.0.0.1:{}/api/health", self.cfg.active_port);
            health_ok = self
                .http_client
                .get(&url)
                .timeout(Duration::from_secs(2))
                .send()
                .await
                .is_ok_and(|r| r.status().is_success());
        }

        if let Some(status) = exited_info {
            self.active_healthy = false;
            self.consecutive_health_fails = self.consecutive_health_fails.saturating_add(1);
            let now = Instant::now();
            self.recent_crashes
                .retain(|t| now.duration_since(*t) <= Duration::from_secs(CRASH_WINDOW_SECS));
            self.recent_crashes.push(now);
            self.record_event(
                "active_crashed",
                Some(self.active_slot),
                self.active.as_ref().map(|c| c.release_id.clone()),
                None,
                None,
                None,
                Some(format!("exit={status} crashes_60s={}", self.recent_crashes.len())),
                self.last_stderr_tail.clone(),
            );
            // In probation, ANY crash rolls back immediately!
            if self.probation.is_some() {
                let _res = self.rollback_active(None, &format!("probation_crash:{status}")).await;
                return;
            }
            if self.recent_crashes.len() >= CRASH_LIMIT_IN_WINDOW {
                let _res = self
                    .rollback_active(None, &format!("crash_loop:{}_in_60s", self.recent_crashes.len()))
                    .await;
            } else {
                let _res = self.boot_active_with_fallback().await;
            }
            return;
        }

        if health_ok {
            self.active_healthy = true;
            self.consecutive_health_fails = 0;
        } else {
            self.active_healthy = false;
            self.consecutive_health_fails = self.consecutive_health_fails.saturating_add(1);
        }

        let in_probation = self.probation.is_some();
        let healthy_elapsed_ok = self.probation.as_ref().is_some_and(|p| {
            health_ok && p.started_at.elapsed() >= Duration::from_secs(p.duration_secs)
        });
        let crash_limit_hit = self.recent_crashes.len() >= CRASH_LIMIT_IN_WINDOW;
        let health_fail_limit_hit = self.consecutive_health_fails >= HEALTH_CONSECUTIVE_FAIL_LIMIT;

        match evaluate_guardian_probation(
            in_probation,
            healthy_elapsed_ok,
            crash_limit_hit,
            health_fail_limit_hit,
            rss_exceeded,
        ) {
            GuardianProbationDecision::Commit => {
                if let Err(err) = self.commit_probation() {
                    eprintln!("[guardian] commit_probation failed: {err}");
                }
            }
            GuardianProbationDecision::RollbackToPrevious => {
                let _res = self
                    .rollback_active(
                        None,
                        if rss_exceeded {
                            "probation_rss_limit_exceeded"
                        } else {
                            "probation_health_failed"
                        },
                    )
                    .await;
            }
            GuardianProbationDecision::FallbackToBedrock => {
                let _res = self
                    .rollback_active(Some("bedrock"), "probation_fallback_bedrock")
                    .await;
            }
            GuardianProbationDecision::Continue => {
                if !in_probation && (health_fail_limit_hit || rss_exceeded) {
                    let _res = self
                        .rollback_active(
                            None,
                            if rss_exceeded {
                                "steady_state_rss_limit_exceeded"
                            } else {
                                "steady_state_health_failed"
                            },
                        )
                        .await;
                }
            }
        }
    }
}
