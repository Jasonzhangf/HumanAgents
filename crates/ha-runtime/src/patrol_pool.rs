//! Decoupled External Patrol Event Pool + Periodic Comparator + Persistent Silence Window.
//!
//! Architecture (Input / Output Decoupling):
//! 1. External monitors (e.g. homewrt cron, remote probes) NEVER call `/api/chat` or spawn tasks.
//!    They may ONLY post lightweight state/alert snapshots to `POST /api/patrol/events` with a
//!    pre-configured `sourceId` + `X-Patrol-Token` managed externally in `patrol-sources.json`.
//!    Ingest is O(1) merge-by-(sourceId, dedupKey) in `patrol-event-pool.json` (0 tokens, zero
//!    direct inference wakeup).
//! 2. A single periodic Comparator (`spawn_patrol_comparator_loop`, 0 tokens) scans the Event Pool
//!    on a fixed cadence and applies four strict gates before delivering to the Priority Inbox:
//!    (a) Change/Diff check (`fingerprint` vs `last_evaluated_fingerprint`, plus `ok` auto-clear);
//!    (b) Persisted Post-Wakeup Silence window (`patrol-silence.json`, default 3600s, min 300s,
//!        survives daemon restarts);
//!    (c) Priority × Busy-Aware policy (`P0` can wake even when busy; `P1` waits if busy; `P2`/`P3`
//!        never preempt busy agents);
//!    (d) Global per-cycle wakeup cap (`MAX_EXTERNAL_WAKEUPS_PER_CYCLE = 3`).
//! 3. Agents CANNOT author external trigger configs or shorten silence windows; they may only
//!    call `patrol.silence(sourceId, durationSecs, reason)` to extend silence after handling.

use crate::inbox::InboxEnqueueInput;
use crate::KernelRuntime;
use ha_types::{InboxCategory, InboxPriority, KernelError, TaskStage, TaskStatus};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;

pub const DEFAULT_PATROL_SILENCE_SECS: u64 = 3600;
pub const MIN_PATROL_SILENCE_SECS: u64 = 300;
pub const MAX_PATROL_SILENCE_SECS: u64 = 7 * 24 * 3600;
pub const COMPARATOR_TICK_SECS: u64 = 60;
pub const MAX_EXTERNAL_WAKEUPS_PER_CYCLE: usize = 3;

const PATROL_SOURCES_FILE: &str = "patrol-sources.json";
const PATROL_EVENT_POOL_FILE: &str = "patrol-event-pool.json";
const PATROL_SILENCE_FILE: &str = "patrol-silence.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatrolSourceConfig {
    pub source_id: String,
    pub project_id: String,
    #[serde(default)]
    pub target_agent_key: String,
    /// Pre-shared token required in `X-Patrol-Token` for external event ingestion.
    pub token: String,
    /// Mandatory post-wakeup silence duration in seconds (default 3600s, hard floor 300s).
    #[serde(default = "default_silence_secs")]
    pub silence_secs: u64,
    /// Minimum priority allowed to wake/deliver when the target agent is busy (default P0).
    #[serde(default = "default_busy_priority")]
    pub min_priority_when_busy: InboxPriority,
    /// Minimum priority allowed to actively wake when the target agent is idle (default P1).
    #[serde(default = "default_idle_priority")]
    pub min_priority_when_idle: InboxPriority,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub updated_at: String,
}

fn default_silence_secs() -> u64 {
    DEFAULT_PATROL_SILENCE_SECS
}
fn default_busy_priority() -> InboxPriority {
    InboxPriority::P0
}
fn default_idle_priority() -> InboxPriority {
    InboxPriority::P1
}
fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatrolEventIngestPayload {
    pub source_id: String,
    #[serde(default)]
    pub dedup_key: Option<String>,
    /// `"alert"` (default) or `"ok"` (clears active alert state without waking).
    #[serde(default)]
    pub status: Option<String>,
    /// `"P0"` | `"P1"` | `"P2"` | `"P3"` (default `"P2"`).
    #[serde(default)]
    pub severity: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub fingerprint: Option<String>,
    #[serde(default)]
    pub metrics: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatrolPoolEvent {
    pub key: String,
    pub source_id: String,
    pub dedup_key: String,
    pub status: String,
    pub severity: InboxPriority,
    pub summary: String,
    pub fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics: Option<Value>,
    pub occurrence_count: u64,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_evaluated_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_dispatched_at: Option<i64>,
    #[serde(default)]
    pub pending_evaluation: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatrolSilenceEntry {
    pub source_id: String,
    pub last_wakeup_at: i64,
    pub silent_until: i64,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub updated_by: String,
}

fn parse_severity(raw: Option<&str>) -> InboxPriority {
    match raw
        .map(|s| s.trim().to_ascii_uppercase())
        .as_deref()
    {
        Some("P0") | Some("CRITICAL") | Some("S0") => InboxPriority::P0,
        Some("P1") | Some("HIGH") | Some("S1") => InboxPriority::P1,
        Some("P3") | Some("LOW") | Some("S3") => InboxPriority::P3,
        _ => InboxPriority::P2,
    }
}

fn clamp_silence_secs(raw: u64) -> u64 {
    raw.clamp(MIN_PATROL_SILENCE_SECS, MAX_PATROL_SILENCE_SECS)
}

fn compute_fingerprint(status: &str, severity: InboxPriority, summary: &str, explicit: Option<&str>) -> String {
    if let Some(fp) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return fp.to_string();
    }
    let norm_summary: String = summary
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(240)
        .collect();
    format!("{}:{:?}:{}", status, severity, norm_summary)
}

fn load_json_map<T: for<'de> Deserialize<'de>>(path: &Path) -> BTreeMap<String, T> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    serde_json::from_str::<BTreeMap<String, T>>(&raw).unwrap_or_default()
}

fn save_json_map<T: Serialize>(path: &Path, map: &BTreeMap<String, T>) {
    if let Ok(text) = serde_json::to_string_pretty(map) {
        let _ = crate::workspace::write_file_atomic(path, &text);
    }
}

impl KernelRuntime {
    fn patrol_sources_path(&self) -> std::path::PathBuf {
        self.config.data_root.join(PATROL_SOURCES_FILE)
    }

    fn patrol_event_pool_path(&self) -> std::path::PathBuf {
        self.config.data_root.join(PATROL_EVENT_POOL_FILE)
    }

    fn patrol_silence_path(&self) -> std::path::PathBuf {
        self.config.data_root.join(PATROL_SILENCE_FILE)
    }

    pub fn list_patrol_sources(&self) -> Vec<PatrolSourceConfig> {
        load_json_map::<PatrolSourceConfig>(&self.patrol_sources_path())
            .into_values()
            .collect()
    }

    /// Registers or updates an external patrol source (external/human configuration only).
    /// Enforces `MIN_PATROL_SILENCE_SECS` floor on `silence_secs`.
    pub fn upsert_patrol_source(&self, mut cfg: PatrolSourceConfig) -> Result<PatrolSourceConfig, KernelError> {
        cfg.source_id = cfg.source_id.trim().to_string();
        if cfg.source_id.is_empty() {
            return Err(KernelError::Invalid("sourceId 不能为空".into()));
        }
        cfg.token = cfg.token.trim().to_string();
        if cfg.token.len() < 8 {
            return Err(KernelError::Invalid("外部巡检源 token 长度不得少于 8 位".into()));
        }
        cfg.project_id = if cfg.project_id.trim().is_empty() {
            ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string()
        } else {
            ha_types::canonical_project_id(cfg.project_id.trim()).to_string()
        };
        if cfg.target_agent_key.trim().is_empty() {
            cfg.target_agent_key = ha_operators::patrol_op::default_deliver_to_agent(&cfg.project_id);
        } else {
            cfg.target_agent_key = cfg.target_agent_key.trim().to_string();
        }
        cfg.silence_secs = clamp_silence_secs(if cfg.silence_secs == 0 {
            DEFAULT_PATROL_SILENCE_SECS
        } else {
            cfg.silence_secs
        });
        cfg.updated_at = chrono::Utc::now().to_rfc3339();

        let path = self.patrol_sources_path();
        let mut map = load_json_map::<PatrolSourceConfig>(&path);
        map.insert(cfg.source_id.clone(), cfg.clone());
        save_json_map(&path, &map);
        self.broadcast_update("patrol.sources_updated", json!({ "sourceId": cfg.source_id }));
        Ok(cfg)
    }

    pub fn delete_patrol_source(&self, source_id: &str) -> bool {
        let path = self.patrol_sources_path();
        let mut map = load_json_map::<PatrolSourceConfig>(&path);
        let removed = map.remove(source_id.trim()).is_some();
        if removed {
            save_json_map(&path, &map);
            self.broadcast_update("patrol.sources_updated", json!({ "deletedSourceId": source_id }));
        }
        removed
    }

    pub fn list_patrol_event_pool(&self, source_id: Option<&str>) -> Vec<PatrolPoolEvent> {
        let filter = source_id.map(str::trim).filter(|s| !s.is_empty());
        load_json_map::<PatrolPoolEvent>(&self.patrol_event_pool_path())
            .into_values()
            .filter(|e| filter.map_or(true, |sid| e.source_id == sid))
            .collect()
    }

    pub fn list_patrol_silences(&self) -> Vec<PatrolSilenceEntry> {
        load_json_map::<PatrolSilenceEntry>(&self.patrol_silence_path())
            .into_values()
            .collect()
    }

    /// Checks whether `source_id` is currently within its persisted silence window.
    /// Returns `Some(retry_after_secs)` if silenced.
    pub fn check_patrol_silence(&self, source_id: &str) -> Option<i64> {
        let now = chrono::Utc::now().timestamp();
        let map = load_json_map::<PatrolSilenceEntry>(&self.patrol_silence_path());
        map.get(source_id.trim())
            .and_then(|e| (e.silent_until > now).then_some(e.silent_until - now))
    }

    /// Locks or extends the persisted silence window for `source_id`.
    /// When `allow_shorten == false` (all Agent calls), it can ONLY extend `silent_until`.
    pub fn silence_patrol_source(
        &self,
        source_id: &str,
        duration_secs: u64,
        reason: &str,
        updated_by: &str,
        allow_shorten: bool,
    ) -> Result<PatrolSilenceEntry, KernelError> {
        let sid = source_id.trim();
        if sid.is_empty() {
            return Err(KernelError::Invalid("sourceId 不能为空".into()));
        }
        let clamped = clamp_silence_secs(duration_secs);
        let now = chrono::Utc::now().timestamp();
        let candidate_until = now + clamped as i64;
        let path = self.patrol_silence_path();
        let mut map = load_json_map::<PatrolSilenceEntry>(&path);
        let entry = match map.get(sid).cloned() {
            Some(mut prev) => {
                prev.silent_until = if allow_shorten {
                    candidate_until
                } else {
                    prev.silent_until.max(candidate_until)
                };
                if !reason.trim().is_empty() {
                    prev.reason = reason.trim().to_string();
                }
                prev.updated_by = updated_by.to_string();
                prev
            }
            None => PatrolSilenceEntry {
                source_id: sid.to_string(),
                last_wakeup_at: now,
                silent_until: candidate_until,
                reason: reason.trim().to_string(),
                updated_by: updated_by.to_string(),
            },
        };
        map.insert(sid.to_string(), entry.clone());
        save_json_map(&path, &map);
        self.broadcast_update(
            "patrol.silence_updated",
            json!({ "sourceId": sid, "silentUntil": entry.silent_until }),
        );
        Ok(entry)
    }

    /// Input Stage (0 Token, zero direct inference wakeup):
    /// Authenticates `X-Patrol-Token` against the externally configured `PatrolSourceConfig`
    /// and merges the event O(1) into `patrol-event-pool.json` by `(sourceId, dedupKey)`.
    pub fn ingest_patrol_event(
        &self,
        token: Option<&str>,
        payload: PatrolEventIngestPayload,
    ) -> Result<Value, KernelError> {
        let sid = payload.source_id.trim();
        if sid.is_empty() {
            return Err(KernelError::Invalid("sourceId 不能为空".into()));
        }
        let sources = load_json_map::<PatrolSourceConfig>(&self.patrol_sources_path());
        let Some(source) = sources.get(sid) else {
            return Err(KernelError::Invalid(format!(
                "未注册的外部巡检源：{sid}（必须由外部配置预先登记）"
            )));
        };
        if !source.enabled {
            return Ok(json!({
                "ok": true,
                "accepted": false,
                "reason": "source_disabled",
                "sourceId": sid,
            }));
        }
        let provided_token = token.map(str::trim).unwrap_or("");
        if provided_token.is_empty() || provided_token != source.token {
            return Err(KernelError::Invalid(format!(
                "外部巡检源鉴权失败（X-Patrol-Token 无效）：{sid}"
            )));
        }

        let dedup_key = payload
            .dedup_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("default")
            .to_string();
        let status = match payload
            .status
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("ok") | Some("resolved") | Some("normal") => "ok".to_string(),
            _ => "alert".to_string(),
        };
        let severity = parse_severity(payload.severity.as_deref());
        let summary = payload
            .summary
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .chars()
            .take(1200)
            .collect::<String>();
        let fingerprint = compute_fingerprint(
            &status,
            severity,
            &summary,
            payload.fingerprint.as_deref(),
        );
        let key = format!("{sid}:{dedup_key}");
        let now = chrono::Utc::now().timestamp();

        let pool_path = self.patrol_event_pool_path();
        let mut pool = load_json_map::<PatrolPoolEvent>(&pool_path);
        let (changed, occurrence_count) = match pool.get_mut(&key) {
            Some(existing) => {
                let fp_changed = existing.fingerprint != fingerprint || existing.status != status;
                existing.status = status.clone();
                existing.severity = severity;
                existing.summary = summary;
                existing.fingerprint = fingerprint.clone();
                if payload.metrics.is_some() {
                    existing.metrics = payload.metrics;
                }
                existing.occurrence_count = existing.occurrence_count.saturating_add(1);
                existing.last_seen_at = now;
                if fp_changed {
                    existing.pending_evaluation = true;
                }
                (fp_changed, existing.occurrence_count)
            }
            None => {
                pool.insert(
                    key.clone(),
                    PatrolPoolEvent {
                        key: key.clone(),
                        source_id: sid.to_string(),
                        dedup_key: dedup_key.clone(),
                        status: status.clone(),
                        severity,
                        summary,
                        fingerprint: fingerprint.clone(),
                        metrics: payload.metrics,
                        occurrence_count: 1,
                        first_seen_at: now,
                        last_seen_at: now,
                        last_evaluated_fingerprint: None,
                        last_dispatched_at: None,
                        pending_evaluation: true,
                    },
                );
                (true, 1)
            }
        };
        save_json_map(&pool_path, &pool);

        Ok(json!({
            "ok": true,
            "accepted": true,
            "pooled": true,
            "key": key,
            "changed": changed,
            "occurrenceCount": occurrence_count,
            "retryAfterSecs": self.check_patrol_silence(sid).unwrap_or(0),
        }))
    }

    fn is_agent_currently_busy(&self, agent_key: &str) -> bool {
        let ak = agent_key.trim();
        let st = self.read_state();
        st.active.iter().any(|tid| {
            st.tasks.get(tid).map_or(false, |t| {
                !t.archived
                    && t.stage != Some(TaskStage::Closed)
                    && matches!(t.status, TaskStatus::Running | TaskStatus::Waiting)
                    && (t.agent_key.as_deref() == Some(ak)
                        || t.current_owner.as_deref() == Some(ak))
            })
        })
    }

    /// Middle Stage — Periodic Comparator (0 Token, pure local rule evaluation):
    /// Compares pool events against previous fingerprints, persisted silence windows,
    /// target agent busy/paused state, and priority rules (`P0..P3`), then delivers at most
    /// `MAX_EXTERNAL_WAKEUPS_PER_CYCLE` qualified events to the Priority Inbox and locks their
    /// persisted silence windows.
    pub fn evaluate_patrol_event_pool(self: &Arc<Self>) -> Value {
        if self.is_restarting_freeze() {
            return json!({ "ok": true, "skipped": "restarting_freeze", "dispatched": 0 });
        }
        let sources = load_json_map::<PatrolSourceConfig>(&self.patrol_sources_path());
        let pool_path = self.patrol_event_pool_path();
        let mut pool = load_json_map::<PatrolPoolEvent>(&pool_path);
        let silence_path = self.patrol_silence_path();
        let mut silences = load_json_map::<PatrolSilenceEntry>(&silence_path);
        let now = chrono::Utc::now().timestamp();

        let mut candidate_keys: Vec<String> = pool
            .values()
            .filter(|e| e.pending_evaluation)
            .map(|e| e.key.clone())
            .collect();
        // Evaluate highest priority first (`P0` -> `P1` -> `P2` -> `P3`), oldest first within priority.
        candidate_keys.sort_by(|a, b| {
            let ea = &pool[a];
            let eb = &pool[b];
            ea.severity
                .rank()
                .cmp(&eb.severity.rank())
                .then_with(|| ea.last_seen_at.cmp(&eb.last_seen_at))
        });

        let mut dispatched: Vec<Value> = Vec::new();
        let mut suppressed_silence = 0usize;
        let mut deferred_busy = 0usize;
        let mut cleared_ok = 0usize;
        let mut unchanged = 0usize;
        let mut pool_dirty = false;
        let mut silence_dirty = false;

        // Track per-source silence updates within the same comparator tick so two keys from the
        // same source cannot double-wake in a single pass.
        let mut woken_sources_this_tick: HashMap<String, i64> = HashMap::new();

        for key in candidate_keys {
            if dispatched.len() >= MAX_EXTERNAL_WAKEUPS_PER_CYCLE {
                break;
            }
            let Some(ev) = pool.get(&key).cloned() else {
                continue;
            };
            let Some(source) = sources.get(&ev.source_id) else {
                continue;
            };
            if !source.enabled {
                continue;
            }

            // 1) Recovery (`ok`) clears alert state without waking inference.
            if ev.status == "ok" {
                if let Some(entry) = pool.get_mut(&key) {
                    entry.last_evaluated_fingerprint = Some(entry.fingerprint.clone());
                    entry.pending_evaluation = false;
                    pool_dirty = true;
                }
                cleared_ok += 1;
                continue;
            }

            // 2) Diff check: unchanged fingerprint does not re-trigger.
            if ev.last_evaluated_fingerprint.as_deref() == Some(ev.fingerprint.as_str()) {
                if let Some(entry) = pool.get_mut(&key) {
                    entry.pending_evaluation = false;
                    pool_dirty = true;
                }
                unchanged += 1;
                continue;
            }

            // 3) Persisted silence window check (per source).
            let silent_until = woken_sources_this_tick
                .get(&ev.source_id)
                .copied()
                .or_else(|| silences.get(&ev.source_id).map(|s| s.silent_until))
                .unwrap_or(0);
            if silent_until > now {
                suppressed_silence += 1;
                continue;
            }

            // 4) Pause / Busy × Priority policy check.
            if self.is_project_paused(&source.project_id)
                || self.is_agent_paused(&source.target_agent_key)
            {
                deferred_busy += 1;
                continue;
            }
            let target_busy = self.is_agent_currently_busy(&source.target_agent_key);
            if target_busy && ev.severity.rank() > source.min_priority_when_busy.rank() {
                // Keep `pending_evaluation = true` so the next tick delivers once idle!
                deferred_busy += 1;
                continue;
            }
            let silent_inbox_only =
                !target_busy && ev.severity.rank() > source.min_priority_when_idle.rank();

            // 5) Deliver to Priority Inbox (single controlled output) & lock silence window!
            let title = format!(
                "[巡检对比器 · {:?}] {} ({})",
                ev.severity, ev.source_id, ev.dedup_key
            );
            let metrics_note = ev
                .metrics
                .as_ref()
                .map(|m| format!("\n指标快照：{}", m))
                .unwrap_or_default();
            let summary = format!(
                "{}\n来源：{} | 累计上报：{} 次 | 模式：{}{}\n处理完毕或需延后处理时可调用 `patrol.silence(sourceId=\"{}\", durationSecs=3600)` 延长静默。",
                if ev.summary.is_empty() { "外部巡检源检测到状态变化" } else { ev.summary.as_str() },
                ev.source_id,
                ev.occurrence_count,
                if silent_inbox_only { "低优静默入栏（不抢占推理）" } else { "按优先级投递" },
                metrics_note,
                ev.source_id,
            );
            let item = match self.enqueue_inbox_item(InboxEnqueueInput {
                target_agent_key: source.target_agent_key.clone(),
                project_id: Some(source.project_id.clone()),
                category: InboxCategory::Watchdog,
                priority: ev.severity,
                title,
                summary,
                source: format!("patrol-pool:{}", ev.source_id),
                dedupe_key: Some(format!("patrol-pool:{}", ev.key)),
                ref_task_id: None,
                ref_ticket_id: None,
            }) {
                Ok((item, _)) => item,
                Err(e) => {
                    // Inbox persistence failed: do NOT open a silence window, do NOT mark the event as
                    // evaluated (so the next tick retries), and do NOT report it as dispatched.
                    eprintln!(
                        "[ha-runtime] patrol comparator inbox enqueue failed for source={} key={}: {e}",
                        ev.source_id, ev.key
                    );
                    continue;
                }
            };

            let lock_secs = clamp_silence_secs(source.silence_secs);
            let new_silent_until = now + lock_secs as i64;
            woken_sources_this_tick.insert(ev.source_id.clone(), new_silent_until);
            silences.insert(
                ev.source_id.clone(),
                PatrolSilenceEntry {
                    source_id: ev.source_id.clone(),
                    last_wakeup_at: now,
                    silent_until: new_silent_until,
                    reason: format!("auto_post_wakeup_silence ({lock_secs}s)"),
                    updated_by: "patrol-comparator".to_string(),
                },
            );
            silence_dirty = true;

            if let Some(entry) = pool.get_mut(&key) {
                entry.last_evaluated_fingerprint = Some(entry.fingerprint.clone());
                entry.last_dispatched_at = Some(now);
                entry.pending_evaluation = false;
                pool_dirty = true;
            }
            dispatched.push(json!({
                "key": ev.key,
                "sourceId": ev.source_id,
                "severity": ev.severity,
                "targetAgentKey": source.target_agent_key,
                "inboxItemId": item.id,
                "silentInboxOnly": silent_inbox_only,
                "silentUntil": new_silent_until,
            }));
        }

        if pool_dirty {
            save_json_map(&pool_path, &pool);
        }
        if silence_dirty {
            save_json_map(&silence_path, &silences);
        }

        json!({
            "ok": true,
            "dispatchedCount": dispatched.len(),
            "dispatched": dispatched,
            "suppressedSilence": suppressed_silence,
            "deferredBusy": deferred_busy,
            "clearedOk": cleared_ok,
            "unchanged": unchanged,
        })
    }

    pub(crate) fn spawn_patrol_comparator_loop(self: &Arc<Self>) {
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(COMPARATOR_TICK_SECS));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // Skip immediate boot tick so startup recovery completes first.
            ticker.tick().await;
            loop {
                ticker.tick().await;
                if rt.is_restarting_freeze() {
                    continue;
                }
                let _ = rt.evaluate_patrol_event_pool();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    fn make_source(project_id: &str) -> PatrolSourceConfig {
        PatrolSourceConfig {
            source_id: "homewrt-net".into(),
            project_id: project_id.into(),
            target_agent_key: format!("{project_id}:explicit"),
            token: "secret-homewrt-token-01".into(),
            silence_secs: 3600,
            min_priority_when_busy: InboxPriority::P0,
            min_priority_when_idle: InboxPriority::P1,
            enabled: true,
            description: "homewrt network probe".into(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn external_event_pool_decouples_bursts_checks_diff_busy_priority_and_persists_silence() {
        let dir = std::env::temp_dir().join(format!(
            "ha-patrol-pool-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("net-patrol");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let make_cfg = || {
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            }))
        };
        let rt = KernelRuntime::new(make_cfg(), true);
        let ws = rt.create_workspace("net-patrol", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        rt.upsert_patrol_source(make_source(&proj_id)).unwrap();

        // 1) Invalid or missing token is strictly rejected
        let bad = rt.ingest_patrol_event(
            Some("wrong-token"),
            PatrolEventIngestPayload {
                source_id: "homewrt-net".into(),
                dedup_key: Some("dns-53".into()),
                status: Some("alert".into()),
                severity: Some("P1".into()),
                summary: Some("dnsmasq timeout".into()),
                fingerprint: None,
                metrics: None,
            },
        );
        assert!(bad.is_err(), "invalid token must be rejected");

        // 2) High-frequency burst (50x) merges into 1 pool entry with 0 inbox items until comparator runs
        for _ in 0..50 {
            let ok = rt
                .ingest_patrol_event(
                    Some("secret-homewrt-token-01"),
                    PatrolEventIngestPayload {
                        source_id: "homewrt-net".into(),
                        dedup_key: Some("dns-53".into()),
                        status: Some("alert".into()),
                        severity: Some("P1".into()),
                        summary: Some("dnsmasq timeout".into()),
                        fingerprint: None,
                        metrics: Some(json!({ "rttMs": 9999 })),
                    },
                )
                .unwrap();
            assert_eq!(ok["pooled"], true);
        }
        let pool = rt.list_patrol_event_pool(Some("homewrt-net"));
        assert_eq!(pool.len(), 1);
        assert_eq!(pool[0].occurrence_count, 50);
        assert!(
            rt.list_inbox_items(Some(&format!("{proj_id}:explicit")), None, false)
                .is_empty(),
            "ingest alone must NEVER enqueue or wake inference"
        );

        // 3) When target agent is busy, P1 is deferred in pool (does NOT preempt)
        let busy_task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Active explicit turn".into(),
                    directive: "busy".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(format!("{proj_id}:explicit")),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id;
        {
            let mut st = rt.write_state();
            st.active.insert(busy_task.clone());
            if let Some(t) = st.tasks.get_mut(&busy_task) {
                t.status = TaskStatus::Running;
            }
        }
        let eval_busy = rt.evaluate_patrol_event_pool();
        assert_eq!(eval_busy["dispatchedCount"], 0);
        assert_eq!(eval_busy["deferredBusy"], 1);

        // 4) Once target agent is idle, comparator dispatches P1 ONCE and locks persisted 3600s silence
        {
            let mut st = rt.write_state();
            st.active.remove(&busy_task);
        }
        let eval_idle = rt.evaluate_patrol_event_pool();
        assert_eq!(eval_idle["dispatchedCount"], 1);
        assert!(
            rt.check_patrol_silence("homewrt-net").unwrap_or(0) > 3500,
            "source must be silenced for ~3600s after wakeup"
        );

        // 5) Even after a daemon restart AND a brand new alert fingerprint, persisted silence blocks re-wakeup!
        let rt_restarted = KernelRuntime::new(make_cfg(), true);
        rt_restarted
            .ingest_patrol_event(
                Some("secret-homewrt-token-01"),
                PatrolEventIngestPayload {
                    source_id: "homewrt-net".into(),
                    dedup_key: Some("wan-loss".into()),
                    status: Some("alert".into()),
                    severity: Some("P0".into()),
                    summary: Some("wan packet loss 100%".into()),
                    fingerprint: None,
                    metrics: None,
                },
            )
            .unwrap();
        let eval_silenced = rt_restarted.evaluate_patrol_event_pool();
        assert_eq!(eval_silenced["dispatchedCount"], 0);
        assert_eq!(eval_silenced["suppressedSilence"], 1);

        // 6) Agent calling silence_patrol_source cannot shorten an existing silence window
        let before = rt_restarted.check_patrol_silence("homewrt-net").unwrap();
        rt_restarted
            .silence_patrol_source("homewrt-net", 300, "try shorten", "agent", false)
            .unwrap();
        let after = rt_restarted.check_patrol_silence("homewrt-net").unwrap();
        assert!(after >= before - 2, "agent must NOT shorten silence window");

        // Extending to 7200s succeeds
        rt_restarted
            .silence_patrol_source("homewrt-net", 7200, "handled, mute 2h", "agent", false)
            .unwrap();
        assert!(rt_restarted.check_patrol_silence("homewrt-net").unwrap() > 7100);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
