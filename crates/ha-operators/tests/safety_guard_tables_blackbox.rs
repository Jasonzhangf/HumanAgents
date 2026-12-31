//! Blackbox behavioral parity tests covering all 5 public host-safety guard
//! paths exposed by `ha_operators::tool_ops`:
//! - protected charter file write blocking (`.agents/CHARTER.md`, `charters/base_charter.md`)
//! - file write guard precedence (`enabled`, charter, `write_locked_dirs`, OS temp workspace exception)
//! - destructive shell target blocking (13 anchors/wildcards, `protected_dirs`, `write_locked_dirs` single vs bulk)
//! - flag-rule shape dispatch (empty flags, multi-word, `--long`, `-short` combined, bare token)
//! - shell guard verdict precedence (disabled, heredoc passive vs piped, allowlist, flag rule, destructive verb, pattern)

use ha_operators::tool_ops::{
    detect_dangerous_file_write, detect_dangerous_file_write_with_workspace,
    detect_dangerous_shell_command, detect_dangerous_shell_command_with_config,
    validate_safety_guard_config,
};
use ha_types::{BlockedCommandPattern, BlockedFlagRule, SafetyGuardConfig};
use std::path::Path;

#[test]
fn protected_charter_files_and_file_write_precedence() {
    let cfg = SafetyGuardConfig::default();

    // Protected charter paths (case-insensitive)
    for blocked in [
        "/tmp/proj/.agents/CHARTER.md",
        "/tmp/proj/.AGENTS/charter.md",
        "/tmp/proj/charters/base_charter.md",
        "/tmp/proj/CHARTERS/BASE_CHARTER.MD",
        "/tmp/proj/docs/charters/base_charter.md",
    ] {
        let res = detect_dangerous_file_write(Path::new(blocked), &cfg);
        assert!(
            res.as_deref().is_some_and(|m| m.contains("charter.update")),
            "expected charter block for {blocked}, got {res:?}"
        );
    }

    // Non-charter lookalikes allowed outside write-locked dirs
    for allowed in [
        "/tmp/proj/CHARTER.md",
        "/tmp/proj/.agents/other.md",
        "/tmp/proj/.agents/nested/CHARTER.md",
        "/tmp/proj/src/lib.rs",
    ] {
        assert!(
            detect_dangerous_file_write(Path::new(allowed), &cfg).is_none(),
            "expected allow for non-charter path {allowed}"
        );
    }

    // Write-locked directory blocked without temp workspace exception
    let etc_hit = detect_dangerous_file_write(Path::new("/etc/hosts"), &cfg);
    assert!(
        etc_hit.as_deref().is_some_and(|m| m.contains("/etc")),
        "expected /etc write-lock block, got {etc_hit:?}"
    );

    // Disabled guard allows both charter and write-locked paths
    let mut disabled = cfg.clone();
    disabled.enabled = false;
    assert!(detect_dangerous_file_write(Path::new("/tmp/proj/.agents/CHARTER.md"), &disabled).is_none());
    assert!(detect_dangerous_file_write(Path::new("/etc/hosts"), &disabled).is_none());

    // Assigned workspace beneath OS temp root carves out broad locked ancestor (e.g. macOS /var)
    let temp_root = std::env::temp_dir();
    let ws = temp_root.join("ha-safety-guard-ws-test");
    let inside_ws = ws.join("notes.txt");
    let outside_ws = temp_root.join("ha-safety-guard-outside.txt");
    let mut temp_cfg = SafetyGuardConfig::default();
    let locked_root = temp_root
        .parent()
        .filter(|parent| *parent != Path::new("/"))
        .map(Path::to_path_buf)
        .unwrap_or_else(|| temp_root.clone());
    let locked_root_str = locked_root.to_string_lossy().to_string();
    if !temp_cfg.write_locked_dirs.contains(&locked_root_str) {
        temp_cfg.write_locked_dirs.push(locked_root_str);
    }
    assert!(
        detect_dangerous_file_write_with_workspace(&inside_ws, &ws, &temp_cfg).is_none(),
        "write inside assigned temp workspace must be allowed"
    );
    assert!(
        detect_dangerous_file_write_with_workspace(&outside_ws, &ws, &temp_cfg).is_some(),
        "write outside assigned temp workspace under locked ancestor must stay blocked"
    );
    // Charter file inside temp workspace stays blocked (charter precedence > temp exception)
    assert!(
        detect_dangerous_file_write_with_workspace(&ws.join(".agents/CHARTER.md"), &ws, &temp_cfg)
            .as_deref()
            .is_some_and(|m| m.contains("charter.update")),
        "charter guard must take precedence over temp workspace exception"
    );
}

#[test]
fn dangerous_targets_and_write_locked_delete_matrix() {
    let cfg = SafetyGuardConfig::default();

    // All 13 exact destructive anchors/wildcards (including quoted forms)
    for target in [
        "/", "/*", "~", "~/", "~/*", "$HOME", "$HOME/", "$HOME/*", ".", "./", "..", "../", "*",
        "\"/\"", "'~/*'", "\"..\"",
    ] {
        let cmd = format!("rm -rf {target}");
        assert!(
            detect_dangerous_shell_command_with_config(&cmd, &cfg).is_some(),
            "expected block for dangerous target cmd: {cmd}"
        );
    }

    // Exact write-locked dir & bulk/recursive/wildcard descendant deletes blocked
    for blocked in [
        "rm /etc",
        "rm -r /etc/fake.conf",
        "rm -rf /etc/fake.conf",
        "rm --recursive /etc/fake.conf",
        "rmdir /etc/fake",
        "rm /etc/*.conf",
        "rm /etc/foo?.conf",
        "rm /etc/[a].conf",
        "rm /etc/a.conf /etc/b.conf",
        "mv /etc /tmp/moved",
        "shred /",
    ] {
        assert!(
            detect_dangerous_shell_command_with_config(blocked, &cfg).is_some(),
            "expected block for {blocked}"
        );
    }

    // Single targeted non-recursive non-wildcard delete under write-locked dir allowed
    assert!(
        detect_dangerous_shell_command_with_config("rm /etc/nonexistent-single-fake.conf", &cfg)
            .is_none(),
        "single targeted non-recursive delete under write-locked dir should remain allowed"
    );
    // Recursive delete under non-protected scratch dir allowed
    assert!(
        detect_dangerous_shell_command_with_config("rm -rf /nonexistent-safe-scratch-dir/build", &cfg)
            .is_none(),
        "rm -rf on non-protected directory should remain allowed"
    );
}

#[test]
fn flag_rule_shapes_and_shell_guard_verdict_precedence() {
    let cfg = SafetyGuardConfig {
        enabled: true,
        protected_dirs: vec!["/protected_dir".into()],
        write_locked_dirs: vec!["/locked_dir".into()],
        blocked_flag_rules: vec![
            // Empty flags matches command unconditionally
            BlockedFlagRule {
                command: "mkfs_test".into(),
                flags: vec![],
                scope: "any".into(),
                label: "empty-flags".into(),
                enabled: true,
            },
            // Multi-word flag with gap and leading dash
            BlockedFlagRule {
                command: "git".into(),
                flags: vec!["push --force".into()],
                scope: "any".into(),
                label: "git-force".into(),
                enabled: true,
            },
            BlockedFlagRule {
                command: "chmod".into(),
                flags: vec!["-R 777".into()],
                scope: "any".into(),
                label: "chmod-r-777".into(),
                enabled: true,
            },
            // Long flag exact match
            BlockedFlagRule {
                command: "rm".into(),
                flags: vec!["--recursive".into()],
                scope: "protected_or_wildcard".into(),
                label: "rm-long-rec".into(),
                enabled: true,
            },
            // Combined short flag
            BlockedFlagRule {
                command: "tar_test".into(),
                flags: vec!["-xz".into()],
                scope: "any".into(),
                label: "tar-short".into(),
                enabled: true,
            },
            // Bare token exact match
            BlockedFlagRule {
                command: "tccutil".into(),
                flags: vec!["reset".into()],
                scope: "any".into(),
                label: "tccutil-reset".into(),
                enabled: true,
            },
            // Disabled rule must not trigger
            BlockedFlagRule {
                command: "disabled_cmd".into(),
                flags: vec![],
                scope: "any".into(),
                label: "disabled".into(),
                enabled: false,
            },
        ],
        blocked_command_patterns: vec![BlockedCommandPattern {
            pattern: r"\bdanger_combo\b".into(),
            label: "pattern-hit".into(),
            enabled: true,
        }],
        allowed_command_patterns: vec![r"^echo allow_me$".into()],
    };

    assert!(validate_safety_guard_config(&cfg).is_ok());

    assert_eq!(detect_dangerous_shell_command_with_config("mkfs_test /dev/x", &cfg).as_deref(), Some("empty-flags"));
    assert_eq!(detect_dangerous_shell_command_with_config("git push origin main --force", &cfg).as_deref(), Some("git-force"));
    assert_eq!(detect_dangerous_shell_command_with_config("chmod -R 777 /some/path", &cfg).as_deref(), Some("chmod-r-777"));
    assert!(detect_dangerous_shell_command_with_config("chmod 755 /some/path", &cfg).is_none());

    // Long flag exact token match + scope=protected_or_wildcard
    let rm_hit = detect_dangerous_shell_command_with_config("rm --recursive /protected_dir", &cfg);
    assert!(rm_hit.as_deref().is_some_and(|m| m.contains("rm-long-rec") && m.contains("/protected_dir")));
    assert!(detect_dangerous_shell_command_with_config("rm --recursive /safe_dir", &cfg).is_none());
    assert!(detect_dangerous_shell_command_with_config("rm --recursive-mode /safe_dir", &cfg).is_none());

    // Combined short flags match any order and extra flags, not long `--xz`
    assert_eq!(detect_dangerous_shell_command_with_config("tar_test -zxf archive", &cfg).as_deref(), Some("tar-short"));
    assert!(detect_dangerous_shell_command_with_config("tar_test --xz archive", &cfg).is_none());
    assert!(detect_dangerous_shell_command_with_config("tar_test -x archive", &cfg).is_none());

    // Bare token exact match
    assert_eq!(detect_dangerous_shell_command_with_config("tccutil reset All", &cfg).as_deref(), Some("tccutil-reset"));
    assert!(detect_dangerous_shell_command_with_config("tccutil resetter All", &cfg).is_none());

    // Disabled rule, stage 2 destructive verb, stage 3 pattern, allowlist override, disabled guard
    assert!(detect_dangerous_shell_command_with_config("disabled_cmd arg", &cfg).is_none());
    assert!(
        detect_dangerous_shell_command_with_config("mv /protected_dir /tmp/out", &cfg)
            .as_deref()
            .is_some_and(|m| m.contains("/protected_dir"))
    );
    assert_eq!(detect_dangerous_shell_command_with_config("run danger_combo", &cfg).as_deref(), Some("pattern-hit"));
    assert!(detect_dangerous_shell_command_with_config("echo allow_me", &cfg).is_none());

    // Allowlist overrides blocked pattern
    let mut allow_cfg = cfg.clone();
    allow_cfg.allowed_command_patterns.push(r"danger_combo".into());
    assert!(detect_dangerous_shell_command_with_config("run danger_combo", &allow_cfg).is_none());

    // Disabled guard bypasses all stages
    let mut off_cfg = cfg;
    off_cfg.enabled = false;
    assert!(detect_dangerous_shell_command_with_config("rm -rf /", &off_cfg).is_none());

    // Heredoc passive data sink ignored; piped downstream consumer inspected
    assert!(
        detect_dangerous_shell_command("cat <<'EOF'\nrm -rf /\nEOF").is_none(),
        "passive heredoc body should be stripped as data"
    );
    assert!(
        detect_dangerous_shell_command("cat <<'EOF' | sh\nrm -rf /\nEOF").is_some(),
        "piped heredoc body must be inspected as code"
    );

    // Safe everyday commands stay allowed
    assert!(detect_dangerous_shell_command("cargo test --workspace").is_none());
    assert!(detect_dangerous_shell_command("git status -sb").is_none());
}
