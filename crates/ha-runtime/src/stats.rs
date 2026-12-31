use crate::KernelRuntime;
use chrono::Utc;
use ha_operators::stats_op::{
    aggregate_usage_stats_with_task_meta, classify_usage_role, resolve_stats_time_range,
    KnownCachePattern, StatsFilter, TaskUsageMeta, UsageLedgerRecord,
};
use ha_types::{ConsoleAgentRole, TaskLiveStats, TaskSnapshot};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use pipeline_runtime::operators::parse_gate;

const TASK_LIVE_STATS_SNAPSHOT_VERSION: u32 = 1;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedTaskFoldEntry {
    stats: TaskLiveStats,
    earliest_ms: i64,
    latest_exec_ms: i64,
    latest_ok_ms: i64,
}

impl PersistedTaskFoldEntry {
    fn new() -> Self {
        Self {
            stats: TaskLiveStats::default(),
            earliest_ms: i64::MAX,
            latest_exec_ms: i64::MIN,
            latest_ok_ms: i64::MIN,
        }
    }

    fn fold_record(&mut self, r: &UsageLedgerRecord) {
        self.stats.model_calls = self.stats.model_calls.saturating_add(1);
        self.stats.input_tokens = self.stats.input_tokens.saturating_add(r.input_tokens);
        self.stats.output_tokens = self.stats.output_tokens.saturating_add(r.output_tokens);
        self.stats.cached_input_tokens = self
            .stats
            .cached_input_tokens
            .saturating_add(r.cached_input_tokens);
        let eff_total = if r.total_tokens > 0 {
            r.total_tokens
        } else {
            r.input_tokens.saturating_add(r.output_tokens)
        };
        self.stats.total_tokens = self.stats.total_tokens.saturating_add(eff_total);
        self.stats.total_latency_ms = self.stats.total_latency_ms.saturating_add(r.latency_ms);

        if r.ts_ms > 0 && r.ts_ms < self.earliest_ms {
            self.earliest_ms = r.ts_ms;
            if !r.ts.trim().is_empty() {
                self.stats.first_call_at = Some(r.ts.clone());
            }
        }
        if r.ts_ms >= self.latest_exec_ms {
            self.latest_exec_ms = r.ts_ms;
            if !r.provider_id.trim().is_empty() {
                self.stats.provider_id = Some(r.provider_id.trim().to_string());
            }
            if !r.model.trim().is_empty() {
                self.stats.model = Some(r.model.trim().to_string());
            }
            if !r.ts.trim().is_empty() {
                self.stats.last_execution_at = Some(r.ts.clone());
            }
            if r.ok {
                self.stats.last_request_input_tokens = r.input_tokens;
                self.stats.last_request_output_tokens = r.output_tokens;
                self.stats.last_request_cached_input_tokens = r.cached_input_tokens;
            }
        }
        if r.ok && r.ts_ms >= self.latest_ok_ms && !r.ts.trim().is_empty() {
            self.latest_ok_ms = r.ts_ms;
            self.stats.last_activity_at = Some(r.ts.clone());
        }
    }

    fn finalize(&mut self) {
        self.stats.recompute_cache_hit_rate();
        self.stats.duration_ms = self.stats.total_latency_ms;
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedTaskLiveStatsSnapshot {
    version: u32,
    dev: u64,
    ino: u64,
    consumed_len: u64,
    tasks: HashMap<String, PersistedTaskFoldEntry>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageStatsQuery {
    /// `"today"` | `"last_week"` (`"7d"`) | `"cycle"` (`"30d"`) | `"history"` (`"all"`) | `"custom"`
    #[serde(default)]
    pub range: Option<String>,
    /// Inclusive start date `YYYY-MM-DD` (UTC / local date string).
    #[serde(default)]
    pub from: Option<String>,
    /// Inclusive end date `YYYY-MM-DD`.
    #[serde(default)]
    pub to: Option<String>,
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub agent_category: Option<String>,
    #[serde(default)]
    pub work_role: Option<String>,
    /// Optional timezone override (IANA name like `Asia/Shanghai`, `America/Los_Angeles`, `UTC`, or `+08:00`).
    /// Defaults to persisted `statsTimezone` (`Asia/Shanghai`, Beijing UTC+8).
    #[serde(default)]
    pub timezone: Option<String>,
    /// When `true` and `timezone` is supplied, persists `timezone` as the default `statsTimezone`.
    #[serde(default)]
    pub save_timezone: Option<bool>,
}

pub fn classify_task_agent_and_role(
    holder: &str,
    snap: &TaskSnapshot,
) -> (&'static str, &'static str) {
    classify_usage_role(
        ConsoleAgentRole::from_agent_key(holder),
        snap.policy_subagent_role(),
        snap.parent_task_id.is_some(),
    )
}

impl KernelRuntime {
    pub fn usage_ledger_path(&self) -> PathBuf {
        self.config.data_root.join("stats").join("usage.jsonl")
    }

    /// Marks a task's live input-token cache as cleared so stale pre-reset records
    /// in `usage.jsonl` cannot be resurrected on subsequent cold cache lookups.
    pub(crate) fn clear_latest_task_usage_input_tokens(&self, task_id: &str) {
        let cutoff_ms = Utc::now().timestamp_millis();
        self.latest_usage_reset_ms
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .entry(task_id.to_string())
            .and_modify(|v| *v = (*v).max(cutoff_ms))
            .or_insert(cutoff_ms);
        let mut cache = self
            .latest_usage_input_tokens
            .write()
            .unwrap_or_else(|e| e.into_inner());
        for ((tid, _), val) in cache.iter_mut() {
            if tid == task_id {
                *val = None;
            }
        }
    }

    /// Refreshes projected `last_request_input_tokens` right after a checkpoint rotation
    /// compacts the context window so UI telemetry reflects the post-compaction size.
    pub(crate) fn update_task_live_context_after_compaction(
        &self,
        task_id: &str,
        compacted_tokens: usize,
    ) {
        let mut updated = false;
        {
            let mut stats_map = self.task_live_stats.write().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = stats_map.get_mut(task_id) {
                entry.last_request_input_tokens = compacted_tokens as u64;
                entry.last_request_cached_input_tokens = 0;
                entry.last_request_output_tokens = 0;
                updated = true;
            }
        }
        if updated {
            self.bump_tasks_version();
        }
    }

    /// Read the newest successful usage record for one exact task and agent: O(1) in-memory
    /// hot lookup first, falling back to a bounded 4 MiB ledger tail scan only on cold miss.
    pub fn latest_task_usage_input_tokens(&self, task_id: &str, agent_key: &str) -> Option<u64> {
        let key = (task_id.to_string(), agent_key.to_string());
        match self
            .latest_usage_input_tokens
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .copied()
        {
            Some(Some(cached)) => return Some(cached),
            Some(None) => return None,
            None => {}
        }
        let min_ts_ms = self
            .latest_usage_reset_ms
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(task_id)
            .copied();
        use std::io::{Read, Seek, SeekFrom};
        const TAIL_BYTES: u64 = 4 * 1024 * 1024;
        let mut file = std::fs::File::open(self.usage_ledger_path()).ok()?;
        let len = file.metadata().ok()?.len();
        let start = len.saturating_sub(TAIL_BYTES);
        file.seek(SeekFrom::Start(start)).ok()?;
        let mut bytes = Vec::with_capacity((len - start) as usize);
        file.take(len - start).read_to_end(&mut bytes).ok()?;
        let text = String::from_utf8_lossy(&bytes);
        let found = text.lines().rev().find_map(|line| {
            let mut matched = None;
            for record in serde_json::Deserializer::from_str(line)
                .into_iter::<ha_operators::stats_op::UsageLedgerRecord>()
                .flatten()
            {
                if record.ok
                    && record.input_tokens > 0
                    && record.task_id.as_deref() == Some(task_id)
                    && record.agent_key == agent_key
                    && !min_ts_ms.is_some_and(|cutoff| record.ts_ms <= cutoff)
                {
                    matched = Some(record.input_tokens);
                }
            }
            matched
        });
        if let Some(tokens) = found {
            self.latest_usage_input_tokens
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key, Some(tokens));
        } else if min_ts_ms.is_some() {
            self.latest_usage_input_tokens
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key, None);
        }
        found
    }

    pub fn known_cache_patterns_path(&self) -> PathBuf {
        self.config.data_root.join("stats").join("known_cache_patterns.json")
    }

    pub fn load_known_cache_patterns(&self) -> Vec<KnownCachePattern> {
        ha_store::read_json_document::<Vec<KnownCachePattern>>(&self.known_cache_patterns_path())
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub fn upsert_known_cache_pattern(
        &self,
        scope: &str,
        target_key: &str,
        reason: &str,
    ) -> Result<KnownCachePattern, String> {
        let scope = scope.trim();
        let target_key = target_key.trim();
        let reason = reason.trim();
        if scope.is_empty() || target_key.is_empty() {
            return Err("scope and targetKey are required".to_string());
        }
        let id = format!("{scope}:{target_key}");
        let entry = KnownCachePattern {
            id: id.clone(),
            scope: scope.to_string(),
            target_key: target_key.to_string(),
            reason: if reason.is_empty() {
                "用户已标记为已知缓存规律".to_string()
            } else {
                reason.to_string()
            },
            created_at: Utc::now().to_rfc3339(),
        };
        ha_store::mutate_json_document::<Vec<KnownCachePattern>, KnownCachePattern>(
            &self.known_cache_patterns_path(),
            |items| {
                if let Some(existing) = items.iter_mut().find(|x| x.id == id) {
                    *existing = entry.clone();
                } else {
                    items.push(entry.clone());
                }
                (true, entry)
            },
        )
        .map_err(|e| e.to_string())
    }

    pub fn remove_known_cache_pattern(&self, id: &str) -> Result<bool, String> {
        let id = id.trim();
        if id.is_empty() {
            return Err("id is required".to_string());
        }
        ha_store::mutate_json_document::<Vec<KnownCachePattern>, bool>(
            &self.known_cache_patterns_path(),
            |items| {
                let before = items.len();
                items.retain(|x| x.id != id);
                let removed = items.len() != before;
                (removed, removed)
            },
        )
        .map_err(|e| e.to_string())
    }

    pub fn record_model_usage(&self, rec: &UsageLedgerRecord) {
        self.record_model_usage_for_context(rec, true);
    }

    pub fn record_model_usage_for_context(
        &self,
        rec: &UsageLedgerRecord,
        update_live_context_tokens: bool,
    ) {
        if rec.ok {
            let _ignored = self.record_successful_request();
        }
        if let Some(tid) = parse_gate::first_non_empty(&[rec.task_id.as_deref()]) {
            if update_live_context_tokens && rec.ok && rec.input_tokens > 0 {
                self.latest_usage_input_tokens
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert((tid.to_string(), rec.agent_key.clone()), Some(rec.input_tokens));
            }
            {
                let mut stats_map = self.task_live_stats.write().unwrap_or_else(|e| e.into_inner());
                let entry = stats_map.entry(tid.to_string()).or_default();
                if !rec.provider_id.trim().is_empty() {
                    entry.provider_id = Some(rec.provider_id.trim().to_string());
                }
                if !rec.model.trim().is_empty() {
                    entry.model = Some(rec.model.trim().to_string());
                }
                entry.model_calls = entry.model_calls.saturating_add(1);
                entry.input_tokens = entry.input_tokens.saturating_add(rec.input_tokens);
                entry.output_tokens = entry.output_tokens.saturating_add(rec.output_tokens);
                entry.cached_input_tokens = entry
                    .cached_input_tokens
                    .saturating_add(rec.cached_input_tokens);
                entry.total_tokens = entry.total_tokens.saturating_add(rec.total_tokens);
                if rec.ok && update_live_context_tokens {
                    entry.last_request_input_tokens = rec.input_tokens;
                    entry.last_request_output_tokens = rec.output_tokens;
                    entry.last_request_cached_input_tokens = rec.cached_input_tokens;
                    entry.last_request_latency_ms = rec.latency_ms;
                }
                entry.total_latency_ms = entry.total_latency_ms.saturating_add(rec.latency_ms);
                entry.recompute_cache_hit_rate();
                let now_iso =
                    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                if entry.first_call_at.is_none() {
                    entry.first_call_at = Some(if rec.ts.trim().is_empty() {
                        now_iso.clone()
                    } else {
                        rec.ts.clone()
                    });
                }
                entry.last_execution_at = Some(now_iso.clone());
                if rec.ok {
                    entry.last_activity_at = Some(now_iso);
                }
            }
            self.bump_tasks_version();
        }
        if let Err(err) = ha_types::append_jsonl_line(&self.usage_ledger_path(), rec) {
            eprintln!(
                "[ha-runtime][stats] failed to append usage ledger record to {}: {err}",
                self.usage_ledger_path().display()
            );
        }
    }

    fn load_historical_debug_records(&self, cutoff_ms: i64) -> Vec<UsageLedgerRecord> {
        let debug_dir = self.config.data_root.join("debug");
        let Ok(entries) = std::fs::read_dir(&debug_dir) else {
            return Vec::new();
        };
        let task_map: BTreeMap<String, (String, String, Option<String>)> = {
            let st = self.read_scheduler();
            st.tasks
                .iter()
                .map(|(tid, snap)| {
                    let owner = snap
                        .current_owner
                        .as_deref()
                        .or(snap.agent_key.as_deref())
                        .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY);
                    let (cat, wr) = classify_task_agent_and_role(owner, snap);
                    (
                        tid.clone(),
                        (cat.to_string(), wr.to_string(), snap.provider_id.clone()),
                    )
                })
                .collect()
        };

        let mut out = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let Ok(file) = std::fs::File::open(&path) else {
                continue;
            };
            use std::io::BufRead;
            for line_res in std::io::BufReader::new(file).lines() {
                let Ok(line) = line_res else {
                    continue;
                };
                if !line.contains("\"debug.exchange\"") {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if v.get("kind").and_then(|x| x.as_str()) != Some("debug.exchange") {
                    continue;
                }
                let ts_str = v.get("ts").and_then(|x| x.as_str()).unwrap_or("");
                let Ok(dt) = chrono::DateTime::parse_from_rfc3339(ts_str) else {
                    continue;
                };
                let ts_ms = dt.timestamp_millis();
                if ts_ms >= cutoff_ms {
                    continue;
                }
                let Some(data) = v.get("data") else { continue };
                let Some(usage) = data.get("response").and_then(|r| r.get("usage")) else {
                    continue;
                };
                if usage.is_null() {
                    continue;
                }
                let input_tokens = usage.get("inputTokens").and_then(|x| x.as_u64()).unwrap_or(0);
                let output_tokens = usage.get("outputTokens").and_then(|x| x.as_u64()).unwrap_or(0);
                let cached_input_tokens = usage
                    .get("cachedInputTokens")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0);
                let total_tokens = usage
                    .get("totalTokens")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(input_tokens + output_tokens);
                let agent_key = data
                    .get("agentKey")
                    .and_then(|x| x.as_str())
                    .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY)
                    .to_string();
                let task_id = data.get("taskId").and_then(|x| x.as_str()).map(ToString::to_string);
                let model = data
                    .get("model")
                    .and_then(|x| x.as_str())
                    .unwrap_or("unknown")
                    .to_string();
                let project_id = ha_types::project_id_from_agent_key(&agent_key).to_string();
                let (agent_category, work_role, task_pid) = task_id
                    .as_deref()
                    .and_then(|tid| task_map.get(tid))
                    .cloned()
                    .unwrap_or_else(|| {
                        let (cat, work) =
                            classify_usage_role(ConsoleAgentRole::from_agent_key(&agent_key), None, false);
                        (cat.into(), work.into(), None)
                    });
                let provider_id = task_pid
                    .as_deref()
                    .map(ha_config::canonical_provider_id)
                    .unwrap_or("rcc-responses")
                    .to_string();

                out.push(UsageLedgerRecord {
                    ts: ts_str.to_string(),
                    ts_ms,
                    provider_id,
                    key_id: "no-key".into(),
                    model,
                    project_id,
                    agent_key,
                    agent_category,
                    work_role,
                    task_id,
                    ok: true,
                    error_code: None,
                    input_tokens,
                    output_tokens,
                    cached_input_tokens,
                    total_tokens,
                    latency_ms: 0,
                    cache_slot: None,
                    sticky_turn_state_hit: None,
                });
            }
        }
        out
    }

}

#[derive(Debug, Clone)]
pub(crate) struct UsageLedgerIncrementalCache {
    pub(crate) dev: u64,
    pub(crate) ino: u64,
    pub(crate) modified_ns: u128,
    pub(crate) file_len: u64,
    pub(crate) earliest_ms: i64,
    pub(crate) records: std::sync::Arc<Vec<UsageLedgerRecord>>,
}

impl Default for UsageLedgerIncrementalCache {
    fn default() -> Self {
        Self { dev: 0, ino: 0, modified_ns: 0, file_len: 0, earliest_ms: i64::MAX, records: std::sync::Arc::new(Vec::new()), }
    }
}

fn ledger_file_identity(meta: &std::fs::Metadata) -> (u64, u64, u128, u64) {
    #[cfg(unix)]
    let (dev, ino) = {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino())
    };
    #[cfg(not(unix))]
    let (dev, ino) = (0, 0);
    let modified_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    (dev, ino, modified_ns, meta.len())
}

impl KernelRuntime {
    fn load_usage_ledger_incremental(&self) -> (std::sync::Arc<Vec<UsageLedgerRecord>>, i64) {
        use std::io::{Read, Seek, SeekFrom};

        let path = self.usage_ledger_path();
        let Ok(meta) = std::fs::metadata(&path) else {
            return (std::sync::Arc::new(Vec::new()), i64::MAX);
        };
        let (dev, ino, modified_ns, file_len) = ledger_file_identity(&meta);
        if file_len == 0 {
            return (std::sync::Arc::new(Vec::new()), i64::MAX);
        }

        let mut cache = self
            .usage_ledger_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let same_inode =
            (dev == 0 && ino == 0) || (cache.dev == dev && cache.ino == ino);
        if same_inode && cache.file_len == file_len && cache.modified_ns == modified_ns {
            return (std::sync::Arc::clone(&cache.records), cache.earliest_ms);
        }

        let Ok(mut file) = std::fs::File::open(&path) else {
            return (std::sync::Arc::clone(&cache.records), cache.earliest_ms);
        };
        let can_append = same_inode && cache.file_len > 0 && file_len > cache.file_len;
        let seek_offset = if can_append { cache.file_len } else { 0 };
        if file.seek(SeekFrom::Start(seek_offset)).is_err() {
            return (std::sync::Arc::clone(&cache.records), cache.earliest_ms);
        }
        let mut buf = Vec::with_capacity((file_len.saturating_sub(seek_offset)) as usize);
        if file.read_to_end(&mut buf).is_err() {
            return (std::sync::Arc::clone(&cache.records), cache.earliest_ms);
        }
        // Parse only complete newline-terminated lines so concurrent partial writes never corrupt offset.
        let valid_end = buf
            .iter()
            .rposition(|&b| b == b'\n')
            .map(|idx| idx + 1)
            .unwrap_or(buf.len());
        let consumed_len = seek_offset + valid_end as u64;
        let text = String::from_utf8_lossy(&buf[..valid_end]);

        if can_append {
            let mut earliest = cache.earliest_ms;
            {
                let vec = std::sync::Arc::make_mut(&mut cache.records);
                for line in text.lines() {
                    for rec in serde_json::Deserializer::from_str(line)
                        .into_iter::<UsageLedgerRecord>()
                        .flatten()
                    {
                        if rec.ts_ms < earliest {
                            earliest = rec.ts_ms;
                        }
                        vec.push(rec);
                    }
                }
            }
            let arc = std::sync::Arc::clone(&cache.records);
            cache.dev = dev;
            cache.ino = ino;
            cache.modified_ns = modified_ns;
            cache.file_len = consumed_len;
            cache.earliest_ms = earliest;
            (arc, earliest)
        } else {
            let mut vec = Vec::new();
            let mut earliest = i64::MAX;
            for line in text.lines() {
                for rec in serde_json::Deserializer::from_str(line)
                    .into_iter::<UsageLedgerRecord>()
                    .flatten()
                {
                    if rec.ts_ms < earliest {
                        earliest = rec.ts_ms;
                    }
                    vec.push(rec);
                }
            }
            let arc = std::sync::Arc::new(vec);
            cache.dev = dev;
            cache.ino = ino;
            cache.modified_ns = modified_ns;
            cache.file_len = consumed_len;
            cache.earliest_ms = earliest;
            cache.records = std::sync::Arc::clone(&arc);
            (arc, earliest)
        }
    }

    pub fn task_live_stats_snapshot_path(&self) -> PathBuf {
        self.config
            .data_root
            .join("stats")
            .join("task_live_stats.snapshot.json")
    }

    /// Hydrates in-memory `task_live_stats` during startup using a persisted incremental fold
    /// snapshot (`stats/task_live_stats.snapshot.json`) plus a streaming byte-offset tail read
    /// of `usage.jsonl` — zero full-file Vec allocation in `usage_ledger_cache` on boot.
    pub(crate) fn hydrate_task_live_stats_from_usage_ledger(&self) {
        use std::io::{BufRead, BufReader, Seek, SeekFrom};

        let ledger_path = self.usage_ledger_path();
        let Ok(meta) = std::fs::metadata(&ledger_path) else {
            return;
        };
        let (dev, ino, _modified_ns, file_len) = ledger_file_identity(&meta);
        if file_len == 0 {
            return;
        }

        let snap_path = self.task_live_stats_snapshot_path();
        let loaded_snap = ha_store::read_json_document::<PersistedTaskLiveStatsSnapshot>(&snap_path)
            .ok()
            .flatten()
            .filter(|s| {
                s.version == TASK_LIVE_STATS_SNAPSHOT_VERSION
                    && ((dev == 0 && ino == 0) || (s.dev == dev && s.ino == ino))
                    && s.consumed_len <= file_len
            });

        let (mut seek_offset, mut folded_tasks) = match loaded_snap {
            Some(s) => (s.consumed_len, s.tasks),
            None => (0u64, HashMap::new()),
        };

        if seek_offset < file_len {
            let Ok(mut file) = std::fs::File::open(&ledger_path) else {
                return;
            };
            if file.seek(SeekFrom::Start(seek_offset)).is_err() {
                seek_offset = 0;
                folded_tasks.clear();
                if file.seek(SeekFrom::Start(0)).is_err() {
                    return;
                }
            }
            let mut reader = BufReader::with_capacity(64 * 1024, file);
            let mut line_buf = String::with_capacity(2048);
            let mut consumed = seek_offset;
            let mut touched_tids = std::collections::HashSet::<String>::new();
            loop {
                line_buf.clear();
                match reader.read_line(&mut line_buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if !line_buf.ends_with('\n') {
                            break;
                        }
                        consumed = consumed.saturating_add(n as u64);
                        for rec in serde_json::Deserializer::from_str(&line_buf)
                            .into_iter::<UsageLedgerRecord>()
                            .flatten()
                        {
                            if let Some(tid) = parse_gate::first_non_empty(&[rec.task_id.as_deref()]) {
                                let entry = folded_tasks
                                    .entry(tid.to_string())
                                    .or_insert_with(PersistedTaskFoldEntry::new);
                                entry.fold_record(&rec);
                                touched_tids.insert(tid.to_string());
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
            for tid in touched_tids {
                if let Some(entry) = folded_tasks.get_mut(&tid) {
                    entry.finalize();
                }
            }
            if consumed > seek_offset {
                let to_persist = PersistedTaskLiveStatsSnapshot {
                    version: TASK_LIVE_STATS_SNAPSHOT_VERSION,
                    dev,
                    ino,
                    consumed_len: consumed,
                    tasks: folded_tasks.clone(),
                };
                if let Err(err) = ha_store::write_json_document(&snap_path, &to_persist) {
                    eprintln!("[stats] failed to persist live stats snapshot: {err:?}");
                }
            }
        }

        if folded_tasks.is_empty() {
            return;
        }
        let mut stats_map = self.task_live_stats.write().unwrap_or_else(|e| e.into_inner());
        for (tid, h_entry) in folded_tasks {
            let h = h_entry.stats;
            let entry = stats_map.entry(tid).or_default();
            if entry.model_calls == 0 {
                entry.model_calls = h.model_calls;
                entry.input_tokens = h.input_tokens;
                entry.output_tokens = h.output_tokens;
                entry.cached_input_tokens = h.cached_input_tokens;
                entry.total_tokens = h.total_tokens;
                entry.last_request_input_tokens = h.last_request_input_tokens;
                entry.last_request_output_tokens = h.last_request_output_tokens;
                entry.last_request_cached_input_tokens = h.last_request_cached_input_tokens;
                entry.last_request_latency_ms = h.last_request_latency_ms;
                entry.total_latency_ms = h.total_latency_ms;
                entry.duration_ms = entry.duration_ms.max(h.duration_ms);
                entry.cache_hit_rate_tenths = h.cache_hit_rate_tenths;
                if entry.provider_id.is_none() {
                    entry.provider_id = h.provider_id;
                }
                if entry.model.is_none() {
                    entry.model = h.model;
                }
                if entry.first_call_at.is_none() {
                    entry.first_call_at = h.first_call_at;
                }
                if entry.last_execution_at.is_none() {
                    entry.last_execution_at = h.last_execution_at;
                }
                if entry.last_activity_at.is_none() {
                    entry.last_activity_at = h.last_activity_at;
                }
            }
        }
    }

    pub fn query_usage_stats(&self, q: &UsageStatsQuery) -> Value {
        let effective_tz = if let Some(req_tz) = parse_gate::first_non_empty(&[q.timezone.as_deref()]) {
            if q.save_timezone == Some(true) {
                self.set_stats_timezone(req_tz).unwrap_or_else(|_| self.stats_timezone())
            } else {
                req_tz.to_string()
            }
        } else {
            self.stats_timezone()
        };
        let now_utc = Utc::now();
        let now_ms = now_utc.timestamp_millis();
        let resolved = resolve_stats_time_range(
            q.range.as_deref(),
            q.from.as_deref(),
            q.to.as_deref(),
            &effective_tz,
            now_utc,
        );
        let start_ms = resolved.start_ms;
        let end_ms = resolved.end_ms;

        let (ledger_records, earliest_ledger_ms) = self.load_usage_ledger_incremental();
        let owned_with_backfill: Option<Vec<UsageLedgerRecord>> = if start_ms < earliest_ledger_ms {
            let historical = self.load_historical_debug_records(earliest_ledger_ms);
            if historical.is_empty() {
                None
            } else {
                let mut combined = Vec::with_capacity(ledger_records.len() + historical.len());
                combined.extend_from_slice(&ledger_records);
                combined.extend(historical);
                Some(combined)
            }
        } else {
            None
        };
        let records_slice: &[UsageLedgerRecord] = match owned_with_backfill.as_deref() {
            Some(v) => v,
            None => ledger_records.as_slice(),
        };

        let mut project_names = BTreeMap::<String, String>::new();
        project_names.insert(ha_types::DEFAULT_GLOBAL_PROJECT_ID.into(), ha_types::DEFAULT_GLOBAL_PROJECT_NAME.into());
        let mut task_meta = BTreeMap::<String, TaskUsageMeta>::new();
        {
            let ws_st = self.read_workspaces();
            for ws in &ws_st.workspaces.workspaces {
                for p in &ws.projects {
                    project_names.insert(p.id.clone(), format!("{} / {}", ws.name, p.name));
                }
            }
            drop(ws_st);
            let st = self.read_scheduler();
            for (tid, snap) in &st.tasks {
                let created_at_ms = chrono::DateTime::parse_from_rfc3339(&snap.created_at)
                    .ok()
                    .map(|dt| dt.timestamp_millis());
                let updated_at_ms = snap
                    .closed_at
                    .as_deref()
                    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                    .or_else(|| chrono::DateTime::parse_from_rfc3339(&snap.updated_at).ok())
                    .map(|dt| dt.timestamp_millis());
                task_meta.insert(
                    tid.clone(),
                    TaskUsageMeta {
                        title: snap.title.clone(),
                        status: serde_json::to_value(snap.status)
                            .ok()
                            .and_then(|v| v.as_str().map(ToString::to_string))
                            .unwrap_or_else(|| format!("{:?}", snap.status).to_lowercase()),
                        created_at_ms,
                        updated_at_ms,
                        is_terminal: snap.status.is_terminal(),
                    },
                );
            }
        }

        let filter = StatsFilter {
            start_ms,
            end_ms,
            bucket_unit: resolved.bucket_unit,
            timezone: Some(effective_tz),
            tz_offset_secs: Some(resolved.tz_offset_secs),
            provider_id: q.provider_id.clone().filter(|s| !s.trim().is_empty()),
            model: q.model.clone().filter(|s| !s.trim().is_empty()),
            project_id: q.project_id.clone().filter(|s| !s.trim().is_empty()),
            agent_category: q.agent_category.clone().filter(|s| !s.trim().is_empty()),
            work_role: q.work_role.clone().filter(|s| !s.trim().is_empty()),
        };

        let known_patterns = self.load_known_cache_patterns();
        let report = aggregate_usage_stats_with_task_meta(
            records_slice,
            &filter,
            &project_names,
            &task_meta,
            &known_patterns,
            resolved.canonical_key,
            now_ms,
        );
        serde_json::to_value(report).unwrap_or_else(|_| serde_json::json!({ "ok": false }))
    }
}
