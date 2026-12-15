//! Real workspace snapshots shared by every tool backend that can change files.
//! The original execution paths (shell tools and the AGY subprocess) both compare a
//! before/after snapshot of the same write scope, so delivery-source records come from
//! observed filesystem state rather than backend self-reports.
use super::{fs_sandbox::text_diff, ToolContext};
use ha_types::{FileChangeRecord, SandboxConfig};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

pub type WorkspaceSnapshot = BTreeMap<PathBuf, Vec<u8>>;

/// Captures every regular file inside the write scope of one workspace.
/// Excluded path components come from the shared `delivery_path_included` table.
pub fn snapshot_workspace(
    root: &Path,
    sandbox: &SandboxConfig,
) -> Result<WorkspaceSnapshot, String> {
    let root = fs::canonicalize(root)
        .map_err(|e| format!("snapshot workspace {}: {e}", root.display()))?;
    let scope = super::fs_sandbox::resolve_write_scope(&root, sandbox)?;
    let roots = if scope.restricted.is_empty() { vec![root.clone()] } else { scope.restricted.clone() };
    let mut out = WorkspaceSnapshot::new();
    for scan in &roots {
        if roots.iter().any(|other| other != scan && scan.starts_with(other)) { continue; }
        if scope.protected.iter().any(|p| scan.starts_with(p)) { continue; }
        match fs::metadata(scan) {
            Ok(meta) if meta.is_dir() => visit(&root, scan, &scope.restricted, &scope.protected, &mut out)?,
            Ok(meta) if meta.is_file() => {
                let name = scan.strip_prefix(&root).unwrap_or(scan);
                if ha_types::delivery_path_included(name) {
                    out.insert(name.to_path_buf(), fs::read(scan).map_err(|e| format!("snapshot read {}: {e}", scan.display()))?);
                }
            }
            Ok(_) => return Err(format!("snapshot scope is not a regular file or directory: {}", scan.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(format!("snapshot scope {}: {e}", scan.display())),
        }
    }
    Ok(out)
}

pub fn snapshot_ctx(ctx: &ToolContext<'_>) -> Result<WorkspaceSnapshot, String> {
    snapshot_workspace(ctx.workspace_root, ctx.sandbox)
}

fn visit(
    root: &Path,
    dir: &Path,
    restricted: &[PathBuf],
    protected: &[PathBuf],
    out: &mut WorkspaceSnapshot,
) -> Result<(), String> {
    for entry in
        fs::read_dir(dir).map_err(|e| format!("snapshot directory {}: {e}", dir.display()))?
    {
        let entry = entry.map_err(|e| format!("snapshot directory {}: {e}", dir.display()))?;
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
        let kind = entry
            .file_type()
            .map_err(|e| format!("snapshot type {}: {e}", p.display()))?;
        if kind.is_dir() {
            visit(root, &p, restricted, protected, out)?;
        } else if kind.is_file() {
            let bytes = fs::read(&p).map_err(|e| format!("snapshot read {}: {e}", p.display()))?;
            out.insert(rel.to_path_buf(), bytes);
        }
    }
    Ok(())
}

pub fn byte_change_evidence(before: Option<&[u8]>, after: Option<&[u8]>) -> ha_types::ByteChangeEvidence {
    use sha2::{Digest, Sha256};
    let hash = |bytes: &[u8]| format!("{:x}", Sha256::digest(bytes));
    ha_types::ByteChangeEvidence { before_sha256: before.map(hash), after_sha256: after.map(hash) }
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
        if old == new {
            continue;
        }
        let name = path
            .to_str()
            .ok_or_else(|| format!("snapshot non-UTF8 path: {}", path.display()))?;
        records.push(byte_record(name, old.map(Vec::as_slice), new.map(Vec::as_slice)));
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
            logs_root: None, sandbox }, &ha_types::ToolCall { call_id: "test".into(), name: name.into(),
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
            let ctx = ToolContext { task_id: "test", agent_key: None, workspace_root: &dir, logs_root: None, sandbox: &sandbox };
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
            let before = [(PathBuf::from("a.txt"), old.as_bytes().to_vec())].into_iter().collect();
            let after = [(PathBuf::from("a.txt"), new.as_bytes().to_vec())].into_iter().collect();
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
        assert_eq!(
            before.get(Path::new("blob.bin")),
            Some(&vec![0xff, 0xfe, 0x00, 0x01])
        );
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
}
