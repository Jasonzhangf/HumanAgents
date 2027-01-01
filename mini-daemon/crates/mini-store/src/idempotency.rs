//! Bounded `tool-idempotency.jsonl` index and atomic rotation at 16 MB.
//! Prevents O(file_size) full-file scans (e.g., 101 MB) on every tool call.

use crate::error::{StoreError, StoreResult};
use crate::wal::JsonlStore;
use mini_config::provider_config::ToolIdempotencyRecord;
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Rotate `tool-idempotency.jsonl` -> `tool-idempotency.jsonl.1` when size reaches 16 MB.
pub const TOOL_IDEMPOTENCY_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// Maximum tail bytes read when rebuilding the in-memory idempotency index from disk.
pub const TOOL_IDEMPOTENCY_TAIL_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug, Default)]
struct IdempotencyCacheState {
    loaded: bool,
    indexed_len: u64,
    records: HashMap<String, ToolIdempotencyRecord>,
}

/// Thread-safe in-memory index keyed by `tool_call_id` backed by bounded tail reads.
#[derive(Debug, Default)]
pub(crate) struct IdempotencyCache {
    inner: Mutex<IdempotencyCacheState>,
}

pub(crate) fn rotated_backup_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| format!("{}.1", n.to_string_lossy()))
        .unwrap_or_else(|| "tool-idempotency.jsonl.1".to_string());
    path.with_file_name(name)
}

/// Read at most `max_tail_bytes` from the end of `path`, skipping a partial leading line.
pub(crate) fn read_tail_records(
    path: &Path,
    max_tail_bytes: u64,
) -> StoreResult<(u64, HashMap<String, ToolIdempotencyRecord>)> {
    let mut map = HashMap::new();
    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok((0, map)),
        Err(err) => return Err(StoreError::io(path, err)),
    };
    let len = meta.len();
    if len == 0 {
        return Ok((0, map));
    }
    let start = len.saturating_sub(max_tail_bytes);
    let mut file = File::open(path).map_err(|e| StoreError::io(path, e))?;
    file.seek(SeekFrom::Start(start))
        .map_err(|e| StoreError::io(path, e))?;
    let mut buf = Vec::with_capacity((len - start) as usize);
    file.read_to_end(&mut buf)
        .map_err(|e| StoreError::io(path, e))?;
    let text = String::from_utf8_lossy(&buf);
    let slice = if start > 0 {
        match text.find('\n') {
            Some(nl) => &text[nl + 1..],
            None => return Ok((len, map)),
        }
    } else {
        text.as_ref()
    };
    for line in slice.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(rec) = serde_json::from_str::<ToolIdempotencyRecord>(trimmed) {
            map.insert(rec.tool_call_id.clone(), rec);
        }
    }
    Ok((len, map))
}

/// Rotate `path` to `<path>.1` atomically when `current_len >= max_bytes`.
pub(crate) fn rotate_if_oversized(path: &Path, max_bytes: u64) -> StoreResult<bool> {
    let len = match fs::metadata(path) {
        Ok(m) => m.len(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(StoreError::io(path, err)),
    };
    if len < max_bytes {
        return Ok(false);
    }
    let backup = rotated_backup_path(path);
    fs::rename(path, &backup).map_err(|e| StoreError::io(path, e))?;
    Ok(true)
}

impl JsonlStore {
    pub(crate) fn find_tool_idempotency_bounded(
        &self,
        tool_call_id: &str,
    ) -> StoreResult<Option<ToolIdempotencyRecord>> {
        let path = self.tool_idempotency_path();
        let disk_len = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        {
            let mut guard = self
                .idempotency_cache
                .inner
                .lock()
                .map_err(|_| StoreError::io(&path, std::io::Error::other("idempotency_cache lock poisoned")))?;
            if !guard.loaded || disk_len < guard.indexed_len || disk_len > guard.indexed_len {
                let (len, records) = read_tail_records(&path, TOOL_IDEMPOTENCY_TAIL_BYTES)?;
                guard.loaded = true;
                guard.indexed_len = len;
                guard.records = records;
            }
            if let Some(hit) = guard.records.get(tool_call_id) {
                return Ok(Some(hit.clone()));
            }
        }
        // Check bounded tail of rotated `.1` backup once if absent from active file.
        let backup = rotated_backup_path(&path);
        if backup.is_file() {
            let (_, backup_records) = read_tail_records(&backup, TOOL_IDEMPOTENCY_TAIL_BYTES)?;
            if let Some(hit) = backup_records.get(tool_call_id) {
                return Ok(Some(hit.clone()));
            }
        }
        Ok(None)
    }

    pub(crate) fn record_tool_idempotency_with_limit(
        &self,
        rec: &ToolIdempotencyRecord,
        max_bytes: u64,
    ) -> StoreResult<()> {
        let path = self.tool_idempotency_path();
        let mut line = serde_json::to_vec(rec).map_err(|e| StoreError::json(&path, e))?;
        line.push(b'\n');
        let line_len = line.len() as u64;
        let rotated = self.with_path_lock(&path, || {
            let did_rotate = rotate_if_oversized(&path, max_bytes)?;
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|e| StoreError::io(parent, e))?;
            }
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .map_err(|e| StoreError::io(&path, e))?;
            file.write_all(&line).map_err(|e| StoreError::io(&path, e))?;
            file.sync_data().map_err(|e| StoreError::io(&path, e))?;
            Ok(did_rotate)
        })?;
        if let Ok(mut guard) = self.idempotency_cache.inner.lock() {
            if rotated {
                guard.records.clear();
                guard.indexed_len = line_len;
                guard.loaded = true;
            } else if guard.loaded {
                guard.indexed_len = guard.indexed_len.saturating_add(line_len);
            }
            guard.records.insert(rec.tool_call_id.clone(), rec.clone());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn sample_rec(id: &str) -> ToolIdempotencyRecord {
        ToolIdempotencyRecord {
            tool_call_id: id.to_string(),
            task_id: "task-1".to_string(),
            tool_name: "write_file".to_string(),
            status: "succeeded".to_string(),
            outcome: Some(serde_json::json!({ "ok": true, "id": id })),
            created_at: "2027-01-01T00:00:00Z".to_string(),
            updated_at: "2027-01-01T00:00:00Z".to_string(),
            extra: BTreeMap::new(),
        }
    }

    #[test]
    fn idempotency_rotates_atomically_and_reads_bounded_tail() {
        let dir = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "mini-store-idem-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        fs::create_dir_all(&dir).expect("create test dir");
        let store = JsonlStore::new(&dir);

        // Write enough entries to force atomic rotation with a tiny threshold (512 bytes).
        for i in 0..8 {
            store
                .record_tool_idempotency_with_limit(&sample_rec(&format!("call-{i}")), 512)
                .expect("record idempotency");
        }
        let active = store.tool_idempotency_path();
        let backup = rotated_backup_path(&active);
        assert!(active.is_file(), "active idempotency file must exist");
        assert!(backup.is_file(), "rotated .1 backup must exist after threshold");

        // Latest record hits active file; earlier rotated record still resolves via bounded `.1` tail.
        let latest = store
            .find_tool_idempotency_bounded("call-7")
            .expect("find latest")
            .expect("latest present");
        assert_eq!(latest.tool_call_id, "call-7");
        let prev = store
            .find_tool_idempotency_bounded("call-6")
            .expect("find prev");
        assert!(prev.is_some(), "expected call-6 in active or rotated .1 tail");

        // Oversized (>2 MB) leading junk must be skipped safely by bounded tail read.
        let big = dir.join("big-idem.jsonl");
        let mut f = File::create(&big).expect("create big");
        let pad = vec![b'x'; (TOOL_IDEMPOTENCY_TAIL_BYTES as usize) + 4096];
        f.write_all(&pad).expect("write pad");
        f.write_all(b"\n").expect("write nl");
        let tail_line = serde_json::to_vec(&sample_rec("tail-hit")).expect("serialize tail");
        f.write_all(&tail_line).expect("write tail");
        f.write_all(b"\n").expect("write tail nl");
        let (_, records) = read_tail_records(&big, TOOL_IDEMPOTENCY_TAIL_BYTES).expect("read tail");
        assert!(records.contains_key("tail-hit"));

        if let Err(err) = fs::remove_dir_all(&dir) {
            eprintln!("cleanup warning: {err}");
        }
    }
}
