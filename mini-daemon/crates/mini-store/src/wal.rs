//! Append-Only WAL (`JsonlStore`), per-path lock mutex map, crash-tolerant streaming
//! JSONL replay, checkpoint persistence, and transparent O(1) archive pack read-back.

use crate::archive::ArchiveIndexCache;
use crate::atomic::{atomic_write_json, read_json_optional, validate_safe_segment};
use crate::error::{StoreError, StoreResult};
use chrono::Utc;
use mini_config::entities::{CheckpointData, JournalEntry};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, ErrorKind, Read, Seek, SeekFrom, Write};

const JOURNAL_TAIL_FOLD_BYTES: u64 = 256 * 1024;
const JOURNAL_TAIL_SEQ_BYTES: u64 = 64 * 1024;
const JOURNAL_HEAD_LINE_CAP: u64 = 32 * 1024;

/// Read at most the trailing `max_bytes` of a file, dropping any partial leading line when truncated.
pub(crate) fn read_tail_string(path: &Path, max_bytes: u64) -> StoreResult<(String, u64, bool)> {
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok((String::new(), 0, false)),
        Err(e) => return Err(StoreError::io(path, e)),
    };
    let file_len = file.metadata().map_err(|e| StoreError::io(path, e))?.len();
    let truncated = file_len > max_bytes;
    if truncated {
        file.seek(SeekFrom::End(-(max_bytes as i64)))
            .map_err(|e| StoreError::io(path, e))?;
    }
    let mut buf = Vec::with_capacity(file_len.min(max_bytes) as usize);
    file.read_to_end(&mut buf)
        .map_err(|e| StoreError::io(path, e))?;
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if truncated {
        if let Some(pos) = text.find('\n') {
            text.drain(..=pos);
        }
    }
    Ok((text, file_len, truncated))
}

/// Fast O(1) tail lookup of the highest `seq` in a JSONL journal file (reads <= 64 KB).
pub(crate) fn read_last_seq_from_tail(path: &Path) -> StoreResult<u64> {
    let (tail, _, _) = read_tail_string(path, JOURNAL_TAIL_SEQ_BYTES)?;
    for line in tail.lines().rev() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed) {
            if let Some(seq) = map.get("seq").and_then(Value::as_u64) {
                return Ok(seq);
            }
        }
    }
    Ok(0)
}

fn fold_journal_line<F>(
    snap: &mut mini_config::entities::TaskSnapshot,
    saw_any: &mut bool,
    saw_exec_activity: &mut bool,
    line_no: u64,
    trimmed: &str,
    folder: &F,
) where
    F: Fn(&mut mini_config::entities::TaskSnapshot, &JournalEntry),
{
    if trimmed.is_empty() {
        return;
    }
    if let Some(kind) = extract_json_str_field(trimmed, "\"kind\"") {
        if EXEC_ACTIVITY_KINDS.contains(&kind) {
            *saw_exec_activity = true;
        }
        if SKIP_FOLD_KINDS.contains(&kind) {
            *saw_any = true;
            if let Some(ts) = extract_json_str_field(trimmed, "\"ts\"") {
                if !ts.is_empty() {
                    if snap.created_at.is_empty() {
                        snap.created_at = ts.to_string();
                    }
                    snap.updated_at = ts.to_string();
                }
            }
            if kind == "model.text" {
                snap.turn_count = snap.turn_count.max(1);
            }
            return;
        }
    }
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        if let Ok(entry) = value_to_journal_entry(val, line_no) {
            *saw_any = true;
            if EXEC_ACTIVITY_KINDS.contains(&entry.kind.as_str()) {
                *saw_exec_activity = true;
            }
            if !entry.ts.is_empty() {
                if snap.created_at.is_empty() {
                    snap.created_at = entry.ts.clone();
                }
                snap.updated_at = entry.ts.clone();
            }
            folder(snap, &entry);
        }
    }
}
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

/// Fast zero-allocation extractor for top-level JSON string fields such as `"kind"` or `"ts"`.
fn extract_json_str_field<'a>(line: &'a str, key_quoted: &str) -> Option<&'a str> {
    let pos = line.find(key_quoted)?;
    let rest = line[pos + key_quoted.len()..].trim_start();
    let after_colon = rest.strip_prefix(':')?.trim_start();
    let after_quote = after_colon.strip_prefix('"')?;
    let end = after_quote.find('"')?;
    Some(&after_quote[..end])
}

/// High-volume non-lifecycle journal event kinds skipped during snapshot rebuild.
const SKIP_FOLD_KINDS: &[&str] = &[
    "tool.call",
    "tool.result",
    "model.reasoning",
    "model.text",
    "checkpoint.prompt_presented",
    "checkpoint",
];

/// Execution-progress event kinds proving a truncated-tail journal was actively running
/// when no explicit lifecycle close/wait event appears in the trailing 256 KB slice.
const EXEC_ACTIVITY_KINDS: &[&str] = &[
    "model.text",
    "model.reasoning",
    "tool.call",
    "tool.result",
    "checkpoint",
    "checkpoint.prompt_presented",
    "turn.started",
];

/// Convert one parsed JSON `Value` into a lenient `JournalEntry`.
fn value_to_journal_entry(val: Value, fallback_seq: u64) -> Result<JournalEntry, String> {
    match val {
        Value::Object(mut map) => {
            let seq = map
                .remove("seq")
                .and_then(|v| v.as_u64())
                .unwrap_or(fallback_seq);
            let ts = map
                .remove("ts")
                .or_else(|| map.remove("timestamp"))
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default();
            let kind = map
                .remove("kind")
                .or_else(|| map.remove("event"))
                .or_else(|| map.remove("type"))
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_else(|| "unknown".to_string());
            let data = match map.remove("data") {
                Some(Value::Object(dm)) => dm.into_iter().collect(),
                Some(other) => {
                    let mut dm = BTreeMap::new();
                    dm.insert("value".to_string(), other);
                    dm
                }
                None => BTreeMap::new(),
            };
            Ok(JournalEntry {
                seq,
                ts,
                kind,
                data,
                extra: map.into_iter().collect(),
            })
        }
        _ => Err("journal entry must be a JSON object".to_string()),
    }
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
    path_locks: Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>,
    pub(crate) archive_cache: ArchiveIndexCache,
    pub(crate) snapshot: RwLock<Arc<crate::ledger::RuntimeSnapshot>>,
}

impl JsonlStore {
    pub fn new(root_dir: impl Into<PathBuf>) -> Self {
        let root_dir = root_dir.into();
        let initial = Arc::new(crate::ledger::RuntimeSnapshot::empty());
        Self {
            root_dir,
            path_locks: Mutex::new(HashMap::new()),
            archive_cache: ArchiveIndexCache::default(),
            snapshot: RwLock::new(initial),
        }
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
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|e| StoreError::io(parent, e))?;
            }
            let mut line = serde_json::to_vec(record).map_err(|e| StoreError::json(path, e))?;
            line.push(b'\n');
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .map_err(|e| StoreError::io(path, e))?;
            file.write_all(&line).map_err(|e| StoreError::io(path, e))?;
            file.sync_data().map_err(|e| StoreError::io(path, e))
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
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|e| StoreError::io(parent, e))?;
            }
            let mut line = serde_json::to_vec(&entry).map_err(|e| StoreError::json(&path, e))?;
            line.push(b'\n');
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .map_err(|e| StoreError::io(&path, e))?;
            file.write_all(&line).map_err(|e| StoreError::io(&path, e))?;
            file.sync_data().map_err(|e| StoreError::io(&path, e))?;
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
        let path = self.journal_path(task_id);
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
        let path = self.journal_path(task_id);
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
        let entries = match fs::read_dir(&dir) {
            Ok(it) => it,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(StoreError::io(&dir, e)),
        };
        let mut ids = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| StoreError::io(&dir, e))?;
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
        ids.sort();
        Ok(ids)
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
        let journal_path = self.journal_path(task_id);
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
            let mut saw_any = false;
            let mut saw_exec_activity = false;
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
                    fold_journal_line(&mut snap, &mut saw_any, &mut saw_exec_activity, line_no, trimmed, &folder);
                }
                return Ok(saw_any.then_some(snap));
            }
            // Giant session journal: read ONLY bounded line-1 header + trailing 256 KB tail.
            let mut head_buf = Vec::new();
            let mut head_reader =
                BufReader::new(std::io::Read::by_ref(&mut file).take(JOURNAL_HEAD_LINE_CAP));
            let _head_n = head_reader
                .read_until(b'\n', &mut head_buf)
                .map_err(|e| StoreError::io(&journal_path, e))?;
            let head_str = String::from_utf8_lossy(&head_buf);
            fold_journal_line(
                &mut snap,
                &mut saw_any,
                &mut saw_exec_activity,
                1,
                head_str.trim_end_matches(&['\r', '\n'][..]).trim(),
                &folder,
            );
            let (tail_text, _, _) = read_tail_string(&journal_path, JOURNAL_TAIL_FOLD_BYTES)?;
            for (idx, raw) in tail_text.lines().enumerate() {
                fold_journal_line(
                    &mut snap,
                    &mut saw_any,
                    &mut saw_exec_activity,
                    (idx + 2) as u64,
                    raw.trim(),
                    &folder,
                );
            }
            let is_archived = snap
                .extra
                .get("archived")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if snap.status == mini_config::entities::TaskStatus::Created
                && !is_archived
                && saw_exec_activity
            {
                snap.status = mini_config::entities::TaskStatus::Running;
                snap.stage = mini_config::entities::TaskStage::Executing;
            }
            return Ok(saw_any.then_some(snap));
        }

        if let Some(existing) = read_json_optional::<mini_config::entities::TaskSnapshot>(
            &self.task_snapshot_path(task_id),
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
        read_json_optional(&self.checkpoints_dir(task_id).join("latest.json"))
    }

    pub fn list_checkpoints(&self, task_id: &str) -> StoreResult<Vec<CheckpointData>> {
        validate_safe_segment("task_id", task_id)?;
        let dir = self.checkpoints_dir(task_id);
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn journal_overrides_stale_snapshot_and_skips_giant_non_lifecycle_lines() {
        let root = PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("wal-test-{}-{}", std::process::id(), uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&root).expect("mkdir root");
        let store = JsonlStore::new(&root);
        let tid = "task-stale";
        let tdir = root.join("tasks").join(tid);
        fs::create_dir_all(&tdir).expect("mkdir");

        // Write stale snapshot.json claiming `queued` without `archived`.
        fs::write(
            tdir.join("snapshot.json"),
            serde_json::to_vec(&json!({
                "taskId": tid,
                "title": tid,
                "directive": "",
                "status": "queued",
                "stage": "dispatching"
            }))
            .expect("json"),
        )
        .expect("write snapshot");

        // Write journal.jsonl with giant tool.result (even malformed tail payload) + task.archived.
        let giant = "x".repeat(4096);
        let j = format!(
            "{}\n{}\n{}\n{}\n",
            json!({"seq":1,"ts":"2026-12-01T00:00:00Z","kind":"task.created","data":{"title":"Real Title"}}),
            json!({"seq":2,"ts":"2026-12-01T00:01:00Z","kind":"tool.result","data":{"output":giant}}),
            json!({"seq":3,"ts":"2026-12-01T00:02:00Z","kind":"model.text","data":{"text":"reply"}}),
            json!({"seq":4,"ts":"2026-12-01T00:03:00Z","kind":"task.archived","data":{}}),
        );
        fs::write(tdir.join("journal.jsonl"), j).expect("write journal");

        let seen_kinds = std::cell::RefCell::new(Vec::new());
        let rebuilt = store
            .rebuild_task_snapshot_from_journal(tid, |snap, entry| {
                seen_kinds.borrow_mut().push(entry.kind.clone());
                if let Some(title) = entry.data.get("title").and_then(Value::as_str) {
                    snap.title = title.to_string();
                }
                if entry.kind == "task.archived" {
                    snap.extra.insert("archived".to_string(), Value::Bool(true));
                }
            })
            .expect("rebuild")
            .expect("some snap");
        assert_eq!(rebuilt.title, "Real Title");
        assert_eq!(rebuilt.extra.get("archived"), Some(&Value::Bool(true)));
        assert_eq!(rebuilt.updated_at, "2026-12-01T00:03:00Z");
        assert_eq!(rebuilt.turn_count, 1);
        assert_eq!(*seen_kinds.borrow(), vec!["task.created", "task.archived"]);
        fs::remove_dir_all(&root).expect("cleanup wal test dir");
    }

    #[test]
    fn giant_journal_uses_head_plus_tail_and_o1_append_seq() {
        let root = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "wal-tail-test-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&root).expect("mkdir root");
        let store = JsonlStore::new(&root);
        let tid = "task-giant";
        let tdir = root.join("tasks").join(tid);
        fs::create_dir_all(&tdir).expect("mkdir");

        let mut content = format!(
            "{}\n",
            json!({"seq":1,"ts":"2026-12-01T00:00:00Z","kind":"task.created","data":{"title":"Header Title"}})
        );
        // Write > 320 KB of filler non-lifecycle events so head+tail path triggers.
        let chunk = "y".repeat(2048);
        for seq in 2..=180u64 {
            content.push_str(&format!(
                "{}\n",
                json!({"seq":seq,"ts":"2026-12-01T01:00:00Z","kind":"tool.result","data":{"output":chunk}})
            ));
        }
        content.push_str(&format!(
            "{}\n",
            json!({"seq":181,"ts":"2026-12-01T02:00:00Z","kind":"task.archived","data":{}})
        ));
        fs::write(tdir.join("journal.jsonl"), content).expect("write giant journal");

        let rebuilt = store
            .rebuild_task_snapshot_from_journal(tid, |snap, entry| {
                if let Some(title) = entry.data.get("title").and_then(Value::as_str) {
                    snap.title = title.to_string();
                }
                if entry.kind == "task.archived" {
                    snap.extra.insert("archived".to_string(), Value::Bool(true));
                }
            })
            .expect("rebuild")
            .expect("some snap");
        assert_eq!(rebuilt.title, "Header Title");
        assert_eq!(rebuilt.extra.get("archived"), Some(&Value::Bool(true)));
        assert_eq!(rebuilt.updated_at, "2026-12-01T02:00:00Z");

        let appended = store
            .append_journal_entry(tid, "task.updated", BTreeMap::new())
            .expect("append");
        assert_eq!(appended.seq, 182);

        let (tail_entries, total_bytes, truncated) = store
            .read_journal_tail(tid, 5, 64 * 1024)
            .expect("read tail");
        assert!(truncated);
        assert!(total_bytes > JOURNAL_TAIL_FOLD_BYTES);
        assert_eq!(tail_entries.len(), 5);
        assert_eq!(tail_entries.last().unwrap().seq, 182);
        fs::remove_dir_all(&root).expect("cleanup wal tail test dir");
    }

    #[test]
    fn giant_journal_truncated_tail_with_exec_activity_infers_running() {
        let root = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "wal-infer-test-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&root).expect("mkdir root");
        let store = JsonlStore::new(&root);

        let tid_run = "task-giant-running";
        fs::create_dir_all(root.join("tasks").join(tid_run)).expect("mkdir");
        let mut run_content = format!(
            "{}\n",
            json!({"seq":1,"ts":"2026-12-01T00:00:00Z","kind":"task.created","data":{"title":"Live Giant"}})
        );
        let pad = "z".repeat(2048);
        for seq in 2..=180u64 {
            run_content.push_str(&format!(
                "{}\n",
                json!({"seq":seq,"ts":"2026-12-01T01:00:00Z","kind":"model.text","data":{"text":pad}})
            ));
        }
        fs::write(store.journal_path(tid_run), run_content).expect("write running giant");

        let rebuilt_run = store
            .rebuild_task_snapshot_from_journal(tid_run, |_snap, _entry| {})
            .expect("rebuild")
            .expect("some");
        assert_eq!(rebuilt_run.status, mini_config::entities::TaskStatus::Running);
        assert_eq!(rebuilt_run.stage, mini_config::entities::TaskStage::Executing);

        let tid_closed = "task-giant-closed";
        fs::create_dir_all(root.join("tasks").join(tid_closed)).expect("mkdir");
        let mut closed_content = format!(
            "{}\n",
            json!({"seq":1,"ts":"2026-12-01T00:00:00Z","kind":"task.created","data":{"title":"Closed Giant"}})
        );
        for seq in 2..=180u64 {
            closed_content.push_str(&format!(
                "{}\n",
                json!({"seq":seq,"ts":"2026-12-01T01:00:00Z","kind":"tool.result","data":{"output":pad}})
            ));
        }
        closed_content.push_str(&format!(
            "{}\n",
            json!({"seq":181,"ts":"2026-12-01T02:00:00Z","kind":"task.closed","data":{"outcome":"succeeded"}})
        ));
        fs::write(store.journal_path(tid_closed), closed_content).expect("write closed giant");

        let rebuilt_closed = store
            .rebuild_task_snapshot_from_journal(tid_closed, |snap, entry| {
                if entry.kind == "task.closed" {
                    snap.status = mini_config::entities::TaskStatus::Succeeded;
                    snap.stage = mini_config::entities::TaskStage::Closed;
                }
            })
            .expect("rebuild")
            .expect("some");
        assert_eq!(rebuilt_closed.status, mini_config::entities::TaskStatus::Succeeded);
        fs::remove_dir_all(&root).expect("cleanup");
    }
}
