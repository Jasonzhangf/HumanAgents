//! Real workspace snapshots shared by every tool backend that can change files.
//! The original execution paths (shell tools and the AGY subprocess) both compare a
//! before/after snapshot of the same write scope, so delivery-source records come from
//! observed filesystem state rather than backend self-reports.
use super::{fs_sandbox::text_diff, ToolContext};
use ha_types::{FileChangeRecord, SandboxConfig};
use std::{
    collections::{hash_map::DefaultHasher, BTreeMap, BTreeSet},
    fs,
    hash::Hasher,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

pub const SNAPSHOT_CANCELLED_ERR: &str = "snapshot cancelled: task aborted";

#[inline]
fn check_snapshot_cancelled(cancel: Option<&AtomicBool>) -> Result<(), String> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(SNAPSHOT_CANCELLED_ERR.to_string());
    }
    Ok(())
}

const SNAPSHOT_STREAM_BUF_BYTES: usize = 64 * 1024;
const MAX_PREVIEW_FILE_BYTES: u64 = 64 * 1024;
const MAX_SNAPSHOT_PREVIEW_TOTAL_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotIoErrorDisposition {
    SkipVanished,
    FailClosed,
}

#[derive(Clone, Copy)]
struct SnapshotIoErrorRule {
    id: &'static str,
    is_not_found: bool,
    disposition: SnapshotIoErrorDisposition,
}

// @table:decisions object=SnapshotIoError module=shell_snapshot
// Mutually-exclusive partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
const SNAPSHOT_IO_ERROR_DISPOSITION_TABLE: &[SnapshotIoErrorRule] = &[
    SnapshotIoErrorRule {
        id: "vanished_not_found",
        is_not_found: true,
        disposition: SnapshotIoErrorDisposition::SkipVanished,
    },
    SnapshotIoErrorRule {
        id: "unexpected_io_error",
        is_not_found: false,
        disposition: SnapshotIoErrorDisposition::FailClosed,
    },
];

pub fn evaluate_snapshot_io_error(kind: std::io::ErrorKind) -> SnapshotIoErrorDisposition {
    let is_not_found = kind == std::io::ErrorKind::NotFound;
    let rule = appsdk_table_engine::find_rule(SNAPSHOT_IO_ERROR_DISPOSITION_TABLE, |r| {
        r.is_not_found == is_not_found
    })
    .expect("SNAPSHOT_IO_ERROR_DISPOSITION_TABLE unique")
    .expect("SNAPSHOT_IO_ERROR_DISPOSITION_TABLE total");
    let _ = rule.id;
    rule.disposition
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellSnapshotMode {
    SkipRuntimeDataRoot,
    SnapshotBeforeAfter,
}

#[derive(Clone, Copy)]
struct ShellSnapshotModeRule {
    id: &'static str,
    is_runtime_data_root: bool,
    mode: ShellSnapshotMode,
}

// @table:decisions object=ShellSnapshotMode module=shell_snapshot
// Mutually-exclusive partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
const SHELL_SNAPSHOT_MODE_TABLE: &[ShellSnapshotModeRule] = &[
    ShellSnapshotModeRule {
        id: "skip_daemon_data_root",
        is_runtime_data_root: true,
        mode: ShellSnapshotMode::SkipRuntimeDataRoot,
    },
    ShellSnapshotModeRule {
        id: "snapshot_project_workspace",
        is_runtime_data_root: false,
        mode: ShellSnapshotMode::SnapshotBeforeAfter,
    },
];

pub fn evaluate_shell_snapshot_mode(is_runtime_data_root: bool) -> ShellSnapshotMode {
    let rule = appsdk_table_engine::find_rule(SHELL_SNAPSHOT_MODE_TABLE, |r| {
        r.is_runtime_data_root == is_runtime_data_root
    })
    .expect("SHELL_SNAPSHOT_MODE_TABLE unique")
    .expect("SHELL_SNAPSHOT_MODE_TABLE total");
    let _ = rule.id;
    rule.mode
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSnapshotEntry {
    pub len: u64,
    pub sig: [u64; 2],
    pub text_preview: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspaceSnapshot {
    entries: BTreeMap<PathBuf, FileSnapshotEntry>,
    preview_bytes: usize,
}

impl WorkspaceSnapshot {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains_key(&self, path: &Path) -> bool {
        self.entries.contains_key(path)
    }

    pub fn keys(&self) -> impl Iterator<Item = &PathBuf> {
        self.entries.keys()
    }

    pub fn get(&self, path: &Path) -> Option<&FileSnapshotEntry> {
        self.entries.get(path)
    }

    pub fn preview_bytes(&self) -> usize {
        self.preview_bytes
    }

    fn insert_entry(&mut self, path: PathBuf, entry: FileSnapshotEntry) {
        if let Some(ref preview) = entry.text_preview {
            self.preview_bytes = self.preview_bytes.saturating_add(preview.len());
        }
        if let Some(prev) = self.entries.insert(path, entry) {
            if let Some(ref preview) = prev.text_preview {
                self.preview_bytes = self.preview_bytes.saturating_sub(preview.len());
            }
        }
    }

    #[cfg(test)]
    pub fn fingerprint_bytes(bytes: &[u8], allow_preview: bool) -> FileSnapshotEntry {
        let mut h1 = DefaultHasher::new();
        let mut h2 = DefaultHasher::new();
        h1.write(b"ha-snap-v1-a");
        h2.write(b"ha-snap-v1-b");
        h1.write(bytes);
        h2.write(bytes);
        let len = bytes.len() as u64;
        h1.write_u64(len);
        h2.write_u64(len ^ 0x9e37_79b9_7f4a_7c15);
        let text_preview = if allow_preview && len <= MAX_PREVIEW_FILE_BYTES {
            std::str::from_utf8(bytes).ok().map(ToString::to_string)
        } else {
            None
        };
        FileSnapshotEntry {
            len,
            sig: [h1.finish(), h2.finish()],
            text_preview,
        }
    }

    #[cfg(test)]
    pub fn from_bytes<I>(iter: I) -> Self
    where
        I: IntoIterator<Item = (PathBuf, Vec<u8>)>,
    {
        let mut snap = Self::new();
        for (path, bytes) in iter {
            let allow = snap.preview_bytes < MAX_SNAPSHOT_PREVIEW_TOTAL_BYTES;
            let entry = Self::fingerprint_bytes(&bytes, allow);
            snap.insert_entry(path, entry);
        }
        snap
    }
}

#[cfg(test)]
fn fingerprint_file(
    path: &Path,
    read_buf: &mut Vec<u8>,
    max_preview_bytes: usize,
) -> Result<Option<FileSnapshotEntry>, String> {
    fingerprint_file_cancellable(path, read_buf, max_preview_bytes, None)
}

fn fingerprint_file_cancellable(
    path: &Path,
    read_buf: &mut Vec<u8>,
    max_preview_bytes: usize,
    cancel: Option<&AtomicBool>,
) -> Result<Option<FileSnapshotEntry>, String> {
    check_snapshot_cancelled(cancel)?;
    let mut file = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) => match evaluate_snapshot_io_error(e.kind()) {
            SnapshotIoErrorDisposition::SkipVanished => return Ok(None),
            SnapshotIoErrorDisposition::FailClosed => {
                return Err(format!("snapshot read {}: {e}", path.display()));
            }
        },
    };
    if read_buf.len() < SNAPSHOT_STREAM_BUF_BYTES {
        read_buf.resize(SNAPSHOT_STREAM_BUF_BYTES, 0);
    }
    let meta_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let preview_limit = MAX_PREVIEW_FILE_BYTES.min(max_preview_bytes as u64);
    let mut preview_buf = if preview_limit > 0 && meta_len <= preview_limit {
        Some(Vec::with_capacity(meta_len as usize))
    } else {
        None
    };

    let mut h1 = DefaultHasher::new();
    let mut h2 = DefaultHasher::new();
    h1.write(b"ha-snap-v1-a");
    h2.write(b"ha-snap-v1-b");

    let mut total_len: u64 = 0;
    loop {
        check_snapshot_cancelled(cancel)?;
        let n = match file.read(read_buf.as_mut_slice()) {
            Ok(n) => n,
            Err(e) => match evaluate_snapshot_io_error(e.kind()) {
                SnapshotIoErrorDisposition::SkipVanished => return Ok(None),
                SnapshotIoErrorDisposition::FailClosed => {
                    return Err(format!("snapshot read {}: {e}", path.display()));
                }
            },
        };
        if n == 0 {
            break;
        }
        let chunk = &read_buf[..n];
        h1.write(chunk);
        h2.write(chunk);
        total_len = total_len.saturating_add(n as u64);
        if let Some(ref mut pbuf) = preview_buf {
            if total_len <= preview_limit {
                pbuf.extend_from_slice(chunk);
            } else {
                preview_buf = None;
            }
        }
    }
    h1.write_u64(total_len);
    h2.write_u64(total_len ^ 0x9e37_79b9_7f4a_7c15);
    let text_preview = preview_buf.and_then(|bytes| String::from_utf8(bytes).ok());
    Ok(Some(FileSnapshotEntry {
        len: total_len,
        sig: [h1.finish(), h2.finish()],
        text_preview,
    }))
}

/// Captures streaming content fingerprints (and bounded small-text previews) for every regular
/// file inside the write scope of one workspace.
/// Excluded path components come from the shared `delivery_path_included` table.
pub fn snapshot_workspace(
    root: &Path,
    sandbox: &SandboxConfig,
) -> Result<WorkspaceSnapshot, String> {
    snapshot_workspace_cancellable(root, sandbox, None)
}

pub fn snapshot_workspace_cancellable(
    root: &Path,
    sandbox: &SandboxConfig,
    cancel: Option<&AtomicBool>,
) -> Result<WorkspaceSnapshot, String> {
    check_snapshot_cancelled(cancel)?;
    let root = fs::canonicalize(root)
        .map_err(|e| format!("snapshot workspace {}: {e}", root.display()))?;
    let scope = super::fs_sandbox::resolve_write_scope(&root, sandbox)?;
    let roots = if scope.restricted.is_empty() { vec![root.clone()] } else { scope.restricted.clone() };
    let mut out = WorkspaceSnapshot::new();
    let mut read_buf = vec![0u8; SNAPSHOT_STREAM_BUF_BYTES];
    for scan in &roots {
        check_snapshot_cancelled(cancel)?;
        if roots.iter().any(|other| other != scan && scan.starts_with(other)) { continue; }
        if scope.protected.iter().any(|p| scan.starts_with(p)) { continue; }
        match fs::metadata(scan) {
            Ok(meta) if meta.is_dir() => visit(
                &root,
                scan,
                &scope.restricted,
                &scope.protected,
                &mut read_buf,
                &mut out,
                cancel,
            )?,
            Ok(meta) if meta.is_file() => {
                let name = scan.strip_prefix(&root).unwrap_or(scan);
                if ha_types::delivery_path_included(name) {
                    let remaining_preview =
                        MAX_SNAPSHOT_PREVIEW_TOTAL_BYTES.saturating_sub(out.preview_bytes());
                    if let Some(entry) =
                        fingerprint_file_cancellable(scan, &mut read_buf, remaining_preview, cancel)?
                    {
                        out.insert_entry(name.to_path_buf(), entry);
                    }
                }
            }
            Ok(_) => return Err(format!("snapshot scope is not a regular file or directory: {}", scan.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(format!("snapshot scope {}: {e}", scan.display())),
        }
    }
    Ok(out)
}

pub async fn snapshot_workspace_async(
    root: PathBuf,
    sandbox: SandboxConfig,
    mut abort_rx: Option<&mut tokio::sync::watch::Receiver<bool>>,
) -> Result<WorkspaceSnapshot, String> {
    if abort_rx.as_deref().is_some_and(|rx| *rx.borrow()) {
        return Err(SNAPSHOT_CANCELLED_ERR.to_string());
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_for_thread = Arc::clone(&cancel);
    let mut handle = tokio::task::spawn_blocking(move || {
        snapshot_workspace_cancellable(&root, &sandbox, Some(&cancel_for_thread))
    });
    let wait_abort = async {
        if let Some(rx) = abort_rx.as_mut() {
            while !*rx.borrow() {
                if rx.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        } else {
            std::future::pending::<()>().await;
        }
    };
    tokio::select! {
        biased;
        _ = wait_abort => {
            cancel.store(true, Ordering::Relaxed);
            Err(SNAPSHOT_CANCELLED_ERR.to_string())
        }
        res = &mut handle => {
            res.map_err(|e| format!("snapshot blocking task failed: {e}"))?
        }
    }
}

pub fn snapshot_ctx(ctx: &ToolContext<'_>) -> Result<WorkspaceSnapshot, String> {
    snapshot_workspace(ctx.workspace_root, ctx.sandbox)
}

fn visit(
    root: &Path,
    dir: &Path,
    restricted: &[PathBuf],
    protected: &[PathBuf],
    read_buf: &mut Vec<u8>,
    out: &mut WorkspaceSnapshot,
    cancel: Option<&AtomicBool>,
) -> Result<(), String> {
    check_snapshot_cancelled(cancel)?;
    let entries = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => match evaluate_snapshot_io_error(e.kind()) {
            SnapshotIoErrorDisposition::SkipVanished => return Ok(()),
            SnapshotIoErrorDisposition::FailClosed => {
                return Err(format!("snapshot directory {}: {e}", dir.display()));
            }
        },
    };
    for entry in entries {
        check_snapshot_cancelled(cancel)?;
        let entry = match entry {
            Ok(ent) => ent,
            Err(e) => match evaluate_snapshot_io_error(e.kind()) {
                SnapshotIoErrorDisposition::SkipVanished => continue,
                SnapshotIoErrorDisposition::FailClosed => {
                    return Err(format!("snapshot directory {}: {e}", dir.display()));
                }
            },
        };
        let p = entry.path();
        let rel = p.strip_prefix(root).unwrap_or(&p);
        if !ha_types::delivery_path_included(rel) {
            continue;
        }
        if protected.iter().any(|r| p.starts_with(r)) {
            continue;
        }
        if !restricted.is_empty()
            && !restricted
                .iter()
                .any(|r| p.starts_with(r) || r.starts_with(&p))
        {
            continue;
        }
        let kind = match entry.file_type() {
            Ok(ft) => ft,
            Err(e) => match evaluate_snapshot_io_error(e.kind()) {
                SnapshotIoErrorDisposition::SkipVanished => continue,
                SnapshotIoErrorDisposition::FailClosed => {
                    return Err(format!("snapshot type {}: {e}", p.display()));
                }
            },
        };
        if kind.is_dir() {
            visit(root, &p, restricted, protected, read_buf, out, cancel)?;
        } else if kind.is_file() {
            let remaining_preview =
                MAX_SNAPSHOT_PREVIEW_TOTAL_BYTES.saturating_sub(out.preview_bytes());
            if let Some(fp) =
                fingerprint_file_cancellable(&p, read_buf, remaining_preview, cancel)?
            {
                out.insert_entry(rel.to_path_buf(), fp);
            }
        }
    }
    Ok(())
}

pub fn byte_change_evidence(before: Option<&[u8]>, after: Option<&[u8]>) -> ha_types::ByteChangeEvidence {
    ha_types::ByteChangeEvidence { changed: before != after }
}

pub(super) fn byte_record(name: &str, before: Option<&[u8]>, after: Option<&[u8]>) -> FileChangeRecord {
    let old_bytes = before.unwrap_or_default();
    let new_bytes = after.unwrap_or_default();
    let mut record = match (
        std::str::from_utf8(old_bytes),
        std::str::from_utf8(new_bytes),
    ) {
        (Ok(old_text), Ok(new_text)) => text_diff(name, old_text, new_text),
        _ => FileChangeRecord {
            path: name.to_string(),
            added: if new_bytes.is_empty() { 0 } else { 1 },
            removed: if old_bytes.is_empty() { 0 } else { 1 },
            diff: None,
            byte_evidence: None,
        },
    };
    record.byte_evidence = (before != after).then(|| byte_change_evidence(before, after));
    record
}

/// Real differences between two snapshots of the same scope.
/// Text pairs keep the identical `build_line_diff` semantics used by the file tools;
/// binary pairs record the observed byte change without fabricating a text diff.
pub fn diff_snapshots(
    before: &WorkspaceSnapshot,
    after: &WorkspaceSnapshot,
) -> Result<Vec<FileChangeRecord>, String> {
    let paths: BTreeSet<&PathBuf> = before.keys().chain(after.keys()).collect();
    let mut records = Vec::new();
    for path in paths {
        let old = before.get(path);
        let new = after.get(path);
        let unchanged = match (old, new) {
            (None, None) => true,
            (Some(a), Some(b)) => a.len == b.len && a.sig == b.sig,
            _ => false,
        };
        if unchanged {
            continue;
        }
        let name = path
            .to_str()
            .ok_or_else(|| format!("snapshot non-UTF8 path: {}", path.display()))?;
        let old_text = match old {
            None => Some(""),
            Some(entry) => entry.text_preview.as_deref(),
        };
        let new_text = match new {
            None => Some(""),
            Some(entry) => entry.text_preview.as_deref(),
        };
        let mut record = match (old_text, new_text) {
            (Some(old_s), Some(new_s)) => text_diff(name, old_s, new_s),
            _ => FileChangeRecord {
                path: name.to_string(),
                added: if new.is_some_and(|e| e.len > 0) { 1 } else { 0 },
                removed: if old.is_some_and(|e| e.len > 0) { 1 } else { 0 },
                diff: None,
                byte_evidence: None,
            },
        };
        record.byte_evidence = Some(ha_types::ByteChangeEvidence { changed: true });
        records.push(record);
    }
    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::SandboxMode;

    fn fixture(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ha-snapshot-{tag}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    async fn execute(dir: &Path, sandbox: &SandboxConfig, name: &str, args: serde_json::Value) -> ha_types::ToolResult {
        super::super::run_tool_operator(&ToolContext { task_id: "test", agent_key: None, workspace_root: dir,
            logs_root: None, sandbox, is_runtime_data_root: false }, &ha_types::ToolCall { call_id: "test".into(), name: name.into(),
            arguments: serde_json::from_value(args).unwrap() }).await
    }

    #[tokio::test]
    async fn direct_binary_and_empty_writes() {
        let dir = std::env::current_dir().unwrap().join(format!("ha-direct-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("blob"), [255]).unwrap();
        for (path, content, old) in [("blob", "text", Some(&[255u8][..])), ("empty", "", None), ("empty", "", Some(&[][..]))] {
            let res = execute(&dir, &SandboxConfig::default(), "write_file", serde_json::json!({"path":path,"content":content})).await;
            assert!(res.ok, "{}", res.output);
            assert_eq!(fs::read(dir.join(path)).unwrap(), content.as_bytes());
            let changes = res.semantic.unwrap().file_changes;
            if old == Some(content.as_bytes()) {
                assert!(changes.iter().all(|c| c.byte_evidence.is_none()));
            } else {
                assert_eq!(changes.len(), 1);
                assert_eq!(changes[0].byte_evidence, Some(ha_types::ByteChangeEvidence { changed: true }));
                assert_eq!(changes[0].byte_evidence, Some(byte_change_evidence(old, Some(content.as_bytes()))));
                if path == "blob" { assert!(changes[0].diff.is_none()); }
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_authorized_sibling_and_protection() {
        let dir = fixture("sibling");
        let root = dir.join("ws");
        let sibling = dir.join("bound");
        fs::create_dir(&root).unwrap();
        fs::create_dir_all(sibling.join("private")).unwrap();
        std::os::unix::fs::symlink(&root, dir.join("alias")).unwrap();
        let sandbox = SandboxConfig { mode: SandboxMode::WorkspaceWrite,
            restricted_write_dirs: vec![root.display().to_string(), "../bound".into()],
            readonly_protected_dirs: vec!["../bound/private".into()], ..Default::default() };
        let result = execute(&dir.join("alias"), &sandbox, "exec_command", serde_json::json!({"command":"printf changed > ../bound/file"})).await;
        assert!(result.ok, "{}", result.output);
        let changes = result.semantic.unwrap().file_changes;
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path, sibling.join("file").canonicalize().unwrap().to_str().unwrap());
        let alias = dir.join("alias");
        let mut alias_scope = sandbox.clone();
        alias_scope.restricted_write_dirs = vec![alias.display().to_string()];
        let local = execute(&root, &alias_scope, "exec_command", serde_json::json!({"command":"printf local > local.txt"})).await;
        assert!(local.ok, "{}", local.output);
        assert_eq!(local.semantic.unwrap().file_changes[0].path, "local.txt");
        assert_eq!(fs::read(root.join("local.txt")).unwrap(), b"local");
        let bound_alias = dir.join("bound-alias");
        std::os::unix::fs::symlink(&sibling, &bound_alias).unwrap();
        let mut extra = sandbox.clone();
        extra.restricted_write_dirs.insert(0, "../bound-alias".into());
        let via_alias = execute(&root, &extra, "exec_command", serde_json::json!({"command":"printf alias > ../bound-alias/file"})).await;
        assert!(via_alias.ok, "{}", via_alias.output);
        assert_eq!(via_alias.semantic.unwrap().file_changes.len(), 1);
        assert_eq!(fs::read(sibling.join("file")).unwrap(), b"alias");
        let denied = execute(&root, &extra, "exec_command", serde_json::json!({"command":"printf denied > ../bound-alias/private/file"})).await;
        assert!(!denied.ok);
        extra.restricted_write_dirs = vec!["../bound-alias".into()];
        assert!(snapshot_workspace(&root, &extra).is_err());
        let blocked = execute(&root, &sandbox, "exec_command", serde_json::json!({"command":"printf denied > ../bound/private/file"})).await;
        assert!(!blocked.ok);
        assert!(!sibling.join("private/file").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shell_rejects_unverified_scope_before_spawn() {
        let dir = fixture("scope-errors");
        let root = dir.join("ws");
        fs::create_dir(&root).unwrap();
        fs::create_dir(dir.join("outside")).unwrap();
        std::os::unix::fs::symlink(dir.join("outside"), root.join("unbound")).unwrap();
        std::os::unix::fs::symlink(dir.join("missing"), root.join("broken")).unwrap();
        for item in ["unbound", "broken", "unbound/child", "missing/../private"] {
            let config = SandboxConfig { mode: SandboxMode::WorkspaceWrite,
                restricted_write_dirs: vec![item.into()], ..Default::default() };
            assert!(snapshot_workspace(&root, &config).is_err(), "{item}");
            let result = execute(&root, &config, "exec_command", serde_json::json!({"command":"printf ran"})).await;
            assert!(!result.ok, "{item}");
        }
        let config = SandboxConfig { mode: SandboxMode::WorkspaceWrite,
            readonly_protected_dirs: vec!["future/private".into()], ..Default::default() };
        snapshot_workspace(&root, &config).unwrap();
        fs::create_dir_all(root.join("future/private")).unwrap();
        fs::write(root.join("future/private/file"), "hidden").unwrap();
        assert!(snapshot_workspace(&root, &config).unwrap().is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn timed_out_shell_reports_unregistered_diff() {
        interrupted_write(false).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancelled_shell_reports_unregistered_diff() {
        interrupted_write(true).await;
    }

    #[cfg(unix)]
    async fn interrupted_write(cancel: bool) {
            let dir = fixture("interrupt");
            let sandbox = SandboxConfig::default();
            let ctx = ToolContext { task_id: "test", agent_key: None, workspace_root: &dir, logs_root: None, sandbox: &sandbox, is_runtime_data_root: false };
            let call = ha_types::ToolCall { call_id: "interrupt".into(), name: "exec_command".into(),
                arguments: serde_json::from_value(serde_json::json!({"command":"echo $$ > pid; sleep 30 & wait", "timeoutMs": if cancel { 5000 } else { 500 }})).unwrap() };
            let (tx, rx) = tokio::sync::watch::channel(false);
            let trigger = async {
                if cancel {
                    tokio::time::timeout(std::time::Duration::from_secs(3), async {
                        while !dir.join("pid").is_file() { tokio::time::sleep(std::time::Duration::from_millis(10)).await; }
                    }).await.unwrap();
                    tx.send(true).unwrap();
                }
            };
            let (result, ()) = tokio::join!(super::super::run_tool_operator_with_cancel(&ctx, &call, Some(rx), None), trigger);
            let pid = fs::read_to_string(dir.join("pid")).unwrap();
            let groups = std::process::Command::new("/bin/ps").args(["-axo", "pgid="]).output().unwrap();
            assert!(groups.status.success());
            let active = std::str::from_utf8(&groups.stdout).unwrap().lines().any(|line| line.trim() == pid.trim());
            eprintln!("cancel={cancel}, pgid={}, active={active}, error={}", pid.trim(), result.output);
            assert!(!active);
            assert!(!result.ok);
            assert!(result.output.contains(if cancel { "shell cancelled" } else { "shell timed out" }));
            let changes = result.semantic.unwrap().file_changes;
            fs::remove_dir_all(dir).unwrap();
            assert!(result.output.contains("File changes unregistered (uncertain stop)"), "{}", result.output);
            assert!(result.output.contains("descendant termination not provable"), "{}", result.output);
            assert!(changes.is_empty(), "an unprovable stop must never register a delivery source: {changes:?}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn timeout_reclaims_background_pipe_after_shell_exit() {
        let dir = fixture("orphan-pipe");
        let res = execute(&dir, &SandboxConfig::default(), "exec_command", serde_json::json!({
            "command":"sleep 30 & echo $! > pid; exit 0", "timeoutMs":300
        })).await;
        assert!(!res.ok);
        assert!(res.output.contains("shell timed out"), "{}", res.output);
        assert!(res.output.contains("File changes unregistered (uncertain stop)"), "{}", res.output);
        assert!(res.semantic.unwrap().file_changes.is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn newline_bytes_are_real_changes() {
        for (old, new) in [("alpha\nbeta", "alpha\nbeta\n"), ("alpha\nbeta\n", "alpha\nbeta"), ("alpha\r\nbeta\r\n", "alpha\nbeta\n")] {
            let before = WorkspaceSnapshot::from_bytes([(PathBuf::from("a.txt"), old.as_bytes().to_vec())]);
            let after = WorkspaceSnapshot::from_bytes([(PathBuf::from("a.txt"), new.as_bytes().to_vec())]);
            assert_eq!(diff_snapshots(&before, &after).unwrap().len(), 1, "{old:?} -> {new:?}");
        }
    }

    #[test]
    fn unsafe_scope_resolution_fails_closed() {
        let dir = fixture("scope-traversal");
        fs::create_dir_all(dir.join("private")).unwrap();
        fs::write(dir.join("private/secret"), "secret").unwrap();
        let sandbox = SandboxConfig { mode: SandboxMode::WorkspaceWrite,
            readonly_protected_dirs: vec!["missing/../private".into()], ..SandboxConfig::default() };
        assert!(snapshot_workspace(&dir, &sandbox).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn scope_symlinks_are_rejected_even_for_missing_descendants() {
        let dir = fixture("scope-link");
        fs::create_dir(dir.join("private")).unwrap();
        std::os::unix::fs::symlink(dir.join("private"), dir.join("alias")).unwrap();
        for scope in ["alias", "alias/missing"] {
            let sandbox = SandboxConfig { mode: SandboxMode::WorkspaceWrite,
                readonly_protected_dirs: vec![scope.into()], ..SandboxConfig::default() };
            assert!(snapshot_workspace(&dir, &sandbox).is_err(), "{scope}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn untouched_binary_files_are_captured_without_error() {
        let dir = fixture("binary");
        fs::write(dir.join("blob.bin"), [0xff, 0xfe, 0x00, 0x01]).unwrap();
        let sandbox = SandboxConfig {
            mode: SandboxMode::WorkspaceWrite,
            ..SandboxConfig::default()
        };
        let before = snapshot_workspace(&dir, &sandbox).unwrap();
        let after = snapshot_workspace(&dir, &sandbox).unwrap();
        let entry = before.get(Path::new("blob.bin")).unwrap();
        assert_eq!(entry.len, 4);
        assert!(entry.text_preview.is_none());
        assert!(diff_snapshots(&before, &after).unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn large_file_change_detected_without_retaining_full_bytes() {
        let dir = fixture("large-file");
        let mut payload = vec![b'a'; 128 * 1024];
        fs::write(dir.join("big.txt"), &payload).unwrap();
        let sandbox = SandboxConfig {
            mode: SandboxMode::WorkspaceWrite,
            ..SandboxConfig::default()
        };
        let before = snapshot_workspace(&dir, &sandbox).unwrap();
        let entry = before.get(Path::new("big.txt")).unwrap();
        assert_eq!(entry.len, 128 * 1024);
        assert!(entry.text_preview.is_none());

        payload[64 * 1024] = b'b';
        fs::write(dir.join("big.txt"), &payload).unwrap();
        let after = snapshot_workspace(&dir, &sandbox).unwrap();
        let changes = diff_snapshots(&before, &after).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path, "big.txt");
        assert!(changes[0].diff.is_none());
        assert_eq!(
            changes[0].byte_evidence,
            Some(ha_types::ByteChangeEvidence { changed: true })
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_preview_budget_is_hard_capped() {
        let dir = fixture("preview-cap");
        let chunk = "x".repeat(32 * 1024);
        // 160 * 32 KB = 5 MiB > 4 MiB MAX_SNAPSHOT_PREVIEW_TOTAL_BYTES
        for i in 0..160 {
            fs::write(dir.join(format!("f-{i:03}.txt")), &chunk).unwrap();
        }
        let sandbox = SandboxConfig {
            mode: SandboxMode::WorkspaceWrite,
            ..SandboxConfig::default()
        };
        let before = snapshot_workspace(&dir, &sandbox).unwrap();
        assert!(
            before.preview_bytes() <= MAX_SNAPSHOT_PREVIEW_TOTAL_BYTES,
            "preview_bytes={} exceeded cap {}",
            before.preview_bytes(),
            MAX_SNAPSHOT_PREVIEW_TOTAL_BYTES
        );
        // Modify the lexicographically last file (certainly uncached in preview)
        let mut modified = chunk.into_bytes();
        modified[100] = b'z';
        fs::write(dir.join("f-159.txt"), &modified).unwrap();
        let after = snapshot_workspace(&dir, &sandbox).unwrap();
        let changes = diff_snapshots(&before, &after).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path, "f-159.txt");
        assert_eq!(
            changes[0].byte_evidence,
            Some(ha_types::ByteChangeEvidence { changed: true })
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn worktrees_directory_is_excluded_from_snapshot() {
        let dir = fixture("worktrees-excl");
        fs::create_dir_all(dir.join(".worktrees/branch-a/crates")).unwrap();
        fs::write(dir.join(".worktrees/branch-a/crates/a.rs"), "pub fn a() {}\n").unwrap();
        fs::write(dir.join("lib.rs"), "pub fn root() {}\n").unwrap();
        let sandbox = SandboxConfig {
            mode: SandboxMode::WorkspaceWrite,
            ..SandboxConfig::default()
        };
        let before = snapshot_workspace(&dir, &sandbox).unwrap();
        assert!(!before.contains_key(Path::new(".worktrees/branch-a/crates/a.rs")));
        assert!(before.contains_key(Path::new("lib.rs")));
        fs::write(dir.join(".worktrees/branch-a/crates/a.rs"), "pub fn b() {}\n").unwrap();
        let after = snapshot_workspace(&dir, &sandbox).unwrap();
        assert!(diff_snapshots(&before, &after).unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn real_binary_change_is_recorded_without_fake_text_diff() {
        let dir = fixture("binary-change");
        fs::write(dir.join("blob.bin"), [0xff, 0x00]).unwrap();
        let sandbox = SandboxConfig {
            mode: SandboxMode::WorkspaceWrite,
            ..SandboxConfig::default()
        };
        let before = snapshot_workspace(&dir, &sandbox).unwrap();
        fs::write(dir.join("blob.bin"), [0xff, 0x00, 0x42]).unwrap();
        let after = snapshot_workspace(&dir, &sandbox).unwrap();
        let changes = diff_snapshots(&before, &after).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path, "blob.bin");
        assert_eq!(
            (
                changes[0].added,
                changes[0].removed,
                changes[0].diff.clone()
            ),
            (1, 1, None)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_declared_scope_entries_do_not_block_collection() {
        let dir = fixture("missing-scope");
        fs::write(dir.join("kept.txt"), "same\n").unwrap();
        let sandbox = SandboxConfig {
            mode: SandboxMode::WorkspaceWrite,
            restricted_write_dirs: vec!["not-created-yet".into()],
            readonly_protected_dirs: vec!["also-missing".into()],
            ..SandboxConfig::default()
        };
        let snapshot =
            snapshot_workspace(&dir, &sandbox).expect("missing scope entries must not fail");
        // The missing allowed dir never matches, so no source file is collected, and no error is raised.
        assert!(!snapshot.contains_key(Path::new("kept.txt")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn excluded_and_unchanged_files_produce_no_record() {
        let dir = fixture("scope");
        fs::create_dir_all(dir.join(".ha-scratch")).unwrap();
        fs::write(dir.join(".ha-scratch/note.txt"), "a\n").unwrap();
        fs::write(dir.join("kept.txt"), "same\n").unwrap();
        let sandbox = SandboxConfig {
            mode: SandboxMode::WorkspaceWrite,
            ..SandboxConfig::default()
        };
        let before = snapshot_workspace(&dir, &sandbox).unwrap();
        assert!(!before
            .keys()
            .any(|p| p.to_string_lossy().contains(".ha-scratch")));
        fs::write(dir.join(".ha-scratch/note.txt"), "b\n").unwrap();
        fs::write(dir.join("added.txt"), "new\n").unwrap();
        let after = snapshot_workspace(&dir, &sandbox).unwrap();
        let changes = diff_snapshots(&before, &after).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path, "added.txt");
        assert!(changes[0].diff.as_deref().unwrap().contains("+ new"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_tables_skip_vanished_files_and_runtime_data_root() {
        assert_eq!(
            evaluate_snapshot_io_error(std::io::ErrorKind::NotFound),
            SnapshotIoErrorDisposition::SkipVanished
        );
        assert_eq!(
            evaluate_snapshot_io_error(std::io::ErrorKind::PermissionDenied),
            SnapshotIoErrorDisposition::FailClosed
        );
        assert_eq!(
            evaluate_shell_snapshot_mode(true),
            ShellSnapshotMode::SkipRuntimeDataRoot
        );
        assert_eq!(
            evaluate_shell_snapshot_mode(false),
            ShellSnapshotMode::SnapshotBeforeAfter
        );

        let dir = fixture("vanished-file");
        let missing = dir.join("gone.tmp");
        let mut buf = Vec::new();
        assert_eq!(fingerprint_file(&missing, &mut buf, 1024).unwrap(), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn snapshot_workspace_async_aborts_immediately_when_cancelled() {
        let dir = fixture("cancel");
        fs::write(dir.join("a.txt"), "hello").unwrap();
        let (tx, mut rx) = tokio::sync::watch::channel(true);
        let err = snapshot_workspace_async(dir.clone(), SandboxConfig::default(), Some(&mut rx))
            .await
            .expect_err("pre-cancelled snapshot must fail fast");
        assert_eq!(err, SNAPSHOT_CANCELLED_ERR);
        drop(tx);
        let flag = AtomicBool::new(true);
        let err_sync = snapshot_workspace_cancellable(&dir, &SandboxConfig::default(), Some(&flag))
            .expect_err("cancelled atomic flag must abort immediately");
        assert_eq!(err_sync, SNAPSHOT_CANCELLED_ERR);
        let _ = fs::remove_dir_all(&dir);
    }
}
