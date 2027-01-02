//! Pluggable telemetry collectors: 5 built-in lifecycle/KV/reclaim modules plus
//! hot-registered external `command` / `http` modules under `<data_root>/telemetry/modules/`.

use crate::storage::{
    load_latest_summary, telemetry_root, validate_safe_segment, TelemetryStorageConfig,
};
use chrono::{DateTime, Utc};
use plugin_common::{
    atomic_write_json_file, find_rule, is_dangerous_command, now_ms, read_json_file_or_default,
    run_cli_capture, RpcServiceError,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinModuleId {
    RuntimeHealth,
    LifecycleDispatch,
    LifecycleHierarchy,
    KvCache,
    ResourceReclaim,
}

pub struct BuiltinModuleSpec {
    pub id: &'static str,
    pub kind: BuiltinModuleId,
    pub description: &'static str,
    pub default_enabled: bool,
}

// @table:decisions object=BuiltinModuleSpec module=plugin_telemetry_collectors
pub const BUILTIN_COLLECTOR_TABLE: &[BuiltinModuleSpec] = &[
    BuiltinModuleSpec {
        id: "runtime.health",
        kind: BuiltinModuleId::RuntimeHealth,
        description: "Daemon health, OTA active/pending/lkg pointers, and pause state",
        default_enabled: true,
    },
    BuiltinModuleSpec {
        id: "lifecycle.dispatch",
        kind: BuiltinModuleId::LifecycleDispatch,
        description: "Task status counts, stale queued/running tasks, phantom created dirs, and recent tool failures",
        default_enabled: true,
    },
    BuiltinModuleSpec {
        id: "lifecycle.hierarchy",
        kind: BuiltinModuleId::LifecycleHierarchy,
        description: "Orphan workers, stuck waiting_children parents, ready_for_review tasks, and review receipts",
        default_enabled: true,
    },
    BuiltinModuleSpec {
        id: "kv.cache",
        kind: BuiltinModuleId::KvCache,
        description: "Active and cumulative KV-cache hit rates, high-context tasks, checkpoints, and BP1 drift counts",
        default_enabled: true,
    },
    BuiltinModuleSpec {
        id: "resource.reclaim",
        kind: BuiltinModuleId::ResourceReclaim,
        description: "Hot/cold task directory counts, active git worktrees, and stale temp directories",
        default_enabled: true,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalModuleKind {
    #[default]
    Command,
    Http,
}

// @table:decisions object=ExternalModuleKind module=plugin_telemetry_collectors
const EXTERNAL_MODULE_KIND_TABLE: &[(&str, ExternalModuleKind)] = &[
    ("command", ExternalModuleKind::Command),
    ("cmd", ExternalModuleKind::Command),
    ("http", ExternalModuleKind::Http),
];

pub fn parse_external_module_kind(raw: &str) -> Option<ExternalModuleKind> {
    mini_config::lookup_kv_rule(EXTERNAL_MODULE_KIND_TABLE, raw, true)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalModuleManifest {
    pub id: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub kind: ExternalModuleKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default)]
    pub tags: Vec<String>,
}

fn default_enabled() -> bool {
    true
}
fn default_timeout_ms() -> u64 {
    10_000
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JournalCountKind {
    Checkpoint,
    ReviewReceipt,
    ToolResult,
}

// @table:decisions object=JournalCountKind module=plugin_telemetry_collectors
const JOURNAL_COUNT_KIND_TABLE: &[(&str, JournalCountKind)] = &[
    ("checkpoint", JournalCountKind::Checkpoint),
    ("review.receipt", JournalCountKind::ReviewReceipt),
    ("tool.result", JournalCountKind::ToolResult),
];

struct StaleThresholdRule {
    status: &'static str,
    max_age_sec: i64,
    bucket: StaleBucket,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StaleBucket {
    Queued,
    Running,
    Created,
}

// @table:decisions object=StaleThresholdRule module=plugin_telemetry_collectors
const STALE_THRESHOLD_TABLE: &[StaleThresholdRule] = &[
    StaleThresholdRule { status: "queued", max_age_sec: 120, bucket: StaleBucket::Queued },
    StaleThresholdRule { status: "running", max_age_sec: 300, bucket: StaleBucket::Running },
    StaleThresholdRule { status: "created", max_age_sec: 300, bucket: StaleBucket::Created },
];

const TERMINAL_STATUSES: &[&str] = &["succeeded", "stopped", "failed"];
const INFLIGHT_STATUSES: &[&str] = &["created", "queued", "running", "waiting"];

fn status_in(table: &'static [&'static str], raw: &str) -> bool {
    find_rule(table, |s| *s == raw).ok().flatten().is_some()
}

pub fn modules_dir(data_root: &Path) -> PathBuf {
    telemetry_root(data_root).join("modules")
}

pub fn list_external_modules(data_root: &Path) -> Vec<ExternalModuleManifest> {
    let dir = modules_dir(data_root);
    let Ok(rd) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("json") {
            if let Ok(m) = read_json_file_or_default::<ExternalModuleManifest>(&path) {
                if !m.id.is_empty() {
                    out.push(m);
                }
            }
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

impl Default for ExternalModuleManifest {
    fn default() -> Self {
        Self {
            id: String::new(),
            description: String::new(),
            enabled: true,
            kind: ExternalModuleKind::Command,
            command: None,
            args: Vec::new(),
            url: None,
            timeout_ms: default_timeout_ms(),
            tags: Vec::new(),
        }
    }
}

pub fn register_external_module(
    data_root: &Path,
    mut manifest: ExternalModuleManifest,
) -> Result<ExternalModuleManifest, RpcServiceError> {
    manifest.id = validate_safe_segment(&manifest.id, "module id")?;
    if manifest.kind == ExternalModuleKind::Command {
        let cmd = manifest.command.as_deref().unwrap_or("").trim();
        if cmd.is_empty() {
            return Err(RpcServiceError::invalid_params("command module requires `command`"));
        }
        let joined = format!("{cmd} {}", manifest.args.join(" "));
        if is_dangerous_command(&joined) {
            return Err(RpcServiceError::new(
                -32010,
                format!("host safety red-line blocked telemetry module command: {cmd}"),
            ));
        }
    } else if manifest.url.as_deref().unwrap_or("").trim().is_empty() {
        return Err(RpcServiceError::invalid_params("http module requires `url`"));
    }
    manifest.timeout_ms = manifest.timeout_ms.clamp(500, 60_000);
    let path = modules_dir(data_root).join(format!("{}.json", manifest.id));
    atomic_write_json_file(&path, &manifest)?;
    Ok(manifest)
}

pub fn remove_external_module(data_root: &Path, id: &str) -> Result<bool, RpcServiceError> {
    let safe_id = validate_safe_segment(id, "module id")?;
    let path = modules_dir(data_root).join(format!("{safe_id}.json"));
    if !path.exists() {
        return Ok(false);
    }
    fs::remove_file(&path)
        .map_err(|e| RpcServiceError::internal(format!("remove {} failed: {e}", path.display())))?;
    Ok(true)
}

fn age_sec(ts: Option<&str>, now: DateTime<Utc>) -> Option<i64> {
    let raw = ts?;
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| (now - dt.with_timezone(&Utc)).num_seconds().max(0))
}

fn extract_tasks(val: &Value) -> Vec<Value> {
    val.get("tasks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn count_dirs_prefixed(dir: &Path, prefix: &str) -> usize {
    fs::read_dir(dir)
        .ok()
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with(prefix))
                .count()
        })
        .unwrap_or(0)
}

fn collect_worktrees() -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    let Ok(rd) = fs::read_dir("/Volumes/extension/code") else {
        return out;
    };
    for entry in rd.flatten() {
        let repo = entry.path();
        if !repo.is_dir() {
            continue;
        }
        let wt_dir = if repo.join(".git").join("worktrees").is_dir() {
            repo.join(".git").join("worktrees")
        } else if repo.join("worktrees").is_dir() {
            repo.join("worktrees")
        } else {
            continue;
        };
        let linked = fs::read_dir(&wt_dir)
            .ok()
            .map(|it| it.flatten().filter(|e| e.path().is_dir()).count())
            .unwrap_or(0);
        let count = linked + usize::from(repo.join(".git").exists() || repo.join("HEAD").is_file());
        if count > 1 {
            out.insert(entry.file_name().to_string_lossy().to_string(), count);
        }
    }
    out
}

fn collect_tmp_summary() -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    let tmp_root = Path::new("/Volumes/extension/tmp");
    let Ok(rd) = fs::read_dir(tmp_root) else {
        return out;
    };
    let now_s = std::time::SystemTime::now();
    for entry in rd.flatten() {
        let sub = entry.path();
        if !sub.is_dir() {
            continue;
        }
        let mut total = 0usize;
        let mut stale = 0usize;
        if let Ok(items) = fs::read_dir(&sub) {
            for item in items.flatten() {
                total += 1;
                if let Ok(meta) = item.metadata() {
                    if let Ok(mtime) = meta.modified() {
                        if now_s.duration_since(mtime).map(|d| d.as_secs()).unwrap_or(0) > 86_400 {
                            stale += 1;
                        }
                    }
                }
            }
        }
        if total > 0 {
            out.insert(
                entry.file_name().to_string_lossy().to_string(),
                json!({ "entries": total, "staleGt24h": stale }),
            );
        }
    }
    out
}

fn collect_recent_journal_stats(data_root: &Path, window_sec: u64) -> (usize, usize, BTreeMap<String, usize>) {
    let tasks_dir = data_root.join("tasks");
    let Ok(rd) = fs::read_dir(&tasks_dir) else {
        return (0, 0, BTreeMap::new());
    };
    let now_s = std::time::SystemTime::now();
    let mut checkpoints = 0usize;
    let mut reviews = 0usize;
    let mut tool_fails: BTreeMap<String, usize> = BTreeMap::new();
    for entry in rd.flatten() {
        let jp = entry.path().join("journal.jsonl");
        let Ok(meta) = fs::metadata(&jp) else {
            continue;
        };
        let modified_age = meta
            .modified()
            .ok()
            .and_then(|m| now_s.duration_since(m).ok())
            .map(|d| d.as_secs())
            .unwrap_or(u64::MAX);
        if modified_age > window_sec {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&jp) else {
            continue;
        };
        for line in raw.lines().rev().take(200) {
            let Ok(ev) = serde_json::from_str::<Value>(line.trim()) else {
                continue;
            };
            let kind_opt = ev
                .get("kind")
                .and_then(Value::as_str)
                .and_then(|k| find_rule(JOURNAL_COUNT_KIND_TABLE, |(name, _)| *name == k).ok().flatten())
                .map(|(_, c)| *c);
            match kind_opt {
                Some(JournalCountKind::Checkpoint) => checkpoints += 1,
                Some(JournalCountKind::ReviewReceipt) => reviews += 1,
                Some(JournalCountKind::ToolResult) => {
                    if ev.get("data").and_then(|d| d.get("ok")).and_then(Value::as_bool) == Some(false) {
                        let name = ev
                            .get("data")
                            .and_then(|d| d.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or("unknown")
                            .to_string();
                        *tool_fails.entry(name).or_insert(0) += 1;
                    }
                }
                None => {}
            }
        }
    }
    (checkpoints, reviews, tool_fails)
}

async fn fetch_json(client: &reqwest::Client, url: &str) -> Result<Value, String> {
    let resp = client.get(url).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status().as_u16()));
    }
    resp.json::<Value>().await.map_err(|e| e.to_string())
}

fn collect_kv_module(data_root: &Path, snap: &Value, checkpoints: usize) -> Value {
    let active = snap
        .get("activeTasks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut tot_in = 0u64;
    let mut tot_cached = 0u64;
    let mut act_in = 0u64;
    let mut act_cached = 0u64;
    let mut active_count = 0usize;
    let mut high_ctx = Vec::new();
    let mut details = Vec::new();
    for t in &active {
        let Some(ls) = t.get("liveStats").and_then(Value::as_object) else {
            continue;
        };
        let in_t = ls.get("inputTokens").and_then(Value::as_u64).unwrap_or(0);
        let c_t = ls.get("cachedInputTokens").and_then(Value::as_u64).unwrap_or(0);
        let li = ls.get("lastRequestInputTokens").and_then(Value::as_u64).unwrap_or(0);
        let lc = ls.get("lastRequestCachedInputTokens").and_then(Value::as_u64).unwrap_or(0);
        if in_t == 0 && li == 0 {
            continue;
        }
        tot_in += in_t;
        tot_cached += c_t;
        let st = t.get("status").and_then(Value::as_str).unwrap_or("");
        if !status_in(TERMINAL_STATUSES, st) {
            active_count += 1;
            act_in += li;
            act_cached += lc;
            if li >= 150_000 {
                high_ctx.push(t.get("taskId").cloned().unwrap_or(Value::Null));
            }
            let last_pct = if li > 0 { Some((lc as f64 * 1000.0 / li as f64).round() / 10.0) } else { None };
            details.push(json!({
                "taskId": t.get("taskId"),
                "status": st,
                "owner": t.get("agentKey").or_else(|| t.get("currentOwner")),
                "lastHitPct": last_pct,
                "lastCached": lc,
                "lastIn": li,
            }));
        }
    }
    let err_log = fs::read_to_string(data_root.join("daemon.err.log")).unwrap_or_default();
    let prefix_shifts = err_log.matches("LOCAL_KV_PREFIX_SHIFT").count();
    let bp1_changes = err_log.matches("bp1_system_changed").count();
    let cum_pct = if tot_in > 0 { Some((tot_cached as f64 * 1000.0 / tot_in as f64).round() / 10.0) } else { None };
    let act_pct = if act_in > 0 { Some((act_cached as f64 * 1000.0 / act_in as f64).round() / 10.0) } else { None };
    json!({
        "activeKvTasks": active_count,
        "cumulativeHitPct": cum_pct,
        "activeLastHitPct": act_pct,
        "highContextTaskIds": high_ctx,
        "recentCheckpoints": checkpoints,
        "localPrefixShiftTotal": prefix_shifts,
        "bp1SystemChangedTotal": bp1_changes,
        "activeDetails": details,
    })
}

async fn run_external_module(
    manifest: &ExternalModuleManifest,
    client: &reqwest::Client,
    hermetic: bool,
) -> Value {
    if hermetic {
        return json!({ "id": manifest.id, "ok": true, "mode": "hermetic", "data": {} });
    }
    match manifest.kind {
        ExternalModuleKind::Command => {
            let cmd = manifest.command.as_deref().unwrap_or("");
            let arg_refs: Vec<&str> = manifest.args.iter().map(String::as_str).collect();
            let bin = Path::new(cmd);
            match run_cli_capture(bin, &arg_refs, manifest.timeout_ms).await {
                Ok((ok, code, stdout, stderr)) => {
                    let parsed = serde_json::from_str::<Value>(&stdout)
                        .unwrap_or_else(|_| json!({ "stdout": stdout }));
                    json!({
                        "id": manifest.id,
                        "ok": ok,
                        "exitCode": code,
                        "data": parsed,
                        "stderr": stderr,
                    })
                }
                Err(err) => json!({ "id": manifest.id, "ok": false, "error": err.message }),
            }
        }
        ExternalModuleKind::Http => {
            let url = manifest.url.as_deref().unwrap_or("");
            match fetch_json(client, url).await {
                Ok(data) => json!({ "id": manifest.id, "ok": true, "data": data }),
                Err(err) => json!({ "id": manifest.id, "ok": false, "error": err }),
            }
        }
    }
}

pub fn builtin_specs() -> &'static [BuiltinModuleSpec] {
    BUILTIN_COLLECTOR_TABLE
}

pub fn list_all_modules(data_root: &Path, cfg: &TelemetryStorageConfig) -> Vec<Value> {
    let disabled: BTreeSet<&str> = cfg.disabled_modules.iter().map(String::as_str).collect();
    let mut out: Vec<Value> = BUILTIN_COLLECTOR_TABLE
        .iter()
        .map(|spec| {
            json!({
                "id": spec.id,
                "source": "builtin",
                "description": spec.description,
                "enabled": spec.default_enabled && !disabled.contains(spec.id),
            })
        })
        .collect();
    for m in list_external_modules(data_root) {
        out.push(json!({
            "id": m.id,
            "source": "external",
            "kind": m.kind,
            "description": m.description,
            "enabled": m.enabled && !disabled.contains(m.id.as_str()),
            "timeoutMs": m.timeout_ms,
            "tags": m.tags,
        }));
    }
    out
}

pub async fn collect_all(
    data_root: &Path,
    node_id: &str,
    gateway_url: &str,
    requested: Option<&[String]>,
    cfg: &TelemetryStorageConfig,
    hermetic: bool,
) -> Value {
    let now = Utc::now();
    let disabled: BTreeSet<&str> = cfg.disabled_modules.iter().map(String::as_str).collect();
    let req_set: Option<BTreeSet<&str>> =
        requested.map(|list| list.iter().map(String::as_str).collect());
    let enabled = |id: &str| {
        !disabled.contains(id) && req_set.as_ref().is_none_or(|s| s.contains(id))
    };

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let base = gateway_url.trim_end_matches('/');
    let health = if hermetic {
        Ok(json!({ "ok": true, "bootReady": true, "latestSeq": 1, "tasks": 0 }))
    } else {
        fetch_json(&client, &format!("{base}/api/health")).await
    };
    let snap = if hermetic {
        Ok(json!({ "activeTasks": [] }))
    } else {
        fetch_json(&client, &format!("{base}/api/state/snapshot")).await
    };
    let tasks_resp = if hermetic {
        Ok(json!({ "tasks": [] }))
    } else {
        fetch_json(&client, &format!("{base}/api/tasks")).await
    };
    let tasks = tasks_resp.as_ref().map(extract_tasks).unwrap_or_default();
    let (checkpoints, reviews, tool_fails) = collect_recent_journal_stats(data_root, 1_800);

    let mut modules_out = Vec::new();
    let mut summary = serde_json::Map::new();

    for spec in builtin_specs() {
        if !enabled(spec.id) {
            continue;
        }
        let payload = match spec.kind {
            BuiltinModuleId::RuntimeHealth => {
                let pause: Value = read_json_file_or_default(&data_root.join("inference-pause.json"))
                    .unwrap_or(Value::Null);
                match &health {
                    Ok(h) => {
                        summary.insert("latestSeq".to_string(), h.get("latestSeq").cloned().unwrap_or(Value::Null));
                        summary.insert("healthy".to_string(), h.get("ok").cloned().unwrap_or(json!(false)));
                        json!({ "ok": true, "health": h, "pause": pause })
                    }
                    Err(err) => json!({ "ok": false, "error": err, "pause": pause }),
                }
            }
            BuiltinModuleId::LifecycleDispatch => {
                let mut counts: BTreeMap<String, usize> = BTreeMap::new();
                let mut stale_queued = 0usize;
                let mut stale_running = 0usize;
                let mut phantom_created = 0usize;
                for t in &tasks {
                    let st = t.get("status").and_then(Value::as_str).unwrap_or("unknown");
                    *counts.entry(st.to_string()).or_insert(0) += 1;
                    if t.get("archived").and_then(Value::as_bool) == Some(true) {
                        continue;
                    }
                    let age = age_sec(t.get("updatedAt").and_then(Value::as_str), now).unwrap_or(0);
                    if let Ok(Some(rule)) = find_rule(STALE_THRESHOLD_TABLE, |r| r.status == st) {
                        if age > rule.max_age_sec {
                            match rule.bucket {
                                StaleBucket::Queued => stale_queued += 1,
                                StaleBucket::Running => stale_running += 1,
                                StaleBucket::Created => phantom_created += 1,
                            }
                        }
                    }
                }
                summary.insert("staleQueued".to_string(), json!(stale_queued));
                summary.insert("staleRunning".to_string(), json!(stale_running));
                summary.insert("phantomCreated".to_string(), json!(phantom_created));
                json!({
                    "ok": tasks_resp.is_ok(),
                    "statusCounts": counts,
                    "staleQueued": stale_queued,
                    "staleRunning": stale_running,
                    "phantomCreated": phantom_created,
                    "recentToolFails": tool_fails,
                })
            }
            BuiltinModuleId::LifecycleHierarchy => {
                let mut kids_by_parent: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
                for t in &tasks {
                    if let Some(pid) = t.get("parentTaskId").and_then(Value::as_str) {
                        kids_by_parent.entry(pid.to_string()).or_default().push(t);
                    }
                }
                let mut orphans = 0usize;
                let mut stuck_wait = 0usize;
                let mut rfr = 0usize;
                for t in &tasks {
                    if t.get("archived").and_then(Value::as_bool) == Some(true) {
                        continue;
                    }
                    let tid = t.get("taskId").and_then(Value::as_str).unwrap_or("");
                    let st = t.get("status").and_then(Value::as_str).unwrap_or("");
                    let inflight_kids = kids_by_parent
                        .get(tid)
                        .map(|v| {
                            v.iter()
                                .filter(|c| {
                                    c.get("archived").and_then(Value::as_bool) != Some(true)
                                        && status_in(
                                            INFLIGHT_STATUSES,
                                            c.get("status").and_then(Value::as_str).unwrap_or(""),
                                        )
                                })
                                .count()
                        })
                        .unwrap_or(0);
                    if status_in(TERMINAL_STATUSES, st) && inflight_kids > 0 {
                        orphans += 1;
                    }
                    if st == "waiting"
                        && t.get("waitingReason").and_then(Value::as_str) == Some("waiting_children")
                        && inflight_kids == 0
                        && age_sec(t.get("updatedAt").and_then(Value::as_str), now).unwrap_or(0) > 120
                    {
                        stuck_wait += 1;
                    }
                    if st == "ready_for_review" {
                        rfr += 1;
                    }
                }
                summary.insert("orphanWorkers".to_string(), json!(orphans));
                summary.insert("stuckWaitingParents".to_string(), json!(stuck_wait));
                summary.insert("readyForReview".to_string(), json!(rfr));
                json!({
                    "ok": tasks_resp.is_ok(),
                    "orphanWorkers": orphans,
                    "stuckWaitingParents": stuck_wait,
                    "readyForReview": rfr,
                    "recentReviewReceipts": reviews,
                })
            }
            BuiltinModuleId::KvCache => {
                let data = collect_kv_module(data_root, snap.as_ref().unwrap_or(&Value::Null), checkpoints);
                summary.insert("activeLastHitPct".to_string(), data.get("activeLastHitPct").cloned().unwrap_or(Value::Null));
                summary.insert("bp1SystemChangedTotal".to_string(), data.get("bp1SystemChangedTotal").cloned().unwrap_or(json!(0)));
                json!({ "ok": snap.is_ok(), "kv": data })
            }
            BuiltinModuleId::ResourceReclaim => {
                let hot = count_dirs_prefixed(&data_root.join("tasks"), "task-");
                let cold = count_dirs_prefixed(Path::new("/Volumes/extension/offload/humanagent/tasks"), "task-");
                let wts = if hermetic { BTreeMap::new() } else { collect_worktrees() };
                let tmp = if hermetic { BTreeMap::new() } else { collect_tmp_summary() };
                summary.insert("hotTaskDirs".to_string(), json!(hot));
                summary.insert("coldTaskDirs".to_string(), json!(cold));
                json!({ "ok": true, "hotTaskDirs": hot, "coldTaskDirs": cold, "worktrees": wts, "tmp": tmp })
            }
        };
        modules_out.push(json!({ "id": spec.id, "source": "builtin", "result": payload }));
    }

    for ext in list_external_modules(data_root) {
        if !ext.enabled || !enabled(&ext.id) {
            continue;
        }
        let res = run_external_module(&ext, &client, hermetic).await;
        modules_out.push(json!({ "id": ext.id, "source": "external", "result": res }));
    }

    let prev = load_latest_summary(data_root, node_id);
    let delta = prev.and_then(|p| {
        let prev_sum = p.get("summary")?;
        let seq_delta = match (
            summary.get("latestSeq").and_then(Value::as_i64),
            prev_sum.get("latestSeq").and_then(Value::as_i64),
        ) {
            (Some(c), Some(pr)) => json!(c - pr),
            _ => Value::Null,
        };
        let bp1_delta = match (
            summary.get("bp1SystemChangedTotal").and_then(Value::as_i64),
            prev_sum.get("bp1SystemChangedTotal").and_then(Value::as_i64),
        ) {
            (Some(c), Some(pr)) => json!(c - pr),
            _ => Value::Null,
        };
        Some(json!({
            "prevCollectedAt": p.get("collectedAt"),
            "latestSeqDelta": seq_delta,
            "bp1SystemChangedDelta": bp1_delta,
        }))
    });

    json!({
        "schema": "humanagent.telemetry.v1",
        "nodeId": node_id,
        "collectedAt": now.to_rfc3339(),
        "tsMs": now_ms(),
        "modules": modules_out,
        "summary": Value::Object(summary),
        "delta": delta,
    })
}
