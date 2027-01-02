//! Tiered storage offload and retention cleanup for `mini-store`.
//!
//! Protects permanent data (`memory/`, `board/`, `bugs.jsonl`, `tickets.jsonl`,
//! `active-tasks-index.json`, `workspaces.json`, `config.toml`, `plugins/`, `artifacts/`,
//! `sessions/chat-sessions.json`, active `tool-idempotency.jsonl`, interactive chats,
//! and all active/non-terminal tasks).

use crate::atomic::validate_safe_segment;
use crate::error::{StoreError, StoreResult};
use crate::memory_store::load_consolidation_watermark;
use crate::wal::{sync_dir, JsonlStore};
use crate::wal_tail::{
    extract_json_str_field, read_tail_until_lifecycle, JOURNAL_TAIL_FOLD_BYTES,
    JOURNAL_TAIL_MAX_BYTES,
};
use mini_config::entities::{TaskSnapshot, TaskStatus};
pub use mini_config::storage_memory_policy::{
    is_interactive_chat_filename, DEFAULT_BACKSTOP_DAYS, DEFAULT_RETENTION_DAYS,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const SECS_PER_DAY: u64 = 86_400;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetentionCleanupOptions {
    pub retention_days: u64,
    pub backstop_days: u64,
    pub dry_run: bool,
    pub now_epoch_secs: Option<u64>,
}

impl Default for RetentionCleanupOptions {
    fn default() -> Self {
        Self {
            retention_days: DEFAULT_RETENTION_DAYS,
            backstop_days: DEFAULT_BACKSTOP_DAYS,
            dry_run: false,
            now_epoch_secs: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetentionCleanupReport {
    pub dry_run: bool,
    pub watermark_at: Option<String>,
    pub offloaded_tasks: usize,
    pub deleted_tasks: usize,
    pub deleted_chats: usize,
    pub deleted_reviews: usize,
    pub deleted_swarm_boards: usize,
    pub deleted_legacy_sessions: usize,
    pub deleted_idempotency_rotations: usize,
    pub freed_bytes: u64,
    pub skipped_unconsolidated: usize,
    pub skipped_active: usize,
    pub warnings: Vec<String>,
}

fn dir_size_bytes(path: &Path) -> u64 {
    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(_) => return 0,
    };
    if meta.is_file() {
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| dir_size_bytes(&entry.path()))
        .sum()
}

fn path_mtime_secs(path: &Path) -> u64 {
    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(_) => return 0,
    };
    if meta.is_dir() {
        let mut latest_child: Option<u64> = None;
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                let child = path_mtime_secs(&entry.path());
                latest_child = Some(latest_child.map_or(child, |cur| cur.max(child)));
            }
        }
        if let Some(child_mtime) = latest_child {
            return child_mtime;
        }
    }
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> StoreResult<()> {
    fs::create_dir_all(dst).map_err(|e| StoreError::io(dst, e))?;
    let entries = fs::read_dir(src).map_err(|e| StoreError::io(src, e))?;
    for entry in entries {
        let entry = entry.map_err(|e| StoreError::io(src, e))?;
        let sp = entry.path();
        let dp = dst.join(entry.file_name());
        let ft = entry.file_type().map_err(|e| StoreError::io(&sp, e))?;
        if ft.is_dir() {
            copy_dir_recursive(&sp, &dp)?;
        } else if ft.is_file() {
            fs::copy(&sp, &dp).map_err(|e| StoreError::io(&dp, e))?;
            fs::File::open(&dp)
                .map_err(|e| StoreError::io(&dp, e))?
                .sync_all()
                .map_err(|e| StoreError::io(&dp, e))?;
        }
    }
    sync_dir(dst)
}

/// Cross-volume safe offload: copy `live_tasks_dir/<task_id>` to `cold_tasks_dir/.<task_id>.staging.<pid>`,
/// atomically rename into `cold_tasks_dir/<task_id>`, then remove `live_tasks_dir/<task_id>`.
/// Returns `Ok(false)` when live dir is missing or both directories canonicalize to the same path.
pub fn offload_terminal_task_dir(
    live_tasks_dir: &Path,
    cold_tasks_dir: &Path,
    task_id: &str,
) -> StoreResult<bool> {
    validate_safe_segment("task_id", task_id)?;
    let live_dir = live_tasks_dir.join(task_id);
    if !live_dir.is_dir() {
        return Ok(false);
    }
    fs::create_dir_all(cold_tasks_dir).map_err(|e| StoreError::io(cold_tasks_dir, e))?;
    let live_canon = fs::canonicalize(live_tasks_dir).map_err(|e| StoreError::io(live_tasks_dir, e))?;
    let cold_canon = fs::canonicalize(cold_tasks_dir).map_err(|e| StoreError::io(cold_tasks_dir, e))?;
    if live_canon == cold_canon {
        return Ok(false);
    }

    let staging = cold_tasks_dir.join(format!(".{task_id}.staging.{}", std::process::id()));
    let target = cold_tasks_dir.join(task_id);
    if staging.exists() {
        fs::remove_dir_all(&staging).map_err(|e| StoreError::io(&staging, e))?;
    }
    if let Err(err) = copy_dir_recursive(&live_dir, &staging) {
        if staging.exists() {
            if let Err(clean_err) = fs::remove_dir_all(&staging) {
                eprintln!("[mini-store][warn] failed cleaning staging {}: {clean_err}", staging.display());
            }
        }
        return Err(err);
    }
    if target.exists() {
        fs::remove_dir_all(&target).map_err(|e| StoreError::io(&target, e))?;
    }
    sync_dir(cold_tasks_dir)?;
    fs::rename(&staging, &target).map_err(|e| StoreError::io(&target, e))?;
    sync_dir(cold_tasks_dir)?;
    fs::remove_dir_all(&live_dir).map_err(|e| StoreError::io(&live_dir, e))?;
    Ok(true)
}

fn lookup_bool_rule(table: &[(&str, bool)], key: &str) -> Option<bool> {
    appsdk_table_engine::find_rule(table, |(k, _)| *k == key)
        .ok()
        .flatten()
        .map(|(_, val)| *val)
}

fn status_is_terminal(status: &str) -> Option<bool> {
    lookup_bool_rule(mini_config::RETENTION_TERMINAL_STATUS_TABLE, status)
}

fn journal_kind_is_terminal(kind: &str) -> Option<bool> {
    lookup_bool_rule(mini_config::RETENTION_JOURNAL_KIND_TABLE, kind)
}

fn task_dir_is_terminal(task_dir: &Path) -> bool {
    let jpath = task_dir.join("journal.jsonl");
    if jpath.is_file() {
        if let Ok((text, _, _)) =
            read_tail_until_lifecycle(&jpath, JOURNAL_TAIL_FOLD_BYTES, JOURNAL_TAIL_MAX_BYTES)
        {
            for line in text.lines().rev() {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Some(kind) = extract_json_str_field(trimmed, "\"kind\"") {
                    if let Some(terminal) = journal_kind_is_terminal(kind) {
                        return terminal;
                    }
                    if kind == "checkpoint" {
                        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed) {
                            let st = map
                                .get("data")
                                .and_then(|d| d.get("status").or_else(|| d.get("outcome")))
                                .or_else(|| map.get("status").or_else(|| map.get("outcome")))
                                .and_then(Value::as_str);
                            if let Some(s) = st {
                                return status_is_terminal(s).unwrap_or(false);
                            }
                        }
                    }
                }
            }
        }
    }
    let snap_path = task_dir.join("snapshot.json");
    if let Ok(raw) = fs::read_to_string(&snap_path) {
        if let Ok(val) = serde_json::from_str::<Value>(&raw) {
            if let Some(status) = val.get("status").and_then(Value::as_str) {
                return status_is_terminal(status).unwrap_or(false);
            }
        }
    }
    false
}

enum RetentionDecision {
    Delete,
    SkipUnconsolidated,
    KeepRecent,
}

fn decide_retention(
    mtime_secs: u64,
    now_secs: u64,
    watermark_secs: Option<u64>,
    opts: &RetentionCleanupOptions,
) -> RetentionDecision {
    let age_secs = now_secs.saturating_sub(mtime_secs);
    let backstop_secs = opts.backstop_days.saturating_mul(SECS_PER_DAY);
    let retention_secs = opts.retention_days.saturating_mul(SECS_PER_DAY);
    if age_secs >= backstop_secs {
        return RetentionDecision::Delete;
    }
    if age_secs >= retention_secs {
        return match watermark_secs {
            Some(wm) if mtime_secs <= wm => RetentionDecision::Delete,
            _ => RetentionDecision::SkipUnconsolidated,
        };
    }
    RetentionDecision::KeepRecent
}

fn remove_entry(path: &Path, dry_run: bool) -> StoreResult<u64> {
    let bytes = dir_size_bytes(path);
    if dry_run {
        return Ok(bytes);
    }
    if path.is_dir() {
        fs::remove_dir_all(path).map_err(|e| StoreError::io(path, e))?;
    } else if path.exists() {
        fs::remove_file(path).map_err(|e| StoreError::io(path, e))?;
    }
    Ok(bytes)
}

fn sweep_generic_dir(
    dir: &Path,
    recursive: bool,
    now_secs: u64,
    watermark_secs: Option<u64>,
    opts: &RetentionCleanupOptions,
    skip_fn: &impl Fn(&str, &Path) -> bool,
    report: &mut RetentionCleanupReport,
    counter: &impl Fn(&mut RetentionCleanupReport),
) {
    let entries = match fs::read_dir(dir) {
        Ok(it) => it,
        Err(e) if e.kind() == ErrorKind::NotFound => return,
        Err(e) => {
            report.warnings.push(format!("read_dir {}: {e}", dir.display()));
            return;
        }
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        if recursive && path.is_dir() {
            sweep_generic_dir(&path, true, now_secs, watermark_secs, opts, skip_fn, report, counter);
            continue;
        }
        if skip_fn(&name, &path) {
            continue;
        }
        let mtime = path_mtime_secs(&path);
        match decide_retention(mtime, now_secs, watermark_secs, opts) {
            RetentionDecision::Delete => match remove_entry(&path, opts.dry_run) {
                Ok(bytes) => {
                    report.freed_bytes += bytes;
                    counter(report);
                }
                Err(e) => report.warnings.push(format!("delete {}: {e}", path.display())),
            },
            RetentionDecision::SkipUnconsolidated => report.skipped_unconsolidated += 1,
            RetentionDecision::KeepRecent => {}
        }
    }
}

fn sweep_tasks_dir(
    tasks_dir: &Path,
    offload_target: Option<&Path>,
    active_task_ids: &HashSet<String>,
    now_secs: u64,
    watermark_secs: Option<u64>,
    opts: &RetentionCleanupOptions,
    report: &mut RetentionCleanupReport,
) {
    let entries = match fs::read_dir(tasks_dir) {
        Ok(it) => it,
        Err(e) if e.kind() == ErrorKind::NotFound => return,
        Err(e) => {
            report.warnings.push(format!("read_dir {}: {e}", tasks_dir.display()));
            return;
        }
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let tid = entry.file_name().to_string_lossy().into_owned();
        if tid.starts_with('.') {
            continue;
        }
        if active_task_ids.contains(&tid) || !task_dir_is_terminal(&path) {
            report.skipped_active += 1;
            continue;
        }
        let mtime = path_mtime_secs(&path);
        match decide_retention(mtime, now_secs, watermark_secs, opts) {
            RetentionDecision::Delete => match remove_entry(&path, opts.dry_run) {
                Ok(bytes) => {
                    report.freed_bytes += bytes;
                    report.deleted_tasks += 1;
                }
                Err(e) => report.warnings.push(format!("delete task {}: {e}", path.display())),
            },
            decision => {
                if matches!(decision, RetentionDecision::SkipUnconsolidated) {
                    report.skipped_unconsolidated += 1;
                }
                if let Some(cold_dir) = offload_target {
                    if !opts.dry_run {
                        match offload_terminal_task_dir(tasks_dir, cold_dir, &tid) {
                            Ok(true) => report.offloaded_tasks += 1,
                            Ok(false) => {}
                            Err(e) => report.warnings.push(format!("offload task {tid}: {e}")),
                        }
                    } else {
                        report.offloaded_tasks += 1;
                    }
                }
            }
        }
    }
}

/// Run tiered retention cleanup across live and optional cold directories.
pub fn run_retention_cleanup(
    root_dir: &Path,
    cold_tasks_dir: Option<&Path>,
    active_task_ids: &HashSet<String>,
    opts: RetentionCleanupOptions,
) -> StoreResult<RetentionCleanupReport> {
    let now_secs = opts.now_epoch_secs.unwrap_or_else(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    });
    let wm = load_consolidation_watermark(root_dir)?;
    let watermark_secs = wm
        .as_ref()
        .and_then(|w| u64::try_from((w.last_consolidated_epoch_ms / 1000).max(0)).ok());

    let mut report = RetentionCleanupReport {
        dry_run: opts.dry_run,
        watermark_at: wm.map(|w| w.last_consolidated_at),
        ..RetentionCleanupReport::default()
    };

    // 1. Cold tasks first: free space on cold volume before offloading new live tasks.
    if let Some(cold_dir) = cold_tasks_dir {
        sweep_tasks_dir(
            cold_dir,
            None,
            active_task_ids,
            now_secs,
            watermark_secs,
            &opts,
            &mut report,
        );
    }
    // 2. Live tasks: delete expired terminal tasks; offload non-expired terminal tasks to cold.
    sweep_tasks_dir(
        &root_dir.join("tasks"),
        cold_tasks_dir,
        active_task_ids,
        now_secs,
        watermark_secs,
        &opts,
        &mut report,
    );
    // 3. Non-interactive chats only.
    sweep_generic_dir(
        &root_dir.join("chat"),
        true,
        now_secs,
        watermark_secs,
        &opts,
        &|name, _| !name.ends_with(".jsonl") || is_interactive_chat_filename(name),
        &mut report,
        &|r| r.deleted_chats += 1,
    );
    // 4. Reviews, swarm-boards, legacy sessions (protect chat-sessions.json), rotated idempotency.
    sweep_generic_dir(
        &root_dir.join("reviews"),
        false,
        now_secs,
        watermark_secs,
        &opts,
        &|_, _| false,
        &mut report,
        &|r| r.deleted_reviews += 1,
    );
    sweep_generic_dir(
        &root_dir.join("swarm-boards"),
        false,
        now_secs,
        watermark_secs,
        &opts,
        &|_, _| false,
        &mut report,
        &|r| r.deleted_swarm_boards += 1,
    );
    sweep_generic_dir(
        &root_dir.join("sessions"),
        false,
        now_secs,
        watermark_secs,
        &opts,
        &|name, _| name == "chat-sessions.json",
        &mut report,
        &|r| r.deleted_legacy_sessions += 1,
    );
    sweep_generic_dir(
        root_dir,
        false,
        now_secs,
        watermark_secs,
        &opts,
        &|name, _| !name.starts_with("tool-idempotency.jsonl."),
        &mut report,
        &|r| r.deleted_idempotency_rotations += 1,
    );

    Ok(report)
}

fn list_cold_task_ids_by_mtime_desc(store: &JsonlStore) -> Vec<String> {
    let Some(cold_dir) = store.cold_tasks_dir() else {
        return Vec::new();
    };
    let entries = match fs::read_dir(cold_dir) {
        Ok(it) => it,
        Err(e) if e.kind() == ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            eprintln!(
                "[mini-store][warn] cold_tasks_dir {} unreachable ({e}); continuing with live tasks",
                cold_dir.display()
            );
            return Vec::new();
        }
    };
    let mut ids: Vec<(SystemTime, String)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if !p.is_dir() {
                return None;
            }
            let id = e.file_name().to_str()?.to_string();
            if id.starts_with('.') {
                return None;
            }
            let mt = fs::metadata(p.join("journal.jsonl"))
                .or_else(|_| fs::metadata(&p))
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH);
            Some((mt, id))
        })
        .collect();
    ids.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    ids.into_iter().map(|(_, id)| id).collect()
}

/// Best-effort read of up to `limit` newest closed tasks from `cold_tasks_dir` during hot boot.
/// Logs warnings and returns an empty list if `cold_tasks_dir` is unmounted or unreadable.
pub(crate) fn load_cold_recent_closed_tasks<F>(
    store: &JsonlStore,
    limit: usize,
    folder: &F,
) -> Vec<TaskSnapshot>
where
    F: Fn(&mut TaskSnapshot, &mini_config::entities::JournalEntry) + Sync,
{
    let take_ids: Vec<String> = list_cold_task_ids_by_mtime_desc(store)
        .into_iter()
        .take(limit)
        .collect();
    let mut out = Vec::new();
    for id in take_ids {
        match store.rebuild_task_snapshot_from_journal(&id, folder) {
            Ok(Some(task)) => {
                if matches!(
                    task.status,
                    TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
                ) {
                    out.push(task);
                }
            }
            Ok(None) => {}
            Err(e) => eprintln!("[mini-store][warn] cold task fold {id} skipped: {e}"),
        }
    }
    out
}

/// Best-effort cold scan appending non-archived terminal tasks from `cold_tasks_dir` into
/// `by_project_terminal` so projects with no active live tasks retain recent history.
pub(crate) fn append_cold_project_history_tasks<F>(
    store: &JsonlStore,
    exclude_ids: &std::collections::BTreeSet<String>,
    folder: &F,
    by_project_terminal: &mut std::collections::BTreeMap<String, Vec<TaskSnapshot>>,
) where
    F: Fn(&mut TaskSnapshot, &mini_config::entities::JournalEntry) + Sync,
{
    let cold_ids: Vec<String> = list_cold_task_ids_by_mtime_desc(store)
        .into_iter()
        .filter(|id| !exclude_ids.contains(id))
        .collect();
    if cold_ids.is_empty() {
        return;
    }
    let folded = match store.fold_task_ids_parallel(&cold_ids, 8, folder) {
        Ok(list) => list,
        Err(err) => {
            eprintln!("[mini-store][warn] cold project history hydration skipped: {err}");
            return;
        }
    };
    for task in folded {
        let archived = task
            .extra
            .get("archived")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if archived
            || !matches!(
                task.status,
                TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
            )
        {
            continue;
        }
        let pkey = task
            .project_id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "global".to_string());
        by_project_terminal.entry(pkey).or_default().push(task);
    }
}

/// Select up to `per_project_limit` newest terminal tasks per project capped at `max_total`,
/// guaranteeing every project receives its newest task first before filling remaining slots.
pub(crate) fn select_project_tail_tasks(
    by_project_terminal: std::collections::BTreeMap<String, Vec<TaskSnapshot>>,
    per_project_limit: usize,
    max_total: usize,
) -> Vec<TaskSnapshot> {
    if per_project_limit == 0 || max_total == 0 {
        return Vec::new();
    }
    let mut guaranteed: Vec<TaskSnapshot> = Vec::new();
    let mut rest: Vec<TaskSnapshot> = Vec::new();
    for (_, mut list) in by_project_terminal {
        list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        list.truncate(per_project_limit);
        let mut iter = list.into_iter();
        if let Some(first) = iter.next() {
            guaranteed.push(first);
        }
        rest.extend(iter);
    }
    guaranteed.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    if guaranteed.len() >= max_total {
        guaranteed.truncate(max_total);
        return guaranteed;
    }
    rest.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    let remaining = max_total - guaranteed.len();
    guaranteed.extend(rest.into_iter().take(remaining));
    guaranteed.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    guaranteed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    fn set_mtime(path: &Path, epoch_secs: u64) {
        let f = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .expect("open for mtime");
        f.set_modified(UNIX_EPOCH + Duration::from_secs(epoch_secs))
            .expect("set_modified");
    }

    #[test]
    fn stale_queued_snapshot_with_closed_journal_is_reclaimed_by_sweep() {
        let root = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "mini-store-ret-stale-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let tasks_dir = root.join("tasks");
        let t_closed = tasks_dir.join("t-stale-queued");
        let t_reopened = tasks_dir.join("t-stale-succeeded");
        let t_snap_only = tasks_dir.join("t-snap-only");
        fs::create_dir_all(&t_closed).expect("mkdir closed");
        fs::create_dir_all(&t_reopened).expect("mkdir reopened");
        fs::create_dir_all(&t_snap_only).expect("mkdir snap only");

        let now = 2_000_000_000u64;
        let old = now - 40 * SECS_PER_DAY;

        // Stale snapshot says "queued", journal ends in "task.closed" -> MUST be reclaimed.
        fs::write(t_closed.join("snapshot.json"), r#"{"status":"queued"}"#).expect("write snap");
        fs::write(
            t_closed.join("journal.jsonl"),
            "{\"seq\":1,\"kind\":\"task.queued\",\"data\":{}}\n{\"seq\":2,\"kind\":\"task.closed\",\"data\":{\"outcome\":\"succeeded\"}}\n",
        )
        .expect("write journal");
        set_mtime(&t_closed.join("snapshot.json"), old);
        set_mtime(&t_closed.join("journal.jsonl"), old);

        // Stale snapshot says "succeeded", journal ends in "task.reopened" -> MUST be kept.
        fs::write(t_reopened.join("snapshot.json"), r#"{"status":"succeeded"}"#).expect("write snap");
        fs::write(
            t_reopened.join("journal.jsonl"),
            "{\"seq\":1,\"kind\":\"task.closed\",\"data\":{}}\n{\"seq\":2,\"kind\":\"task.reopened\",\"data\":{}}\n",
        )
        .expect("write journal");
        set_mtime(&t_reopened.join("snapshot.json"), old);
        set_mtime(&t_reopened.join("journal.jsonl"), old);

        // Absent journal falls back to snapshot.json ("succeeded") -> MUST be reclaimed.
        fs::write(t_snap_only.join("snapshot.json"), r#"{"status":"succeeded"}"#).expect("write snap");
        set_mtime(&t_snap_only.join("snapshot.json"), old);

        assert!(task_dir_is_terminal(&t_closed));
        assert!(!task_dir_is_terminal(&t_reopened));
        assert!(task_dir_is_terminal(&t_snap_only));

        let opts = RetentionCleanupOptions {
            retention_days: 7,
            backstop_days: 30,
            dry_run: false,
            now_epoch_secs: Some(now),
        };
        let mut report = RetentionCleanupReport::default();
        sweep_tasks_dir(&tasks_dir, None, &HashSet::new(), now, None, &opts, &mut report);

        assert_eq!(report.deleted_tasks, 2);
        assert_eq!(report.skipped_active, 1);
        assert!(!t_closed.exists(), "stale queued snapshot with task.closed journal must be deleted");
        assert!(!t_snap_only.exists(), "snapshot-only succeeded task must be deleted");
        assert!(t_reopened.is_dir(), "reopened journal must override stale succeeded snapshot");

        fs::remove_dir_all(&root).expect("cleanup");
    }
}
