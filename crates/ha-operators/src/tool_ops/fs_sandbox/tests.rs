use super::*;
use super::tables::*;
use super::path_utils::*;
use super::write_scope::*;
use super::seatbelt::*;
use super::bulk_delete::*;
use super::workspace_guard::*;
use super::worktree_diff::*;

    use super::*;
    use super::super::{run_tool_operator_with_cancel, ToolContext};
    use ha_types::ToolCall;
    use serde_json::Value;
    use std::collections::{BTreeMap, HashSet};
    use std::time::Duration;
    use tokio::sync::watch;

    #[test]
    fn sandbox_tables_are_well_formed_unique_and_exhaustive() {
        let mut seen_zones = HashSet::new();
        for row in FILESYSTEM_PATH_ZONE_TABLE {
            assert!(
                seen_zones.insert(row.path),
                "duplicate path `{}` in FILESYSTEM_PATH_ZONE_TABLE",
                row.path
            );
            assert!(
                row.subtree_prefix.ends_with('/'),
                "subtree_prefix `{}` must end with `/`",
                row.subtree_prefix
            );
        }

        let mut seen_destructive_bins = HashSet::new();
        for row in DESTRUCTIVE_SHELL_SIGNATURE_TABLE {
            for &bin in row.binaries {
                assert!(
                    seen_destructive_bins.insert(bin),
                    "duplicate destructive binary `{bin}` in DESTRUCTIVE_SHELL_SIGNATURE_TABLE"
                );
            }
        }

        // Exhaustively verify WORKSPACE_BOUNDARY_DECISION_TABLE covers all 2^9 = 512 boolean combinations
        // without falling through unexpectedly, and enforces key security invariants.
        for mask in 0u16..512 {
            let b = |bit: u16| (mask & (1 << bit)) != 0;
            let facts = WorkspaceBoundaryFacts {
                is_unrestricted_mode: b(0),
                is_sensitive_credential: b(1),
                is_write: b(2),
                in_readonly_protected_dir: b(3),
                has_restricted_write_dirs: b(4),
                in_restricted_write_dirs: b(5),
                is_readonly_mode: b(6),
                non_critical_writable_or_exempt: b(7),
                in_writable_roots: b(8),
            };
            let verdict = evaluate_workspace_boundary_table(facts);
            if facts.is_unrestricted_mode {
                assert_eq!(verdict, WorkspaceBoundaryVerdict::Allow);
            } else if facts.is_sensitive_credential {
                assert_eq!(verdict, WorkspaceBoundaryVerdict::DenySensitiveOrOutside);
            } else if !facts.is_write {
                assert_eq!(verdict, WorkspaceBoundaryVerdict::Allow);
            } else if facts.in_readonly_protected_dir {
                assert_eq!(verdict, WorkspaceBoundaryVerdict::DenyProtectedReadonly);
            }
        }
    }

    #[tokio::test]
    async fn cancels_blocking_shell_and_computes_minimal_top_insert_diff() {
        let diff = build_line_diff("a.txt", "line1\nline2\nline3\n", "inserted\nline1\nline2\nline3\n");
        assert_eq!(diff.added, 1);
        assert_eq!(diff.removed, 0);

        let dir = std::env::temp_dir().join(format!("ha-tool-cancel-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        let sb = SandboxConfig::default();
        let ctx = ToolContext {
            task_id: "t-cancel",
            agent_key: Some("proj:implicit"),
            workspace_root: &dir,
            logs_root: None,
            sandbox: &sb,
            is_runtime_data_root: false,
        };
        let (tx, rx) = watch::channel(false);
        let started = std::time::Instant::now();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            let _ = tx.send(true);
        });
        let mut args = BTreeMap::new();
        args.insert("command".into(), Value::String("sleep 30".into()));
        let res = run_tool_operator_with_cancel(
            &ctx,
            &ToolCall {
                call_id: "c-cancel".into(),
                name: "shell".into(),
                arguments: args,
            },
            Some(rx),
            None,
        )
        .await;
        assert!(!res.ok);
        assert!(res.output.contains("cancelled"));
        assert!(started.elapsed() < Duration::from_secs(2));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dsh_policy_allows_full_nonsensitive_reads_and_restricts_writes_to_workspace_tmp_and_approved_roots() {
        let ro_sb = SandboxConfig {
            mode: SandboxMode::ReadOnly,
            ..SandboxConfig::default()
        };
        let ws = Path::new("/tmp/fake-workspace");
        assert!(writable_roots(ws, &ro_sb).is_empty());
        if let Ok(home) = std::env::var("HOME") {
            let skill_path = format!("{home}/.agents/skills/nn-code/SKILL.md");
            let report_path = format!("{home}/.humanagent/reports/audit.md");
            let ssh_path = format!("{home}/.ssh/id_rsa");
            assert!(check_workspace_boundary(ws, &skill_path, &ro_sb, false).is_ok());
            assert!(check_workspace_boundary(ws, &report_path, &ro_sb, true).is_err());
            assert!(check_workspace_boundary(ws, &ssh_path, &ro_sb, false).is_err());
            assert!(check_workspace_boundary(ws, &ssh_path, &ro_sb, true).is_err());
        }
        assert!(check_workspace_boundary(ws, "/etc/hosts", &ro_sb, false).is_ok());
        assert!(check_workspace_boundary(ws, "/etc/hosts", &ro_sb, true).is_err());
    }

    #[test]
    fn shell_workspace_guard_follows_dsh_writable_roots_and_reports_allowed_roots() {
        let ws = Path::new("/Volumes/extension/code/humanagent");
        let sb = SandboxConfig {
            mode: SandboxMode::ReAuto,
            ..SandboxConfig::default()
        };

        assert!(check_shell_command_workspace_paths(
            "cat /etc/router_patrol.sh && ls -la /Users/fanzhang/Documents/github/ 2>/dev/null",
            ws,
            &sb,
        )
        .is_ok());
        assert!(check_workspace_boundary(ws, "/etc/router_patrol.sh", &sb, false).is_ok());

        assert!(check_shell_command_workspace_paths(
            "echo hi > ~/.my-app-config/settings.json && curl -s https://example.com/a/b >/tmp/out.txt",
            ws,
            &sb,
        )
        .is_ok());
        let tmp_file = std::env::temp_dir().join("ha-dsh-sandbox-check.txt");
        assert!(check_workspace_boundary(ws, &tmp_file.display().to_string(), &sb, true).is_ok());

        assert!(check_shell_command_workspace_paths("rm /tmp/single-temp.txt", ws, &sb).is_ok());
        assert!(check_shell_command_workspace_paths(
            "rm -rf /tmp/rc-review-t10-with-changes",
            ws,
            &sb,
        )
        .is_ok());
        assert!(check_shell_command_workspace_paths("rm -rf ./target/review-tmp", ws, &sb).is_ok());
        assert!(check_shell_command_workspace_paths("rm /tmp/a.txt /tmp/b.txt", ws, &sb).is_ok());

        assert!(
            check_shell_command_workspace_paths(
                "rm -f ~/playground/novelmobile/daemon-state/daemon.lock ~/playground/novelmobile/daemon-state/daemon.pid",
                ws,
                &sb
            )
            .is_ok(),
            "concrete non-wildcard cleanup inside ~/playground should be auto-allowed"
        );

        for ws_bulk_cmd in [
            "rm *.log",
            "find . -name '*.tmp' -delete",
            "git clean -fd",
        ] {
            let berr = check_shell_command_workspace_paths(ws_bulk_cmd, ws, &sb).unwrap_err();
            assert_eq!(
                berr.capability, None,
                "workspace-internal bulk delete `{ws_bulk_cmd}` should route to Explicit Agent, not human-only"
            );
        }

        for bulk_cmd in [
            "rm -rf ~/.my-app-config",
            "rm -rf /tmp",
            "rm -rf /tmp/*",
            "rm -rf .git",
            "Remove-Item -Recurse C:\\Users\\demo\\tmp",
            "del /s C:\\Users\\demo\\tmp",
            "rd /s C:\\Users\\demo\\tmp",
            "ls | xargs rm -f",
        ] {
            let berr = check_shell_command_workspace_paths(bulk_cmd, ws, &sb).unwrap_err();
            assert!(
                berr.message
                    .starts_with("sandbox: bulk delete requires prior permission approval:"),
                "expected bulk-delete block for `{bulk_cmd}`, got: {}",
                berr.message
            );
            assert_eq!(
                berr.capability,
                Some(ha_types::BlockedCapability::BulkDelete),
                "expected capability tag for `{bulk_cmd}`"
            );
            assert!(
                berr.message.contains("approval.approve")
                    && berr.message.contains("approval.escalate")
                    && berr.message.contains("不会授予删除能力"),
                "bulk-delete refusal must state that agent approval cannot grant deletion, got: {}",
                berr.message
            );
        }

        assert!(check_shell_command_workspace_paths("cat ~/.ssh/id_rsa", ws, &sb).is_err());
        assert!(check_shell_command_workspace_paths("echo x > ~/.ssh/authorized_keys", ws, &sb).is_err());

        let turbo_sb = SandboxConfig::default();
        assert!(check_shell_command_workspace_paths(
            "echo hi > /opt/custom-service/out.txt",
            ws,
            &turbo_sb,
        )
        .is_ok());

        let mut strict_sb = SandboxConfig {
            mode: SandboxMode::WorkspaceWrite,
            ..SandboxConfig::default()
        };
        let err = check_shell_command_workspace_paths(
            "echo hi > /opt/custom-service/out.txt",
            ws,
            &strict_sb,
        )
        .unwrap_err();
        assert!(
            err.message
                .starts_with("sandbox: path outside workspace (approval required): ")
        );
        assert_eq!(err.capability, None, "path refusal must not carry a capability tag");
        assert!(err.message.contains("Writable roots:"));
        let extracted = extract_outside_workspace_path(&err.message).unwrap();
        assert_eq!(extracted, "/opt/custom-service/out.txt");

        strict_sb.extra_allowed_paths.push(extracted);
        assert!(check_shell_command_workspace_paths(
            "echo hi > /opt/custom-service/out.txt",
            ws,
            &strict_sb,
        )
        .is_ok());
    }

    #[test]
    fn temp_prefixed_wildcard_cleanup_auto_allowed_while_bare_wipes_stay_blocked() {
        let ws = Path::new("/Volumes/extension/code/routecodex");
        let sb = SandboxConfig {
            mode: SandboxMode::ReAuto,
            ..SandboxConfig::default()
        };

        assert!(
            check_shell_command_workspace_paths(
                "rm -f /tmp/gemini_rt_backup.rs /tmp/exec_backup.rs /tmp/bug0002-*.log /tmp/mt.out",
                ws,
                &sb,
            )
            .is_ok(),
            "prefixed wildcard cleanup under /tmp should not require approval"
        );
        assert!(
            check_shell_command_workspace_paths("rm -rf /tmp/ha-run-123/out-*.log", ws, &sb)
                .is_ok(),
            "prefixed wildcard inside /tmp subdir should not require approval"
        );

        for blocked in [
            "rm -rf /tmp/*",
            "rm -rf /tmp/**",
            "rm -f /tmp/*.log",
            "rm -f /tmp/a*",
            "rm -f /tmp/.hidden*",
            "rm -f /tmp/../etc/bug0002-*",
            "rm -f /tmp/bug0002-*.log ~/Documents/bug0002-*.log",
        ] {
            let err = check_shell_command_workspace_paths(blocked, ws, &sb)
                .expect_err(&format!("`{blocked}` must stay blocked"));
            assert_eq!(
                err.capability,
                Some(ha_types::BlockedCapability::BulkDelete),
                "`{blocked}` must retain BulkDelete capability"
            );
        }
    }

    #[test]
    fn extract_outside_workspace_path_strips_prose_and_punctuation_pollution() {
        assert_eq!(
            extract_outside_workspace_path(
                "sandbox: path outside workspace (approval required): /Volumes/extension/code/mac-wechat-auto-r37-tests (Writable roots: [/Users/fanzhang/code/mac-wechat-auto])"
            )
            .as_deref(),
            Some("/Volumes/extension/code/mac-wechat-auto-r37-tests")
        );
        assert_eq!(
            extract_outside_workspace_path(
                "sandbox: path outside workspace (approval required): `/Volumes/extension/code/mac-wechat-auto-r37-docs/README.md`，请批准继续写入"
            )
            .as_deref(),
            Some("/Volumes/extension/code/mac-wechat-auto-r37-docs/README.md")
        );
        assert_eq!(
            extract_outside_workspace_path(
                "sandbox: path outside workspace (approval required): 纯中文说明没有任何绝对路径"
            ),
            None
        );
    }

    #[test]
    fn discover_linked_git_worktree_roots_reads_registered_worktrees() {
        let base = std::env::temp_dir().join(format!(
            "ha-linked-wt-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let main_repo = base.join("main-repo");
        let wt_tests = base.join("main-repo-r37-tests");
        fs::create_dir_all(main_repo.join(".git/worktrees/r37-tests")).unwrap();
        fs::create_dir_all(&wt_tests).unwrap();
        let wt_git_file = wt_tests.join(".git");
        fs::write(
            &wt_git_file,
            format!("gitdir: {}\n", main_repo.join(".git/worktrees/r37-tests").display()),
        )
        .unwrap();
        fs::write(
            main_repo.join(".git/worktrees/r37-tests/gitdir"),
            format!("{}\n", wt_git_file.display()),
        )
        .unwrap();

        let roots = discover_linked_git_worktree_roots(&main_repo);
        let expected_wt = fs::canonicalize(&wt_tests)
            .unwrap()
            .to_string_lossy()
            .to_string();
        assert!(
            roots.contains(&expected_wt),
            "expected linked worktree {expected_wt} in {roots:?}"
        );

        let from_wt = discover_linked_git_worktree_roots(&wt_tests);
        let expected_main = fs::canonicalize(&main_repo)
            .unwrap()
            .to_string_lossy()
            .to_string();
        assert!(
            from_wt.contains(&expected_main),
            "expected main repo {expected_main} when queried from worktree: {from_wt:?}"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn turbo_allows_non_critical_bulk_delete_and_critical_single_file_delete_while_blocking_critical_bulk_delete() {
        let ws = std::env::temp_dir().join(format!("ha-turbo-ws-{}", uuid::Uuid::new_v4().simple()));
        let non_critical = std::env::temp_dir().join(format!("ha-turbo-other-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&non_critical).unwrap();
        let sb = SandboxConfig {
            mode: SandboxMode::Turbo,
            readonly_protected_dirs: vec![ws.join("protected").display().to_string()],
            ..SandboxConfig::default()
        };

        let cmd_non_crit = format!("rm -rf {}/cache", non_critical.display());
        assert!(check_shell_command_workspace_paths(&cmd_non_crit, &ws, &sb).is_ok());
        assert!(check_shell_command_workspace_paths("rm /System/Library/test-single.txt", &ws, &sb).is_ok());
        assert!(check_shell_command_workspace_paths("rm -rf ~/.ssh/*", &ws, &sb).is_err());
        assert!(check_shell_command_workspace_paths("rm -rf /System/Library", &ws, &sb).is_err());

        let outside_file = non_critical.join("note.txt");
        assert!(check_workspace_boundary(&ws, &outside_file.display().to_string(), &sb, true).is_ok());

        let _ = fs::remove_dir_all(&ws);
        let _ = fs::remove_dir_all(&non_critical);
    }

    #[test]
    fn re_auto_guards_outside_workspace_while_allowing_workspace_writes() {
        let ws = std::env::temp_dir().join(format!("ha-reauto-ws-{}", uuid::Uuid::new_v4().simple()));
        let outside = std::env::temp_dir().join(format!("ha-reauto-out-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let sb = SandboxConfig {
            mode: SandboxMode::ReAuto,
            ..SandboxConfig::default()
        };

        assert!(check_workspace_boundary(&ws, "src/main.rs", &sb, true).is_ok());
        assert!(check_workspace_boundary(&ws, "/opt/custom/out.txt", &sb, true).is_err());

        let _ = fs::remove_dir_all(&ws);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn explicit_agent_path_exemption_preserves_turbo_safety_guards_ssh_locks_and_readonly_mode() {
        let ws = std::env::temp_dir().join(format!("ha-exp-turbo-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&ws).unwrap();

        let exp_reauto = SandboxConfig {
            mode: SandboxMode::ReAuto,
            workspace_path_prompt_exempt: true,
            ..SandboxConfig::default()
        };
        assert!(check_workspace_boundary(&ws, "/opt/custom/out.txt", &exp_reauto, true).is_ok());
        assert!(check_shell_command_workspace_paths("rm -rf /System/Library", &ws, &exp_reauto).is_err());
        assert!(check_shell_command_workspace_paths("cat ~/.ssh/id_rsa", &ws, &exp_reauto).is_err());

        let exp_turbo = SandboxConfig {
            mode: SandboxMode::Turbo,
            workspace_path_prompt_exempt: true,
            ..SandboxConfig::default()
        };
        assert!(check_workspace_boundary(&ws, "/opt/custom/out.txt", &exp_turbo, true).is_ok());
        assert!(check_shell_command_workspace_paths("rm -rf /System/Library", &ws, &exp_turbo).is_err());
        assert!(check_shell_command_workspace_paths("echo x > ~/.ssh/authorized_keys", &ws, &exp_turbo).is_err());

        let exp_ro = SandboxConfig {
            mode: SandboxMode::ReadOnly,
            workspace_path_prompt_exempt: true,
            ..SandboxConfig::default()
        };
        assert!(check_workspace_boundary(&ws, "/opt/custom/out.txt", &exp_ro, true).is_err());

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn expand_home_token_handles_multibyte_cjk_strings_without_utf8_boundary_panic() {
        let ws = std::env::temp_dir().join(format!("ha-utf8-sb-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&ws).unwrap();
        let sb = SandboxConfig::default();
        for cjk in [
            "下一步（隔离验证）",
            "显式Agent不应该排队才对",
            "echo '下一步（隔离验证）' > /tmp/ha-utf8-check.txt",
        ] {
            let _ = expand_home_token(cjk);
            let _ = check_shell_command_workspace_paths(cjk, &ws, &sb);
        }
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn seatbelt_profile_policy_and_device_tables_are_complete_and_emit_expected_layers() {
        for mode in [
            SeatbeltProfileMode::RestrictedWriteAllowlist,
            SeatbeltProfileMode::WorkspaceWriteAllowlist,
            SeatbeltProfileMode::LocksOnly,
        ] {
            let policy = lookup_seatbelt_profile_policy(mode)
                .expect("every SeatbeltProfileMode must map to a unique rule");
            assert!(policy.deny_write_locked_dirs);
            assert!(policy.deny_readonly_protected_dirs);
            assert!(policy.deny_sensitive_credentials_read_write);
            assert!(policy.deny_ancestor_unlink_for_protected);
            assert!(policy.deny_destructive_fcntl);
        }
        assert!(!SEATBELT_DEVICE_WRITE_RULE_TABLE.is_empty());

        let ws = std::env::temp_dir().join(format!(
            "ha-sb-profile-unit-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let prot = ws.join("parent/protected");
        fs::create_dir_all(&prot).unwrap();
        let sb = SandboxConfig {
            mode: SandboxMode::WorkspaceWrite,
            readonly_protected_dirs: vec!["parent/protected".into()],
            ..SandboxConfig::default()
        };

        let profile =
            build_macos_seatbelt_profile(&ws, &sb, SeatbeltProfileMode::WorkspaceWriteAllowlist)
                .unwrap();
        assert!(profile.contains("(deny file-write*)"));
        assert!(profile.contains("(allow file-write* (literal \"/dev/null\"))"));
        assert!(profile.contains("(allow file-write* (regex #\"^/dev/ttys[0-9]+\"))"));
        assert!(profile.contains("(deny file-write* (literal \"/etc\") (subpath \"/etc\"))"));
        assert!(profile.contains("(deny system-fcntl (fcntl-command 80 110))"));
        assert!(profile.contains("(deny file-write-unlink (require-all (vnode-type DIRECTORY)"));

        let cred_read_idx = profile
            .rfind("(deny file-read*")
            .expect("credential file-read deny must be emitted");
        let allow_ws_idx = profile
            .find(&format!("(subpath \"{}\")", canonicalize_or_normalize(&ws).display()))
            .expect("workspace allowlist must be emitted");
        assert!(
            cred_read_idx > allow_ws_idx,
            "credential deny rules must be emitted after workspace/HOME allow rules for last-match-wins"
        );

        let locks_only =
            build_macos_seatbelt_profile(&ws, &sb, SeatbeltProfileMode::LocksOnly).unwrap();
        assert!(!locks_only.contains("\n(deny file-write*)\n"));
        assert!(locks_only.contains("(deny file-read*"));
        assert!(locks_only.contains("(deny system-fcntl (fcntl-command 80 110))"));

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn split_submodules_exist() {
        let _ = tables::HOME_TOKEN_RULE_TABLE.len();
        let _ = path_utils::normalize_lexical_path(std::path::Path::new("/a/../b"));
        let _ = write_scope::writable_roots(
            std::path::Path::new("/tmp"),
            &ha_types::SandboxConfig::default(),
        );
    }
