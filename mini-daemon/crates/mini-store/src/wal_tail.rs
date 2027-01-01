//! Bounded tail reading, giant-journal O(1) seq lookup, and compact checkpoint folding
//! helpers for `mini-store::wal`.

use crate::error::{StoreError, StoreResult};
use mini_config::entities::JournalEntry;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;

pub(crate) const JOURNAL_TAIL_FOLD_BYTES: u64 = 256 * 1024;
pub(crate) const JOURNAL_TAIL_MAX_BYTES: u64 = 4 * 1024 * 1024;
pub(crate) const JOURNAL_TAIL_SEQ_INITIAL_BYTES: u64 = 64 * 1024;
pub(crate) const JOURNAL_TAIL_SEQ_MAX_BYTES: u64 = 2 * 1024 * 1024;
pub(crate) const JOURNAL_HEAD_LINE_CAP: u64 = 32 * 1024;

/// High-volume non-lifecycle journal event kinds skipped during snapshot rebuild.
/// Note: `"checkpoint"` is intentionally NOT skipped so terminal checkpoint status is folded.
pub(crate) const SKIP_FOLD_KINDS: &[&str] = &[
    "tool.call",
    "tool.result",
    "model.reasoning",
    "model.text",
    "checkpoint.prompt_presented",
];

/// Execution-progress event kinds proving a truncated-tail journal was actively running
/// when no explicit terminal lifecycle event or terminal checkpoint appears in the tail slice.
pub(crate) const EXEC_ACTIVITY_KINDS: &[&str] = &[
    "model.text",
    "model.reasoning",
    "tool.call",
    "tool.result",
    "checkpoint.prompt_presented",
    "turn.started",
];

const TERMINAL_EVENT_KINDS: &[&str] = &[
    "task.closed",
    "task.stopped",
    "task.failed",
    "task.completed",
    "task.archived",
];

const LIFECYCLE_OR_CHECKPOINT_KINDS: &[&str] = &[
    "checkpoint",
    "task.closed",
    "task.stopped",
    "task.failed",
    "task.completed",
    "task.archived",
    "task.snapshot",
    "task.started",
    "task.queued",
    "task.reopened",
    "task.resumed",
    "task.retry",
    "task.waiting",
    "task.blocked",
    "task.accepted",
    "task.handoff",
];

const TERMINAL_STATUS_VALUES: &[&str] = &["succeeded", "stopped", "failed"];

const CHECKPOINT_LIFECYCLE_KEYS: &[&str] = &[
    "status",
    "stage",
    "outcome",
    "archived",
    "title",
    "projectId",
    "agentKey",
    "currentOwner",
    "workspaceCwd",
    "turnCount",
];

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

/// Read trailing bytes starting at `initial_bytes`, doubling up to `max_bytes` until at least
/// one complete line with a lifecycle or `checkpoint` kind is captured (or BOF is reached).
/// Prevents giant 300 KB+ `checkpoint` lines buried behind small trailing non-lifecycle lines
/// from being silently dropped outside the tail fold window.
pub(crate) fn read_tail_until_lifecycle(
    path: &Path,
    initial_bytes: u64,
    max_bytes: u64,
) -> StoreResult<(String, u64, bool)> {
    let cap = max_bytes.max(1);
    let mut window = initial_bytes.max(1).min(cap);
    loop {
        let (text, file_len, truncated) = read_tail_string(path, window)?;
        let has_lifecycle = text.lines().any(|raw| {
            let trimmed = raw.trim();
            !trimmed.is_empty()
                && extract_json_str_field(trimmed, "\"kind\"")
                    .is_some_and(|k| LIFECYCLE_OR_CHECKPOINT_KINDS.contains(&k))
        });
        if !truncated || has_lifecycle || window >= cap {
            return Ok((text, file_len, truncated));
        }
        window = window.saturating_mul(2).min(cap);
    }
}

/// Read trailing bytes starting at `initial_bytes`, doubling up to `max_bytes` until at least
/// 2 complete non-empty lines or BOF are captured (handles giant 300 KB+ `checkpoint` lines).
pub(crate) fn read_tail_complete_lines(
    path: &Path,
    initial_bytes: u64,
    max_bytes: u64,
) -> StoreResult<(String, u64, bool)> {
    let cap = max_bytes.max(1);
    let mut window = initial_bytes.max(1).min(cap);
    loop {
        let (text, file_len, truncated) = read_tail_string(path, window)?;
        let complete_lines = text.lines().filter(|l| !l.trim().is_empty()).count();
        if !truncated || complete_lines >= 2 || window >= cap {
            return Ok((text, file_len, truncated));
        }
        window = window.saturating_mul(2).min(cap);
    }
}

/// Fast tail lookup of the highest `seq` in a JSONL journal file (expands up to 2 MB).
pub(crate) fn read_last_seq_from_tail(path: &Path) -> StoreResult<u64> {
    let (tail, _, _) =
        read_tail_complete_lines(path, JOURNAL_TAIL_SEQ_INITIAL_BYTES, JOURNAL_TAIL_SEQ_MAX_BYTES)?;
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

/// Fast zero-allocation extractor for top-level JSON string fields such as `"kind"` or `"ts"`.
pub(crate) fn extract_json_str_field<'a>(line: &'a str, key_quoted: &str) -> Option<&'a str> {
    let pos = line.find(key_quoted)?;
    let rest = line[pos + key_quoted.len()..].trim_start();
    let after_colon = rest.strip_prefix(':')?.trim_start();
    let after_quote = after_colon.strip_prefix('"')?;
    let end = after_quote.find('"')?;
    Some(&after_quote[..end])
}

/// Convert one parsed JSON `Value` into a lenient `JournalEntry`.
pub(crate) fn value_to_journal_entry(val: Value, fallback_seq: u64) -> Result<JournalEntry, String> {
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

fn compact_checkpoint_entry(map: &Map<String, Value>, fallback_seq: u64) -> (JournalEntry, bool) {
    let seq = map.get("seq").and_then(Value::as_u64).unwrap_or(fallback_seq);
    let ts = map
        .get("ts")
        .or_else(|| map.get("timestamp"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let data_obj = map.get("data").and_then(Value::as_object);
    let mut data = BTreeMap::new();
    for key in CHECKPOINT_LIFECYCLE_KEYS {
        let found = data_obj
            .and_then(|d| d.get(*key))
            .or_else(|| map.get(*key));
        if let Some(val) = found {
            data.insert((*key).to_string(), val.clone());
        }
    }
    let is_terminal = data
        .get("status")
        .or_else(|| data.get("outcome"))
        .and_then(Value::as_str)
        .is_some_and(|s| TERMINAL_STATUS_VALUES.contains(&s))
        || data.get("archived").and_then(Value::as_bool).unwrap_or(false);
    let entry = JournalEntry {
        seq,
        ts,
        kind: "checkpoint".to_string(),
        data,
        extra: BTreeMap::new(),
    };
    (entry, is_terminal)
}

pub(crate) struct FoldFlags {
    pub saw_any: bool,
    pub saw_exec_activity: bool,
    pub saw_terminal: bool,
}

impl FoldFlags {
    pub fn new() -> Self {
        Self {
            saw_any: false,
            saw_exec_activity: false,
            saw_terminal: false,
        }
    }
}

pub(crate) fn fold_journal_line<F>(
    snap: &mut mini_config::entities::TaskSnapshot,
    flags: &mut FoldFlags,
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
            flags.saw_exec_activity = true;
        }
        if SKIP_FOLD_KINDS.contains(&kind)
            && !(kind == "tool.result" && trimmed.contains("pendingAsk"))
        {
            flags.saw_any = true;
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
    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        return;
    };
    let (entry, terminal_checkpoint) = match &val {
        Value::Object(map)
            if map
                .get("kind")
                .or_else(|| map.get("event"))
                .and_then(Value::as_str)
                == Some("checkpoint") =>
        {
            compact_checkpoint_entry(map, line_no)
        }
        _ => match value_to_journal_entry(val, line_no) {
            Ok(e) => (e, false),
            Err(_) => return,
        },
    };
    flags.saw_any = true;
    if EXEC_ACTIVITY_KINDS.contains(&entry.kind.as_str()) {
        flags.saw_exec_activity = true;
    }
    if terminal_checkpoint || TERMINAL_EVENT_KINDS.contains(&entry.kind.as_str()) {
        flags.saw_terminal = true;
    }
    if !entry.ts.is_empty() {
        if snap.created_at.is_empty() {
            snap.created_at = entry.ts.clone();
        }
        snap.updated_at = entry.ts.clone();
    }
    folder(snap, &entry);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wal::JsonlStore;
    use mini_config::entities::{TaskStage, TaskStatus};
    use serde_json::json;
    use std::fs;
    use std::path::PathBuf;

    fn temp_root(prefix: &str) -> PathBuf {
        let root = PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("{prefix}-{}-{}", std::process::id(), uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&root).expect("mkdir root");
        root
    }

    #[test]
    fn journal_overrides_stale_snapshot_and_skips_giant_non_lifecycle_lines() {
        let root = temp_root("wal-test");
        let store = JsonlStore::new(&root);
        let tid = "task-stale";
        let tdir = root.join("tasks").join(tid);
        fs::create_dir_all(&tdir).expect("mkdir");
        fs::write(
            tdir.join("snapshot.json"),
            serde_json::to_vec(&json!({"taskId": tid, "title": tid, "directive": "", "status": "queued", "stage": "dispatching"})).expect("json"),
        )
        .expect("write snapshot");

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
        fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn giant_journal_1200kb_with_340kb_terminal_checkpoint_stays_succeeded() {
        let root = temp_root("wal-giant-ckpt");
        let store = JsonlStore::new(&root);
        let tid = "task-giant-ckpt";
        let tdir = root.join("tasks").join(tid);
        fs::create_dir_all(&tdir).expect("mkdir");

        // Build ~1.2 MB journal ending with task.closed(succeeded) + 340 KB checkpoint(succeeded).
        let mut content = format!(
            "{}\n",
            json!({"seq":1,"ts":"2026-12-01T00:00:00Z","kind":"task.created","data":{"title":"Giant Checkpoint Task"}})
        );
        let pad = "a".repeat(4096);
        let mut seq = 2u64;
        while content.len() < 900 * 1024 {
            content.push_str(&format!(
                "{}\n",
                json!({"seq":seq,"ts":"2026-12-01T01:00:00Z","kind":"tool.result","data":{"output":pad}})
            ));
            seq += 1;
        }
        content.push_str(&format!(
            "{}\n",
            json!({"seq":seq,"ts":"2026-12-01T02:00:00Z","kind":"task.closed","data":{"outcome":"succeeded"}})
        ));
        let final_seq = seq + 1;
        let big_summary = "s".repeat(340 * 1024);
        content.push_str(&format!(
            "{}\n",
            json!({"seq":final_seq,"ts":"2026-12-01T02:01:00Z","kind":"checkpoint","data":{"status":"succeeded","stage":"closed","summary":big_summary}})
        ));
        assert!(content.len() > 1_200_000);
        fs::write(tdir.join("journal.jsonl"), &content).expect("write giant journal");

        assert_eq!(read_last_seq_from_tail(&store.journal_path(tid)).expect("last seq"), final_seq);

        let rebuilt = store
            .rebuild_task_snapshot_from_journal(tid, |snap, entry| {
                if let Some(title) = entry.data.get("title").and_then(Value::as_str) {
                    snap.title = title.to_string();
                }
                if entry.kind == "task.closed" {
                    snap.status = TaskStatus::Succeeded;
                    snap.stage = TaskStage::Closed;
                } else if entry.kind == "checkpoint" {
                    if entry.data.get("status").and_then(Value::as_str) == Some("succeeded") {
                        snap.status = TaskStatus::Succeeded;
                        snap.stage = TaskStage::Closed;
                    }
                }
            })
            .expect("rebuild")
            .expect("some snap");
        assert_eq!(rebuilt.title, "Giant Checkpoint Task");
        assert_eq!(rebuilt.status, TaskStatus::Succeeded);
        assert_eq!(rebuilt.stage, TaskStage::Closed);
        assert_eq!(rebuilt.updated_at, "2026-12-01T02:01:00Z");

        let appended = store
            .append_journal_entry(tid, "task.updated", BTreeMap::new())
            .expect("append");
        assert_eq!(appended.seq, final_seq + 1);
        let (tail_entries, total_bytes, truncated) = store
            .read_journal_tail(tid, 3, 512 * 1024)
            .expect("read tail");
        assert!(truncated);
        assert!(total_bytes > 1_200_000);
        assert_eq!(tail_entries.last().unwrap().seq, final_seq + 1);

        // Also verify a giant journal ending ONLY with a 340 KB terminal checkpoint (no task.closed)
        // folds as Succeeded and does NOT infer Running.
        let tid_only = "task-only-ckpt";
        fs::create_dir_all(root.join("tasks").join(tid_only)).expect("mkdir");
        let mut only_content = format!(
            "{}\n",
            json!({"seq":1,"ts":"2026-12-01T00:00:00Z","kind":"task.created","data":{"title":"Only Ckpt"}})
        );
        for s in 2..=220u64 {
            only_content.push_str(&format!(
                "{}\n",
                json!({"seq":s,"ts":"2026-12-01T01:00:00Z","kind":"tool.result","data":{"output":pad}})
            ));
        }
        only_content.push_str(&format!(
            "{}\n",
            json!({"seq":221,"ts":"2026-12-01T02:00:00Z","kind":"checkpoint","data":{"status":"succeeded","summary":big_summary}})
        ));
        fs::write(store.journal_path(tid_only), &only_content).expect("write only ckpt");
        let rebuilt_only = store
            .rebuild_task_snapshot_from_journal(tid_only, |snap, entry| {
                if entry.kind == "checkpoint"
                    && entry.data.get("status").and_then(Value::as_str) == Some("succeeded")
                {
                    snap.status = TaskStatus::Succeeded;
                    snap.stage = TaskStage::Closed;
                }
            })
            .expect("rebuild")
            .expect("some");
        assert_eq!(rebuilt_only.status, TaskStatus::Succeeded);

        // Truncated tail with active exec activity and NO terminal event still infers Running.
        let tid_run = "task-giant-running";
        fs::create_dir_all(root.join("tasks").join(tid_run)).expect("mkdir");
        let mut run_content = format!(
            "{}\n",
            json!({"seq":1,"ts":"2026-12-01T00:00:00Z","kind":"task.created","data":{"title":"Live Giant"}})
        );
        for s in 2..=180u64 {
            run_content.push_str(&format!(
                "{}\n",
                json!({"seq":s,"ts":"2026-12-01T01:00:00Z","kind":"model.text","data":{"text":pad}})
            ));
        }
        fs::write(store.journal_path(tid_run), run_content).expect("write running giant");
        let rebuilt_run = store
            .rebuild_task_snapshot_from_journal(tid_run, |_snap, _entry| {})
            .expect("rebuild")
            .expect("some");
        assert_eq!(rebuilt_run.status, TaskStatus::Running);
        assert_eq!(rebuilt_run.stage, TaskStage::Executing);

        fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn giant_checkpoint_followed_by_trailing_non_lifecycle_events_stays_succeeded() {
        let root = std::path::PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("mini-store-nonlast-ckpt-{}", uuid::Uuid::new_v4().simple()));
        let store = JsonlStore::new(&root);
        let tid = "task-nonlast-ckpt";
        fs::create_dir_all(root.join("tasks").join(tid)).expect("mkdir");

        let pad = "a".repeat(4_000);
        let big_summary = "c".repeat(320 * 1024);
        let mut content = format!(
            "{}\n",
            json!({"seq":1,"ts":"2026-12-01T00:00:00Z","kind":"task.created","data":{"title":"Non-last Ckpt"}})
        );
        for s in 2..=180u64 {
            content.push_str(&format!(
                "{}\n",
                json!({"seq":s,"ts":"2026-12-01T01:00:00Z","kind":"tool.result","data":{"output":pad}})
            ));
        }
        content.push_str(&format!(
            "{}\n",
            json!({"seq":181,"ts":"2026-12-01T02:00:00Z","kind":"checkpoint","data":{"outcome":"succeeded","summary":big_summary}})
        ));
        content.push_str(&format!(
            "{}\n",
            json!({"seq":182,"ts":"2026-12-01T02:00:01Z","kind":"task.updated","data":{"note":"post-ckpt"}})
        ));
        content.push_str(&format!(
            "{}\n",
            json!({"seq":183,"ts":"2026-12-01T02:00:02Z","kind":"task.inbox_presented","data":{"count":1}})
        ));
        content.push_str(&format!(
            "{}\n",
            json!({"seq":184,"ts":"2026-12-01T02:00:03Z","kind":"tool.call","data":{"name":"read_file"}})
        ));
        content.push_str(&format!(
            "{}\n",
            json!({"seq":185,"ts":"2026-12-01T02:00:04Z","kind":"tool.result","data":{"ok":true}})
        ));
        assert!(content.len() > 1_000_000, "fixture must exceed 1 MB");
        fs::write(store.journal_path(tid), &content).expect("write fixture");

        let rebuilt = store
            .rebuild_task_snapshot_from_journal(tid, |snap, entry| {
                if entry.kind == "checkpoint"
                    && entry.data.get("outcome").and_then(Value::as_str) == Some("succeeded")
                {
                    snap.status = TaskStatus::Succeeded;
                    snap.stage = TaskStage::Closed;
                }
            })
            .expect("rebuild")
            .expect("some");
        assert_eq!(rebuilt.status, TaskStatus::Succeeded);
        assert_eq!(rebuilt.stage, TaskStage::Closed);

        fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn tool_result_with_escaped_stringified_pending_ask_is_not_skipped() {
        let root = temp_root("wal-escaped-ask");
        let store = JsonlStore::new(&root);
        let tid = "task-escaped-ask";
        fs::create_dir_all(root.join("tasks").join(tid)).expect("mkdir");
        let escaped_out = json!({"pendingAsk": {"question": "Proceed?", "options": []}}).to_string();
        let line = json!({
            "seq": 1,
            "ts": "2027-01-01T09:00:00Z",
            "kind": "tool.result",
            "data": { "name": "ask.user", "ok": true, "output": escaped_out }
        })
        .to_string();
        assert!(!line.contains("\"pendingAsk\""), "fixture must contain escaped pendingAsk");
        fs::write(store.journal_path(tid), format!("{line}\n")).expect("write");

        let saw = std::cell::Cell::new(false);
        let _rebuilt = store
            .rebuild_task_snapshot_from_journal(tid, |_snap, entry| {
                if entry.kind == "tool.result" && entry.data.get("name").and_then(Value::as_str) == Some("ask.user") {
                    saw.set(true);
                }
            })
            .expect("rebuild");
        assert!(saw.get(), "escaped stringified pendingAsk tool.result must be folded");
        fs::remove_dir_all(&root).expect("cleanup");
    }
}
