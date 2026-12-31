//! Host profile detection, playground directory management, runtime counters,
//! task error backoff, journal tail readers, and HTTP kernel-tool bridge helpers.

use std::sync::Arc;
use super::*;

/// Shared suffix truncation for bounded stdout/stderr tails.
pub(crate) fn truncate_tail(bytes: &[u8], max_bytes: usize) -> String {
    let slice = if bytes.len() > max_bytes {
        &bytes[bytes.len() - max_bytes..]
    } else {
        bytes
    };
    String::from_utf8_lossy(slice).to_string()
}

/// Shared version identifier formatting for override and evolution snapshots.
pub(crate) fn format_version_id(seq: u64) -> String {
    format!("v{seq:04}")
}

/// Validates a `YYYY-MM-DD` storage date slug.
pub(crate) fn is_valid_date_slug(date: &str) -> bool {
    let bytes = date.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
}

/// Detects host total physical memory in MiB without spawning any subprocesses.
pub fn detect_host_memory_mb() -> u64 {
    crate::platform::total_memory_mb()
}

/// Hardware-adaptive Tokio thread sizing and hot cache limits for an explicit [`PowerTier`].
pub fn adaptive_host_profile_for_tier(
    tier: ha_operators::system_metrics_op::PowerTier,
) -> (&'static str, usize, usize, usize) {
    use ha_operators::system_metrics_op::{resolve_power_tier_profile, PowerTier};
    if tier == PowerTier::UltraLowPower {
        let p = resolve_power_tier_profile(PowerTier::UltraLowPower);
        return (
            p.label,
            p.tokio_worker_threads,
            p.tokio_max_blocking_threads,
            p.live_turn_cache_cap,
        );
    }
    adaptive_host_profile(tier == PowerTier::LowPower)
}

/// Hardware-adaptive Tokio thread sizing and hot cache limits:
/// - Low-memory / low-core / `--low-power`: tight bounds to conserve RAM & threads.
/// - Medium: balanced half-core async workers.
/// - High-memory multi-core desktop (`>= 24 GB` RAM & `>= 16` cores): unleash multi-core parallelism.
pub fn adaptive_host_profile(low_power: bool) -> (&'static str, usize, usize, usize) {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let mem_mb = detect_host_memory_mb();
    let is_small =
        ha_operators::system_metrics_op::is_small_machine_for_throttling(cores, mem_mb);
    if mem_mb < 1_024 || cores <= 1 {
        ("low-power", 1, 4, 2)
    } else if low_power && is_small {
        ("low-power", cores.clamp(2, 2), 6, 4)
    } else if mem_mb < 4_096 || cores <= 4 {
        ("compact", cores.clamp(2, 4), 8, 4)
    } else if low_power || mem_mb < 24_576 || cores < 16 {
        ("balanced", (cores / 2).clamp(4, 8), 24, 16)
    } else {
        (
            "desktop-multicore",
            cores.clamp(8, 16),
            (cores * 2).clamp(32, 64),
            48,
        )
    }
}

impl KernelRuntime {
    pub fn uptime_secs(&self) -> u64 {
        self.started_at.elapsed().as_secs()
    }

    /// Instance-scoped 30s TTL cache for `ifconfig` / `ip` host candidate endpoint discovery.
    pub fn cached_host_candidate_endpoints<F>(
        &self,
        advertise_url: Option<&str>,
        port: u16,
        detect: F,
    ) -> Vec<String>
    where
        F: FnOnce(Option<&str>, u16) -> Vec<String>,
    {
        const TTL: std::time::Duration = std::time::Duration::from_secs(30);
        let adv_owned = advertise_url.map(ToString::to_string);
        {
            let guard = self
                .projection_caches
                .candidate_endpoints_cache
                .read()
                .unwrap_or_else(|e| e.into_inner());
            if let Some((at, ref cached_adv, cached_port, ref urls)) = *guard {
                if at.elapsed() < TTL && *cached_adv == adv_owned && cached_port == port {
                    return urls.clone();
                }
            }
        }
        let detected = detect(advertise_url, port);
        *self
            .projection_caches
            .candidate_endpoints_cache
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), adv_owned, port, detected.clone()));
        detected
    }

    pub fn active_intakes_list(&self) -> Vec<ActiveIntakeRecord> {
        let mut list: Vec<ActiveIntakeRecord> = self
            .read_scheduler()
            .active_intakes
            .values()
            .cloned()
            .collect();
        list.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.request_id.cmp(&b.request_id))
        });
        list
    }

    /// Returns the configured Playground root directory (auto-granted write permission to agents).
    pub fn playground_dir(&self) -> PathBuf {
        self.read_config().playground_dir.clone()
    }

    /// Updates the Playground root directory live (no restart needed), creates the directory,
    /// and persists `[storage].playground_dir` to `config.toml`.
    pub fn set_playground_dir(&self, raw: &str) -> Result<PathBuf, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("playgroundDir 不能为空".to_string());
        }
        let expanded = if let Some(rest) = trimmed.strip_prefix("~/") {
            let home = ha_types::home_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            if home.is_empty() {
                PathBuf::from(trimmed)
            } else {
                PathBuf::from(home).join(rest)
            }
        } else {
            PathBuf::from(trimmed)
        };
        if !expanded.is_absolute() {
            return Err("playgroundDir 必须是绝对路径（例如 /path/to/playground）".to_string());
        }
        ha_types::atomic_fs::ensure_dir(&expanded)
            .map_err(|e| format!("无法创建 Playground 目录 {}: {e}", expanded.display()))?;
        ha_config::persist_playground_dir(&self.config.data_root, &expanded)?;
        {
            let mut st = self.write_config();
            st.playground_dir = expanded.clone();
        }
        self.broadcast_update(
            "config.updated",
            json!({ "playgroundDir": expanded.display().to_string() }),
        );
        Ok(expanded)
    }

    /// Returns true if `path` resides directly inside a `spills` directory and its filename
    /// belongs to any currently live task (`<task_id>-...`).
    fn is_spill_owned_by_live_task(path: &std::path::Path, live_prefixes: &[String]) -> bool {
        if live_prefixes.is_empty() {
            return false;
        }
        let in_spills_dir = path
            .parent()
            .and_then(|p| p.file_name())
            .is_some_and(|n| n == std::ffi::OsStr::new("spills"));
        if !in_spills_dir {
            return false;
        }
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        live_prefixes.iter().any(|prefix| fname.starts_with(prefix))
    }

    /// Removes expired (>24h) and over-budget ephemeral files under
    /// `<playgroundDir>/.ha-tmp/{spills,browser}` bounded by the active [`PowerTierProfile`],
    /// while protecting spill files owned by currently live tasks from mid-run eviction.
    pub fn cleanup_expired_playground_tmp(&self) {
        const TTL_SECS: u64 = 24 * 3600;
        let max_total_bytes: u64 = self
            .power_tier_profile()
            .playground_tmp_max_mb
            .saturating_mul(1024 * 1024);
        let live_prefixes: Vec<String> = self
            .read_scheduler()
            .tasks
            .values()
            .filter(|t| t.status.is_live())
            .map(|t| format!("{}-", t.task_id))
            .collect();
        let tmp_root = self.playground_dir().join(".ha-tmp");
        let now = std::time::SystemTime::now();
        let mut remaining: Vec<(PathBuf, std::time::SystemTime, u64, bool)> = Vec::new();
        for sub in ["spills", "browser"] {
            let dir = tmp_root.join(sub);
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for ent in entries.flatten() {
                let path = ent.path();
                let Ok(meta) = ent.metadata() else { continue };
                if !meta.is_file() {
                    continue;
                }
                let is_live_spill = Self::is_spill_owned_by_live_task(&path, &live_prefixes);
                let modified = meta.modified().unwrap_or(now);
                let age = now.duration_since(modified).map(|d| d.as_secs()).unwrap_or(0);
                if age > TTL_SECS && !is_live_spill {
                    if let Err(err) = ha_types::atomic_fs::remove_file_if_exists(&path) {
                        if err.kind() != std::io::ErrorKind::NotFound {
                            eprintln!(
                                "[ha-runtime][runtime_helpers] remove_file {} failed: {err}",
                                path.display()
                            );
                        }
                    }
                } else {
                    remaining.push((path, modified, meta.len(), is_live_spill));
                }
            }
        }
        let mut total: u64 = remaining.iter().map(|(_, _, sz, _)| *sz).sum();
        if total > max_total_bytes {
            remaining.sort_by_key(|(_, m, _, _)| *m);
            for (path, _, sz, is_live_spill) in remaining {
                if total <= max_total_bytes {
                    break;
                }
                if is_live_spill {
                    continue;
                }
                if ha_types::atomic_fs::remove_file_if_exists(&path).is_ok() {
                    total = total.saturating_sub(sz);
                }
            }
        }
    }

    pub fn record_successful_request(&self) -> u64 {
        self.counters
            .successful_requests
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1
    }

    pub fn successful_requests_count(&self) -> u64 {
        self.counters
            .successful_requests
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Records a consecutive terminal error for `task_id` and returns the exponential backoff
    /// duration (5s -> 10s -> 20s -> 40s -> 60s cap) before this task may hit a provider again.
    pub(crate) fn record_task_error_backoff(&self, task_id: &str) -> std::time::Duration {
        let mut st = self.write_scheduler();
        let prev_count = st.task_error_backoff.get(task_id).map(|(c, _)| *c).unwrap_or(0);
        let (next_count, delay) = ha_operators::retry_op::compute_task_error_backoff(prev_count);
        st.task_error_backoff
            .insert(task_id.to_string(), (next_count, Instant::now() + delay));
        delay
    }

    pub(crate) fn clear_task_error_backoff(&self, task_id: &str) {
        self.write_scheduler().task_error_backoff.remove(task_id);
    }

    pub(crate) fn remaining_task_error_backoff(
        &self,
        task_id: &str,
    ) -> Option<(u32, std::time::Duration)> {
        let st = self.read_scheduler();
        let &(count, until) = st.task_error_backoff.get(task_id)?;
        let now = Instant::now();
        if until > now {
            Some((count, until.duration_since(now)))
        } else {
            None
        }
    }

    pub fn read_task_journal_tail(
        &self,
        task_id: &str,
        max_entries: usize,
    ) -> Vec<ha_types::JournalEntry> {
        self.store
            .replay_tail(&self.store.journal_path(task_id), max_entries, 1024 * 1024)
    }

    pub fn read_task_trace_tail(
        &self,
        task_id: &str,
        max_entries: usize,
    ) -> Vec<ha_types::JournalEntry> {
        let mut entries =
            self.store
                .replay_tail(&self.store.trace_path(task_id), max_entries, 1024 * 1024);
        if entries.is_empty() {
            entries = self.read_task_journal_tail(task_id, max_entries);
        }
        entries
    }

    pub fn tasks_version(&self) -> u64 {
        self.counters
            .tasks_version
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn bump_tasks_version(&self) {
        self.counters
            .tasks_version
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn provider_routing_epoch(&self) -> u64 {
        self.counters
            .provider_routing_epoch
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn bump_provider_routing_epoch(&self) {
        self.counters
            .provider_routing_epoch
            .fetch_add(1, std::sync::atomic::Ordering::Release);
    }

    /// Slims heavy historical fields on terminal or archived tasks in RAM so completed tasks
    /// do not pin full checkpoint arrays, base64 images, or giant outputs permanently.
    pub(crate) fn slim_cold_task_snapshot(snap: &mut TaskSnapshot) {
        let is_cold = snap.archived
            || snap.stage == Some(TaskStage::Closed)
            || snap.status.is_terminal();
        if !is_cold {
            return;
        }
        let keep_warm_main_checkpoints = Self::is_shared_main_session_task(snap)
            && !snap.archived
            && snap.status != TaskStatus::Failed;
        if !keep_warm_main_checkpoints {
            snap.checkpoints.clear();
            snap.checkpoints.shrink_to_fit();
        } else if !snap.checkpoints.is_empty() {
            let last_idx = snap.checkpoints.len().saturating_sub(1);
            let active_id = snap.active_checkpoint_id.as_deref();
            for (idx, ck) in snap.checkpoints.iter_mut().enumerate() {
                let is_active = match active_id {
                    Some(id) => id == ck.checkpoint_id,
                    None => idx == last_idx,
                };
                if !is_active {
                    let owned = std::mem::take(ck);
                    *ck = ha_operators::projection_op::compact_checkpoint(owned);
                }
            }
            snap.checkpoints.shrink_to_fit();
        }
        snap.images.clear();
        snap.images.shrink_to_fit();
        if let Some(ckpt) = snap.checkpoint.take() {
            snap.checkpoint = Some(ha_operators::projection_op::compact_checkpoint(ckpt));
        }
        if snap.output.len() > 2_048 {
            snap.output = ha_operators::projection_op::truncate_chars(&snap.output, 1_200);
            snap.output.shrink_to_fit();
        }
        if snap.prose_updates.len() > 8 {
            let overflow = snap.prose_updates.len() - 8;
            snap.prose_updates.drain(0..overflow);
        }
        for u in &mut snap.prose_updates {
            if u.text.chars().count() > 1_200 {
                u.text = ha_operators::projection_op::truncate_chars(&u.text, 1_200);
            }
        }
        snap.prose_updates.shrink_to_fit();
    }

    #[cfg(test)]
    pub(crate) fn test_slim_cold_task_snapshot(snap: &mut TaskSnapshot) {
        Self::slim_cold_task_snapshot(snap);
    }

    /// Public HTTP bridge for managed execution backends (such as AGY CLI in `"native"` mode)
    /// to invoke HumanAgent's built-in orchestration and context tools (`task.create`,
    /// `ticket.create`, `scope.status`, `checkpoint.read`, `board.read`, `ask.agent`, etc.).
    pub async fn invoke_kernel_tool_http(
        self: &Arc<Self>,
        task_id: &str,
        tool_name: &str,
        arguments: BTreeMap<String, Value>,
    ) -> Result<ha_types::ToolResult, KernelError> {
        let snap = self
            .read_scheduler()
            .tasks
            .get(task_id)
            .cloned()
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;
        let holder = snap
            .current_owner
            .clone()
            .or_else(|| snap.agent_key.clone())
            .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
        let call = ha_types::ToolCall {
            call_id: format!("http-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
            name: tool_name.trim().to_string(),
            arguments,
        };
        match self
            .handle_kernel_tool(task_id, &snap, &holder, &call, &[])
            .await
        {
            Some(res) => Ok(res),
            None => Err(KernelError::Invalid(format!(
                "不支持通过 kernel-tool 桥接调用工具：{tool_name}"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_spill_owned_by_live_task_matches_only_spills_dir_and_live_prefix() {
        let prefixes = vec!["task-live-".to_string(), "task-abc-".to_string()];
        assert!(KernelRuntime::is_spill_owned_by_live_task(
            std::path::Path::new("/playground/.ha-tmp/spills/task-live-call_1.txt"),
            &prefixes
        ));
        assert!(!KernelRuntime::is_spill_owned_by_live_task(
            std::path::Path::new("/playground/.ha-tmp/spills/task-dead-call_1.txt"),
            &prefixes
        ));
        assert!(!KernelRuntime::is_spill_owned_by_live_task(
            std::path::Path::new("/playground/.ha-tmp/browser/task-live-shot.png"),
            &prefixes
        ));
    }

    #[test]
    fn slim_cold_shared_main_compacts_historical_checkpoints_while_preserving_active() {
        let mk = |id: &str, detail_len: usize| ha_types::CheckpointData {
            checkpoint_id: id.into(),
            title: format!("Title {id}"),
            summary: format!("Summary {id}"),
            detail: "x".repeat(detail_len),
            tags: vec!["goal:A".into()],
            recovery_state: Some(serde_json::json!({ "compactTail": { "artifactId": format!("tail-{id}") } })),
            ..Default::default()
        };
        let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "task-shared-main",
            "title": "Shared Main",
            "directive": "test",
            "agentKey": "proj-1:explicit",
            "sessionId": "main",
            "currentOwner": "proj-1:explicit",
            "ownerEpoch": 1,
            "status": "succeeded",
            "createdAt": "2026-12-30T00:00:00Z",
            "updatedAt": "2026-12-30T00:01:00Z"
        }))
        .expect("snapshot");
        let c1 = mk("ckpt-1", 10_000);
        let c2 = mk("ckpt-2", 10_000);
        let c3 = mk("ckpt-3", 10_000);
        snap.active_checkpoint_id = Some("ckpt-3".into());
        snap.checkpoint = Some(c3.clone());
        snap.checkpoints = vec![c1, c2, c3];

        KernelRuntime::test_slim_cold_task_snapshot(&mut snap);

        assert_eq!(snap.checkpoints.len(), 3);
        assert!(snap.checkpoints[0].detail.is_empty(), "historical ckpt-1 detail must be compacted");
        assert!(snap.checkpoints[0].recovery_state.is_none());
        assert_eq!(snap.checkpoints[0].summary, "Summary ckpt-1");
        assert_eq!(snap.checkpoints[0].tags, vec!["goal:A".to_string()]);
        assert!(snap.checkpoints[1].detail.is_empty(), "historical ckpt-2 detail must be compacted");
        assert_eq!(snap.checkpoints[2].checkpoint_id, "ckpt-3");
        assert_eq!(snap.checkpoints[2].detail.len(), 10_000, "active ckpt-3 must stay intact");
        assert!(snap.checkpoints[2].recovery_state.is_some());
    }
}
