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
    let root = fs::canonicalize(root)
        .map_err(|e| format!("workspace scope {}: {e}", root.display()))?;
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
    use crate::tool_ops::ToolContext;
    use ha_types::SandboxMode;
    use std::path::PathBuf;

    fn fixture(tag: &str) -> PathBuf {
        let dir = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "ha-scope-{tag}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    async fn execute(
        dir: &Path,
        sandbox: &SandboxConfig,
        name: &str,
        args: serde_json::Value,
    ) -> ha_types::ToolResult {
        super::super::run_tool_operator_with_cancel(
            &ToolContext {
                task_id: "test",
                agent_key: None,
                workspace_root: dir,
                logs_root: None,
                sandbox,
                is_runtime_data_root: false,
            },
            &ha_types::ToolCall {
                call_id: "test".into(),
                name: name.into(),
                arguments: serde_json::from_value(args).unwrap(),
            },
            None,
            None,
        )
        .await
    }

    #[tokio::test]
    async fn direct_binary_and_empty_writes() {
        let dir = std::env::current_dir()
            .unwrap()
            .join(format!("ha-direct-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("blob"), [255]).unwrap();
        for (path, content, old) in [
            ("blob", "text", Some(&[255u8][..])),
            ("empty", "", None),
            ("empty", "", Some(&[][..])),
        ] {
            let res = execute(
                &dir,
                &SandboxConfig::default(),
                "write_file",
                serde_json::json!({"path": path, "content": content}),
            )
            .await;
            assert!(res.ok, "{}", res.output);
            assert_eq!(fs::read(dir.join(path)).unwrap(), content.as_bytes());
            let changes = res.semantic.unwrap().file_changes;
            if old == Some(content.as_bytes()) {
                assert!(changes.iter().all(|c| c.byte_evidence.is_none()));
            } else {
                assert_eq!(changes.len(), 1);
                assert_eq!(
                    changes[0].byte_evidence,
                    Some(ha_types::ByteChangeEvidence { changed: true })
                );
                assert_eq!(
                    changes[0].byte_evidence,
                    Some(byte_change_evidence(old, Some(content.as_bytes())))
                );
                if path == "blob" {
                    assert!(changes[0].diff.is_none());
                }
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
        let sandbox = SandboxConfig {
            mode: SandboxMode::WorkspaceWrite,
            restricted_write_dirs: vec![root.display().to_string(), "../bound".into()],
            readonly_protected_dirs: vec!["../bound/private".into()],
            ..Default::default()
        };
        let result = execute(
            &dir.join("alias"),
            &sandbox,
            "exec_command",
            serde_json::json!({"command": "printf changed > ../bound/file"}),
        )
        .await;
        assert!(result.ok, "{}", result.output);
        assert_eq!(fs::read(sibling.join("file")).unwrap(), b"changed");
        assert!(result.semantic.unwrap().file_changes.is_empty());

        let alias = dir.join("alias");
        let mut alias_scope = sandbox.clone();
        alias_scope.restricted_write_dirs = vec![alias.display().to_string()];
        let local = execute(
            &root,
            &alias_scope,
            "exec_command",
            serde_json::json!({"command": "printf local > local.txt"}),
        )
        .await;
        assert!(local.ok, "{}", local.output);
        assert_eq!(fs::read(root.join("local.txt")).unwrap(), b"local");
        assert!(local.semantic.unwrap().file_changes.is_empty());

        let bound_alias = dir.join("bound-alias");
        std::os::unix::fs::symlink(&sibling, &bound_alias).unwrap();
        let mut extra = sandbox.clone();
        extra.restricted_write_dirs.insert(0, "../bound-alias".into());
        let via_alias = execute(
            &root,
            &extra,
            "exec_command",
            serde_json::json!({"command": "printf alias > ../bound-alias/file"}),
        )
        .await;
        assert!(via_alias.ok, "{}", via_alias.output);
        assert_eq!(fs::read(sibling.join("file")).unwrap(), b"alias");
        assert!(via_alias.semantic.unwrap().file_changes.is_empty());

        let denied = execute(
            &root,
            &extra,
            "exec_command",
            serde_json::json!({"command": "printf denied > ../bound-alias/private/file"}),
        )
        .await;
        assert!(!denied.ok);

        extra.restricted_write_dirs = vec!["../bound-alias".into()];
        assert!(validate_write_scope(&root, &extra).is_err());

        let blocked = execute(
            &root,
            &sandbox,
            "exec_command",
            serde_json::json!({"command": "printf denied > ../bound/private/file"}),
        )
        .await;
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
            let config = SandboxConfig {
                mode: SandboxMode::WorkspaceWrite,
                restricted_write_dirs: vec![item.into()],
                ..Default::default()
            };
            assert!(validate_write_scope(&root, &config).is_err(), "{item}");
            let result = execute(
                &root,
                &config,
                "exec_command",
                serde_json::json!({"command": "printf ran"}),
            )
            .await;
            assert!(!result.ok, "{item}");
        }
        let config = SandboxConfig {
            mode: SandboxMode::WorkspaceWrite,
            readonly_protected_dirs: vec!["future/private".into()],
            ..Default::default()
        };
        validate_write_scope(&root, &config).unwrap();
        fs::create_dir_all(root.join("future/private")).unwrap();
        fs::write(root.join("future/private/file"), "hidden").unwrap();
        validate_write_scope(&root, &config).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shell_exec_does_not_scan_or_hash_workspace_files() {
        use std::os::unix::fs::PermissionsExt;
        let dir = fixture("no-scan");
        let unreadable = dir.join("unrelated-unreadable.bin");
        fs::write(&unreadable, b"secret-bytes").unwrap();
        fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();

        let started = std::time::Instant::now();
        let res = execute(
            &dir,
            &SandboxConfig::default(),
            "exec_command",
            serde_json::json!({"command": "printf ok"}),
        )
        .await;
        let elapsed = started.elapsed();

        fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o644)).unwrap();
        fs::remove_dir_all(&dir).unwrap();

        assert!(res.ok, "shell must not open unrelated workspace files: {}", res.output);
        assert_eq!(res.output, "ok");
        assert!(res.semantic.unwrap().file_changes.is_empty());
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "expected fast shell execution without workspace scanning, got {elapsed:?}"
        );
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
        let ctx = ToolContext {
            task_id: "test",
            agent_key: None,
            workspace_root: &dir,
            logs_root: None,
            sandbox: &sandbox,
            is_runtime_data_root: false,
        };
        let call = ha_types::ToolCall {
            call_id: "interrupt".into(),
            name: "exec_command".into(),
            arguments: serde_json::from_value(serde_json::json!({
                "command": "echo $$ > pid; sleep 30 & wait",
                "timeoutMs": if cancel { 5000 } else { 500 }
            }))
            .unwrap(),
        };
        let (tx, rx) = tokio::sync::watch::channel(false);
        let trigger = async {
            if cancel {
                tokio::time::timeout(std::time::Duration::from_secs(3), async {
                    while !dir.join("pid").is_file() {
                        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                    }
                })
                .await
                .unwrap();
                tx.send(true).unwrap();
            }
        };
        let (result, ()) = tokio::join!(
            super::super::run_tool_operator_with_cancel(&ctx, &call, Some(rx), None),
            trigger
        );
        let pid = fs::read_to_string(dir.join("pid")).unwrap();
        let groups = std::process::Command::new("/bin/ps")
            .args(["-axo", "pgid="])
            .output()
            .unwrap();
        assert!(groups.status.success());
        let active = std::str::from_utf8(&groups.stdout)
            .unwrap()
            .lines()
            .any(|line| line.trim() == pid.trim());
        eprintln!(
            "cancel={cancel}, pgid={}, active={active}, error={}",
            pid.trim(),
            result.output
        );
        assert!(!active);
        assert!(!result.ok);
        assert!(result.output.contains(if cancel {
            "shell cancelled"
        } else {
            "shell timed out"
        }));
        let changes = result.semantic.unwrap().file_changes;
        fs::remove_dir_all(dir).unwrap();
        assert!(
            result
                .output
                .contains("File changes unregistered (uncertain stop)"),
            "{}",
            result.output
        );
        assert!(
            result
                .output
                .contains("descendant termination not provable"),
            "{}",
            result.output
        );
        assert!(
            changes.is_empty(),
            "an unprovable stop must never register a delivery source: {changes:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn timeout_reclaims_background_pipe_after_shell_exit() {
        let dir = fixture("orphan-pipe");
        let res = execute(
            &dir,
            &SandboxConfig::default(),
            "exec_command",
            serde_json::json!({
                "command": "sleep 30 & echo $! > pid; exit 0",
                "timeoutMs": 300
            }),
        )
        .await;
        assert!(!res.ok);
        assert!(res.output.contains("shell timed out"), "{}", res.output);
        assert!(
            res.output
                .contains("File changes unregistered (uncertain stop)"),
            "{}",
            res.output
        );
        assert!(res.semantic.unwrap().file_changes.is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unsafe_scope_resolution_fails_closed() {
        let dir = fixture("scope-traversal");
        fs::create_dir_all(dir.join("private")).unwrap();
        fs::write(dir.join("private/secret"), "secret").unwrap();
        let sandbox = SandboxConfig {
            mode: SandboxMode::WorkspaceWrite,
            readonly_protected_dirs: vec!["missing/../private".into()],
            ..SandboxConfig::default()
        };
        assert!(validate_write_scope(&dir, &sandbox).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn scope_symlinks_are_rejected_even_for_missing_descendants() {
        let dir = fixture("scope-link");
        fs::create_dir(dir.join("private")).unwrap();
        std::os::unix::fs::symlink(dir.join("private"), dir.join("alias")).unwrap();
        for scope in ["alias", "alias/missing"] {
            let sandbox = SandboxConfig {
                mode: SandboxMode::WorkspaceWrite,
                readonly_protected_dirs: vec![scope.into()],
                ..SandboxConfig::default()
            };
            assert!(validate_write_scope(&dir, &sandbox).is_err(), "{scope}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
