//! Sandbox scope validation and direct in-memory byte-change evidence helpers.
//!
//! Full-workspace directory walking and byte-hashing snapshots have been removed:
//! shell and external CLI commands only validate the configured sandbox path scope
//! before spawning, without reading or hashing unrelated workspace files.
//! Explicit file tools (`write_file`, `edit_file`, `worktree_diff`) call
//! [`byte_change_evidence`] and [`byte_record`] directly on in-memory slices.
use super::fs_sandbox::text_diff;
use ha_types::{FileChangeRecord, SandboxConfig};
use std::{fs, path::Path};

/// Validates that `root` and every configured sandbox write/protected scope path resolves
/// cleanly without traversing workspace directories or reading file contents.
pub fn validate_write_scope(root: &Path, sandbox: &SandboxConfig) -> Result<(), String> {
    let root = fs::canonicalize(root).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            format!(
                "worktree/workspace directory does not exist (not a permission block): {} ({e})",
                root.display()
            )
        } else {
            format!("workspace scope {}: {e}", root.display())
        }
    })?;
    super::fs_sandbox::resolve_write_scope(&root, sandbox).map(|_| ())
}

pub fn byte_change_evidence(
    before: Option<&[u8]>,
    after: Option<&[u8]>,
) -> ha_types::ByteChangeEvidence {
    ha_types::ByteChangeEvidence {
        changed: before != after,
    }
}

pub(super) fn byte_record(
    name: &str,
    before: Option<&[u8]>,
    after: Option<&[u8]>,
) -> FileChangeRecord {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_worktree_reports_not_a_permission_block() {
        let missing = Path::new("/Volumes/extension/tmp/humanagent/definitely-missing-worktree-test-12345");
        let err = validate_write_scope(missing, &SandboxConfig::default()).unwrap_err();
        assert!(err.contains("not a permission block"), "unexpected error: {err}");
        assert!(err.contains("definitely-missing-worktree-test-12345"), "missing path omitted: {err}");
    }
}

