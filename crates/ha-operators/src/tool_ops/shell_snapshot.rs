//! Real workspace snapshots shared by every tool backend that can change files.
//! The original execution paths (shell tools and the AGY subprocess) both compare a
//! before/after snapshot of the same write scope, so delivery-source records come from
//! observed filesystem state rather than backend self-reports.
use super::{build_line_diff, ToolContext};
use ha_types::{FileChangeRecord, SandboxConfig};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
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
    // Reject ambiguous scope paths and symlinks. Missing suffixes are safe only after
    // every existing ancestor has been checked without following symlinks.
    let resolve = |s: &str| -> Result<PathBuf, String> {
        let input = Path::new(s);
        if input.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(format!("snapshot scope traversal: {s}"));
        }
        let path = if input.is_absolute() { input.to_path_buf() } else { root.join(input) };
        if !path.starts_with(&root) { return Err(format!("snapshot scope outside workspace: {}", path.display())); }
        let mut current = root.clone();
        for component in path.strip_prefix(&root).map_err(|e| e.to_string())?.components() {
            match component {
                Component::CurDir => continue,
                Component::Normal(name) => current.push(name),
                _ => return Err(format!("invalid snapshot scope: {}", path.display())),
            }
            match fs::symlink_metadata(&current) {
                Ok(meta) if meta.file_type().is_symlink() => return Err(format!("snapshot scope symlink: {}", current.display())),
                Ok(_) => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(format!("snapshot scope {}: {e}", current.display())),
            }
        }
        Ok(current)
    };
    let restricted: Vec<PathBuf> = sandbox.restricted_write_dirs.iter()
        .filter(|s| !s.trim().is_empty()).map(|s| resolve(s)).collect::<Result<_, _>>()?;
    let protected: Vec<PathBuf> = sandbox.readonly_protected_dirs.iter()
        .filter(|s| !s.trim().is_empty()).map(|s| resolve(s)).collect::<Result<_, _>>()?;
    let mut out = WorkspaceSnapshot::new();
    visit(&root, &root, &restricted, &protected, &mut out)?;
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
        let rel = p.strip_prefix(root).map_err(|e| e.to_string())?;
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
        let empty: &Vec<u8> = &Vec::new();
        let old_bytes = old.unwrap_or(empty);
        let new_bytes = new.unwrap_or(empty);
        let mut record = match (
            std::str::from_utf8(old_bytes),
            std::str::from_utf8(new_bytes),
        ) {
            (Ok(old_text), Ok(new_text)) => build_line_diff(name, old_text, new_text),
            _ => FileChangeRecord {
                path: name.to_string(),
                added: if new_bytes.is_empty() { 0 } else { 1 },
                removed: if old_bytes.is_empty() { 0 } else { 1 },
                diff: None,
                byte_evidence: None,
            },
        };
        record.byte_evidence = Some(byte_change_evidence(old.map(Vec::as_slice), new.map(Vec::as_slice)));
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
