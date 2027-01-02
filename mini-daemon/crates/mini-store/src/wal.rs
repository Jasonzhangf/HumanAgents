//! Append-Only WAL (`JsonlStore`), per-path lock mutex map, crash-tolerant streaming
//! JSONL replay, checkpoint persistence, and transparent O(1) archive pack read-back.

use crate::archive::ArchiveIndexCache;
use crate::atomic::{atomic_write_json, read_json_optional, validate_safe_segment};
use crate::error::{StoreError, StoreResult};
pub(crate) use crate::wal_tail::{read_last_seq_from_tail, read_tail_string};
use crate::wal_tail::{
    fold_journal_line, read_tail_until_lifecycle, value_to_journal_entry, FoldFlags,
    JOURNAL_HEAD_LINE_CAP, JOURNAL_TAIL_FOLD_BYTES, JOURNAL_TAIL_MAX_BYTES,
};
use chrono::Utc;
use mini_config::entities::{CheckpointData, JournalEntry};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

/// Diagnostic record for a corrupt line encountered during JSONL replay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorruptLine {
    pub path: PathBuf,
    pub line_no: usize,
    pub raw: String,
    pub reason: String,
}

/// Output of crash-tolerant JSONL replay.
#[derive(Debug, Clone)]
pub struct JsonlReplay<T> {
    pub records: Vec<T>,
    pub skipped_truncated_tail: bool,
    pub corrupt_lines: Vec<CorruptLine>,
}

impl<T> Default for JsonlReplay<T> {
    fn default() -> Self {
        Self {
            records: Vec::new(),
            skipped_truncated_tail: false,
            corrupt_lines: Vec::new(),
        }
    }
}

/// Parse JSONL text in crash-tolerant mode:
/// - Skips a truncated trailing line lacking a terminating `\n` (unclean shutdown).
/// - Logs & records mid-file corrupt lines without aborting healthy rows.
pub fn parse_jsonl_crash_tolerant<T: DeserializeOwned>(
    source_path: &Path,
    text: &str,
) -> JsonlReplay<T> {
    let mut replay = JsonlReplay::default();
    if text.is_empty() {
        return replay;
    }
    let ends_with_newline = text.ends_with('\n');
    let raw_lines: Vec<&str> = text.split('\n').collect();
    let total = raw_lines.len();

    for (idx, raw) in raw_lines.into_iter().enumerate() {
        let is_last_non_empty_unterminated = !ends_with_newline && idx + 1 == total;
        let trimmed = raw.trim_end_matches('\r').trim();
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<T>(trimmed) {
            Ok(rec) => replay.records.push(rec),
            Err(err) => {
                if is_last_non_empty_unterminated {
                    eprintln!(
                        "[mini-store] skipping truncated trailing JSONL line {}:{} ({err})",
                        source_path.display(),
                        idx + 1
                    );
                    replay.skipped_truncated_tail = true;
                } else {
                    eprintln!(
                        "[mini-store] preserving corrupt mid-file JSONL line {}:{} ({err})",
                        source_path.display(),
                        idx + 1
                    );
                    replay.corrupt_lines.push(CorruptLine {
                        path: source_path.to_path_buf(),
                        line_no: idx + 1,
                        raw: trimmed.to_string(),
                        reason: err.to_string(),
                    });
                }
            }
        }
    }
    replay
}

/// Leniently parse legacy `~/.humanagent/tasks/<id>/journal.jsonl` entries:
/// tolerates missing optional `seq`/`ts`/`kind`/`data` and preserves unknown fields in `extra`.
pub fn parse_journal_lenient(source_path: &Path, text: &str) -> JsonlReplay<JournalEntry> {
    let raw_replay = parse_jsonl_crash_tolerant::<Value>(source_path, text);
    let mut out = JsonlReplay {
        records: Vec::with_capacity(raw_replay.records.len()),
        skipped_truncated_tail: raw_replay.skipped_truncated_tail,
        corrupt_lines: raw_replay.corrupt_lines,
    };
    for (idx, val) in raw_replay.records.into_iter().enumerate() {
        let fallback_seq = (idx + 1) as u64;
        match value_to_journal_entry(val, fallback_seq) {
            Ok(entry) => out.records.push(entry),
            Err(reason) => {
                out.corrupt_lines.push(CorruptLine {
                    path: source_path.to_path_buf(),
                    line_no: idx + 1,
                    raw: String::new(),
                    reason,
                });
            }
        }
    }
    out
}

/// Disk-compatible Append-Only WAL store matching `~/.humanagent` layout.
#[derive(Debug)]
pub struct JsonlStore {
    pub(crate) root_dir: PathBuf,
    pub(crate) cold_tasks_dir: Option<PathBuf>,
    path_locks: Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>,
    pub(crate) archive_cache: ArchiveIndexCache,
    pub(crate) idempotency_cache: crate::idempotency::IdempotencyCache,
    pub(crate) snapshot: RwLock<Arc<crate::ledger::RuntimeSnapshot>>,
}

pub(crate) fn sync_dir(dir: &Path) -> StoreResult<()> {
    File::open(dir)
        .and_then(|f| f.sync_all())
        .map_err(|e| StoreError::io(dir, e))
}

/// Append `line` to `path` with `sync_data()`, fsyncing parent dir when creating a new file.
/// Returns `(created_new_file, resulting_file_len)`.
pub(crate) fn append_line_durable(path: &Path, line: &[u8]) -> StoreResult<(bool, u64)> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| StoreError::io(parent, e))?;
    let existed = path.exists();
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| StoreError::io(path, e))?;
    file.write_all(line).map_err(|e| StoreError::io(path, e))?;
    file.sync_data().map_err(|e| StoreError::io(path, e))?;
    if !existed {
        sync_dir(parent)?;
    }
    let len = file
        .metadata()
        .map(|m| m.len())
        .map_err(|e| StoreError::io(path, e))?;
    Ok((!existed, len))
}

impl JsonlStore {
    pub fn new(root_dir: impl Into<PathBuf>) -> Self {
        let root_dir = root_dir.into();
        let initial = Arc::new(crate::ledger::RuntimeSnapshot::empty());
        Self {
            root_dir,
            cold_tasks_dir: None,
            path_locks: Mutex::new(HashMap::new()),
            archive_cache: ArchiveIndexCache::default(),
            idempotency_cache: crate::idempotency::IdempotencyCache::default(),
            snapshot: RwLock::new(initial),
        }
    }

    pub fn with_cold_tasks_dir(mut self, dir: Option<PathBuf>) -> Self {
        self.cold_tasks_dir = dir;
        self
    }

    pub fn cold_tasks_dir(&self) -> Option<&Path> {
        self.cold_tasks_dir.as_deref()
    }

    /// Resolve a task directory checking live `root_dir/tasks/<id>` first, falling back to
    /// `cold_tasks_dir/<id>` when live is absent and cold exists.
    pub fn resolve_task_dir(&self, task_id: &str) -> PathBuf {
        let live = self.task_dir(task_id);
        if live.exists() {
            return live;
        }
        if let Some(cold_root) = &self.cold_tasks_dir {
            let cold = cold_root.join(task_id);
            if cold.exists() {
                return cold;
            }
        }
        live
    }

    /// Offload a closed terminal task directory from live `tasks/` to `cold_tasks_dir`.
    pub fn offload_closed_task(&self, task_id: &str) -> StoreResult<bool> {
        let Some(cold_dir) = &self.cold_tasks_dir else {
            return Ok(false);
        };
        crate::retention::offload_terminal_task_dir(&self.tasks_dir(), cold_dir, task_id)
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    // ---- Layout path accessors matching `~/.humanagent` ----

    pub fn tasks_dir(&self) -> PathBuf {
        self.root_dir.join("tasks")
    }

    pub fn task_dir(&self, task_id: &str) -> PathBuf {
        self.tasks_dir().join(task_id)
    }

    pub fn task_snapshot_path(&self, task_id: &str) -> PathBuf {
        self.task_dir(task_id).join("snapshot.json")
    }

    pub fn journal_path(&self, task_id: &str) -> PathBuf {
        self.task_dir(task_id).join("journal.jsonl")
    }

    pub fn trace_path(&self, task_id: &str) -> PathBuf {
        self.task_dir(task_id).join("trace.jsonl")
    }

    pub fn checkpoints_dir(&self, task_id: &str) -> PathBuf {
        self.task_dir(task_id).join("checkpoints")
    }

    pub fn archive_dir(&self) -> PathBuf {
        self.root_dir.join("archive")
    }

    pub fn bugs_path(&self) -> PathBuf {
        self.root_dir.join("bugs.jsonl")
    }

    pub fn tickets_path(&self) -> PathBuf {
        self.root_dir.join("tickets.jsonl")
    }

    pub fn sessions_path(&self) -> PathBuf {
        self.root_dir.join("sessions.jsonl")
    }

    pub fn board_path(&self) -> PathBuf {
        self.root_dir.join("board.jsonl")
    }

    pub fn designs_path(&self) -> PathBuf {
        self.root_dir.join("designs.jsonl")
    }

    pub fn memory_path(&self) -> PathBuf {
        self.root_dir.join("memory.jsonl")
    }

    pub fn workspaces_path(&self) -> PathBuf {
        self.root_dir.join("workspaces.jsonl")
    }

    pub fn runtime_settings_path(&self) -> PathBuf {
        self.root_dir.join("runtime-settings.json")
    }

    pub fn upgrade_inbox_path(&self) -> PathBuf {
        self.root_dir.join("upgrade_inbox.json")
    }

    pub fn plugins_dir(&self) -> PathBuf {
        self.root_dir.join("plugins")
    }

    pub fn plugin_dir(&self, plugin_id: &str) -> PathBuf {
        self.plugins_dir().join(plugin_id)
    }

    pub fn plugin_state_path(&self) -> PathBuf {
        self.plugins_dir().join("state.json")
    }

    pub fn declarative_dir(&self) -> PathBuf {
        self.root_dir.join("declarative")
    }

    pub fn config_toml_path(&self) -> PathBuf {
        self.root_dir.join("config.toml")
    }

    pub fn invalidate_archive_index(&self) {
        self.archive_cache.invalidate();
    }

    // ---- Per-path lock mutex map ----

    pub fn with_path_lock<R>(&self, path: &Path, f: impl FnOnce() -> R) -> R {
        let lock = {
            let mut map = self.path_locks.lock().unwrap_or_else(|e| e.into_inner());
            map.entry(path.to_path_buf())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone()
        };
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        f()
    }

    // ---- Append-Only JSONL primitives ----

    pub fn append_jsonl_record<T: Serialize>(&self, path: &Path, record: &T) -> StoreResult<()> {
        self.with_path_lock(path, || {
            let mut line = serde_json::to_vec(record).map_err(|e| StoreError::json(path, e))?;
            line.push(b'\n');
            append_line_durable(path, &line).map(|_| ())
        })
    }

    pub fn rewrite_jsonl_records<T: Serialize>(&self, path: &Path, records: &[T]) -> StoreResult<()> {
        self.with_path_lock(path, || {
            let mut buf = Vec::new();
            for rec in records {
                serde_json::to_writer(&mut buf, rec).map_err(|e| StoreError::json(path, e))?;
                buf.push(b'\n');
            }
            crate::atomic::atomic_write_bytes(path, &buf)
        })
    }

    pub fn read_jsonl_records<T: DeserializeOwned>(&self, path: &Path) -> StoreResult<JsonlReplay<T>> {
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(JsonlReplay::default()),
            Err(e) => return Err(StoreError::io(path, e)),
        };
        Ok(parse_jsonl_crash_tolerant(path, &text))
    }

    /// Read a task file from disk, transparently falling back to O(1) archive pack seek
    /// when the live file under `tasks/<id>/...` is missing.
    pub fn read_task_file_text(&self, file_path: &Path) -> StoreResult<Option<String>> {
        match fs::read_to_string(file_path) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == ErrorKind::NotFound => {
                self.archive_cache.read_archived_text(&self.root_dir, file_path)
            }
            Err(e) => Err(StoreError::io(file_path, e)),
        }
    }

    // ---- Task journal / trace / checkpoints ----

    pub fn append_journal_entry(
        &self,
        task_id: &str,
        kind: impl Into<String>,
        data: BTreeMap<String, Value>,
    ) -> StoreResult<JournalEntry> {
        validate_safe_segment("task_id", task_id)?;
        let path = self.journal_path(task_id);
        let kind = kind.into();
        self.with_path_lock(&path, || {
            let next_seq = read_last_seq_from_tail(&path)?.saturating_add(1);
            let entry = JournalEntry {
                seq: next_seq,
                ts: Utc::now().to_rfc3339(),
                kind,
                data,
                extra: BTreeMap::new(),
            };
            let mut line = serde_json::to_vec(&entry).map_err(|e| StoreError::json(&path, e))?;
            line.push(b'\n');
            append_line_durable(&path, &line)?;
            Ok(entry)
        })
    }

    fn read_task_jsonl<T: DeserializeOwned>(
        &self,
        task_id: &str,
        path: PathBuf,
    ) -> StoreResult<JsonlReplay<T>> {
        validate_safe_segment("task_id", task_id)?;
        match self.read_task_file_text(&path)? {
            Some(text) => Ok(parse_jsonl_crash_tolerant(&path, &text)),
            None => Ok(JsonlReplay::default()),
        }
    }

    pub fn read_journal(&self, task_id: &str) -> StoreResult<JsonlReplay<JournalEntry>> {
        validate_safe_segment("task_id", task_id)?;
        let path = self.resolve_task_dir(task_id).join("journal.jsonl");
        match self.read_task_file_text(&path)? {
            Some(text) => Ok(parse_journal_lenient(&path, &text)),
            None => Ok(JsonlReplay::default()),
        }
    }

    /// Read at most the trailing `max_bytes` / `max_entries` of a task's `journal.jsonl`
    /// without loading multi-hundred-MB history files into memory.
    pub fn read_journal_tail(
        &self,
        task_id: &str,
        max_entries: usize,
        max_bytes: u64,
    ) -> StoreResult<(Vec<JournalEntry>, u64, bool)> {
        validate_safe_segment("task_id", task_id)?;
        let path = self.resolve_task_dir(task_id).join("journal.jsonl");
        if path.is_file() {
            let (tail, total_bytes, truncated) = read_tail_string(&path, max_bytes)?;
            let mut records = parse_journal_lenient(&path, &tail).records;
            let limit = max_entries.max(1);
            let entry_trunc = records.len() > limit;
            if entry_trunc {
                let drop_n = records.len() - limit;
                records.drain(..drop_n);
            }
            return Ok((records, total_bytes, truncated || entry_trunc));
        }
        let mut records = self.read_journal(task_id)?.records;
        let limit = max_entries.max(1);
        let entry_trunc = records.len() > limit;
        if entry_trunc {
            let drop_n = records.len() - limit;
            records.drain(..drop_n);
        }
        Ok((records, 0, entry_trunc))
    }

    pub fn append_trace(&self, task_id: &str, entry: &Value) -> StoreResult<()> {
        validate_safe_segment("task_id", task_id)?;
        self.append_jsonl_record(&self.trace_path(task_id), entry)
    }

    pub fn read_trace(&self, task_id: &str) -> StoreResult<JsonlReplay<Value>> {
        self.read_task_jsonl(task_id, self.trace_path(task_id))
    }

    /// List all task IDs under `tasks/` having either `journal.jsonl` or `snapshot.json`.
    pub fn list_task_ids(&self) -> StoreResult<Vec<String>> {
        let dir = self.tasks_dir();
        let mut scan_attempt: usize = 0;
        loop {
            let entries = match read_dir_retry_eintr(&dir) {
                Ok(it) => it,
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
                Err(e) => return Err(StoreError::io(&dir, e)),
            };
            let mut ids = Vec::new();
            let mut interrupted = false;
            for entry in entries {
                let entry = match entry {
                    Ok(ev) => ev,
                    Err(e) if e.kind() == ErrorKind::Interrupted && scan_attempt < 3 => {
                        interrupted = true;
                        break;
                    }
                    Err(e) => return Err(StoreError::io(&dir, e)),
                };
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                if !path.join("journal.jsonl").exists() && !path.join("snapshot.json").exists() {
                    continue;
                }
                if let Some(id) = entry.file_name().to_str() {
                    ids.push(id.to_string());
                }
            }
            if interrupted {
                scan_attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(100 * scan_attempt as u64));
                continue;
            }
            ids.sort();
            return Ok(ids);
        }
    }

    /// Rebuild a `TaskSnapshot` by streaming `tasks/<id>/journal.jsonl` (when present on disk,
    /// ALWAYS taking precedence over stale `snapshot.json`) using a fast line-filtered `BufReader`
    /// that skips full JSON deserialization for high-volume non-lifecycle events (`tool.call`,
    /// `tool.result`, `model.reasoning`, `model.text`, `checkpoint`, `checkpoint.prompt_presented`).
    /// Falls back to `snapshot.json` only when `journal.jsonl` is absent (synthetic test fixtures),
    /// and then to cold archive packs (`.pack.jsonl`/`.idx`).
    pub fn rebuild_task_snapshot_from_journal<F>(
        &self,
        task_id: &str,
        folder: F,
    ) -> StoreResult<Option<mini_config::entities::TaskSnapshot>>
    where
        F: Fn(&mut mini_config::entities::TaskSnapshot, &JournalEntry),
    {
        validate_safe_segment("task_id", task_id)?;
        let resolved_dir = self.resolve_task_dir(task_id);
        let journal_path = resolved_dir.join("journal.jsonl");
        let blank_snap = |id: &str| mini_config::entities::TaskSnapshot {
            task_id: id.to_string(),
            title: id.to_string(),
            directive: String::new(),
            project_id: None,
            parent_task_id: None,
            ticket_id: None,
            bug_ids: Vec::new(),
            status: mini_config::entities::TaskStatus::Created,
            stage: mini_config::entities::TaskStage::Dispatching,
            category: mini_config::entities::TaskCategory::Standard,
            kind: mini_config::entities::TaskKind::Work,
            current_owner: String::new(),
            creator_id: String::new(),
            owner_epoch: 0,
            turn_count: 0,
            crash_count: 0,
            retry_count: 0,
            quarantined: false,
            pending_ask: None,
            pending_approval: None,
            last_error: None,
            checkpoints: Vec::new(),
            review_receipts: Vec::new(),
            created_at: String::new(),
            updated_at: String::new(),
            extra: BTreeMap::new(),
        };

        if journal_path.is_file() {
            let mut file = File::open(&journal_path).map_err(|e| StoreError::io(&journal_path, e))?;
            let file_len = file
                .metadata()
                .map_err(|e| StoreError::io(&journal_path, e))?
                .len();
            let mut snap = blank_snap(task_id);
            let mut flags = FoldFlags::new();
            if file_len <= JOURNAL_TAIL_FOLD_BYTES {
                let mut reader = BufReader::with_capacity(64 * 1024, file);
                let mut line = String::with_capacity(1024);
                let mut line_no = 0u64;
                loop {
                    line.clear();
                    let bytes = reader
                        .read_line(&mut line)
                        .map_err(|e| StoreError::io(&journal_path, e))?;
                    if bytes == 0 {
                        break;
                    }
                    line_no = line_no.saturating_add(1);
                    let trimmed = line.trim_end_matches(&['\r', '\n'][..]).trim();
                    fold_journal_line(&mut snap, &mut flags, line_no, trimmed, &folder);
                }
                return Ok(flags.saw_any.then_some(snap));
            }
            // Giant session journal: read bounded line-1 header + expanding tail (up to 4 MB).
            let mut head_buf = Vec::new();
            let mut head_reader =
                BufReader::new(std::io::Read::by_ref(&mut file).take(JOURNAL_HEAD_LINE_CAP));
            let _head_n = head_reader
                .read_until(b'\n', &mut head_buf)
                .map_err(|e| StoreError::io(&journal_path, e))?;
            let head_str = String::from_utf8_lossy(&head_buf);
            fold_journal_line(
                &mut snap,
                &mut flags,
                1,
                head_str.trim_end_matches(&['\r', '\n'][..]).trim(),
                &folder,
            );
            let (tail_text, _, _) = read_tail_until_lifecycle(
                &journal_path,
                JOURNAL_TAIL_FOLD_BYTES,
                JOURNAL_TAIL_MAX_BYTES,
            )?;
            for (idx, raw) in tail_text.lines().enumerate() {
                fold_journal_line(&mut snap, &mut flags, (idx + 2) as u64, raw.trim(), &folder);
            }
            let is_archived = snap
                .extra
                .get("archived")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if snap.status == mini_config::entities::TaskStatus::Created
                && !is_archived
                && flags.saw_exec_activity
                && !flags.saw_terminal
            {
                snap.status = mini_config::entities::TaskStatus::Running;
                snap.stage = mini_config::entities::TaskStage::Executing;
            }
            return Ok(flags.saw_any.then_some(snap));
        }

        if let Some(existing) = read_json_optional::<mini_config::entities::TaskSnapshot>(
            &resolved_dir.join("snapshot.json"),
        )? {
            return Ok(Some(existing));
        }
        let journal = self.read_journal(task_id)?;
        if journal.records.is_empty() {
            return Ok(None);
        }
        let mut snap = blank_snap(task_id);
        for entry in &journal.records {
            if !entry.ts.is_empty() {
                if snap.created_at.is_empty() {
                    snap.created_at = entry.ts.clone();
                }
                snap.updated_at = entry.ts.clone();
            }
            folder(&mut snap, entry);
        }
        Ok(Some(snap))
    }

    pub fn save_checkpoint(
        &self,
        task_id: &str,
        checkpoint: &CheckpointData,
    ) -> StoreResult<PathBuf> {
        validate_safe_segment("task_id", task_id)?;
        let dir = self.checkpoints_dir(task_id);
        let cp_id = if checkpoint.checkpoint_id.is_empty() {
            format!("cp-{}", uuid::Uuid::new_v4().simple())
        } else {
            validate_safe_segment("checkpoint_id", &checkpoint.checkpoint_id)?;
            checkpoint.checkpoint_id.clone()
        };
        let cp_path = dir.join(format!("{cp_id}.json"));
        atomic_write_json(&cp_path, checkpoint)?;
        atomic_write_json(&dir.join("latest.json"), checkpoint)?;
        Ok(cp_path)
    }

    pub fn load_latest_checkpoint(&self, task_id: &str) -> StoreResult<Option<CheckpointData>> {
        validate_safe_segment("task_id", task_id)?;
        read_json_optional(&self.resolve_task_dir(task_id).join("checkpoints").join("latest.json"))
    }

    pub fn list_checkpoints(&self, task_id: &str) -> StoreResult<Vec<CheckpointData>> {
        validate_safe_segment("task_id", task_id)?;
        let dir = self.resolve_task_dir(task_id).join("checkpoints");
        let entries = match fs::read_dir(&dir) {
            Ok(it) => it,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(StoreError::io(&dir, e)),
        };
        let mut paths = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| StoreError::io(&dir, e))?;
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".json") && name != "latest.json" && !name.starts_with('.') {
                paths.push(path);
            }
        }
        paths.sort();
        let mut out = Vec::with_capacity(paths.len());
        for path in paths {
            if let Some(cp) = read_json_optional::<CheckpointData>(&path)? {
                out.push(cp);
            }
        }
        Ok(out)
    }
}

fn read_dir_retry_eintr(dir: &Path) -> std::io::Result<fs::ReadDir> {
    const DELAYS_MS: &[u64] = &[100, 250, 500, 1_000, 2_000];
    let mut attempt: usize = 0;
    loop {
        match fs::read_dir(dir) {
            Ok(it) => return Ok(it),
            Err(e) if e.kind() == ErrorKind::Interrupted && attempt < DELAYS_MS.len() => {
                std::thread::sleep(std::time::Duration::from_millis(DELAYS_MS[attempt]));
                attempt += 1;
            }
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_task_ids_returns_sorted_task_dirs_and_ignores_non_tasks() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let root = PathBuf::from(format!("/Volumes/extension/tmp/humanagent/wal-list-test-{stamp}"));
        let store = JsonlStore::new(&root);
        let tdir_b = root.join("tasks").join("task-b");
        let tdir_a = root.join("tasks").join("task-a");
        let empty = root.join("tasks").join("not-a-task");
        fs::create_dir_all(&tdir_b).expect("mkdir b");
        fs::create_dir_all(&tdir_a).expect("mkdir a");
        fs::create_dir_all(&empty).expect("mkdir empty");
        fs::write(tdir_b.join("journal.jsonl"), "").expect("journal b");
        fs::write(tdir_a.join("snapshot.json"), "{}").expect("snap a");
        fs::write(root.join("tasks").join("stray.txt"), "x").expect("stray");

        let ids = store.list_task_ids().expect("list_task_ids");
        assert_eq!(ids, vec!["task-a".to_string(), "task-b".to_string()]);
        fs::remove_dir_all(&root).expect("cleanup");
    }
}


