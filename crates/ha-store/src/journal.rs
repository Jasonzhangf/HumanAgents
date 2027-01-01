// @evolution:slow-bedrock
use crate::JsonlStore;
use chrono::Utc;
use ha_types::{JournalEntry, KernelError, TaskSnapshot};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

// @table:decisions id=ha_store.wal_fsync_required_kind object=WalFsyncRequiredKind module=journal
const WAL_FSYNC_REQUIRED_KIND_TABLE: &[(&str, bool)] = &[
    ("checkpoint", true),
    ("timer.wake.attempt", true),
    ("timer.wake.accepted", true),
    ("timer.wake.canceled", true),
    ("timer.wake.exhausted", true),
    (crate::checkpoint::PROMPT_PRESENTED, true),
    ("task.closed", true),
    ("task.handoff", true),
    ("task.created", true),
    ("task.approval_resolved", true),
    ("task.started", true),
    ("task.quarantined", true),
    ("task.failed", true),
    ("task.input", true),
    ("task.reopened", true),
    ("task.goal_amended", true),
    ("tool.side_effect_committed", true),
];

fn journal_kind_requires_fsync(kind: &str) -> bool {
    appsdk_table_engine::find_rule(WAL_FSYNC_REQUIRED_KIND_TABLE, |r| r.0 == kind)
        .expect("WAL_FSYNC_REQUIRED_KIND_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InputScanEventKind {
    Started,
    InboxPresented,
    TaskInput,
    StallSelfWake,
    ProviderEscalation,
}

// @table:protocols id=ha_store.wal_input_scan_kind object=JournalInputScanKind module=journal direction=inbound protocol=wal-input-scan-kind
const WAL_INPUT_SCAN_KIND_TABLE: &[(&str, InputScanEventKind)] = &[
    ("task.started", InputScanEventKind::Started),
    ("task.inbox_presented", InputScanEventKind::InboxPresented),
    ("task.input", InputScanEventKind::TaskInput),
    ("task.stall_self_wake", InputScanEventKind::StallSelfWake),
    ("provider.escalation", InputScanEventKind::ProviderEscalation),
];

fn lookup_input_scan_event_kind(kind: &str) -> Option<InputScanEventKind> {
    appsdk_table_engine::find_rule(WAL_INPUT_SCAN_KIND_TABLE, |r| r.0 == kind)
        .expect("WAL_INPUT_SCAN_KIND_TABLE must have unique keys")
        .map(|r| r.1)
}

/// Borrowed only inside with_task_journal. All writes share the same task
/// lock, including a lease CAS followed by the start receipt.
struct LockedTaskJournal<'a> {
    store: &'a JsonlStore,
    task_id: &'a str,
    path: &'a Path,
}

impl ha_types::JournalSink for LockedTaskJournal<'_> {
    fn journal_path(&self, task_id: &str) -> PathBuf {
        self.store.journal_path(task_id)
    }

    fn append(&self, path: &Path, kind: &str, data: BTreeMap<String, Value>) -> Result<JournalEntry, KernelError> {
        if path != self.path {
            return Err(KernelError::Invalid("append outside locked task".into()));
        }
        self.store.append_unlocked(path, kind, data)
    }

    fn rebuild_task_snapshot(&self, task_id: &str) -> Option<TaskSnapshot> {
        self.store.rebuild_task_snapshot(task_id)
    }

    fn cas_task_transition_box(
        &self,
        task_id: &str,
        expected_epoch: u64,
        kind: &str,
        build_data: Box<dyn FnOnce(Option<&TaskSnapshot>, u64) -> BTreeMap<String, Value> + '_>,
    ) -> Result<(JournalEntry, TaskSnapshot), KernelError> {
        if task_id != self.task_id {
            return Err(KernelError::Invalid("CAS outside locked task".into()));
        }
        self.store.cas_task_transition_unlocked(task_id, expected_epoch, kind, build_data)
    }
}

impl JsonlStore {
    fn lock_for_path(&self, path: &Path) -> Arc<Mutex<()>> {
        self.path_locks.get(path)
    }

    fn refresh_file_meta_from_path(&self, file_path: &Path) {
        if let Ok(meta) = fs::metadata(file_path) {
            let fm = crate::FileMeta::from_metadata(&meta);
            let mut meta_map = self.file_meta_cache.lock().unwrap_or_else(|e| e.into_inner());
            meta_map.insert(file_path.to_path_buf(), fm);
        }
    }

    pub fn journal_path(&self, task_id: &str) -> PathBuf {
        self.task_dir(task_id).join("journal.jsonl")
    }

    pub fn trace_path(&self, task_id: &str) -> PathBuf {
        self.task_dir(task_id).join("trace.jsonl")
    }

    pub fn list_task_ids(&self) -> Vec<String> {
        let tasks_root = self.root_dir.join("tasks");
        let Ok(rd) = fs::read_dir(&tasks_root) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in rd.flatten() {
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                let name = entry.file_name().to_string_lossy().to_string();
                if self.journal_path(&name).exists() {
                    out.push(name);
                }
            }
        }
        out.sort();
        out
    }

    /// Streaming line reader for JSONL files that skips a truncated trailing line from an unclean
    /// shutdown while logging mid-file corruption, and drops oversized line buffers between rows.
    pub(crate) fn replay_jsonl_lines<F>(&self, file_path: &Path, mut f: F)
    where
        F: FnMut(&str) -> Result<(), serde_json::Error>,
    {
        use std::io::BufRead;
        let file = match fs::File::open(file_path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if let Some(raw) = self.read_archived_task_file_text(file_path) {
                    let mut pending_err: Option<(usize, serde_json::Error)> = None;
                    for (idx, raw_line) in raw.lines().enumerate() {
                        let trimmed = raw_line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        if let Some((err_line, err)) = pending_err.take() {
                            eprintln!(
                                "[ha-store] corrupt mid-file archived JSONL line {}:{} skipped: {err}",
                                file_path.display(),
                                err_line
                            );
                        }
                        if let Err(err) = f(trimmed) {
                            pending_err = Some((idx + 1, err));
                        }
                    }
                }
                return;
            }
            Err(e) => {
                eprintln!("[ha-store] replay I/O error reading {}: {e}", file_path.display());
                return;
            }
        };
        let mut reader = std::io::BufReader::with_capacity(64 * 1024, file);
        let mut line = String::new();
        let mut line_no: usize = 0;
        let mut pending_err: Option<(usize, serde_json::Error)> = None;
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    line_no += 1;
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        if let Some((err_line, err)) = pending_err.take() {
                            eprintln!(
                                "[ha-store] corrupt mid-file JSONL line {}:{} skipped: {err}",
                                file_path.display(),
                                err_line
                            );
                        }
                        if let Err(e) = f(trimmed) {
                            pending_err = Some((line_no, e));
                        }
                    }
                    if line.capacity() > 1024 * 1024 {
                        line = String::new();
                    }
                }
                Err(e) => {
                    eprintln!("[ha-store] replay read error on {}: {e}", file_path.display());
                    break;
                }
            }
        }
    }

    /// Streaming, crash-tolerant fold over a JSONL journal file.
    /// Uses a single reused line buffer (`BufReader`) so large journals never allocate
    /// a whole-file `String` or intermediate `Vec<JournalEntry>`.
    /// Skips any truncated trailing line from an unclean shutdown while logging mid-file corruption.
    pub fn replay_fold<T, F>(&self, file_path: &Path, mut acc: T, mut f: F) -> T
    where
        F: FnMut(&mut T, JournalEntry),
    {
        self.replay_jsonl_lines(file_path, |trimmed| {
            let entry = serde_json::from_str::<JournalEntry>(trimmed)?;
            f(&mut acc, entry);
            Ok(())
        });
        acc
    }

    /// Crash-tolerant replay: skips any truncated trailing line from an unclean shutdown,
    /// while logging mid-file corruption rather than silently swallowing it.
    pub fn replay(&self, file_path: &Path) -> Vec<JournalEntry> {
        self.replay_fold(file_path, Vec::new(), |entries, entry| entries.push(entry))
    }

    fn collect_tail_entries_from_bytes(
        bytes: &[u8],
        skip_first_partial: bool,
        max_entries: usize,
    ) -> Vec<JournalEntry> {
        let raw = String::from_utf8_lossy(bytes);
        let mut lines = raw.lines();
        if skip_first_partial {
            let _next = lines.next();
        }
        let mut ring = std::collections::VecDeque::with_capacity(max_entries.min(256));
        for line in lines {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(entry) = serde_json::from_str::<JournalEntry>(trimmed) {
                if ring.len() >= max_entries {
                    ring.pop_front();
                }
                ring.push_back(entry);
            }
        }
        ring.into_iter().collect()
    }

    /// O(1)-memory tail reader: seeks to the last `max_tail_bytes` of large JSONL files
    /// so reading a 500MB+ trace file never loads the entire file into RAM.
    pub fn replay_tail(
        &self,
        file_path: &Path,
        max_entries: usize,
        max_tail_bytes: u64,
    ) -> Vec<JournalEntry> {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = match fs::File::open(file_path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let Some(archived) = self.read_archived_task_file_text(file_path) else {
                    return Vec::new();
                };
                let bytes = archived.as_bytes();
                let max_len = (bytes.len() as u64).min(max_tail_bytes) as usize;
                let skip_first = (bytes.len() as u64) > max_tail_bytes;
                let start = bytes.len().saturating_sub(max_len);
                return Self::collect_tail_entries_from_bytes(&bytes[start..], skip_first, max_entries);
            }
            Err(_) => return Vec::new(),
        };
        let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
        let skip_first_partial = file_len > max_tail_bytes;
        if skip_first_partial {
            if let Err(e) = file.seek(SeekFrom::Start(file_len - max_tail_bytes)) {
                eprintln!("Warning: failed to seek journal tail: {e}");
            }
        }
        let mut buf = Vec::with_capacity(file_len.min(max_tail_bytes) as usize);
        if file.read_to_end(&mut buf).is_err() {
            return Vec::new();
        }
        Self::collect_tail_entries_from_bytes(&buf, skip_first_partial, max_entries)
    }

    fn resolve_last_seq_cold(&self, file_path: &Path) -> u64 {
        use std::io::{Read, Seek, SeekFrom};

        #[derive(serde::Deserialize)]
        struct SeqOnly {
            seq: u64,
        }

        struct BoundedReader<R> {
            inner: R,
            remaining: u64,
        }

        impl<R: Read> Read for BoundedReader<R> {
            fn read(&mut self, dst: &mut [u8]) -> std::io::Result<usize> {
                if self.remaining == 0 || dst.is_empty() {
                    return Ok(0);
                }
                let max = (dst.len() as u64).min(self.remaining) as usize;
                let n = self.inner.read(&mut dst[..max])?;
                self.remaining = self.remaining.saturating_sub(n as u64);
                Ok(n)
            }
        }

        fn skip_trailing_ws(
            file: &mut fs::File,
            mut end: u64,
            buf: &mut [u8],
        ) -> std::io::Result<u64> {
            while end > 0 {
                let start = end.saturating_sub(buf.len() as u64);
                let len = (end - start) as usize;
                file.seek(SeekFrom::Start(start))?;
                file.read_exact(&mut buf[..len])?;
                if let Some(pos) = buf[..len].iter().rposition(|b| !b.is_ascii_whitespace()) {
                    return Ok(start + pos as u64 + 1);
                }
                end = start;
            }
            Ok(0)
        }

        fn find_line_start(
            file: &mut fs::File,
            line_end: u64,
            buf: &mut [u8],
        ) -> std::io::Result<u64> {
            let mut pos = line_end;
            while pos > 0 {
                let start = pos.saturating_sub(buf.len() as u64);
                let len = (pos - start) as usize;
                file.seek(SeekFrom::Start(start))?;
                file.read_exact(&mut buf[..len])?;
                if let Some(nl_idx) = buf[..len].iter().rposition(|&b| b == b'\n') {
                    return Ok(start + nl_idx as u64 + 1);
                }
                pos = start;
            }
            Ok(0)
        }

        let Ok(mut file) = fs::File::open(file_path) else {
            return 0;
        };
        let mut end = file.metadata().map(|m| m.len()).unwrap_or(0);
        let mut scan_buf = [0u8; 64 * 1024];
        while end > 0 {
            let Ok(line_end) = skip_trailing_ws(&mut file, end, &mut scan_buf) else {
                return 0;
            };
            if line_end == 0 {
                return 0;
            }
            let Ok(line_start) = find_line_start(&mut file, line_end, &mut scan_buf) else {
                return 0;
            };
            if file.seek(SeekFrom::Start(line_start)).is_ok() {
                let reader = std::io::BufReader::with_capacity(
                    64 * 1024,
                    BoundedReader {
                        inner: &mut file,
                        remaining: line_end - line_start,
                    },
                );
                if let Ok(parsed) = serde_json::from_reader::<_, SeqOnly>(reader) {
                    return parsed.seq;
                }
            }
            end = line_start;
        }
        0
    }

    fn ensure_trailing_newline_if_needed(file_path: &Path) -> Result<(), KernelError> {
        use std::io::{Read, Seek, SeekFrom};
        let Ok(mut f) = OpenOptions::new().read(true).write(true).open(file_path) else {
            return Ok(());
        };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        if len == 0 {
            return Ok(());
        }
        if f.seek(SeekFrom::End(-1)).is_ok() {
            let mut last_byte = [0u8; 1];
            if f.read_exact(&mut last_byte).is_ok() && last_byte[0] != b'\n' {
                f.seek(SeekFrom::End(0))?;
                f.write_all(b"\n")?;
            }
        }
        Ok(())
    }

    pub(crate) fn append_unlocked(
        &self,
        file_path: &Path,
        kind: impl Into<String>,
        data: BTreeMap<String, Value>,
    ) -> Result<JournalEntry, KernelError> {
        if let Some(parent) = file_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let kind_str = kind.into();
        let cached_seq = self
            .seq_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(file_path)
            .copied();
        let last_seq = match cached_seq {
            Some(s) => s,
            None => {
                // On cold open, repair any crash-truncated trailing line so the new entry
                // never concatenates onto a corrupt line and gets lost on replay.
                Self::ensure_trailing_newline_if_needed(file_path)?;
                self.resolve_last_seq_cold(file_path)
            }
        };
        let next_seq = last_seq + 1;
        let entry = JournalEntry {
            seq: next_seq,
            ts: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            kind: kind_str.clone(),
            data,
        };
        let line = serde_json::to_string(&entry)?;
        let mut file = OpenOptions::new().create(true).append(true).open(file_path)?;
        writeln!(file, "{line}")?;
        if journal_kind_requires_fsync(&kind_str) {
            file.sync_data()?;
        }
        self.insert_seq_cache(file_path, next_seq);
        Ok(entry)
    }

    pub fn with_path_lock<T, F: FnOnce() -> T>(&self, file_path: &Path, f: F) -> T {
        let lock = self.lock_for_path(file_path);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        f()
    }

    /// Return the next monotonic sequence number for `file_path` using the store's per-path
    /// `seq_cache` (bounded cold-tail scan, zero full-file read, zero global static leaks).
    pub fn next_seq_for_path(&self, file_path: &Path) -> u64 {
        let lock = self.lock_for_path(file_path);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let cached = self
            .seq_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(file_path)
            .copied();
        let last = match cached {
            Some(s) => s,
            None => self.resolve_last_seq_cold(file_path),
        };
        let next = last + 1;
        self.insert_seq_cache(file_path, next);
        next
    }

    /// Atomically read, transform, and rewrite a JSONL file while holding its journal lock
    /// (per-path mutex + OS file lock) across the entire read-modify-write cycle and refreshing
    /// `file_meta_cache` to the newly renamed inode.
    pub fn update_atomic<F>(
        &self,
        file_path: &Path,
        transform: F,
    ) -> Result<Vec<JournalEntry>, KernelError>
    where
        F: FnOnce(Vec<JournalEntry>) -> Vec<JournalEntry>,
    {
        self.with_journal_lock(file_path, || -> Result<Vec<JournalEntry>, KernelError> {
            let kept = transform(self.replay(file_path));
            let mut buf = String::new();
            for e in &kept {
                buf.push_str(&serde_json::to_string(e)?);
                buf.push('\n');
            }
            ha_types::atomic_write_bytes(file_path, buf.as_bytes())?;
            let max_seq = kept.iter().map(|e| e.seq).max().unwrap_or(0);
            self.insert_seq_cache(file_path, max_seq);
            self.snapshot_cache.lock().unwrap_or_else(|e| e.into_inner()).remove(file_path);
            self.input_scan_cache.lock().unwrap_or_else(|e| e.into_inner()).remove(file_path);
            self.refresh_file_meta_from_path(file_path);
            Ok(kept)
        })?
    }

    pub fn append(
        &self,
        file_path: &Path,
        kind: impl Into<String>,
        data: BTreeMap<String, Value>,
    ) -> Result<JournalEntry, KernelError> {
        if file_path.file_name().is_some_and(|name| name == "journal.jsonl") {
            return self.with_journal_lock(file_path, || self.append_unlocked(file_path, kind, data))?;
        }
        self.with_path_lock(file_path, || self.append_unlocked(file_path, kind, data))
    }

    /// Serializes `value` as the flat JSON object payload of a ledger event and appends it.
    /// Rejects non-object payloads instead of silently replacing them with an empty map.
    pub fn append_serialized<T: serde::Serialize>(
        &self,
        file_path: &Path,
        kind: impl Into<String>,
        value: &T,
    ) -> Result<JournalEntry, KernelError> {
        let Value::Object(map) = serde_json::to_value(value)? else {
            return Err(KernelError::Invalid(
                "ledger event payload must serialize to a JSON object".into(),
            ));
        };
        self.append(file_path, kind, map.into_iter().collect())
    }

    fn insert_seq_cache(&self, file_path: &Path, seq: u64) {
        let mut cache = self.seq_cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.insert(file_path.to_path_buf(), seq);
    }

    // The per-store mutex alone cannot serialize two handles on the same root.
    // Hold the OS lock across the read, CAS and dependent writes. Another
    // handle may have advanced the tail since our previous transaction.
    fn with_journal_lock<T>(&self, path: &Path, operation: impl FnOnce() -> T) -> Result<T, KernelError> {
        self.with_path_lock(path, || {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            let file = OpenOptions::new().create(true).read(true).append(true).open(path)?;
            file.lock()?;

            let mut external_modified = true;
            if let Ok(meta) = file.metadata() {
                let current_meta = crate::FileMeta::from_metadata(&meta);
                let mut meta_map = self.file_meta_cache.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(cached_meta) = meta_map.get(path) {
                    if *cached_meta == current_meta {
                        external_modified = false;
                    }
                }
            }

            if external_modified {
                self.seq_cache.lock().unwrap_or_else(|e| e.into_inner()).remove(path);
                self.snapshot_cache.lock().unwrap_or_else(|e| e.into_inner()).remove(path);
                self.input_scan_cache.lock().unwrap_or_else(|e| e.into_inner()).remove(path);
                if let Ok(meta) = file.metadata() {
                    let current_meta = crate::FileMeta::from_metadata(&meta);
                    let mut meta_map = self.file_meta_cache.lock().unwrap_or_else(|e| e.into_inner());
                    meta_map.insert(path.to_path_buf(), current_meta);
                }
            }

            let res = operation();
            self.refresh_file_meta_from_path(path);
            Ok(res)
        })
    }

    /// Reuse the normal journal operators without releasing the path lock
    /// between admission and its dependent appends. No async work in scope.
    pub fn with_task_journal<T>(
        &self,
        task_id: &str,
        operation: impl FnOnce(&dyn ha_types::JournalSink) -> T,
    ) -> Result<T, KernelError> {
        let path = self.journal_path(task_id);
        self.with_journal_lock(&path, || {
            operation(&LockedTaskJournal { store: self, task_id, path: &path })
        })
    }

    /// Persistent CAS transition guarded by `ownerEpoch` and serialized per task journal.
    pub fn cas_task_transition<F>(
        &self,
        task_id: &str,
        expected_epoch: u64,
        kind: &str,
        build_data: F,
    ) -> Result<(JournalEntry, TaskSnapshot), KernelError>
    where
        F: FnOnce(Option<&TaskSnapshot>, u64) -> BTreeMap<String, Value>,
    {
        self.with_task_journal(task_id, |journal| {
            journal.cas_task_transition_box(task_id, expected_epoch, kind, Box::new(build_data))
        })?
    }

    fn cas_task_transition_unlocked<F>(
        &self,
        task_id: &str,
        expected_epoch: u64,
        kind: &str,
        build_data: F,
    ) -> Result<(JournalEntry, TaskSnapshot), KernelError>
    where
        F: FnOnce(Option<&TaskSnapshot>, u64) -> BTreeMap<String, Value>,
    {
        let jpath = self.journal_path(task_id);
        let current = self.rebuild_task_snapshot(task_id);
        let actual_epoch = current.as_ref().map(|s| s.owner_epoch).unwrap_or(0);
        if actual_epoch != expected_epoch {
            return Err(KernelError::CasConflict {
                task_id: task_id.to_string(),
                expected: expected_epoch,
                actual: actual_epoch,
            });
        }
        let next_epoch = actual_epoch + 1;
        let mut data = build_data(current.as_ref(), next_epoch);
        data.insert("ownerEpoch".to_string(), Value::from(next_epoch));
        let entry = self.append_unlocked(&jpath, kind, data)?;
        let snap = self
            .rebuild_task_snapshot(task_id)
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;
        Ok((entry, snap))
    }

    /// Counts consecutive task-attributable runtime fault events (`task.runtime_fault`) since the
    /// latest healthy turn completion, explicit close, reopen, resume, or prior quarantine.
    ///
    /// Daemon-level restart events (`task.startup_self_check`) are intentionally NOT counted:
    /// a whole-process crash/restart is not evidence that every concurrently running task is a
    /// poison pill, and restart storms are handled separately by the global startup storm gate.
    pub fn count_consecutive_task_crash_strikes(&self, task_id: &str) -> usize {
        #[derive(Clone, Copy)]
        enum CrashStrikeAction {
            Increment,
            Reset,
        }
        // @table:decisions object=CrashStrikeEvent module=journal
        const CRASH_STRIKE_EVENTS: &[(&str, CrashStrikeAction)] = &[
            ("task.runtime_fault", CrashStrikeAction::Increment),
            ("turn.end", CrashStrikeAction::Reset),
            ("task.stopped", CrashStrikeAction::Reset),
            ("task.closed", CrashStrikeAction::Reset),
            ("task.completed", CrashStrikeAction::Reset),
            ("task.quarantined", CrashStrikeAction::Reset),
            ("task.reopened", CrashStrikeAction::Reset),
            ("task.resumed", CrashStrikeAction::Reset),
        ];
        #[derive(serde::Deserialize)]
        struct KindOnly<'a> {
            #[serde(borrow)]
            kind: std::borrow::Cow<'a, str>,
        }

        let mut strikes = 0usize;
        self.replay_jsonl_lines(&self.journal_path(task_id), |trimmed| {
            let maybe_relevant = if strikes == 0 {
                trimmed.contains("\"task.runtime_fault\"")
            } else {
                CRASH_STRIKE_EVENTS
                    .iter()
                    .any(|(kind, _)| trimmed.contains(kind))
            };
            if !maybe_relevant {
                return Ok(());
            }
            let light: KindOnly<'_> = serde_json::from_str(trimmed)?;
            if let Ok(Some(action)) =
                pipeline_runtime::operators::lut::lookup_value(CRASH_STRIKE_EVENTS, &light.kind.as_ref())
            {
                match action {
                    CrashStrikeAction::Increment => strikes = strikes.saturating_add(1),
                    CrashStrikeAction::Reset => strikes = 0,
                }
            }
            Ok(())
        });
        strikes
    }

    /// Returns the active `"task.quarantined"` dead-letter record if this task is quarantined
    /// and has not been explicitly reopened or resumed since.
    ///
    /// Uses a zero-allocation substring pre-filter + borrowed `kind` header check so healthy
    /// multi-megabyte WALs with large `tool.result`/`model.text` payloads never deserialize
    /// `BTreeMap<String, Value>` entries during boot or turn-loop checks.
    pub fn has_task_quarantine(&self, task_id: &str) -> Option<ha_types::TaskQuarantineRecord> {
        #[derive(Clone, Copy)]
        enum QuarantineAction {
            Set,
            Clear,
        }
        // @table:decisions object=QuarantineEvent module=journal
        const QUARANTINE_EVENTS: &[(&str, QuarantineAction)] = &[
            ("task.quarantined", QuarantineAction::Set),
            ("task.reopened", QuarantineAction::Clear),
            ("task.resumed", QuarantineAction::Clear),
        ];
        #[derive(serde::Deserialize)]
        struct KindOnly<'a> {
            #[serde(borrow)]
            kind: std::borrow::Cow<'a, str>,
        }
        #[derive(serde::Deserialize)]
        struct QuarantineDataOnly {
            data: ha_types::TaskQuarantineRecord,
        }

        let mut active: Option<ha_types::TaskQuarantineRecord> = None;
        self.replay_jsonl_lines(&self.journal_path(task_id), |trimmed| {
            let maybe_relevant = if active.is_none() {
                trimmed.contains("\"task.quarantined\"")
            } else {
                QUARANTINE_EVENTS
                    .iter()
                    .any(|(kind, _)| trimmed.contains(kind))
            };
            if !maybe_relevant {
                return Ok(());
            }
            let light: KindOnly<'_> = serde_json::from_str(trimmed)?;
            if let Ok(Some(action)) =
                pipeline_runtime::operators::lut::lookup_value(QUARANTINE_EVENTS, &light.kind.as_ref())
            {
                match action {
                    QuarantineAction::Set => {
                        if let Ok(parsed) = serde_json::from_str::<QuarantineDataOnly>(trimmed) {
                            active = Some(parsed.data);
                        }
                    }
                    QuarantineAction::Clear => active = None,
                }
            }
            Ok(())
        });
        active
    }

    /// Returns `true` iff `task_id` has a persisted inbound input (`task.input` / `task.created` /
    /// `task.reopened`) strictly AFTER its latest `turn.end` / `task.closed` / `task.completed` /
    /// `task.failed` / `task.stopped`, without deserializing payload maps on unrelated lines.
    pub fn has_unfinished_inbound_turn(&self, task_id: &str) -> bool {
        #[derive(Clone, Copy)]
        enum TurnBoundaryAction {
            Inbound,
            Finished,
        }
        // @table:decisions object=TurnBoundaryEvent module=journal
        const TURN_BOUNDARY_EVENTS: &[(&str, TurnBoundaryAction)] = &[
            ("task.input", TurnBoundaryAction::Inbound),
            ("task.created", TurnBoundaryAction::Inbound),
            ("task.reopened", TurnBoundaryAction::Inbound),
            ("turn.end", TurnBoundaryAction::Finished),
            ("task.closed", TurnBoundaryAction::Finished),
            ("task.completed", TurnBoundaryAction::Finished),
            ("task.failed", TurnBoundaryAction::Finished),
            ("task.stopped", TurnBoundaryAction::Finished),
        ];
        #[derive(serde::Deserialize)]
        struct SeqKindOnly<'a> {
            seq: u64,
            #[serde(borrow)]
            kind: std::borrow::Cow<'a, str>,
        }

        let mut last_in = 0u64;
        let mut last_fin = 0u64;
        self.replay_jsonl_lines(&self.journal_path(task_id), |trimmed| {
            let maybe_relevant = TURN_BOUNDARY_EVENTS
                .iter()
                .any(|(kind, _)| trimmed.contains(kind));
            if !maybe_relevant {
                return Ok(());
            }
            let light: SeqKindOnly<'_> = serde_json::from_str(trimmed)?;
            if let Ok(Some(action)) =
                pipeline_runtime::operators::lut::lookup_value(TURN_BOUNDARY_EVENTS, &light.kind.as_ref())
            {
                match action {
                    TurnBoundaryAction::Inbound => {
                        if light.seq > last_in {
                            last_in = light.seq;
                        }
                    }
                    TurnBoundaryAction::Finished => {
                        if light.seq > last_fin {
                            last_fin = light.seq;
                        }
                    }
                }
            }
            Ok(())
        });
        last_in > last_fin
    }

    /// Durably transitions `task_id` into the quarantined dead-letter state by appending
    /// `"task.quarantined"` and a terminal non-retryable `"task.failed"` event (both fsynced)
    /// inside a single `with_task_journal` lock acquisition.
    pub fn append_task_quarantine(
        &self,
        task_id: &str,
        record: &ha_types::TaskQuarantineRecord,
    ) -> Result<JournalEntry, KernelError> {
        let jpath = self.journal_path(task_id);
        let Value::Object(q_map) = serde_json::to_value(record)? else {
            return Err(KernelError::Invalid(
                "ledger event payload must serialize to a JSON object".into(),
            ));
        };
        let q_data: BTreeMap<String, Value> = q_map.into_iter().collect();
        let mut fm = BTreeMap::new();
        fm.insert("code".into(), Value::String("poison_pill_quarantined".into()));
        fm.insert("message".into(), Value::String(record.reason.clone()));
        fm.insert("retryable".into(), Value::Bool(false));
        fm.insert("quarantined".into(), Value::Bool(true));
        fm.insert("recoveryClass".into(), Value::String("terminal_logic".into()));
        self.with_task_journal(task_id, |journal| {
            let q_entry = journal.append(&jpath, "task.quarantined", q_data)?;
            journal.append(&jpath, "task.failed", fm)?;
            Ok(q_entry)
        })?
    }

    /// Looks up a previously committed `"tool.side_effect_committed"` WAL marker matching
    /// both `tool_call_id` and `idempotency_key`.
    pub fn find_committed_side_effect(
        &self,
        task_id: &str,
        tool_call_id: &str,
        idempotency_key: &str,
    ) -> Option<ha_types::ToolSideEffectCommitRecord> {
        let clean_call_id = tool_call_id.trim();
        let clean_key = idempotency_key.trim();
        if clean_call_id.is_empty() || clean_key.is_empty() {
            return None;
        }
        self.replay_fold(
            &self.journal_path(task_id),
            None::<ha_types::ToolSideEffectCommitRecord>,
            |found, entry| {
                if found.is_some() || entry.kind != "tool.side_effect_committed" {
                    return;
                }
                let obj = Value::Object(entry.data.into_iter().collect());
                if let Ok(rec) = serde_json::from_value::<ha_types::ToolSideEffectCommitRecord>(obj)
                {
                    if rec.tool_call_id == clean_call_id && rec.idempotency_key == clean_key {
                        *found = Some(rec);
                    }
                }
            },
        )
    }

    /// Durably appends a `"tool.side_effect_committed"` WAL marker (fsynced).
    pub fn record_committed_side_effect(
        &self,
        task_id: &str,
        record: &ha_types::ToolSideEffectCommitRecord,
    ) -> Result<JournalEntry, KernelError> {
        self.append_serialized(
            &self.journal_path(task_id),
            "tool.side_effect_committed",
            record,
        )
    }

    #[cfg(test)]
    pub(crate) fn get_file_meta(&self, path: &Path) -> Option<crate::FileMeta> {
        let meta_map = self.file_meta_cache.lock().unwrap_or_else(|e| e.into_inner());
        meta_map.peek(path).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;

    #[test]
    fn quarantine_strikes_and_unfinished_turn_skip_large_payloads_without_false_positives() {
        let tmp = TempDir::new().unwrap();
        let store = JsonlStore::new(tmp.path());
        let tid = "task-fast-wal-scan";
        let jpath = store.journal_path(tid);

        store.append(&jpath, "task.created", BTreeMap::new()).unwrap();
        assert!(store.has_unfinished_inbound_turn(tid));

        // Embed fake WAL event tokens inside a huge tool.result payload (simulating self-hosting source reads).
        let mut fake_payload = BTreeMap::new();
        fake_payload.insert(
            "output".into(),
            Value::String(format!(
                "{} \"kind\":\"task.quarantined\" \"task.runtime_fault\" \"turn.end\"",
                "X".repeat(128 * 1024)
            )),
        );
        store.append(&jpath, "tool.result", fake_payload).unwrap();

        assert!(store.has_task_quarantine(tid).is_none());
        assert_eq!(store.count_consecutive_task_crash_strikes(tid), 0);
        // Embedded "turn.end" inside tool.result payload must not settle the inbound turn.
        assert!(store.has_unfinished_inbound_turn(tid));

        store.append(&jpath, "turn.end", BTreeMap::new()).unwrap();
        assert!(!store.has_unfinished_inbound_turn(tid));

        store.append(&jpath, "task.input", BTreeMap::new()).unwrap();
        assert!(store.has_unfinished_inbound_turn(tid));

        let rec = ha_types::TaskQuarantineRecord {
            task_id: tid.into(),
            reason: "poison_pill_crash_loop".into(),
            crash_strikes: 3,
            retry_count: 1,
            previous_status: "Running".into(),
            evidence: "unit-test".into(),
            quarantined_at: "2026-12-30T21:00:00Z".into(),
        };
        store.append_task_quarantine(tid, &rec).unwrap();
        let loaded_q = store.has_task_quarantine(tid).expect("quarantined record");
        assert_eq!(loaded_q.reason, "poison_pill_crash_loop");
        assert_eq!(loaded_q.crash_strikes, 3);
        // append_task_quarantine also appends terminal task.failed, settling unfinished turn.
        assert!(!store.has_unfinished_inbound_turn(tid));

        store.append(&jpath, "task.reopened", BTreeMap::new()).unwrap();
        assert!(store.has_task_quarantine(tid).is_none());
        assert!(store.has_unfinished_inbound_turn(tid));
    }

    #[test]
    fn test_journal_hot_cache_and_external_mutation_invalidation() {
        let tmp = TempDir::new().unwrap();
        let store = JsonlStore::new(tmp.path());
        let path = store.journal_path("task-hot-test");

        let mut data1 = BTreeMap::new();
        data1.insert("message".into(), json!("first"));
        let entry1 = store.append(&path, "test.event", data1).unwrap();
        assert_eq!(entry1.seq, 1);

        // Verify seq_cache and file_meta are populated
        {
            let seq_map = store.seq_cache.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(seq_map.peek(&path), Some(&1));
        }
        let meta_before = store.get_file_meta(&path);
        assert!(meta_before.is_some());

        // Subsequent append should hit hot cache (seq becomes 2)
        let mut data2 = BTreeMap::new();
        data2.insert("message".into(), json!("second"));
        let entry2 = store.append(&path, "test.event", data2).unwrap();
        assert_eq!(entry2.seq, 2);

        // Simulate external process modification (truncate & write different content)
        std::fs::write(&path, "{\"seq\":99,\"ts\":\"2026-01-01T00:00:00.000Z\",\"kind\":\"external\",\"data\":{}}\n").unwrap();

        // Next append should detect file meta change, invalidate cache, and resolve new seq from file
        let mut data3 = BTreeMap::new();
        data3.insert("message".into(), json!("third"));
        let entry3 = store.append(&path, "test.event", data3).unwrap();
        assert_eq!(entry3.seq, 100); // 99 + 1
    }

    #[test]
    fn crash_strike_counter_resets_on_checkpoint_and_task_handoff() {
        let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            std::path::PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir().join("humanagent")
        };
        let dir = temp_root.join(format!(
            "ha-store-strikes-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let store = JsonlStore::new(dir.clone());
        let tid = "task-strikes-1";
        let jpath = store.journal_path(tid);

        // Daemon-level restart markers must never count as task poison-pill strikes.
        for _ in 0..3 {
            store.append(&jpath, "task.startup_self_check", BTreeMap::new()).unwrap();
        }
        assert_eq!(store.count_consecutive_task_crash_strikes(tid), 0);

        for _ in 0..2 {
            store.append(&jpath, "task.runtime_fault", BTreeMap::new()).unwrap();
        }
        assert_eq!(store.count_consecutive_task_crash_strikes(tid), 2);

        // Checkpoint/handoff are progress markers, not recovery from a runtime fault.
        store.append(&jpath, "checkpoint", BTreeMap::new()).unwrap();
        assert_eq!(store.count_consecutive_task_crash_strikes(tid), 2);

        store.append(&jpath, "task.handoff", BTreeMap::new()).unwrap();
        assert_eq!(store.count_consecutive_task_crash_strikes(tid), 2);

        store.append(&jpath, "task.stopped", BTreeMap::new()).unwrap();
        assert_eq!(store.count_consecutive_task_crash_strikes(tid), 0);

        store.append(&jpath, "task.runtime_fault", BTreeMap::new()).unwrap();
        assert_eq!(store.count_consecutive_task_crash_strikes(tid), 1);

        store.append(&jpath, "task.startup_self_check", BTreeMap::new()).unwrap();
        assert_eq!(store.count_consecutive_task_crash_strikes(tid), 1);

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn journal_input_scan_matches_full_replay_across_appends_and_atomic_rewrite() {
        let dir = std::path::PathBuf::from(ha_types::test_tmp_root())
            .join(format!("ha-input-scan-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = JsonlStore::new(&dir);
        let tid = "task-scan-1";
        let jpath = store.journal_path(tid);

        store.append(&jpath, "task.created", BTreeMap::new()).unwrap();
        store.append(&jpath, "task.started", BTreeMap::new()).unwrap();
        store.append(&jpath, "tool.call", BTreeMap::new()).unwrap();
        store.append(&jpath, "tool.result", BTreeMap::new()).unwrap();
        let s1 = store.journal_input_scan(tid);
        assert_eq!(s1.total_entries, 4);
        assert_eq!(s1.last_started_seq, 2);
        assert_eq!(s1.presented_live_seq, 0);
        assert_eq!(s1.presented_notice_seq, 0);
        assert!(s1.inbound.is_empty());
        assert_eq!(store.next_seen_journal_len(tid, 0), 4);

        // Append task.input (live steer) + task.inbox_presented receipt.
        let mut inp = BTreeMap::new();
        inp.insert("source".into(), Value::String("user_steer".into()));
        inp.insert("isSteer".into(), Value::Bool(true));
        store.append(&jpath, "task.input", inp).unwrap();
        let s2 = store.journal_input_scan(tid);
        assert_eq!(s2.total_entries, 5);
        assert_eq!(s2.inbound.len(), 1);
        assert_eq!(s2.inbound[0].index, 4);
        assert_eq!(s2.inbound[0].seq, 5);
        assert!(s2.inbound[0].is_steer);
        assert_eq!(store.next_seen_journal_len(tid, 2), 4);
        assert_eq!(store.next_seen_journal_len(tid, 5), 5);

        let mut pres = BTreeMap::new();
        pres.insert("taskInputSeq".into(), Value::from(5u64));
        pres.insert("noticeSeq".into(), Value::from(3u64));
        store.append(&jpath, "task.inbox_presented", pres).unwrap();
        let s3 = store.journal_input_scan(tid);
        assert_eq!(s3.presented_live_seq, 5);
        assert_eq!(s3.presented_notice_seq, 3);

        // Newer task.inbox_presented missing taskInputSeq must reset to 0 (exact parity with committed_input_seq).
        store.append(&jpath, "task.inbox_presented", BTreeMap::new()).unwrap();
        let s4 = store.journal_input_scan(tid);
        assert_eq!(s4.presented_live_seq, 0);
        assert_eq!(s4.presented_notice_seq, 0);

        // Atomic rewrite invalidates cache and reflects new content.
        store
            .update_atomic(&jpath, |mut entries| {
                entries.truncate(2);
                entries
            })
            .unwrap();
        let s5 = store.journal_input_scan(tid);
        assert_eq!(s5.total_entries, 2);
        assert_eq!(s5.last_started_seq, 2);
        assert!(s5.inbound.is_empty());

        drop(std::fs::remove_dir_all(&dir));
    }
}

impl JsonlStore {
    fn fold_input_scan_line(
        scan: &mut crate::JournalInputScan,
        trimmed: &str,
    ) -> Result<(), serde_json::Error> {
        #[derive(serde::Deserialize)]
        struct LightKindSeq<'a> {
            seq: u64,
            kind: std::borrow::Cow<'a, str>,
        }
        #[derive(serde::Deserialize)]
        struct InboxPresentedData {
            #[serde(rename = "taskInputSeq")]
            task_input_seq: Option<u64>,
            #[serde(rename = "noticeSeq")]
            notice_seq: Option<u64>,
        }
        #[derive(serde::Deserialize)]
        struct TaskInputData {
            source: Option<String>,
            #[serde(rename = "deliveryEventId")]
            delivery_event_id: Option<String>,
            #[serde(rename = "isSteer")]
            is_steer: Option<bool>,
            #[serde(rename = "isAnswer")]
            is_answer: Option<bool>,
        }
        #[derive(serde::Deserialize)]
        struct TypedEntry<D> {
            seq: u64,
            data: D,
        }

        let light: LightKindSeq<'_> = serde_json::from_str(trimmed)?;
        let index = scan.total_entries;
        match lookup_input_scan_event_kind(light.kind.as_ref()) {
            Some(InputScanEventKind::Started) => {
                scan.last_started_seq = light.seq;
            }
            Some(InputScanEventKind::InboxPresented) => {
                let parsed: TypedEntry<InboxPresentedData> = serde_json::from_str(trimmed)?;
                // Mirror ha_types::{committed_input_seq, committed_notice_seq}: latest receipt
                // overwrites unconditionally (missing or non-u64 resets to 0).
                scan.presented_live_seq = parsed.data.task_input_seq.unwrap_or(0);
                scan.presented_notice_seq = parsed.data.notice_seq.unwrap_or(0);
            }
            Some(InputScanEventKind::TaskInput) => {
                let parsed: TypedEntry<TaskInputData> = serde_json::from_str(trimmed)?;
                scan.inbound.push(crate::InboundJournalFact {
                    index,
                    seq: parsed.seq,
                    kind: crate::InboundJournalKind::Input,
                    source: parsed.data.source,
                    delivery_event_id: parsed.data.delivery_event_id,
                    is_steer: parsed.data.is_steer == Some(true),
                    is_answer: parsed.data.is_answer == Some(true),
                });
            }
            Some(InputScanEventKind::StallSelfWake) => {
                scan.inbound.push(crate::InboundJournalFact {
                    index,
                    seq: light.seq,
                    kind: crate::InboundJournalKind::Wake,
                    source: None,
                    delivery_event_id: None,
                    is_steer: false,
                    is_answer: false,
                });
            }
            Some(InputScanEventKind::ProviderEscalation) => {
                scan.inbound.push(crate::InboundJournalFact {
                    index,
                    seq: light.seq,
                    kind: crate::InboundJournalKind::Provider,
                    source: None,
                    delivery_event_id: None,
                    is_steer: false,
                    is_answer: false,
                });
            }
            None => {}
        }
        scan.total_entries = index.saturating_add(1);
        Ok(())
    }

    /// Incrementally scans a task journal for inbound/control events using `(dev, ino, offset)`
    /// caching so hot turn-loop checks skip already-scanned history in O(1).
    pub fn journal_input_scan(&self, task_id: &str) -> crate::JournalInputScan {
        use std::io::{BufRead, Seek, SeekFrom};
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;

        let path = self.journal_path(task_id);
        let mut file = match fs::File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.input_scan_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&path);
                let mut scan = crate::JournalInputScan::default();
                if let Some(raw) = self.read_archived_task_file_text(&path) {
                    let mut pending_err: Option<(usize, serde_json::Error)> = None;
                    for (idx, raw_line) in raw.lines().enumerate() {
                        let trimmed = raw_line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        if let Some((err_line, err)) = pending_err.take() {
                            eprintln!(
                                "[ha-store] corrupt mid-file archived JSONL line {}:{} skipped: {err}",
                                path.display(),
                                err_line
                            );
                        }
                        if let Err(err) = Self::fold_input_scan_line(&mut scan, trimmed) {
                            pending_err = Some((idx + 1, err));
                        }
                    }
                }
                return scan;
            }
            Err(e) => {
                eprintln!("[ha-store] input scan open error on {}: {e}", path.display());
                return crate::JournalInputScan::default();
            }
        };

        let Ok(meta) = file.metadata() else {
            return crate::JournalInputScan::default();
        };
        #[cfg(unix)]
        let (dev, ino) = (meta.dev(), meta.ino());
        #[cfg(not(unix))]
        let (dev, ino) = (0u64, 0u64);
        let file_len = meta.len();

        #[cfg(unix)]
        let cached_same = self
            .input_scan_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&path)
            .filter(|c| c.dev == dev && c.ino == ino)
            .map(|c| (c.committed_offset, c.scan.clone()));
        #[cfg(not(unix))]
        let cached_same: Option<(u64, crate::JournalInputScan)> = None;

        if let Some((offset, scan)) = cached_same.as_ref() {
            if *offset == file_len {
                return scan.clone();
            }
        }

        let (mut scan, mut committed_offset) = match cached_same {
            Some((offset, scan)) if offset < file_len => (scan, offset),
            _ => (crate::JournalInputScan::default(), 0u64),
        };
        if committed_offset > 0 && file.seek(SeekFrom::Start(committed_offset)).is_err() {
            scan = crate::JournalInputScan::default();
            committed_offset = 0;
            if file.seek(SeekFrom::Start(0)).is_err() {
                return scan;
            }
        }

        let mut reader = std::io::BufReader::with_capacity(64 * 1024, file);
        let mut line = String::new();
        let mut trailing_unterminated: Option<String> = None;
        let mut read_error = false;
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(n) => {
                    let ended = line.ends_with('\n');
                    let trimmed = line.trim();
                    if ended {
                        committed_offset = committed_offset.saturating_add(n as u64);
                        if !trimmed.is_empty() {
                            if let Err(err) = Self::fold_input_scan_line(&mut scan, trimmed) {
                                eprintln!(
                                    "[ha-store] corrupt mid-file JSONL line in {} skipped during input scan: {err}",
                                    path.display()
                                );
                            }
                        }
                    } else {
                        if !trimmed.is_empty() {
                            trailing_unterminated = Some(trimmed.to_string());
                        }
                        break;
                    }
                    if line.capacity() > 1024 * 1024 {
                        line = String::new();
                    }
                }
                Err(e) => {
                    eprintln!(
                        "[ha-store] incremental input scan read error on {}: {e}",
                        path.display()
                    );
                    read_error = true;
                    break;
                }
            }
        }

        #[cfg(unix)]
        if !read_error {
            let mut cache = self
                .input_scan_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let already_newer = cache.get(&path).is_some_and(|c| {
                c.dev == dev && c.ino == ino && c.committed_offset > committed_offset
            });
            if !already_newer {
                cache.insert(
                    path.clone(),
                    crate::CachedJournalInputScan {
                        dev,
                        ino,
                        committed_offset,
                        scan: scan.clone(),
                    },
                );
            }
        }

        if let Some(tail) = trailing_unterminated {
            if let Err(err) = Self::fold_input_scan_line(&mut scan, &tail) {
                eprintln!(
                    "[ha-store] corrupt trailing JSONL line in {} skipped during input scan: {err}",
                    path.display()
                );
            }
        }
        scan
    }

    /// Computes `seen_journal_len` clamped at the first inbound event at or after `consumed_journal_len`,
    /// using the incremental `journal_input_scan` cache.
    pub fn next_seen_journal_len(&self, task_id: &str, consumed_journal_len: usize) -> usize {
        let scan = self.journal_input_scan(task_id);
        let start = consumed_journal_len.min(scan.total_entries);
        scan.inbound
            .iter()
            .find(|fact| fact.index >= start)
            .map(|fact| fact.index)
            .unwrap_or(scan.total_entries)
    }
}

impl ha_types::JournalSink for JsonlStore {
    fn journal_path(&self, task_id: &str) -> std::path::PathBuf {
        JsonlStore::journal_path(self, task_id)
    }

    fn append(
        &self,
        path: &std::path::Path,
        kind: &str,
        data: BTreeMap<String, Value>,
    ) -> Result<JournalEntry, KernelError> {
        JsonlStore::append(self, path, kind, data)
    }

    fn rebuild_task_snapshot(&self, task_id: &str) -> Option<TaskSnapshot> {
        JsonlStore::rebuild_task_snapshot(self, task_id)
    }

    fn cas_task_transition_box(
        &self,
        task_id: &str,
        expected_epoch: u64,
        kind: &str,
        build_data: Box<dyn FnOnce(Option<&TaskSnapshot>, u64) -> BTreeMap<String, Value> + '_>,
    ) -> Result<(JournalEntry, TaskSnapshot), KernelError> {
        JsonlStore::cas_task_transition(self, task_id, expected_epoch, kind, build_data)
    }
}
