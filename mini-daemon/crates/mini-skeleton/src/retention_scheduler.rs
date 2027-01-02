//! Two-tier cold task offload detection, daily 03:30 local consolidation + retention
//! cleanup scheduler, and `/api/maintenance/retention*` HTTP handlers.

use crate::runtime::MiniRuntime;
use crate::util::log_warn;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use chrono::{Local, Timelike};
use mini_config::{
    TaskStatus, DEFAULT_BACKSTOP_DAYS, DEFAULT_RETENTION_DAYS,
};
use mini_store::memory_store::{advance_consolidation_watermark, load_consolidation_watermark};
use mini_store::retention::{run_retention_cleanup, RetentionCleanupOptions};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::task::JoinHandle;
use tokio::time::{interval, Duration};

const DEFAULT_EXTERNAL_COLD_TASKS_DIR: &str = "/Volumes/extension/offload/humanagent/tasks";
const RETENTION_CHECK_INTERVAL_SECS: u64 = 60;
const LOW_PEAK_HOUR: u32 = 3;
const LOW_PEAK_MINUTE: u32 = 30;

/// Resolve external cold tasks directory safely.
/// Auto-detection activates ONLY for real non-symlink live `tasks/` outside temp test roots.
pub(crate) fn detect_cold_tasks_dir(data_root: &Path) -> Option<PathBuf> {
    if let Ok(raw) = std::env::var("HA_COLD_TASKS_DIR") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    if data_root.starts_with("/Volumes/extension/tmp/") {
        return None;
    }
    let live_tasks = data_root.join("tasks");
    let meta = fs::symlink_metadata(&live_tasks).ok()?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return None;
    }
    let default_cold = PathBuf::from(DEFAULT_EXTERNAL_COLD_TASKS_DIR);
    if !Path::new("/Volumes/extension/offload").is_dir() {
        return None;
    }
    let live_canon = fs::canonicalize(&live_tasks).ok()?;
    if let Ok(cold_canon) = fs::canonicalize(&default_cold) {
        if live_canon == cold_canon {
            return None;
        }
    }
    Some(default_cold)
}

/// Collect active/non-terminal task IDs that retention cleanup must NEVER remove.
pub(crate) fn collect_active_task_ids(rt: &MiniRuntime) -> HashSet<String> {
    let mut ids: HashSet<String> = rt.store.load_active_task_ids().into_iter().collect();
    for task in rt.store.snapshot().tasks.values() {
        let is_terminal = crate::projection::is_task_archived(task)
            || matches!(
                task.status,
                TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
            );
        if !is_terminal {
            ids.insert(task.task_id.clone());
        }
    }
    ids
}

/// Run retention cleanup using the runtime's configured live/cold directories (with optional override).
pub(crate) fn run_maintenance_cleanup_with_cold(
    rt: &MiniRuntime,
    cold_override: Option<&Path>,
    dry_run: bool,
    advance_watermark: bool,
) -> Result<Value, String> {
    if advance_watermark && !dry_run {
        advance_consolidation_watermark(rt.data_root(), "retention advance")
            .map_err(|e| e.to_string())?;
    }
    let active_ids = collect_active_task_ids(rt);
    let cold_dir = cold_override.or_else(|| rt.store.cold_tasks_dir());
    let report = run_retention_cleanup(
        rt.data_root(),
        cold_dir,
        &active_ids,
        RetentionCleanupOptions {
            retention_days: DEFAULT_RETENTION_DAYS,
            backstop_days: DEFAULT_BACKSTOP_DAYS,
            dry_run,
            now_epoch_secs: None,
        },
    )
    .map_err(|e| e.to_string())?;
    let watermark = load_consolidation_watermark(rt.data_root()).ok().flatten();
    Ok(json!({
        "ok": true,
        "coldTasksDir": cold_dir.map(|p| p.display().to_string()),
        "watermark": watermark,
        "report": report,
    }))
}

pub(crate) fn run_maintenance_cleanup(
    rt: &MiniRuntime,
    dry_run: bool,
    advance_watermark: bool,
) -> Result<Value, String> {
    run_maintenance_cleanup_with_cold(rt, None, dry_run, advance_watermark)
}

fn spawn_memory_consolidation_task(rt: &MiniRuntime) -> Result<String, String> {
    let today = Local::now().format("%Y-%m-%d").to_string();
    let task = rt.create_task(
        format!("Daily Memory Consolidation ({today})"),
        "Consolidate durable user preferences, corrections, architecture decisions, and verified pitfalls into L1 summary index + L2 detail files via ledger.op(memory.upsert/memory.delete), then advance watermark via ledger.op(memory.consolidate).".to_string(),
        Some("global".to_string()),
        Some("global:memory".to_string()),
    )?;
    Ok(task.task_id)
}

/// Spawn daily 03:30 local time consolidation + retention cleanup loop.
pub(crate) fn spawn_daily_retention_loop(rt: Arc<MiniRuntime>) -> Option<JoinHandle<()>> {
    if std::env::var("HA_DISABLE_RETENTION_SCHEDULER").as_deref() == Ok("1") {
        return None;
    }
    Some(tokio::spawn(async move {
        let mut ticker = interval(Duration::from_secs(RETENTION_CHECK_INTERVAL_SECS));
        let mut last_run_day: Option<String> = None;
        loop {
            ticker.tick().await;
            let now = Local::now();
            if now.hour() != LOW_PEAK_HOUR || now.minute() < LOW_PEAK_MINUTE {
                continue;
            }
            let today = now.format("%Y-%m-%d").to_string();
            if last_run_day.as_deref() == Some(today.as_str()) {
                continue;
            }
            last_run_day = Some(today);
            if let Err(err) = spawn_memory_consolidation_task(&rt) {
                log_warn("daily memory consolidation spawn failed", err);
            }
            if let Err(err) = run_maintenance_cleanup(&rt, false, false) {
                log_warn("daily retention cleanup failed", err);
            }
        }
    }))
}

/// `GET /api/maintenance/retention/status`
pub async fn retention_status(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    let watermark = load_consolidation_watermark(rt.data_root()).ok().flatten();
    Json(json!({
        "ok": true,
        "coldTasksDir": rt.store.cold_tasks_dir().map(|p| p.display().to_string()),
        "defaultRetentionDays": DEFAULT_RETENTION_DAYS,
        "defaultBackstopDays": DEFAULT_BACKSTOP_DAYS,
        "watermark": watermark,
    }))
}

/// `POST /api/maintenance/retention`
pub async fn retention_run(
    State(rt): State<Arc<MiniRuntime>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let dry_run = body.get("dryRun").and_then(Value::as_bool).unwrap_or(false);
    let advance_wm = body
        .get("advanceWatermark")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let trigger_consolidation = body
        .get("triggerConsolidation")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let consolidation_task_id = if trigger_consolidation && !dry_run {
        match spawn_memory_consolidation_task(&rt) {
            Ok(id) => Some(id),
            Err(err) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "ok": false, "error": err })),
                );
            }
        }
    } else {
        None
    };

    match run_maintenance_cleanup(&rt, dry_run, advance_wm) {
        Ok(mut res) => {
            if let Some(obj) = res.as_object_mut() {
                obj.insert(
                    "consolidationTaskId".to_string(),
                    json!(consolidation_task_id),
                );
            }
            (StatusCode::OK, Json(res))
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err })),
        ),
    }
}
