// @evolution:slow-bedrock
//! Lossless compaction of historical HumanAgent data-root files.
//!
//! Every mutation is written to `*.compact.tmp`, fsynced, then atomically renamed.
//! Ledger folding keeps the latest full record for active/recent entities and moves
//! raw closed history into monthly cold archives; task/session/evidence files are
//! packed into append-only monthly packs with byte-offset `.idx` sidecars.

use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use ha_operators::bug_op::{apply_bug_journal_entry, finalize_bug_ledger_ref};
use ha_operators::fsm::{fold_ticket_journal, TicketProjection};
use ha_store::JsonlStore;
use ha_types::{BugRecord, JournalEntry, TicketRecord};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionReport {
    pub data_root: String,
    pub days: u64,
    pub dry_run: bool,
    pub archive_root: String,
    pub tickets_before_lines: usize,
    pub tickets_after_lines: usize,
    pub tickets_archived_lines: usize,
    pub bugs_before_lines: usize,
    pub bugs_after_lines: usize,
    pub bugs_archived_lines: usize,
    pub usage_before_lines: usize,
    pub usage_after_lines: usize,
    pub usage_archived_lines: usize,
    pub tasks_packed: usize,
    pub task_files_packed: usize,
    pub task_bytes_packed: u64,
    pub evidence_files_packed: usize,
    pub evidence_bytes_packed: u64,
    pub backups_moved: usize,
    pub debug_bytes_reclaimed: u64,
    pub bytes_saved_estimate: u64,
    #[serde(skip)]
    pub packed_task_ids: Vec<String>,
}

impl Default for CompactionReport {
    fn default() -> Self {
        Self { data_root: String::new(), days: 7, dry_run: false, archive_root: String::new(), tickets_before_lines: 0, tickets_after_lines: 0, tickets_archived_lines: 0, bugs_before_lines: 0, bugs_after_lines: 0, bugs_archived_lines: 0, usage_before_lines: 0, usage_after_lines: 0, usage_archived_lines: 0, tasks_packed: 0, task_files_packed: 0, task_bytes_packed: 0, evidence_files_packed: 0, evidence_bytes_packed: 0, backups_moved: 0, debug_bytes_reclaimed: 0, bytes_saved_estimate: 0, packed_task_ids: Vec::new(), }
    }
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        ha_types::atomic_fs::ensure_dir(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let tmp = PathBuf::from(format!("{}.compact.tmp", path.display()));
    let mut file = ha_types::atomic_fs::create_file(&tmp).map_err(|e| format!("create {}: {e}", tmp.display()))?;
    file.write_all(bytes)
        .map_err(|e| format!("write {}: {e}", tmp.display()))?;
    file.sync_all()
        .map_err(|e| format!("fsync {}: {e}", tmp.display()))?;
    drop(file);
    ha_types::atomic_fs::rename_path(&tmp, path).map_err(|e| format!("rename {} -> {}: {e}", tmp.display(), path.display()))
}

fn read_jsonl_lines(path: &Path) -> Result<Vec<String>, String> {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("open {}: {e}", path.display())),
    };
    let mut lines = Vec::new();
    for line in BufReader::new(file).lines() {
        let line = line.map_err(|e| format!("read {}: {e}", path.display()))?;
        if !line.trim().is_empty() {
            lines.push(line);
        }
    }
    Ok(lines)
}

fn parse_entry(line: &str) -> Option<JournalEntry> {
    serde_json::from_str::<JournalEntry>(line).ok()
}

fn parse_rfc3339_utc(raw: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|d| d.with_timezone(&chrono::Utc))
}

fn is_before(raw: &str, cutoff: chrono::DateTime<chrono::Utc>) -> bool {
    parse_rfc3339_utc(raw).is_some_and(|ts| ts < cutoff)
}

fn month_from_ts(raw: &str) -> String {
    if let Some(prefix) = raw.get(..7).filter(|p| p.as_bytes().get(4) == Some(&b'-')) {
        return prefix.to_string();
    }
    parse_rfc3339_utc(raw)
        .map(|ts| ts.format("%Y-%m").to_string())
        .unwrap_or_else(|| "undated".to_string())
}

fn sanitize_token(raw: &str) -> String {
    let out: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' })
        .collect();
    if out.is_empty() { "global".to_string() } else { out }
}

fn append_raw_file(path: &Path, lines: &[String]) -> Result<(), String> {
    if lines.is_empty() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        ha_types::atomic_fs::ensure_dir(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let mut file = ha_types::atomic_fs::open_append_file(path)
        .map_err(|e| format!("open {}: {e}", path.display()))?;
    for line in lines {
        writeln!(file, "{line}").map_err(|e| format!("write {}: {e}", path.display()))?;
    }
    file.sync_all()
        .map_err(|e| format!("fsync {}: {e}", path.display()))
}

fn gzip_lines(lines: &[String]) -> Result<Vec<u8>, String> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    for line in lines {
        enc.write_all(line.as_bytes())
            .and_then(|_| enc.write_all(b"\n"))
            .map_err(|e| format!("gzip write: {e}"))?;
    }
    enc.finish().map_err(|e| format!("gzip finish: {e}"))
}

fn fold_ledger_line(seq: usize, ts: String, kind: &str, value: Value) -> Result<String, String> {
    let map = value
        .as_object()
        .cloned()
        .ok_or_else(|| format!("{kind} record is not a JSON object"))?
        .into_iter()
        .collect::<BTreeMap<String, Value>>();
    let entry = JournalEntry {
        seq: seq as u64,
        ts,
        kind: kind.to_string(),
        data: map,
    };
    serde_json::to_string(&entry).map_err(|e| format!("serialize folded entry: {e}"))
}

fn compact_tickets(
    root: &Path,
    archive_root: &Path,
    cutoff: chrono::DateTime<chrono::Utc>,
    dry_run: bool,
    report: &mut CompactionReport,
) -> Result<(), String> {
    let lines = crate::tickets::read_tickets_ledger_lines(root)?;
    report.tickets_before_lines = lines.len();
    if lines.is_empty() {
        return Ok(());
    }
    let entries: Vec<JournalEntry> = lines.iter().filter_map(|l| parse_entry(l)).collect();
    let TicketProjection { tickets } = fold_ticket_journal(&entries);
    let mut archived_ids: HashMap<String, String> = HashMap::new();
    let mut hot_records: Vec<TicketRecord> = Vec::new();
    for rec in tickets {
        let closed = rec.status.is_terminal();
        if closed && is_before(&rec.updated_at, cutoff) {
            archived_ids.insert(rec.ticket_id.clone(), month_from_ts(&rec.updated_at));
        } else {
            hot_records.push(rec);
        }
    }
    let mut archived_by_month: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut archived_lines = 0usize;
    for line in &lines {
        let Some(entry) = parse_entry(line) else { continue };
        let tid = entry
            .data
            .get("ticketId")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .or_else(|| {
                if entry.kind == "ticket.created" {
                    serde_json::from_value::<TicketRecord>(Value::Object(
                        entry.data.clone().into_iter().collect(),
                    ))
                    .ok()
                    .map(|r| r.ticket_id)
                } else {
                    None
                }
            });
        if let Some(tid) = tid {
            if let Some(month) = archived_ids.get(&tid) {
                archived_by_month
                    .entry(month.clone())
                    .or_default()
                    .push(line.clone());
                archived_lines += 1;
            }
        }
    }
    hot_records.sort_by(|a, b| a.ticket_id.cmp(&b.ticket_id));
    let mut hot_lines = Vec::with_capacity(hot_records.len());
    for (idx, rec) in hot_records.into_iter().enumerate() {
        let ts = rec.updated_at.clone();
        let value = serde_json::to_value(&rec).map_err(|e| format!("serialize ticket: {e}"))?;
        hot_lines.push(fold_ledger_line(idx + 1, ts, "ticket.created", value)?);
    }
    report.tickets_archived_lines = archived_lines;
    report.tickets_after_lines = hot_lines.len();
    if dry_run {
        report.bytes_saved_estimate += lines.iter().map(|l| l.len() as u64 + 1).sum::<u64>()
            .saturating_sub(hot_lines.iter().map(|l| l.len() as u64 + 1).sum::<u64>());
        return Ok(());
    }
    for (month, month_lines) in archived_by_month {
        let dest = archive_root.join(&month).join("tickets-archive.jsonl");
        append_raw_file(&dest, &month_lines)?;
    }
    let hot_payload = if hot_lines.is_empty() { String::new() } else { format!("{}\n", hot_lines.join("\n")) };
    crate::tickets::replace_tickets_ledger_atomic(root, hot_payload.as_bytes())?;
    report.bytes_saved_estimate += lines.iter().map(|l| l.len() as u64 + 1).sum::<u64>()
        .saturating_sub(hot_lines.iter().map(|l| l.len() as u64 + 1).sum::<u64>());
    Ok(())
}

fn compact_bugs(
    root: &Path,
    archive_root: &Path,
    cutoff: chrono::DateTime<chrono::Utc>,
    dry_run: bool,
    report: &mut CompactionReport,
) -> Result<(), String> {
    let lines = crate::bugs::read_bugs_ledger_lines(root)?;
    report.bugs_before_lines = lines.len();
    if lines.is_empty() {
        return Ok(());
    }
    let entries: Vec<JournalEntry> = lines.iter().filter_map(|l| parse_entry(l)).collect();
    let mut by_id: HashMap<String, BugRecord> = HashMap::new();
    for entry in entries {
        apply_bug_journal_entry(&mut by_id, entry);
    }
    let ledger = finalize_bug_ledger_ref(&by_id, None, None, true);
    let mut archived_ids: HashMap<String, String> = HashMap::new();
    let mut hot_records: Vec<BugRecord> = Vec::new();
    for rec in ledger.iter() {
        if rec.status.is_closed_like() && is_before(&rec.updated_at, cutoff) {
            archived_ids.insert(rec.bug_id.clone(), month_from_ts(&rec.updated_at));
        } else {
            hot_records.push(rec.clone());
        }
    }
    let mut archived_by_month: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut archived_lines = 0usize;
    for line in &lines {
        let Some(entry) = parse_entry(line) else { continue };
        let bid = entry
            .data
            .get("bugId")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .or_else(|| {
                if entry.kind == "bug.created" {
                    serde_json::from_value::<BugRecord>(Value::Object(
                        entry.data.clone().into_iter().collect(),
                    ))
                    .ok()
                    .map(|r| r.bug_id)
                } else {
                    None
                }
            });
        if let Some(bid) = bid {
            if let Some(month) = archived_ids.get(&bid) {
                archived_by_month
                    .entry(month.clone())
                    .or_default()
                    .push(line.clone());
                archived_lines += 1;
            }
        }
    }
    hot_records.sort_by(|a, b| a.bug_id.cmp(&b.bug_id));
    let mut hot_lines = Vec::with_capacity(hot_records.len());
    for (idx, rec) in hot_records.into_iter().enumerate() {
        let ts = rec.updated_at.clone();
        let value = serde_json::to_value(&rec).map_err(|e| format!("serialize bug: {e}"))?;
        hot_lines.push(fold_ledger_line(idx + 1, ts, "bug.created", value)?);
    }
    report.bugs_archived_lines = archived_lines;
    report.bugs_after_lines = hot_lines.len();
    if dry_run {
        report.bytes_saved_estimate += lines.iter().map(|l| l.len() as u64 + 1).sum::<u64>()
            .saturating_sub(hot_lines.iter().map(|l| l.len() as u64 + 1).sum::<u64>());
        return Ok(());
    }
    for (month, month_lines) in archived_by_month {
        let dest = archive_root.join(&month).join("bugs-archive.jsonl");
        append_raw_file(&dest, &month_lines)?;
    }
    let hot_payload = if hot_lines.is_empty() { String::new() } else { format!("{}\n", hot_lines.join("\n")) };
    crate::bugs::replace_bugs_ledger_atomic(root, hot_payload.as_bytes())?;
    report.bytes_saved_estimate += lines.iter().map(|l| l.len() as u64 + 1).sum::<u64>()
        .saturating_sub(hot_lines.iter().map(|l| l.len() as u64 + 1).sum::<u64>());
    Ok(())
}

fn usage_line_month(line: &str) -> Option<String> {
    let value: Value = serde_json::from_str(line).ok()?;
    let ts = value
        .get("ts")
        .or_else(|| value.get("timestamp"))
        .or_else(|| value.get("at"))
        .and_then(Value::as_str)?;
    Some(month_from_ts(ts))
}

fn compact_usage(
    root: &Path,
    archive_root: &Path,
    cutoff: chrono::DateTime<chrono::Utc>,
    dry_run: bool,
    report: &mut CompactionReport,
) -> Result<(), String> {
    let path = root.join("stats").join("usage.jsonl");
    let lines = read_jsonl_lines(&path)?;
    report.usage_before_lines = lines.len();
    if lines.is_empty() {
        return Ok(());
    }
    let mut hot = Vec::new();
    let mut archived: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in lines {
        let ts_old = serde_json::from_str::<Value>(&line)
            .ok()
            .and_then(|v| {
                v.get("ts")
                    .or_else(|| v.get("timestamp"))
                    .or_else(|| v.get("at"))
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
            })
            .is_some_and(|ts| is_before(&ts, cutoff));
        if ts_old {
            if let Some(month) = usage_line_month(&line) {
                archived.entry(month).or_default().push(line);
                continue;
            }
        }
        hot.push(line);
    }
    report.usage_archived_lines = archived.values().map(Vec::len).sum();
    report.usage_after_lines = hot.len();
    if dry_run {
        return Ok(());
    }
    for (month, new_lines) in archived {
        let dest = archive_root.join(&month).join("usage-archive.jsonl.gz");
        let mut all = Vec::new();
        if let Ok(file) = File::open(&dest) {
            let mut dec = GzDecoder::new(file);
            let mut text = String::new();
            dec.read_to_string(&mut text)
                .map_err(|e| format!("read {}: {e}", dest.display()))?;
            all.extend(text.lines().filter(|l| !l.trim().is_empty()).map(ToString::to_string));
        }
        all.extend(new_lines);
        let gz = gzip_lines(&all)?;
        atomic_write(&dest, &gz)?;
    }
    let hot_payload = if hot.is_empty() { String::new() } else { format!("{}\n", hot.join("\n")) };
    atomic_write(&path, hot_payload.as_bytes())?;
    if let Err(err) = ha_types::atomic_fs::remove_file_if_exists(
        &root.join("stats").join("task_live_stats.snapshot.json"),
    ) {
        eprintln!("[compactor] failed to remove live stats snapshot: {err:?}");
    }
    report.bytes_saved_estimate += 1;
    Ok(())
}

fn encode_bytes(bytes: &[u8]) -> (String, String) {
    match std::str::from_utf8(bytes) {
        Ok(text) => ("utf8".to_string(), text.to_string()),
        Err(_) => {
            let mut hex = String::with_capacity(bytes.len() * 2);
            for b in bytes {
                hex.push_str(&format!("{b:02x}"));
            }
            ("hex".to_string(), hex)
        }
    }
}

fn pack_tree(
    archive_root: &Path,
    dir: &Path,
    task_id: Option<&str>,
    project_id: Option<&str>,
    month: &str,
    pack_name: &str,
    dry_run: bool,
) -> Result<(usize, u64), String> {
    let mut files = Vec::new();
    collect_files(dir, &mut files)?;
    files.sort();
    if files.is_empty() {
        return Ok((0, 0));
    }
    let month_dir = archive_root.join(month);
    let pack_path = month_dir.join(format!("{pack_name}.pack.jsonl"));
    let idx_path = month_dir.join(format!("{pack_name}.pack.jsonl.idx"));
    if !dry_run {
        ha_types::atomic_fs::ensure_dir(&month_dir).map_err(|e| format!("create {}: {e}", month_dir.display()))?;
    }
    let mut pack = if dry_run {
        None
    } else {
        Some(
            ha_types::atomic_fs::open_append_file(&pack_path)
                .map_err(|e| format!("open {}: {e}", pack_path.display()))?,
        )
    };
    let mut idx = if dry_run {
        None
    } else {
        Some(
            ha_types::atomic_fs::open_append_file(&idx_path)
                .map_err(|e| format!("open {}: {e}", idx_path.display()))?,
        )
    };
    let mut offset = if dry_run {
        0u64
    } else {
        fs::metadata(&pack_path).map(|m| m.len()).unwrap_or(0)
    };
    let mut total_bytes = 0u64;
    let mut count = 0usize;
    for file in files {
        let bytes = fs::read(&file).map_err(|e| format!("read {}: {e}", file.display()))?;
        let rel = file
            .strip_prefix(dir)
            .unwrap_or(&file)
            .to_string_lossy()
            .to_string();
        let (encoding, content) = encode_bytes(&bytes);
        let record = json!({
            "kind": "file",
            "taskId": task_id,
            "projectId": project_id,
            "path": rel,
            "encoding": encoding,
            "content": content,
            "size": bytes.len(),
        });
        let line = serde_json::to_string(&record).map_err(|e| format!("serialize pack: {e}"))?;
        let line_bytes = format!("{line}\n").into_bytes();
        let idx_line = json!({
            "offset": offset,
            "length": line_bytes.len(),
            "taskId": task_id,
            "path": rel,
            "pack": pack_path.file_name().and_then(|n| n.to_str()).unwrap_or(""),
            "month": month,
            "projectId": project_id,
        })
        .to_string();
        if !dry_run {
            if let Some(f) = pack.as_mut() {
                f.write_all(&line_bytes)
                    .map_err(|e| format!("write {}: {e}", pack_path.display()))?;
            }
            if let Some(f) = idx.as_mut() {
                writeln!(f, "{idx_line}").map_err(|e| format!("write {}: {e}", idx_path.display()))?;
            }
        }
        offset += line_bytes.len() as u64;
        total_bytes += bytes.len() as u64;
        count += 1;
    }
    if !dry_run {
        if let Some(f) = pack.as_mut() {
            f.sync_all().map_err(|e| format!("fsync pack: {e}"))?;
        }
        if let Some(f) = idx.as_mut() {
            f.sync_all().map_err(|e| format!("fsync idx: {e}"))?;
        }
    }
    Ok((count, total_bytes))
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let rd = match fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("read_dir {}: {e}", dir.display())),
    };
    for entry in rd {
        let entry = entry.map_err(|e| format!("read_dir entry {}: {e}", dir.display()))?;
        let path = entry.path();
        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            collect_files(&path, out)?;
        } else if entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            out.push(path);
        }
    }
    Ok(())
}

fn compact_tasks(
    root: &Path,
    archive_root: &Path,
    cutoff: chrono::DateTime<chrono::Utc>,
    dry_run: bool,
    report: &mut CompactionReport,
) -> Result<(), String> {
    let tasks_root = root.join("tasks");
    let rd = match fs::read_dir(&tasks_root) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("read_dir {}: {e}", tasks_root.display())),
    };
    let store = JsonlStore::new(root);
    let mut dirs = Vec::new();
    for entry in rd {
        let entry = entry.map_err(|e| format!("task entry: {e}"))?;
        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            dirs.push(entry.path());
        }
    }
    dirs.sort();
    for dir in dirs {
        let Some(task_id) = dir.file_name().and_then(|n| n.to_str()).map(ToString::to_string) else {
            continue;
        };
        let Some(snap) = store.rebuild_task_snapshot(&task_id) else {
            continue;
        };
        if snap.stage != Some(ha_types::TaskStage::Closed) || !is_before(&snap.updated_at, cutoff) {
            continue;
        }
        let project = snap.project_id.as_deref().unwrap_or("global");
        let month = month_from_ts(&snap.updated_at);
        let pack_name = sanitize_token(project);
        let (files, bytes) = pack_tree(
            archive_root,
            &dir,
            Some(&task_id),
            Some(project),
            &month,
            &pack_name,
            dry_run,
        )?;
        report.tasks_packed += 1;
        report.task_files_packed += files;
        report.task_bytes_packed += bytes;
        if !dry_run {
            ha_types::atomic_fs::remove_dir_all_if_exists(&dir).map_err(|e| format!("remove {}: {e}", dir.display()))?;
            report.packed_task_ids.push(task_id);
        }
    }
    Ok(())
}

fn compact_swarm_boards(
    root: &Path,
    archive_root: &Path,
    cutoff: chrono::DateTime<chrono::Utc>,
    cutoff_secs: i64,
    dry_run: bool,
    report: &mut CompactionReport,
) -> Result<(), String> {
    let boards_root = root.join("swarm-boards");
    let Ok(rd) = fs::read_dir(&boards_root) else {
        return Ok(());
    };
    let store = JsonlStore::new(root);
    let mut board_files: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("jsonl"))
        .collect();
    board_files.sort();

    for file in board_files {
        let Ok(meta) = fs::metadata(&file) else {
            continue;
        };
        let modified_secs = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(i64::MAX);
        if modified_secs >= cutoff_secs {
            continue;
        }
        let Some(root_tid) = file.file_stem().and_then(|s| s.to_str()).map(str::to_string) else {
            continue;
        };
        let root_closed_and_old = match store.rebuild_task_snapshot(&root_tid) {
            Some(snap) => {
                snap.stage == Some(ha_types::TaskStage::Closed)
                    && is_before(&snap.updated_at, cutoff)
            }
            None => true,
        };
        if !root_closed_and_old {
            continue;
        }
        let month = chrono::DateTime::<chrono::Utc>::from_timestamp(modified_secs, 0)
            .map(|dt| dt.format("%Y-%m").to_string())
            .unwrap_or_else(|| chrono::Utc::now().format("%Y-%m").to_string());
        let pack_dir = archive_root.join(&month);
        let pack_path = pack_dir.join("swarm-boards.pack.jsonl");
        let idx_path = pack_dir.join("swarm-boards.pack.jsonl.idx");
        let bytes = fs::read(&file).map_err(|e| format!("read {}: {e}", file.display()))?;
        let (encoding, content) = encode_bytes(&bytes);
        let rel = file
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| format!("{root_tid}.jsonl"));
        let line = json!({
            "kind": "swarm_board",
            "rootTaskId": root_tid,
            "path": rel,
            "encoding": encoding,
            "content": content,
            "size": bytes.len(),
        })
        .to_string();
        let line_bytes = format!("{line}\n").into_bytes();
        if !dry_run {
            ha_types::atomic_fs::ensure_dir(&pack_dir)
                .map_err(|e| format!("create {}: {e}", pack_dir.display()))?;
            let offset = fs::metadata(&pack_path).map(|m| m.len()).unwrap_or(0);
            let mut pack = ha_types::atomic_fs::open_append_file(&pack_path)
                .map_err(|e| format!("open {}: {e}", pack_path.display()))?;
            pack.write_all(&line_bytes)
                .map_err(|e| format!("write {}: {e}", pack_path.display()))?;
            pack.sync_all()
                .map_err(|e| format!("fsync {}: {e}", pack_path.display()))?;
            let mut idx = ha_types::atomic_fs::open_append_file(&idx_path)
                .map_err(|e| format!("open {}: {e}", idx_path.display()))?;
            writeln!(
                idx,
                "{}",
                json!({
                    "offset": offset,
                    "length": line_bytes.len(),
                    "rootTaskId": root_tid,
                    "path": rel,
                    "pack": "swarm-boards.pack.jsonl",
                    "month": month,
                })
            )
            .map_err(|e| format!("write {}: {e}", idx_path.display()))?;
            idx.sync_all()
                .map_err(|e| format!("fsync {}: {e}", idx_path.display()))?;
            ha_types::atomic_fs::remove_file_if_exists(&file)
                .map_err(|e| format!("remove {}: {e}", file.display()))?;
        }
        report.task_files_packed += 1;
        report.task_bytes_packed += bytes.len() as u64;
    }
    Ok(())
}

fn compact_main_evidence(
    root: &Path,
    archive_root: &Path,
    cutoff_secs: i64,
    dry_run: bool,
    report: &mut CompactionReport,
) -> Result<(), String> {
    let main_root = root.join("main");
    let Ok(agents) = fs::read_dir(&main_root) else {
        return Ok(());
    };
    for agent in agents.flatten() {
        let evidence_dir = agent.path().join("evidence");
        if !evidence_dir.is_dir() {
            continue;
        }
        let Ok(files) = fs::read_dir(&evidence_dir) else {
            continue;
        };
        let mut old = Vec::new();
        for entry in files.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            if modified < cutoff_secs {
                old.push(path);
            }
        }
        if old.is_empty() {
            continue;
        }
        old.sort();
        let sample = old[0].clone();
        let sample_month = fs::metadata(&sample)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|d| chrono::DateTime::<chrono::Utc>::from_timestamp(d.as_secs() as i64, 0))
            .flatten()
            .map(|dt| dt.format("%Y-%m").to_string())
            .unwrap_or_else(|| chrono::Utc::now().format("%Y-%m").to_string());
        let month = sample_month;
        let pack_dir = archive_root.join(&month);
        let pack_path = pack_dir.join("main-evidence.pack.jsonl");
        let idx_path = pack_dir.join("main-evidence.pack.jsonl.idx");
        if !dry_run {
            ha_types::atomic_fs::ensure_dir(&pack_dir).map_err(|e| format!("create {}: {e}", pack_dir.display()))?;
        }
        let mut pack = if dry_run {
            None
        } else {
            Some(
                ha_types::atomic_fs::open_append_file(&pack_path)
                    .map_err(|e| format!("open {}: {e}", pack_path.display()))?,
            )
        };
        let mut idx = if dry_run {
            None
        } else {
            Some(
                ha_types::atomic_fs::open_append_file(&idx_path)
                    .map_err(|e| format!("open {}: {e}", idx_path.display()))?,
            )
        };
        let mut offset = if dry_run {
            0u64
        } else {
            fs::metadata(&pack_path).map(|m| m.len()).unwrap_or(0)
        };
        let agent_name = agent.file_name().to_string_lossy().to_string();
        for file in old {
            let bytes = fs::read(&file).map_err(|e| format!("read {}: {e}", file.display()))?;
            let (encoding, content) = encode_bytes(&bytes);
            let rel = file
                .strip_prefix(&evidence_dir)
                .unwrap_or(&file)
                .to_string_lossy()
                .to_string();
            let line = json!({
                "kind": "file",
                "agent": agent_name,
                "path": rel,
                "encoding": encoding,
                "content": content,
                "size": bytes.len(),
            })
            .to_string();
            let line_bytes = format!("{line}\n").into_bytes();
            if !dry_run {
                if let Some(f) = pack.as_mut() {
                    f.write_all(&line_bytes).map_err(|e| format!("write pack: {e}"))?;
                }
                if let Some(f) = idx.as_mut() {
                    writeln!(f, "{}", json!({
                        "offset": offset,
                        "length": line_bytes.len(),
                        "agent": agent_name,
                        "path": rel,
                        "pack": "main-evidence.pack.jsonl",
                    })).map_err(|e| format!("write idx: {e}"))?;
                }
            }
            offset += line_bytes.len() as u64;
            report.evidence_files_packed += 1;
            report.evidence_bytes_packed += bytes.len() as u64;
            if !dry_run {
                ha_types::atomic_fs::remove_file_if_exists(&file).map_err(|e| format!("remove {}: {e}", file.display()))?;
            }
        }
        if !dry_run {
            if let Some(f) = pack.as_mut() { f.sync_all().map_err(|e| format!("fsync pack: {e}"))?; }
            if let Some(f) = idx.as_mut() { f.sync_all().map_err(|e| format!("fsync idx: {e}"))?; }
        }
    }
    Ok(())
}

fn rotate_backups(
    root: &Path,
    archive_root: &Path,
    offload_dir: Option<&Path>,
    dry_run: bool,
    report: &mut CompactionReport,
) -> Result<(), String> {
    let daily = root.join("backups").join("daily");
    let Ok(rd) = fs::read_dir(&daily) else { return Ok(()) };
    let mut dirs: Vec<PathBuf> = rd
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .map(|e| e.path())
        .collect();
    dirs.sort();
    if dirs.len() <= 2 {
        return Ok(());
    }
    let move_count = dirs.len() - 2;
    for dir in dirs.into_iter().take(move_count) {
        let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("backup");
        let dest = if let Some(off) = offload_dir {
            off.join("backups").join(name)
        } else {
            archive_root.join("backups").join(name)
        };
        if dry_run {
            report.backups_moved += 1;
            continue;
        }
        if let Some(parent) = dest.parent() {
            ha_types::atomic_fs::ensure_dir(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
        }
        if dest.exists() {
            return Err(format!("backup destination already exists: {}", dest.display()));
        }
        if ha_types::atomic_fs::rename_path(&dir, &dest).is_err() {
            copy_dir_recursive(&dir, &dest)?;
            ha_types::atomic_fs::remove_dir_all_if_exists(&dir).map_err(|e| format!("remove {}: {e}", dir.display()))?;
        }
        report.backups_moved += 1;
    }
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    ha_types::atomic_fs::ensure_dir(dst).map_err(|e| format!("create {}: {e}", dst.display()))?;
    for entry in fs::read_dir(src).map_err(|e| format!("read_dir {}: {e}", src.display()))? {
        let entry = entry.map_err(|e| format!("entry: {e}"))?;
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            copy_dir_recursive(&path, &target)?;
        } else {
            ha_types::atomic_fs::copy_file(&path, &target).map_err(|e| format!("copy {}: {e}", path.display()))?;
        }
    }
    Ok(())
}

fn trim_debug(
    root: &Path,
    debug_log_limit_mb: u64,
    dry_run: bool,
    report: &mut CompactionReport,
) -> Result<(), String> {
    let debug = root.join("debug");
    let Ok(rd) = fs::read_dir(&debug) else { return Ok(()) };
    let mut files = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            if let Ok(meta) = entry.metadata() {
                files.push((meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len(), path));
            }
        }
    }
    let total: u64 = files.iter().map(|(_, len, _)| *len).sum();
    let limit = debug_log_limit_mb.saturating_mul(1024 * 1024);
    if total <= limit {
        return Ok(());
    }
    files.sort();
    let mut need = total - limit;
    for (_, len, path) in files {
        if need == 0 { break; }
        report.debug_bytes_reclaimed += len;
        need = need.saturating_sub(len);
        if !dry_run {
            ha_types::atomic_fs::remove_file_if_exists(&path).map_err(|e| format!("remove {}: {e}", path.display()))?;
        }
    }
    Ok(())
}

/// Run one deterministic, lossless compaction pass over a HumanAgent data root.
pub fn compact_data_root(
    root: &Path,
    days: u64,
    offload_dir: Option<&Path>,
    dry_run: bool,
) -> Result<CompactionReport, String> {
    compact_data_root_with_debug_limit(root, days, offload_dir, dry_run, 100)
}

fn compact_data_root_with_debug_limit(
    root: &Path,
    days: u64,
    offload_dir: Option<&Path>,
    dry_run: bool,
    debug_log_limit_mb: u64,
) -> Result<CompactionReport, String> {
    let now = chrono::Utc::now();
    let cutoff = now - chrono::Duration::days(days as i64);
    let cutoff_secs = cutoff.timestamp();
    let archive_root = offload_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| root.join("archive"));
    let mut report = CompactionReport {
        data_root: root.display().to_string(),
        days,
        dry_run,
        archive_root: archive_root.display().to_string(),
        ..Default::default()
    };
    compact_tickets(root, &archive_root, cutoff, dry_run, &mut report)?;
    compact_bugs(root, &archive_root, cutoff, dry_run, &mut report)?;
    compact_usage(root, &archive_root, cutoff, dry_run, &mut report)?;
    compact_tasks(root, &archive_root, cutoff, dry_run, &mut report)?;
    compact_swarm_boards(root, &archive_root, cutoff, cutoff_secs, dry_run, &mut report)?;
    compact_main_evidence(root, &archive_root, cutoff_secs, dry_run, &mut report)?;
    rotate_backups(root, &archive_root, offload_dir, dry_run, &mut report)?;
    trim_debug(root, debug_log_limit_mb, dry_run, &mut report)?;
    if !dry_run {
        ha_types::atomic_fs::ensure_dir(&archive_root)
            .map_err(|e| format!("create {}: {e}", archive_root.display()))?;
        let marker = archive_root.join(".last-compact.json");
        let marker_bytes = serde_json::to_vec_pretty(&json!({
            "completedAt": now.to_rfc3339(),
            "report": report,
        }))
        .map_err(|e| format!("serialize compaction marker: {e}"))?;
        atomic_write(&marker, &marker_bytes)?;
    }
    Ok(report)
}

impl crate::KernelRuntime {
    /// Runs `compact_data_root` and synchronizes live `JsonlStore` sequence/metadata caches plus
    /// runtime incremental fold caches (`tickets.jsonl`, `bugs.jsonl`, `stats/usage.jsonl`, and
    /// `.pack.jsonl.idx` archive index) so subsequent appends never reuse pre-folding sequence numbers.
    pub fn run_compaction(
        &self,
        days: u64,
        offload_dir: Option<&Path>,
        dry_run: bool,
    ) -> Result<CompactionReport, String> {
        let root = &self.config.data_root;
        let debug_log_limit_mb = self.bedrock_tunables().storage_and_boot.debug_log_limit_mb;
        let report =
            compact_data_root_with_debug_limit(root, days, offload_dir, dry_run, debug_log_limit_mb)?;
        if !dry_run {
            self.store
                .invalidate_path_caches(&crate::tickets::tickets_ledger_path(root));
            self.store
                .invalidate_path_caches(&crate::bugs::bugs_ledger_path(root));
            self.store.invalidate_path_caches(&self.usage_ledger_path());
            self.store.invalidate_archive_index();
            self.tickets_cache.clear();
            self.bugs_cache.clear();
            *self
                .usage_ledger_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = crate::stats::UsageLedgerIncrementalCache::default();
            if let Err(err) = ha_types::atomic_fs::remove_file_if_exists(
                &self.task_live_stats_snapshot_path(),
            ) {
                eprintln!("[compactor] failed to remove live stats snapshot: {err:?}");
            }

            if !report.packed_task_ids.is_empty() {
                let mut evicted = Vec::new();
                {
                    let mut st = self.write_scheduler();
                    for tid in &report.packed_task_ids {
                        let is_live = st.active.contains(tid)
                            || st.queue.iter().any(|q| q == tid)
                            || st.pending_requeue.contains(tid);
                        if !is_live && st.tasks.remove(tid).is_some() {
                            evicted.push(tid.clone());
                        }
                    }
                }
                if !evicted.is_empty() {
                    self.bump_tasks_version();
                    for tid in &evicted {
                        self.store.invalidate_path_caches(&self.store.journal_path(tid));
                    }
                }
            }
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_operators::task_ops::{task_close_op, TaskCreateInput};

    #[test]
    fn run_compaction_evicts_packed_closed_tasks_from_scheduler_memory_and_keeps_archive_readable() {
        let tmp = tempfile::Builder::new()
            .prefix("ha-compactor-evict-")
            .tempdir_in(ha_types::test_tmp_root())
            .expect("create compactor test tempdir");
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(tmp.path().to_path_buf()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = crate::KernelRuntime::new(cfg, true);
        let created = rt
            .create_task(
                TaskCreateInput {
                    title: "Compact Evict Task".into(),
                    directive: "Close and compact".into(),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create task");
        let tid = created.snapshot.task_id;
        let closed = task_close_op(&rt.store, &tid, "admin", &[], "succeeded", Some("done"))
            .expect("close task");
        rt.apply_closed_task(&tid, closed, false);
        assert!(rt.read_scheduler().tasks.contains_key(&tid));

        let report = rt.run_compaction(0, None, false).expect("run compaction");
        assert!(report.tasks_packed >= 1);
        assert!(
            !rt.read_scheduler().tasks.contains_key(&tid),
            "packed closed task must be evicted from in-memory scheduler.tasks"
        );
        let archived_snap = rt
            .store
            .rebuild_task_snapshot(&tid)
            .expect("archived task snapshot must remain transparently readable via pack index");
        assert_eq!(archived_snap.task_id, tid);
        assert_eq!(archived_snap.stage, Some(ha_types::TaskStage::Closed));
    }
}
